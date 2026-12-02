//! The one way a side call reaches a model — a title, a summary, a memory
//! pick, a search, a page extraction, a hook's prompt, a team's judge. Every
//! such model is decorated here, in the same order: accounted to the
//! session's telemetry when the session did not build it, charged to the turn
//! where the caller does not charge it, and shown to the session's model
//! interceptors the way the turn's own calls are (`turn::request`).

use std::sync::{Arc, OnceLock};

use base::interface::budget_policy::SpendNode;
use base::interface::model::{
    Model, ModelContentBlock, ModelError, ModelEvent, ModelMessage, ModelStream, StreamParams,
    ToolDef,
};
use base::interface::model_interceptor::{
    intercept_message, intercept_request, ModelInterceptor, ModelRequestView,
};
use base::prompt::PromptBlock;
use base::provider::ApiType;
use base::telemetry::TelemetrySink;
use tokio_util::sync::CancellationToken;

/// The session's model interceptors, known once its plugins are bound: the
/// side models built before that read them when they are called.
#[derive(Clone, Default)]
pub(crate) struct LateInterceptors(Arc<OnceLock<Vec<Arc<dyn ModelInterceptor>>>>);

impl LateInterceptors {
    pub(crate) fn set(&self, chain: Vec<Arc<dyn ModelInterceptor>>) {
        let _ = self.0.set(chain);
    }

    pub(crate) fn get(&self) -> &[Arc<dyn ModelInterceptor>] {
        self.0.get().map(Vec::as_slice).unwrap_or_default()
    }
}

/// Where a side call's model came from.
pub(crate) enum SideSource {
    /// The session's own model, already accounted to its telemetry.
    Own(Arc<dyn Model>),
    /// A model the session did not build — a router's, shared by the pool.
    Routed(Arc<dyn Model>),
}

/// Where a side call's spend is charged when its caller does not say.
pub(crate) enum SideSpend {
    Turn(Arc<SpendNode>),
    /// The turn open when the call is made; the session between turns.
    Open(crate::turn::OpenTurn),
    /// The caller charges each call itself.
    Caller,
}

#[derive(Clone)]
pub(crate) struct SideModels {
    telemetry: Arc<dyn TelemetrySink>,
    model_name: String,
    interceptors: LateInterceptors,
}

impl SideModels {
    pub(crate) fn new(telemetry: Arc<dyn TelemetrySink>, model_name: String) -> Self {
        Self {
            telemetry,
            model_name,
            interceptors: LateInterceptors::default(),
        }
    }

    pub(crate) fn interceptors(&self) -> &LateInterceptors {
        &self.interceptors
    }

    pub(crate) fn decorate(&self, source: SideSource, spend: SideSpend) -> Arc<dyn Model> {
        let model = match source {
            SideSource::Own(model) => model,
            SideSource::Routed(model) => Arc::new(crate::telemetry_model::TelemetryModel::new(
                model,
                self.telemetry.clone(),
                self.model_name.clone(),
            )),
        };
        let model = match spend {
            SideSpend::Turn(node) => crate::turn::SpentModel::into_turn(model, node),
            SideSpend::Open(open) => crate::turn::SpentModel::into_open(model, open),
            SideSpend::Caller => model,
        };
        Arc::new(Intercepted {
            inner: model,
            interceptors: self.interceptors.clone(),
        })
    }
}

/// `inner`, its requests and the message each call produced shown to the
/// interceptors. With none, the call and its stream go through untouched.
struct Intercepted {
    inner: Arc<dyn Model>,
    interceptors: LateInterceptors,
}

#[async_trait::async_trait]
impl Model for Intercepted {
    fn api_type(&self) -> ApiType {
        self.inner.api_type()
    }

    fn provenance(&self) -> Option<String> {
        self.inner.provenance()
    }

    fn meters_its_calls(&self) -> bool {
        self.inner.meters_its_calls()
    }

    async fn stream(
        &self,
        prompt_blocks: Vec<PromptBlock>,
        tools: Vec<ToolDef>,
        messages: Vec<ModelMessage>,
        params: StreamParams,
        cancel: CancellationToken,
    ) -> Result<ModelStream, ModelError> {
        let interceptors = self.interceptors.get();
        if interceptors.is_empty() {
            return self
                .inner
                .stream(prompt_blocks, tools, messages, params, cancel)
                .await;
        }
        let mut request = ModelRequestView {
            prompt_blocks,
            tool_defs: tools,
            messages,
            params,
        };
        intercept_request(interceptors, &mut request);
        let stream = self
            .inner
            .stream(
                request.prompt_blocks,
                request.tool_defs,
                request.messages,
                request.params,
                cancel,
            )
            .await?;
        Ok(intercept_reply(interceptors, stream).await)
    }
}

