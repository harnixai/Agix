//! 会话首轮命名找谁：项目配了 `title` 路由就走它，否则走会话的对话模型；标题用会话的 `prompt.language`，没设时随对话本身的语言。

use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// Where a session's first-turn naming call goes: the session's own `title`
/// route when its project has one, else its conversation model.
///
/// Taken from the built agent, so the call is accounted to the session's
/// telemetry, a recorded session records it and a replayed one is answered
/// from the recording.
#[derive(Clone)]
pub(in crate::session_pool) struct SessionNamer {
    session_id: String,
    model: Arc<dyn base::interface::model::Model>,
    model_name: String,
    /// The session's `prompt.language`; the title follows the conversation
    /// without one.
    language: Option<String>,
}

impl SessionNamer {
    pub(in crate::session_pool) fn of(session_id: &str, agent: &runtime::agent::Agent) -> Self {
        let (model, model_name) = agent.model_for_task(base::interface::model::call_purpose::TITLE);
        Self {
            session_id: session_id.to_string(),
            model,
            model_name,
            language: agent.settings().values.prompt.language.clone(),
        }
    }

    #[cfg(test)]
    pub(in crate::session_pool) fn inert(session_id: &str) -> Self {
        Self {
            session_id: session_id.to_string(),
            model: Arc::new(model::adapter::AnthropicModel::new(Arc::new(
                model::mock::MockAnthropicClient::new(),
            ))),
            model_name: "claude-sonnet-4-6".to_string(),
            language: None,
        }
    }

    /// What the naming call's system prompt asks for: the title in the
    /// session's language, else in the conversation's own.
    fn instruction(&self) -> String {
        let language = match self.language.as_deref().map(str::trim) {
            Some(language) if !language.is_empty() => format!("in the language `{language}`"),
            _ => "in the same language as the conversation itself".to_string(),
        };
        format!(
            "You are a concise title generator. Title the conversation in 3-5 words, written \
             {language}. Output only the title, with no explanation."
        )
    }

    /// `Ok(None)` when a replay holds no naming call: the session stays
    /// unnamed rather than the call going anywhere else.
    pub(in crate::session_pool) async fn name(
        &self,
        prompt: &str,
    ) -> Result<Option<String>, String> {
        use base::interface::model::{
            CallOrigin, MessageRole, ModelContentBlock, ModelErrorKind, ModelEvent, ModelMessage,
            StreamParams,
        };
        use base::prompt::PromptBlock;
        use futures::StreamExt;

        let system = PromptBlock::system(self.instruction());
        let messages = vec![ModelMessage {
            role: MessageRole::User,
            content: vec![ModelContentBlock::Text {
                text: prompt.to_string(),
            }],
        }];
        let params = StreamParams {
            model: self.model_name.clone(),
            max_tokens: 50,
            thinking_mode: base::interface::model::ThinkingMode::Off,
            effort: None,
            cache_edits: vec![],
            origin: Some(CallOrigin::auxiliary(
                self.session_id.clone(),
                base::interface::model::call_purpose::TITLE,
            )),
            input_map: None,
            provider_search: None,
            usage_tap: Default::default(),
        };

        let stream = match self
            .model
            .stream(
                vec![system],
                vec![],
                messages,
                params,
                CancellationToken::new(),
            )
            .await
        {
            Ok(stream) => stream,
            Err(e) if e.kind == ModelErrorKind::NotRecorded => return Ok(None),
            Err(e) => return Err(format!("LLM name error: {e}")),
        };

        tokio::pin!(stream);
        let mut name = String::new();
        while let Some(event) = stream.next().await {
            match event {
                Ok(ModelEvent::TextDelta { text }) => name.push_str(&text),
                Ok(ModelEvent::EndTurn { .. }) => break,
                Err(e) => return Err(format!("LLM name stream error: {e}")),
                _ => {}
            }
        }

        let name = name.trim().trim_matches('"').trim().to_string();
        if name.is_empty() {
            Err("empty name generated".into())
        } else {
            Ok(Some(name))
        }
    }
}
