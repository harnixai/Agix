//! 一批并发工具调用里，引擎没让跑的调用与跑过的调用各自怎么收场。

use super::tool_exec::{
    local_hook_runner, test_exec_ctx_on, test_exec_ctx_with_permission, AllowAllTestPermission,
};
use crate::turn::tool_exec::{execute_tool_with_telemetry, ToolExecCtx};
use base::event::AgentEvent;
use base::interface::model::{ModelError, ModelEvent};
use base::interface::permission::{PermissionOutcome, PermissionPolicy, PermissionRequest};
use std::sync::Arc;

/// Runs until `release` is notified, then answers.
struct RunsUntilReleased {
    name: &'static str,
    release: Arc<tokio::sync::Notify>,
}
#[async_trait::async_trait]
impl base::tool::Tool for RunsUntilReleased {
    fn name(&self) -> &str {
        self.name
    }
    fn spec(&self) -> base::tool::ToolSpec {
        base::tool::ToolSpec::new()
    }
    fn description(&self) -> &str {
        "runs until released (test tool)"
    }
    fn input_schema(&self, _: base::tool::PathStyle) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }
    async fn call(
        &self,
        _input: serde_json::Value,
        _ctx: base::tool::ToolContext,
        _progress: base::tool::ProgressSender,
    ) -> Result<base::tool::ToolResult, base::error::ToolError> {
        self.release.notified().await;
        Ok(base::tool::ToolResult::text("sibling finished"))
    }
}

/// Refuses whatever input it is given.
struct RejectsInput;
#[async_trait::async_trait]
impl base::tool::Tool for RejectsInput {
    fn name(&self) -> &str {
        "RejectsInput"
    }
    fn spec(&self) -> base::tool::ToolSpec {
        base::tool::ToolSpec::new()
    }
    fn description(&self) -> &str {
        "rejects every input (test tool)"
    }
    fn input_schema(&self, _: base::tool::PathStyle) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }
    async fn validate_input(
        &self,
        _input: &serde_json::Value,
        _ctx: &base::tool::ToolContext,
    ) -> base::tool::ValidationResult {
        base::tool::ValidationResult::err("this input is refused", 1)
    }
    async fn call(
        &self,
        _input: serde_json::Value,
        _ctx: base::tool::ToolContext,
        _progress: base::tool::ProgressSender,
    ) -> Result<base::tool::ToolResult, base::error::ToolError> {
        Ok(base::tool::ToolResult::text("ran anyway"))
    }
}

/// Denies the tool named `0` and permits every other.
struct DeniesOne(&'static str);
#[async_trait::async_trait]
impl PermissionPolicy for DeniesOne {
    async fn decide(&self, req: &PermissionRequest<'_>) -> PermissionOutcome {
        if req.tool_name == self.0 {
            return PermissionOutcome::deny(
                base::interface::permission::Stage::Rule,
                "denied by the test's rule",
            );
        }
        AllowAllTestPermission.decide(req).await
    }
}

/// Cancels the turn it runs in, then reports that it finished.
struct CancelsItsTurn(tokio_util::sync::CancellationToken);
#[async_trait::async_trait]
impl base::tool::Tool for CancelsItsTurn {
    fn name(&self) -> &str {
        "CancelsItsTurn"
    }
    fn spec(&self) -> base::tool::ToolSpec {
        base::tool::ToolSpec::new()
    }
    fn description(&self) -> &str {
        "cancels its turn and finishes (test tool)"
    }
    fn input_schema(&self, _: base::tool::PathStyle) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }
    async fn call(
        &self,
        _input: serde_json::Value,
        _ctx: base::tool::ToolContext,
        _progress: base::tool::ProgressSender,
    ) -> Result<base::tool::ToolResult, base::error::ToolError> {
        self.0.cancel();
        Ok(base::tool::ToolResult::text("the file was written"))
    }
}

fn command_hook(command: String) -> Vec<hooks::config::HookConfig> {
    vec![hooks::config::HookConfig::Command {
        command,
        shell: None,
        timeout: None,
        if_pattern: None,
        only_on_error: None,
        once: None,
        async_rewake: None,
        on_error: hooks::OnError::Allow,
    }]
}

