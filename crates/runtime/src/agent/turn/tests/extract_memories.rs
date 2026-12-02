//! 回合后记忆抽取的编排：模型与场景提示的流向、何时不问模型、结果怎样报告。落盘本身
//! （拒收密钥、上限、按类型分目录）是 store 的事，在 memory crate 里测。

use crate::turn::memory_extraction::{extract_memories_after_turn, Report};
use base::event::{AgentEvent, ExtractionOutcome};
use base::interface::memory_contracts::{DurableStore, MemoryStorage, NoMemory};
use base::interface::model::{MessageRole, ModelContentBlock, ModelMessage};
use base::memory::{DurableMemory, MemoryError, MemoryType};
use std::sync::Arc;

use std::sync::Mutex;

/// Records the `StreamParams`/request text it was called with instead of
/// hitting a real provider, and returns a canned "[]" response so
/// `extract_memories_after_turn` completes without persisting anything.
struct CapturingModel {
    captured: Mutex<Option<(base::interface::model::StreamParams, String)>>,
}

impl CapturingModel {
    fn new() -> Self {
        Self {
            captured: Mutex::new(None),
        }
    }
}

#[async_trait::async_trait]
impl base::interface::model::Model for CapturingModel {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        _prompt_blocks: Vec<base::prompt::PromptBlock>,
        _tools: Vec<base::interface::model::ToolDef>,
        messages: Vec<ModelMessage>,
        params: base::interface::model::StreamParams,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        let prompt_text = messages
            .first()
            .and_then(|m| m.content.first())
            .and_then(|b| match b {
                ModelContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default();
        *self.captured.lock().unwrap() = Some((params, prompt_text));
        let events = vec![Ok(base::interface::model::ModelEvent::TextDelta {
            text: "[]".to_string(),
        })];
        Ok(Box::new(futures::stream::iter(events)))
    }
}

fn quiet() -> Report {
    Report::new("turn-1".into(), |_| {})
}

/// A report whose event lands in the returned slot.
fn heard() -> (Report, Arc<Mutex<Vec<AgentEvent>>>) {
    let slot: Arc<Mutex<Vec<AgentEvent>>> = Arc::default();
    let into = slot.clone();
    let report = Report::new("turn-1".into(), move |event| {
        into.lock().unwrap().push(event)
    });
    (report, slot)
}

fn the_outcome(slot: &Mutex<Vec<AgentEvent>>) -> (ExtractionOutcome, u32, u32) {
    let events = slot.lock().unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    match &events[0] {
        AgentEvent::MemoryExtracted {
            turn_id,
            outcome,
            saved,
            usage,
            ..
        } => {
            assert_eq!(turn_id, "turn-1");
            (*outcome, *saved, usage.input_tokens)
        }
        other => panic!("{other:?}"),
    }
}

fn user_msg(text: &str) -> ModelMessage {
    ModelMessage {
        role: MessageRole::User,
        content: vec![ModelContentBlock::Text {
            text: text.to_string(),
        }],
    }
}

/// Keeps what it is handed, with room for `room` more; `answer`, when set,
/// is what a save returns instead.
struct Kept {
    room: usize,
    answer: Option<fn() -> Result<u32, MemoryError>>,
    saved: Mutex<Vec<DurableMemory>>,
}

impl Kept {
    fn with_room(room: usize) -> Arc<Self> {
        Arc::new(Self {
            room,
            answer: None,
            saved: Mutex::default(),
        })
    }

    fn answering(answer: fn() -> Result<u32, MemoryError>) -> Arc<Self> {
        Arc::new(Self {
            room: 10,
            answer: Some(answer),
            saved: Mutex::default(),
        })
    }

