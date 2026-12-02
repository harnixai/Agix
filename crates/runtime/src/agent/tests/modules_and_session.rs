//! Builder validation, module ordering and scene narrowing, session end and failed-turn persistence.

use super::*;
use base::context::Session;

#[test]
fn builder_requires_scene() {
    assert!(Builder::new().build().is_err());
}

pub(super) struct Probe {
    pub(super) id: &'static str,
    pub(super) requires: &'static [&'static str],
    pub(super) saw: Arc<std::sync::Mutex<Vec<String>>>,
}

impl crate::module::Module for Probe {
    fn id(&self) -> &'static str {
        self.id
    }
    fn requires(&self) -> &'static [&'static str] {
        self.requires
    }
    fn on_session(
        &self,
        cx: &mut crate::module::SessionContext<'_>,
    ) -> Result<(), crate::module::ModuleError> {
        self.saw.lock().unwrap().push(format!(
            "{} depth={} delegator={}",
            self.id,
            cx.depth,
            cx.delegator().is_some()
        ));
        Ok(())
    }
}

pub(super) fn probe_builder(modules: Vec<Arc<dyn crate::module::Module>>) -> Builder {
    Builder::new()
        .scene(Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(Arc::new(DummyModel))
        .settings(Arc::new(test_settings()))
        .skip_warmup(true)
        .modules(modules)
}

#[test]
fn modules_run_in_order_once_the_session_exists() {
    let saw = Arc::new(std::sync::Mutex::new(Vec::new()));
    let probe = |id, requires| {
        Arc::new(Probe {
            id,
            requires,
            saw: saw.clone(),
        }) as Arc<dyn crate::module::Module>
    };
    probe_builder(vec![probe("a", &[]), probe("b", &["a"])])
        .build()
        .expect("build should succeed");
    assert_eq!(
        *saw.lock().unwrap(),
        ["a depth=0 delegator=false", "b depth=0 delegator=false"],
        "no module here provides a spawner, so neither sees one"
    );
}

#[test]
fn a_module_whose_requirement_comes_later_is_refused() {
    let saw = Arc::new(std::sync::Mutex::new(Vec::new()));
    let probe = |id, requires| {
        Arc::new(Probe {
            id,
            requires,
            saw: saw.clone(),
        }) as Arc<dyn crate::module::Module>
    };
    let err = match probe_builder(vec![probe("b", &["a"]), probe("a", &[])]).build() {
        Ok(_) => panic!("a module list out of order was accepted"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("requires `a`"), "{err}");
    assert!(
        saw.lock().unwrap().is_empty(),
        "a refused list still ran modules"
    );
    let err = match probe_builder(vec![probe("a", &[]), probe("a", &[])]).build() {
        Ok(_) => panic!("a module assembled twice was accepted"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("assembled twice"), "{err}");
}

struct SoftOrdered {
    id: &'static str,
    after: &'static [&'static str],
}

impl crate::module::Module for SoftOrdered {
    fn id(&self) -> &'static str {
        self.id
    }
    fn after(&self) -> &'static [&'static str] {
        self.after
    }
    fn on_session(
        &self,
        _: &mut crate::module::SessionContext<'_>,
    ) -> Result<(), crate::module::ModuleError> {
        Ok(())
    }
}

#[test]
fn a_module_declared_after_another_is_refused_ahead_of_it_and_free_without_it() {
    let agents = || {
        Arc::new(SoftOrdered {
            id: "agents",
            after: &["mcp"],
        }) as Arc<dyn crate::module::Module>
    };
    let mcp = || crate::module::fakes::mcp_module(Vec::new());
    let err = match probe_builder(vec![agents(), mcp()]).build() {
        Ok(_) => panic!("agents ahead of mcp was accepted"),
        Err(e) => e.to_string(),
    };
    assert!(
        err.contains("agents") && err.contains("must come after `mcp`"),
        "{err}"
    );
    probe_builder(vec![mcp(), agents()])
        .build()
        .expect("mcp first is the declared order");
    probe_builder(vec![agents()])
        .build()
        .expect("a soft order says nothing when the other module is not assembled");
}

