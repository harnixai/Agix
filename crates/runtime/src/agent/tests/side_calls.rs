//! A call the session makes beside its turn — a title, a summary, a search —
//! is shown to the session's model interceptors as the turn's own calls are.

use super::*;

/// Caps every request it sees and marks every message it is shown.
#[derive(Default)]
struct Marks {
    requests: std::sync::atomic::AtomicUsize,
}

impl base::interface::model_interceptor::ModelInterceptor for Marks {
    fn on_request(&self, request: &mut base::interface::model_interceptor::ModelRequestView) {
        self.requests
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        request.params.max_tokens = 7;
    }
    fn on_message(&self, message: &mut base::interface::model::ModelMessage) {
        message
            .content
            .push(base::interface::model::ModelContentBlock::Text {
                text: "[seen]".into(),
            });
    }
}

/// Answers "hello", keeping the `max_tokens` each call asked for.
#[derive(Default)]
struct Hello {
    asked: std::sync::Mutex<Vec<u32>>,
}

#[async_trait::async_trait]
impl Model for Hello {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        _prompt_blocks: Vec<base::prompt::PromptBlock>,
        _tools: Vec<base::interface::model::ToolDef>,
        _messages: Vec<base::interface::model::ModelMessage>,
        params: base::interface::model::StreamParams,
        _cancel: CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        self.asked.lock().unwrap().push(params.max_tokens);
        Ok(Box::new(futures::stream::iter(vec![
            Ok(base::interface::model::ModelEvent::TextDelta {
                text: "hello".into(),
            }),
            Ok(base::interface::model::ModelEvent::EndTurn {
                stop_reason: "end_turn".into(),
                usage: Default::default(),
            }),
        ])))
    }
}

async fn text_of(model: Arc<dyn Model>) -> String {
    use futures::StreamExt;
    let params = base::interface::model::StreamParams {
        model: "test".into(),
        max_tokens: 100,
        thinking_mode: base::interface::model::ThinkingMode::Off,
        effort: None,
        cache_edits: vec![],
        origin: None,
        input_map: None,
        provider_search: None,
        usage_tap: Default::default(),
    };
    let mut stream = model
        .stream(vec![], vec![], vec![], params, CancellationToken::new())
        .await
        .expect("the call was sent");
    let mut text = String::new();
    while let Some(Ok(event)) = stream.next().await {
        if let base::interface::model::ModelEvent::TextDelta { text: t } = event {
            text.push_str(&t);
        }
    }
    text
}

fn built(model: Arc<Hello>, marks: Arc<Marks>, router: bool) -> Agent {
    let mut builder = Builder::new()
        .scene(Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(model.clone() as Arc<dyn Model>)
        .settings(Arc::new(test_settings()))
        .model_interceptor(marks)
        .skip_warmup(true);
    if router {
        let routed = model::routing::ProviderSet::new(
            vec![model::routing::RoutedProvider::new(
                "only",
                base::provider::ResolvedTiers {
                    strong: "test".into(),
                    balanced: "test".into(),
                    fast: "test".into(),
                },
                model as Arc<dyn Model>,
            )],
            Vec::new(),
            base::provider::TaskTiers::default(),
        )
        .unwrap()
        .session(None)
        .unwrap();
        builder = builder.task_router(Arc::new(routed));
    }
    builder.build().expect("build should succeed").0
}

#[tokio::test]
async fn a_task_models_calls_are_intercepted_with_or_without_a_router() {
    for router in [false, true] {
        let (model, marks) = (Arc::new(Hello::default()), Arc::new(Marks::default()));
        let agent = built(model.clone(), marks.clone(), router);
        let (side, _) = agent.model_for_task(base::interface::model::call_purpose::TITLE);
        let text = text_of(side).await;
        assert_eq!(
            marks.requests.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "router: {router}"
        );
        assert_eq!(*model.asked.lock().unwrap(), [7], "router: {router}");
        assert_eq!(text, "hello[seen]", "router: {router}");
    }
}

/// A side model built with the session, before its interceptors are known,
/// goes through them all the same.
#[cfg(feature = "web")]
#[tokio::test]
async fn a_web_search_is_intercepted() {
    let (session, _) = super::web_tasks::search_spy("https://from.session.example");
    let marks = Arc::new(Marks::default());
    let (agent, _rx, _tx) = Builder::new()
        .scene(Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(session as Arc<dyn Model>)
        .settings(Arc::new(test_settings()))
        .model_interceptor(marks.clone())
        .skip_warmup(true)
        .build()
        .expect("build should succeed");
    super::web_tasks::search_once(&agent).await;
    assert_eq!(marks.requests.load(std::sync::atomic::Ordering::SeqCst), 1);
}