    fn saved(&self) -> Vec<(String, MemoryType)> {
        self.saved
            .lock()
            .unwrap()
            .iter()
            .map(|m| (m.name.clone(), m.memory_type))
            .collect()
    }
}

impl MemoryStorage for Kept {
    fn load_all(&self) -> Vec<DurableMemory> {
        self.saved.lock().unwrap().clone()
    }
    fn search(&self, _query: &str) -> Vec<DurableMemory> {
        Vec::new()
    }
    fn persist_batch(&self, _memories: Vec<DurableMemory>) -> Result<usize, MemoryError> {
        unreachable!("extraction saves through save_extracted")
    }
    fn remove(&self, _name: &str) -> Result<bool, MemoryError> {
        Ok(false)
    }
}

impl DurableStore for Kept {
    fn record_recalled(&self, _names: &[String]) -> Result<(), MemoryError> {
        Ok(())
    }
    fn room(&self) -> usize {
        self.room
    }
    fn save_extracted(&self, found: Vec<DurableMemory>) -> Result<u32, MemoryError> {
        if let Some(answer) = self.answer {
            return answer();
        }
        let n = found.len() as u32;
        self.saved.lock().unwrap().extend(found);
        Ok(n)
    }
    fn system_prompt(&self) -> Option<String> {
        None
    }
    fn index_for_prompt(&self) -> Option<String> {
        None
    }
}

fn store() -> Arc<dyn DurableStore> {
    Kept::with_room(10)
}

#[tokio::test]
async fn model_name_flows_into_stream_params() {
    let messages = vec![user_msg("hello"), user_msg("world")];
    let model = CapturingModel::new();

    extract_memories_after_turn(
        store(),
        &messages,
        (&model, "custom-vendor-model", None, "test-session"),
        &base::interface::environment::SystemEnvironment,
        &mut quiet(),
    )
    .await;

    let (params, _) = model
        .captured
        .lock()
        .unwrap()
        .take()
        .expect("stream() was called");
    assert_eq!(params.model, "custom-vendor-model");
}

#[tokio::test]
async fn no_prompt_override_uses_default_codebase_intro() {
    let messages = vec![user_msg("hello"), user_msg("world")];
    let model = CapturingModel::new();

    extract_memories_after_turn(
        store(),
        &messages,
        (&model, "m", None, "test-session"),
        &base::interface::environment::SystemEnvironment,
        &mut quiet(),
    )
    .await;

    let (_, prompt_text) = model
        .captured
        .lock()
        .unwrap()
        .take()
        .expect("stream() was called");
    assert!(prompt_text.contains("codebase or git history"));
}

#[tokio::test]
async fn scene_prompt_override_replaces_default_intro() {
    let messages = vec![user_msg("hello"), user_msg("world")];
    let model = CapturingModel::new();

    extract_memories_after_turn(
        store(),
        &messages,
        (
            &model,
            "m",
            Some("Extract facts about the user's chat preferences."),
            "test-session",
        ),
        &base::interface::environment::SystemEnvironment,
        &mut quiet(),
    )
    .await;

    let (_, prompt_text) = model
        .captured
        .lock()
        .unwrap()
        .take()
        .expect("stream() was called");
    assert!(prompt_text.contains("chat preferences"));
    assert!(!prompt_text.contains("codebase or git history"));
    // Fixed JSON-schema instructions must survive regardless of override.
    assert!(prompt_text.contains("kebab-case slug"));
}

/// Returns a canned memory extraction: one `project` memory and one `user`
/// memory, so the routing of each type can be observed on disk.
struct ExtractingModel;

#[async_trait::async_trait]
impl base::interface::model::Model for ExtractingModel {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        _prompt_blocks: Vec<base::prompt::PromptBlock>,
        _tools: Vec<base::interface::model::ToolDef>,
        _messages: Vec<ModelMessage>,
        _params: base::interface::model::StreamParams,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        let json = r#"[
              {"name":"release-freeze","description":"merge freeze","content":"Freeze after 2026-03-05.","type":"project","confidence":0.9},
              {"name":"user-is-a-go-dev","description":"user background","content":"Ten years of Go.","type":"user","confidence":0.9}
            ]"#;
        let events = vec![Ok(base::interface::model::ModelEvent::TextDelta {
            text: json.to_string(),
        })];
        Ok(Box::new(futures::stream::iter(events)))
    }
}