/// Runs `calls` as one reply of concurrency-safe calls and returns each
/// call's tool_result text by id. `on_result` sees every result as it is
/// reported, before the batch is done.
async fn run_batch(
    template: ToolExecCtx,
    calls: &[(&str, &str)],
    grace: std::time::Duration,
    on_result: impl Fn(&str) + Send + 'static,
) -> std::collections::HashMap<String, String> {
    let mut events: Vec<Result<ModelEvent, ModelError>> = calls
        .iter()
        .map(|(id, name)| {
            Ok(ModelEvent::ToolUse {
                id: (*id).into(),
                name: (*name).into(),
                input: serde_json::json!({}),
            })
        })
        .collect();
    events.push(Ok(ModelEvent::EndTurn {
        stop_reason: "tool_use".into(),
        usage: Default::default(),
    }));
    let mut session = session::transcript::Transcript::in_memory(None);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let tx = crate::event_bus::EventBus::new(tx);
    let results = Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let collected = Arc::clone(&results);
    let listener = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if let AgentEvent::ToolResult { id, content, .. } = event {
                on_result(&id);
                collected.lock().unwrap().insert(id, content);
            }
        }
    });
    let cancel = template.cancel.clone();
    crate::streaming::execute_stream(
        Box::new(futures::stream::iter(events)),
        &mut session,
        &tx,
        "turn".into(),
        move |tool_use_id, name, input, reach| {
            let ctx = ToolExecCtx {
                tool_use_id,
                reach,
                ..template.clone()
            };
            async move { execute_tool_with_telemetry(&ctx, &name, input).await }
        },
        |_, _| true,
        cancel,
        grace,
        &[],
        None,
    )
    .await
    .unwrap();
    drop(tx);
    listener.await.unwrap();
    let results = results.lock().unwrap().clone();
    results
}

/// A call the engine refused to run — no such tool, input the tool turns
/// away, a permission denial — is not a tool failing, and leaves the calls
/// beside it running to their own end.
#[tokio::test]
async fn a_refused_call_leaves_its_siblings_running() {
    for refused in ["NoSuchTool", "RejectsInput", "Denied"] {
        let release = Arc::new(tokio::sync::Notify::new());
        let tools = Arc::new(base::tool::InMemoryToolRegistry::new());
        for name in ["RunsUntilReleased", "Denied"] {
            tools.register(Arc::new(RunsUntilReleased {
                name,
                release: release.clone(),
            }));
        }
        tools.register(Arc::new(RejectsInput));
        let template = test_exec_ctx_with_permission(
            tools,
            Arc::new(local_hook_runner(Default::default())),
            Arc::new(DeniesOne("Denied")),
        );
        let results = run_batch(
            template,
            &[("sibling", "RunsUntilReleased"), ("refused", refused)],
            std::time::Duration::from_secs(5),
            move |id| {
                if id == "refused" {
                    release.notify_one();
                }
            },
        )
        .await;
        assert_eq!(
            results["sibling"], "sibling finished",
            "refusing {refused} abandoned its sibling"
        );
        assert_ne!(results["refused"], "sibling finished");
    }
}

/// A call whose tool finished is answered with what the tool did, even when
/// its turn was cancelled and the grace ran out while `PostToolUse` was still
/// running: the work happened, and the model must not be told it did not.
#[tokio::test]
async fn a_finished_call_is_not_answered_as_cancelled_while_its_post_hooks_run() {
    let mut settings: hooks::config::HooksSettings = Default::default();
    settings.insert(
        hooks::HookEvent::PostToolUse,
        command_hook("sleep 1".into()),
    );
    let tools = Arc::new(base::tool::InMemoryToolRegistry::new());
    let template = test_exec_ctx_with_permission(
        tools.clone(),
        Arc::new(local_hook_runner(settings)),
        Arc::new(AllowAllTestPermission),
    );
    tools.register(Arc::new(CancelsItsTurn(template.cancel.clone())));
    let results = run_batch(
        template,
        &[("writes", "CancelsItsTurn")],
        std::time::Duration::from_millis(50),
        |_| {},
    )
    .await;
    assert_eq!(results["writes"], "the file was written");
}