/// A scene with an empty prompt and every tool, named `id`.
pub(super) fn bare_scene(id: &str) -> SceneSpec {
    SceneSpec::new(
        id,
        id,
        Arc::new(base::interface::scene::FixedPrompt(Vec::new())),
    )
}

pub(super) fn narrowing_scene(modules: Option<Vec<String>>, disabled: Vec<String>) -> SceneSpec {
    let mut s = bare_scene("narrowing");
    s.token_budget = base::interface::scene::TokenBudget::new(0, 10);
    s.modules = base::interface::scene::ModuleSurface::new(modules, disabled);
    s
}

pub(super) struct ListsModules {
    pub(super) saw: Arc<std::sync::Mutex<Vec<String>>>,
}

impl crate::module::Module for ListsModules {
    fn id(&self) -> &'static str {
        "lister"
    }
    fn on_session(
        &self,
        cx: &mut crate::module::SessionContext<'_>,
    ) -> Result<(), crate::module::ModuleError> {
        let mut saw = self.saw.lock().unwrap();
        saw.extend(cx.host.modules.iter().map(|m| format!("handed {}", m.id())));
        Ok(())
    }
}

pub(super) fn narrowed_build(
    modules: Option<&[&str]>,
    disabled: &[&str],
    assembled: Vec<(&'static str, &'static [&'static str])>,
) -> (Result<(), String>, Vec<String>) {
    let saw = Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut list: Vec<Arc<dyn crate::module::Module>> = assembled
        .into_iter()
        .map(|(id, requires)| {
            Arc::new(Probe {
                id,
                requires,
                saw: saw.clone(),
            }) as Arc<dyn crate::module::Module>
        })
        .collect();
    list.push(Arc::new(ListsModules { saw: saw.clone() }));
    let scene = narrowing_scene(
        modules.map(|m| m.iter().map(|s| s.to_string()).collect()),
        disabled.iter().map(|s| s.to_string()).collect(),
    );
    let result = Builder::new()
        .scene(Arc::new(scene))
        .model(Arc::new(DummyModel))
        .settings(Arc::new(test_settings()))
        .skip_warmup(true)
        .modules(list)
        .build()
        .map(|_| ())
        .map_err(|e| e.to_string());
    let saw = saw.lock().unwrap().clone();
    (result, saw)
}

#[test]
fn a_scene_that_names_no_modules_runs_every_assembled_one() {
    let (result, saw) = narrowed_build(None, &[], vec![("a", &[]), ("b", &[])]);
    result.unwrap();
    assert_eq!(
        saw,
        [
            "a depth=0 delegator=false",
            "b depth=0 delegator=false",
            "handed a",
            "handed b",
            "handed lister",
        ]
    );
}

#[test]
fn a_module_the_scene_does_not_permit_does_not_run_and_is_not_handed_on() {
    let (result, saw) = narrowed_build(
        Some(&["a", "c", "lister"]),
        &["c"],
        vec![("a", &[]), ("b", &[]), ("c", &[])],
    );
    result.unwrap();
    assert_eq!(
        saw,
        ["a depth=0 delegator=false", "handed a", "handed lister"],
        "`b` is outside the whitelist and `c` is disabled; delegates must not get them either"
    );
}

#[test]
fn disabling_a_module_leaves_the_rest_running() {
    let (result, saw) = narrowed_build(None, &["a"], vec![("a", &[]), ("b", &[])]);
    result.unwrap();
    assert_eq!(
        saw,
        ["b depth=0 delegator=false", "handed b", "handed lister"]
    );
}

#[test]
fn a_kept_module_whose_requirement_the_scene_excludes_is_refused() {
    let (result, saw) =
        narrowed_build(Some(&["b", "lister"]), &[], vec![("a", &[]), ("b", &["a"])]);
    let err = result.expect_err("`b` cannot run without `a`");
    assert!(
        err.contains("module `b`") && err.contains("requires `a`") && err.contains("narrowing"),
        "{err}"
    );
    assert!(saw.is_empty(), "a refused list still ran modules");

    let (result, _) = narrowed_build(None, &["a"], vec![("a", &[]), ("b", &["a"])]);
    assert!(result.unwrap_err().contains("requires `a`"));
}

#[test]
fn a_session_state_handed_in_is_attached_only_when_the_engine_takes_it_over() {
    let state = Arc::new(session_state::SessionState::new());
    let (agent, _rx, _tx) = probe_builder(vec![])
        .session_state(state.clone(), 1)
        .build()
        .expect("build should succeed");
    assert!(Arc::ptr_eq(&agent.session_state(), &state));
    assert!(state.exec().is_none(), "building leaves the state as it is");

    agent.attach_session();
    assert!(state.exec().is_some());
    assert_eq!(state.env().cwd, agent.session_config().working_dir());

    drop(agent);
    assert!(
        state.exec().is_none(),
        "an engine takes itself off as it ends"
    );
}

#[test]
fn what_a_session_spent_and_asked_for_outlives_its_engine() {
    let state = Arc::new(session_state::SessionState::new());
    let (first, _rx, _tx) = probe_builder(vec![])
        .session_state(state.clone(), 1)
        .build()
        .expect("build should succeed");
    first.attach_session();
    {
        let mut ledger = state.ledger();
        ledger.calls.api_calls = 3;
        ledger.token_target.target = Some(5_000);
        ledger.invoked_skills.push("review".into());
    }
    drop(first);

    let (second, _rx, _tx) = probe_builder(vec![])
        .session_state(state.clone(), 2)
        .build()
        .expect("build should succeed");
    second.attach_session();
    assert!(second.handle_cost_command().contains("3 model calls"));
    let ledger = state.ledger();
    assert_eq!(ledger.token_target.target, Some(5_000));
    assert_eq!(ledger.invoked_skills, ["review"]);
}

#[tokio::test]
async fn clear_forgets_the_whole_token_target() {
    let (mut agent, _rx, _tx) = probe_builder(vec![]).build().expect("build should succeed");
    {
        let mut ledger = agent.session_state.ledger();
        ledger.token_target.aim(5_000);
        ledger.token_target.continued(700);
    }
    agent.handle_clear_command().await;
    let target = agent.session_state.ledger().token_target;
    assert_eq!(
        (
            target.target,
            target.unannounced,
            target.accumulated,
            target.continuations,
            target.last_delta
        ),
        (None, false, 0, 0, 0)
    );
}

#[tokio::test]
async fn run_emits_session_end_on_exit() {
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let (mut agent, _event_rx, _input_tx) = Builder::new()
        .scene(Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(Arc::new(DummyModel))
        .settings(Arc::new(test_settings()))
        .tools(Arc::new(base::tool::InMemoryToolRegistry::new()))
        .permission(base::interface::permission::PermissionSet::without_grants(
            Arc::new(PromptingPermission),
        ))
        .telemetry(crate::agent::instruments::test_sink::channel(tx))
        .skip_warmup(true)
        .build()
        .expect("build should succeed");

    // Already-cancelled token: `run()` exits on the loop's first
    // iteration without ever needing the model or a real turn.
    let cancel = CancellationToken::new();
    cancel.cancel();
    agent.run(cancel).await;

    let mut kinds = Vec::new();
    while let Ok(event) = rx.try_recv() {
        kinds.push(event.kind().to_string());
    }
    assert!(kinds.contains(&"session_end".to_string()), "got: {kinds:?}");
}

pub(super) struct DummyModel;
#[async_trait::async_trait]
impl Model for DummyModel {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        _prompt_blocks: Vec<base::prompt::PromptBlock>,
        _tools: Vec<base::interface::model::ToolDef>,
        _messages: Vec<base::interface::model::ModelMessage>,
        _params: base::interface::model::StreamParams,
        _cancel: CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        unimplemented!("not exercised by these tests")
    }
}

/// Fails every call, the way an unreachable endpoint or a 5xx does.
/// `DummyModel` can't stand in here — it panics rather than returning
/// `Err`, so it never reaches the turn's model-error return path.
pub(super) struct FailingModel;
#[async_trait::async_trait]
impl Model for FailingModel {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        _prompt_blocks: Vec<base::prompt::PromptBlock>,
        _tools: Vec<base::interface::model::ToolDef>,
        _messages: Vec<base::interface::model::ModelMessage>,
        _params: base::interface::model::StreamParams,
        _cancel: CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        Err(base::interface::model::ModelError::new(
            base::interface::model::ModelErrorKind::Overloaded,
            "simulated endpoint failure",
        )
        .with_status(503))
    }
}

/// A turn that fails still has to leave the user's message on disk:
/// `HistoryStore::append` creates the file lazily, and the session whose
/// turns all failed is exactly the one a user wants `--continue` to find.
#[tokio::test]
async fn a_failed_turn_still_persists_the_users_message() {
    let cwd_tmp = tempfile::tempdir().unwrap();
    let projects_tmp = tempfile::tempdir().unwrap();
    let store = Arc::new(
        history::store::JsonlHistoryStore::with_roots(
            cwd_tmp.path(),
            history::path::HistoryRoots::under(projects_tmp.path()),
        )
        .await
        .expect("store should build"),
    );

    let settings = Arc::new(test_settings());
    let model: Arc<dyn Model> = Arc::new(FailingModel);
    let scene: Arc<SceneSpec> = Arc::new(scene::code::spec(scene::code::Interaction::Interactive));
    let sid = base::session::SessionId::new().to_string();

    let (mut agent, _event_rx, _input_tx) = Builder::new()
        .scene(scene)
        .model(model)
        .settings(settings)
        .history_store(store.clone())
        .session_id(sid.clone())
        .skip_warmup(true)
        .build()
        .expect("build should succeed");

    let outcome = agent
        .run_turn(
            "remember this".into(),
            "turn-1".into(),
            CancellationToken::new(),
        )
        .await;
    assert!(outcome.is_err(), "FailingModel should fail the turn");

    let parsed = base::session::SessionId::parse(&sid).unwrap();
    let entries = history::store::HistoryStore::load(&*store, parsed)
        .await
        .expect("the failed turn must have created a transcript on disk");
    assert!(
        entries
            .iter()
            .any(|e| format!("{:?}", e.entry).contains("remember this")),
        "the user's message must survive a failed turn, got: {entries:?}"
    );
}

/// A model chosen on the session's state is what the next turn asks for,
/// whichever engine runs it.
#[tokio::test]
async fn the_model_chosen_on_the_sessions_state_is_the_one_the_next_turn_uses() {
    let (mut agent, _event_rx, _input_tx) = Builder::new()
        .scene(Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(Arc::new(FailingModel) as Arc<dyn Model>)
        .settings(Arc::new(test_settings()))
        .skip_warmup(true)
        .build()
        .expect("build should succeed");

    assert_eq!(agent.session_config.model_name(), "test");
    agent
        .session_state()
        .set_model_choice(Some("claude-opus-5".into()));
    assert_eq!(
        agent.session_config.model_name(),
        "test",
        "a turn already running keeps its model"
    );

    let _ = agent
        .process_turn(
            InputMessage::User {
                content: "hello".into(),
                attachments: vec![],
                turn_id: "t1".into(),
            },
            CancellationToken::new(),
        )
        .await;

    assert_eq!(agent.session_config.model_name(), "claude-opus-5");
}

/// The counter a host builds the session with is what its size — the number
/// compaction triggers on — is judged by, request overhead included.
#[tokio::test]
async fn a_session_is_judged_by_the_counter_it_was_built_with() {
    let counter: Arc<dyn base::interface::token_counter::TokenCounter> = Arc::new(
        base::interface::token_counter::FixedTokenCounter::new(0, 1_000),
    );
    let (mut agent, _event_rx, _input_tx) = Builder::new()
        .scene(Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(Arc::new(super::events_and_steering::PlainReplyModel))
        .settings(Arc::new(test_settings()))
        .token_counter(counter.clone())
        .skip_warmup(true)
        .build()
        .expect("build should succeed");
    assert!(Arc::ptr_eq(agent.session.token_counter(), &counter));

    agent
        .run_turn("go".into(), "t1".into(), CancellationToken::new())
        .await
        .expect("the turn runs");
    let size = agent.session.token_count();
    assert!(size > 0 && size % 1_000 == 0, "{size}");
    let overhead = agent.compaction.overhead();
    assert!(overhead > 0 && overhead % 1_000 == 0, "{overhead}");
}

/// Answers at once, keeping the system prompt each call carried.
struct KeepsPrompt(Arc<std::sync::Mutex<Vec<String>>>);

#[async_trait::async_trait]
impl Model for KeepsPrompt {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        prompt_blocks: Vec<base::prompt::PromptBlock>,
        tools: Vec<base::interface::model::ToolDef>,
        messages: Vec<base::interface::model::ModelMessage>,
        params: base::interface::model::StreamParams,
        cancel: CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        self.0.lock().unwrap().extend(
            prompt_blocks
                .iter()
                .filter(|b| b.name.as_deref() == Some(base::prompt::names::RULES))
                .map(|b| b.content.clone()),
        );
        super::events_and_steering::PlainReplyModel
            .stream(prompt_blocks, tools, messages, params, cancel)
            .await
    }
}

/// The rule index the model is shown is the one the host's provider gives,
/// not the three tiers on disk.
#[tokio::test]
async fn the_rule_index_comes_from_the_provider_the_session_was_built_with() {
    let rules = Arc::new(base::interface::instruction_provider::StaticRules::new(
        "service",
        vec![base::rules::RuleEntry {
            name: "deploys".into(),
            description: "how a deploy goes out".into(),
            path: "/srv/rules/deploys.md".into(),
        }],
    ));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let (mut agent, _event_rx, _input_tx) = Builder::new()
        .scene(Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(Arc::new(KeepsPrompt(seen.clone())))
        .settings(Arc::new(test_settings()))
        .rule_provider(rules)
        .skip_warmup(true)
        .build()
        .expect("build should succeed");
    agent
        .run_turn("go".into(), "t1".into(), CancellationToken::new())
        .await
        .expect("the turn runs");
    let seen = seen.lock().unwrap();
    assert!(
        seen.iter()
            .any(|block| block.contains("`/srv/rules/deploys.md`: how a deploy goes out")),
        "{seen:?}"
    );
}

struct KeepsHostTools(Arc<std::sync::Mutex<Option<crate::module::AdmittedHostTools>>>);

impl crate::module::Module for KeepsHostTools {
    fn id(&self) -> &'static str {
        "keeps"
    }
    fn on_session(
        &self,
        cx: &mut crate::module::SessionContext<'_>,
    ) -> Result<(), crate::module::ModuleError> {
        *self.0.lock().unwrap() = Some(cx.host_tools.clone());
        Ok(())
    }
}

struct SceneTool;

#[async_trait::async_trait]
impl base::tool::Tool for SceneTool {
    fn name(&self) -> &str {
        "Clash"
    }
    fn spec(&self) -> base::tool::ToolSpec {
        base::tool::ToolSpec::new()
    }
    fn description(&self) -> &str {
        "the scene's"
    }
    fn input_schema(&self, _: base::tool::PathStyle) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }
    async fn call(
        &self,
        _: serde_json::Value,
        _: base::tool::ToolContext,
        _: base::tool::ProgressSender,
    ) -> Result<base::tool::ToolResult, base::error::ToolError> {
        Ok(base::tool::ToolResult::text("scene"))
    }
}

/// What a delegate is handed is what the session admitted: a connection's
/// tool left out for a name the session's own tools hold stays out of it.
#[test]
fn modules_see_the_host_tools_the_session_admitted() {
    use base::interface::host_call::{HostId, HostToolDecl};
    let kept = Arc::new(std::sync::Mutex::new(None));
    let decl = |name: &str| HostToolDecl::new(name, "d", serde_json::json!({"type": "object"}));
    let mut scene = scene::code::spec(scene::code::Interaction::Interactive);
    scene.extra_tools = vec![Arc::new(SceneTool)];
    probe_builder(vec![Arc::new(KeepsHostTools(kept.clone()))])
        .scene(Arc::new(scene))
        .host_tools(vec![
            decl("Own"),
            decl("Clash").host(HostId(1)).permitted(true),
            decl("Given").host(HostId(1)),
        ])
        .build()
        .expect("build should succeed");
    let admitted = kept.lock().unwrap().clone().expect("the module ran");
    let names: Vec<&str> = admitted.get().iter().map(|d| d.name.as_str()).collect();
    assert_eq!(names, ["Own", "Given"]);
}