/// What the model classified each memory as reaches the store with it: the
/// store files `project` with the project.
#[tokio::test]
async fn what_the_model_found_is_handed_to_the_store_with_its_type() {
    let kept = Kept::with_room(10);
    extract_memories_after_turn(
        kept.clone(),
        &[user_msg("hello"), user_msg("world")],
        (&ExtractingModel, "m", None, "test-session"),
        &base::interface::environment::SystemEnvironment,
        &mut quiet(),
    )
    .await;
    assert_eq!(
        kept.saved(),
        [
            ("release-freeze".to_string(), MemoryType::Project),
            ("user-is-a-go-dev".to_string(), MemoryType::User),
        ]
    );
}

/// Hands back `self.0` as the extraction call's answer.
struct Answering(&'static str);

#[async_trait::async_trait]
impl base::interface::model::Model for Answering {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        _prompt_blocks: Vec<base::prompt::PromptBlock>,
        _tools: Vec<base::interface::model::ToolDef>,
        _messages: Vec<ModelMessage>,
        _params: base::interface::model::StreamParams,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        let events = vec![Ok(base::interface::model::ModelEvent::TextDelta {
            text: self.0.to_string(),
        })];
        Ok(Box::new(futures::stream::iter(events)))
    }
}

/// What a store with no room, or none at all, sees of an extraction: no
/// model call and no event.
async fn asked_with(store: Arc<dyn DurableStore>) -> (bool, Vec<AgentEvent>) {
    let model = CapturingModel::new();
    let (mut report, slot) = heard();
    extract_memories_after_turn(
        store,
        &[user_msg("hello"), user_msg("world")],
        (&model, "m", None, "test-session"),
        &base::interface::environment::SystemEnvironment,
        &mut report,
    )
    .await;
    drop(report);
    let asked = model.captured.lock().unwrap().is_some();
    let events = slot.lock().unwrap().clone();
    (asked, events)
}

#[tokio::test]
async fn a_store_without_room_is_not_extracted_for() {
    let (asked, events) = asked_with(Kept::with_room(0)).await;
    assert!(!asked && events.is_empty(), "{events:?}");
}

#[tokio::test]
async fn without_memory_nothing_happens_at_all() {
    let (asked, events) = asked_with(Arc::new(NoMemory)).await;
    assert!(!asked && events.is_empty(), "{events:?}");
}

/// Sets its flag when dropped: the task holding it was either finished or
/// aborted, and is not running any more.
struct Gone(Arc<std::sync::atomic::AtomicBool>);