/// The whole reply, shown to the interceptors as one message. When they
/// change it, its content events are replaced by the message's; a reply the
/// stream broke off in the middle of is passed on as it came.
async fn intercept_reply(
    interceptors: &[Arc<dyn ModelInterceptor>],
    mut stream: ModelStream,
) -> ModelStream {
    use futures::StreamExt;
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        let failed = event.is_err();
        events.push(event);
        if failed {
            return replay(events);
        }
    }
    let content = reply_of(&events);
    let mut message = ModelMessage {
        role: base::interface::model::MessageRole::Assistant,
        content: content.clone(),
    };
    intercept_message(interceptors, &mut message);
    if message.content == content {
        return replay(events);
    }
    let first_content = events
        .iter()
        .position(|e| e.as_ref().is_ok_and(is_content))
        .unwrap_or(events.len());
    let mut others = events
        .into_iter()
        .filter(|e| !e.as_ref().is_ok_and(is_content));
    let mut out: Vec<_> = others.by_ref().take(first_content).collect();
    out.extend(events_of(message.content).into_iter().map(Ok));
    out.extend(others);
    replay(out)
}

fn replay(events: Vec<Result<ModelEvent, ModelError>>) -> ModelStream {
    Box::new(futures::stream::iter(events))
}

fn is_content(event: &ModelEvent) -> bool {
    matches!(
        event,
        ModelEvent::TextDelta { .. }
            | ModelEvent::ThinkingDelta { .. }
            | ModelEvent::ThinkingSignature { .. }
            | ModelEvent::RedactedThinking { .. }
            | ModelEvent::ToolUseStart { .. }
            | ModelEvent::ToolArgsDelta { .. }
            | ModelEvent::ToolUse { .. }
            | ModelEvent::ContentBlockStart { .. }
            | ModelEvent::ContentBlockStop { .. }
    )
}

/// The blocks a reply's events make, as the turn's executor assembles them.
fn reply_of(events: &[Result<ModelEvent, ModelError>]) -> Vec<ModelContentBlock> {
    let mut blocks = Vec::new();
    let (mut text, mut thinking) = (String::new(), String::new());
    let close_text = |text: &mut String, blocks: &mut Vec<ModelContentBlock>| {
        if !text.is_empty() {
            blocks.push(ModelContentBlock::Text {
                text: std::mem::take(text),
            });
        }
    };
    let close_thinking = |thinking: &mut String, blocks: &mut Vec<ModelContentBlock>, signature| {
        if !thinking.is_empty() {
            blocks.push(ModelContentBlock::Thinking {
                text: std::mem::take(thinking),
                signature,
                provider: None,
            });
        }
    };
    for event in events.iter().flatten() {
        match event {
            ModelEvent::TextDelta { text: t } => {
                close_thinking(&mut thinking, &mut blocks, None);
                text.push_str(t);
            }
            ModelEvent::ThinkingDelta { text: t } => {
                close_text(&mut text, &mut blocks);
                thinking.push_str(t);
            }
            ModelEvent::ThinkingSignature { signature } => {
                close_thinking(&mut thinking, &mut blocks, Some(signature.clone()));
            }
            ModelEvent::RedactedThinking { data } => {
                close_text(&mut text, &mut blocks);
                close_thinking(&mut thinking, &mut blocks, None);
                blocks.push(ModelContentBlock::RedactedThinking {
                    data: data.clone(),
                    provider: None,
                });
            }
            ModelEvent::ToolUse { id, name, input } => {
                close_text(&mut text, &mut blocks);
                close_thinking(&mut thinking, &mut blocks, None);
                blocks.push(ModelContentBlock::ToolUse {
                    id: id.clone(),
                    name: name.clone(),
                    input: input.clone(),
                });
            }
            _ => {}
        }
    }
    close_text(&mut text, &mut blocks);
    close_thinking(&mut thinking, &mut blocks, None);
    blocks
}

/// The events that carry `blocks`; a block no reply can carry is left out.
fn events_of(blocks: Vec<ModelContentBlock>) -> Vec<ModelEvent> {
    let mut out = Vec::new();
    for block in blocks {
        match block {
            ModelContentBlock::Text { text } => out.push(ModelEvent::TextDelta { text }),
            ModelContentBlock::Thinking {
                text, signature, ..
            } => {
                out.push(ModelEvent::ThinkingDelta { text });
                if let Some(signature) = signature {
                    out.push(ModelEvent::ThinkingSignature { signature });
                }
            }
            ModelContentBlock::RedactedThinking { data, .. } => {
                out.push(ModelEvent::RedactedThinking { data })
            }
            ModelContentBlock::ToolUse { id, name, input } => {
                out.push(ModelEvent::ToolUse { id, name, input })
            }
            ModelContentBlock::Image { .. }
            | ModelContentBlock::Document { .. }
            | ModelContentBlock::ToolResult { .. } => {}
        }
    }
    out
}