/// What the engine refused to run still ends as a call: `tool_execution` is
/// recorded for it and `PostToolUseFailure` fires with the reason it was
/// answered with.
#[tokio::test]
async fn a_refused_call_is_recorded_and_reported_to_the_failure_hook() {
    for refused in ["NoSuchTool", "RejectsInput", "Denied"] {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("failures.jsonl");
        let mut settings: hooks::config::HooksSettings = Default::default();
        settings.insert(
            hooks::HookEvent::PostToolUseFailure,
            command_hook(format!("cat >> {0}; echo >> {0}", log.display())),
        );
        let tools = Arc::new(base::tool::InMemoryToolRegistry::new());
        tools.register(Arc::new(RejectsInput));
        tools.register(Arc::new(RunsUntilReleased {
            name: "Denied",
            release: Default::default(),
        }));
        let mut ctx = test_exec_ctx_with_permission(
            tools,
            Arc::new(local_hook_runner(settings)),
            Arc::new(DeniesOne("Denied")),
        );
        let (tx, mut rx) = tokio::sync::mpsc::channel(16);
        ctx.telemetry = crate::agent::instruments::test_sink::channel(tx);

        let outcome = execute_tool_with_telemetry(&ctx, refused, serde_json::json!({})).await;
        drop(ctx);

        let reason = outcome.expect_err("a refused call is an error");
        let mut execution = None;
        while let Some(event) = rx.recv().await {
            if event.kind() == "tool_execution" {
                execution = Some(serde_json::to_value(event).unwrap());
            }
        }
        let execution =
            execution.unwrap_or_else(|| panic!("no tool_execution recorded for {refused}"));
        assert_eq!(execution["tool_name"], refused);
        assert_eq!(execution["is_error"], true);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let reported = loop {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let found = text
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .find(|v| v["tool_name"] == refused);
            if found.is_some() || std::time::Instant::now() > deadline {
                break found;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        let reported =
            reported.unwrap_or_else(|| panic!("PostToolUseFailure did not fire for {refused}"));
        assert_eq!(reported["reason"], reason.as_str());
    }
}

/// Fails once it has run.
struct FailsWhenRun;
#[async_trait::async_trait]
impl base::tool::Tool for FailsWhenRun {
    fn name(&self) -> &str {
        "FailsWhenRun"
    }
    fn spec(&self) -> base::tool::ToolSpec {
        base::tool::ToolSpec::new()
    }
    fn description(&self) -> &str {
        "fails (test tool)"
    }
    fn input_schema(&self, _: base::tool::PathStyle) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }
    async fn call(
        &self,
        _input: serde_json::Value,
        _ctx: base::tool::ToolContext,
        _progress: base::tool::ProgressSender,
    ) -> Result<base::tool::ToolResult, base::error::ToolError> {
        Err(base::error::ToolError::exec("failed on purpose"))
    }
}

/// Hooks for `PostToolUseFailure` that keep the stop signal each run got,
/// by the tool the run was about.
#[derive(Default)]
struct KeepsStops {
    stops: std::sync::Mutex<Vec<(String, tokio_util::sync::CancellationToken)>>,
    ran: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl base::interface::hooks::Hooks for KeepsStops {
    fn has_hooks_for(&self, event: base::interface::hooks::HookEvent) -> bool {
        event == base::interface::hooks::HookEvent::PostToolUseFailure
    }
    async fn run(
        &self,
        _event: base::interface::hooks::HookEvent,
        input: &base::interface::hooks::HookInput,
        stop: &tokio_util::sync::CancellationToken,
    ) -> base::interface::hooks::HookVerdict {
        let tool = input.tool_name.clone().unwrap_or_default();
        self.stops.lock().unwrap().push((tool, stop.clone()));
        self.ran.notify_one();
        Default::default()
    }
}

/// The `PostToolUseFailure` an abandoned call still owes its hooks runs
/// after the turn is done with it, so it stops when the session ends rather
/// than outliving it.
#[tokio::test]
async fn the_failure_hook_of_an_abandoned_call_stops_with_its_session() {
    let hooks = Arc::new(KeepsStops::default());
    let tools = Arc::new(base::tool::InMemoryToolRegistry::new());
    tools.register(Arc::new(RunsUntilReleased {
        name: "RunsUntilReleased",
        release: Default::default(),
    }));
    tools.register(Arc::new(FailsWhenRun));
    let template = test_exec_ctx_on(tools, hooks.clone(), Arc::new(AllowAllTestPermission));
    let session_ended = template.session_ended.clone();
    let results = run_batch(
        template,
        &[
            ("abandoned", "RunsUntilReleased"),
            ("fails", "FailsWhenRun"),
        ],
        std::time::Duration::from_secs(5),
        |_| {},
    )
    .await;
    assert_eq!(results["abandoned"], crate::streaming::ABANDONED_BY_SIBLING);

    let abandoned = loop {
        let found = hooks
            .stops
            .lock()
            .unwrap()
            .iter()
            .find(|(tool, _)| tool == "RunsUntilReleased")
            .map(|(_, stop)| stop.clone());
        match found {
            Some(stop) => break stop,
            None => hooks.ran.notified().await,
        }
    };
    session_ended.cancel();
    assert!(
        abandoned.is_cancelled(),
        "the abandoned call's failure hook runs on past its session"
    );
}