impl Drop for Gone {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

fn never_finishing(tasks: &mut tokio::task::JoinSet<()>) -> Arc<std::sync::atomic::AtomicBool> {
    let gone = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let guard = Gone(gone.clone());
    tasks.spawn(async move {
        let _guard = guard;
        std::future::pending::<()>().await;
    });
    gone
}

#[tokio::test]
async fn an_extraction_that_finishes_in_time_is_waited_for() {
    let mut tasks = tokio::task::JoinSet::new();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let marks = done.clone();
    tasks.spawn(async move {
        let _ = rx.await;
        marks.store(true, std::sync::atomic::Ordering::SeqCst);
    });
    tx.send(()).unwrap();
    assert!(
        crate::turn::memory_extraction::finish_within(
            &mut tasks,
            crate::turn::MEMORY_EXTRACTION_GRACE
        )
        .await
    );
    assert!(done.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn an_extraction_still_running_past_the_grace_is_aborted() {
    let mut tasks = tokio::task::JoinSet::new();
    let gone = never_finishing(&mut tasks);
    assert!(
        !crate::turn::memory_extraction::finish_within(&mut tasks, std::time::Duration::ZERO).await
    );
    assert!(gone.load(std::sync::atomic::Ordering::SeqCst));
    assert!(tasks.is_empty());
}

/// A stopping engine does not leave an extraction it started running behind
/// it.
#[tokio::test]
async fn a_stopped_engine_leaves_no_extraction_running() {
    let tmp = tempfile::tempdir().unwrap();
    let (mut agent, _rx, _tx) = crate::agent::Builder::new()
        .scene(Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(Arc::new(super::support::FixedUsageModel {
            usage: Default::default(),
        }))
        .settings(Arc::new(super::support::recall_test_settings(tmp.path())))
        .skip_warmup(true)
        .build()
        .expect("build should succeed");
    let gone = never_finishing(agent.memory.extractions_mut());
    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    agent.run(cancel).await;
    assert!(gone.load(std::sync::atomic::Ordering::SeqCst));
}

async fn outcome_of(answer: &'static str) -> (ExtractionOutcome, u32) {
    outcome_with(store(), answer).await
}

async fn outcome_with(
    store: Arc<dyn DurableStore>,
    answer: &'static str,
) -> (ExtractionOutcome, u32) {
    let (mut report, slot) = heard();
    extract_memories_after_turn(
        store,
        &[user_msg("hello"), user_msg("world")],
        (&Answering(answer), "m", None, "test-session"),
        &base::interface::environment::SystemEnvironment,
        &mut report,
    )
    .await;
    drop(report);
    let (outcome, saved, _) = the_outcome(&slot);
    (outcome, saved)
}

#[tokio::test]
async fn an_extraction_reports_how_it_ended() {
    assert_eq!(outcome_of("[]").await, (ExtractionOutcome::Empty, 0));
    assert_eq!(outcome_of("not json").await, (ExtractionOutcome::Empty, 0));
    assert_eq!(
        outcome_of(r#"[{"name":"likes-tea","description":"d","content":"tea","type":"user"}]"#)
            .await,
        (ExtractionOutcome::Saved, 1)
    );
    let one = r#"[{"name":"a-key","description":"d","content":"c","type":"user"}]"#;
    assert_eq!(
        outcome_with(Kept::answering(|| Ok(0)), one).await,
        (ExtractionOutcome::Empty, 0),
        "a store that kept none of it, as it refuses secrets"
    );
    assert_eq!(
        outcome_with(Kept::answering(|| Err(MemoryError::Io("disk".into()))), one).await,
        (ExtractionOutcome::Failed, 0)
    );
}

#[tokio::test]
async fn an_extraction_that_asks_no_model_reports_nothing() {
    let (mut report, slot) = heard();
    extract_memories_after_turn(
        store(),
        &[user_msg("only one")],
        (&Answering("[]"), "m", None, "test-session"),
        &base::interface::environment::SystemEnvironment,
        &mut report,
    )
    .await;
    drop(report);
    assert!(slot.lock().unwrap().is_empty());
}

/// A call that reported what it had used so far and then never ended.
struct Stalling;

#[async_trait::async_trait]
impl base::interface::model::Model for Stalling {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        _prompt_blocks: Vec<base::prompt::PromptBlock>,
        _tools: Vec<base::interface::model::ToolDef>,
        _messages: Vec<ModelMessage>,
        params: base::interface::model::StreamParams,
        _cancel: tokio_util::sync::CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        let tap = params.usage_tap.for_attempt();
        tap.report(base::interface::model::Usage {
            input_tokens: 7,
            ..Default::default()
        });
        Ok(tap.metered(Box::new(futures::stream::pending()), None))
    }
}

#[tokio::test]
async fn an_abandoned_extraction_says_so_with_what_it_spent() {
    let (report, slot) = heard();
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(async move {
        let mut report = report;
        extract_memories_after_turn(
            store(),
            &[user_msg("hello"), user_msg("world")],
            (&Stalling, "m", None, "test-session"),
            &base::interface::environment::SystemEnvironment,
            &mut report,
        )
        .await;
    });
    let finished = crate::turn::memory_extraction::finish_within(
        &mut tasks,
        std::time::Duration::from_millis(100),
    )
    .await;
    assert!(!finished);
    assert_eq!(the_outcome(&slot), (ExtractionOutcome::Abandoned, 0, 7));
}
