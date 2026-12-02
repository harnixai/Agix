//! What a `runtime::agent::Builder` given no `.permission()` judges calls by:
//! a session with tools that reach the machine's files and processes is not
//! built at all, and `PermitAll`, what the others run on, still refuses a
//! credential path.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

struct DummyModel;

#[async_trait::async_trait]
impl base::interface::model::Model for DummyModel {
    fn api_type(&self) -> base::provider::ApiType {
        base::provider::ApiType::Anthropic
    }
    async fn stream(
        &self,
        _: Vec<base::prompt::PromptBlock>,
        _: Vec<base::interface::model::ToolDef>,
        _: Vec<base::interface::model::ModelMessage>,
        _: base::interface::model::StreamParams,
        _: tokio_util::sync::CancellationToken,
    ) -> Result<base::interface::model::ModelStream, base::interface::model::ModelError> {
        unimplemented!()
    }
}

fn settings_for(project: &std::path::Path) -> settings::LoadedSettings {
    let mut values = settings::Settings::defaults_for("test");
    values.telemetry.enabled = false;
    let mut paths = base::paths::PathSettings::default();
    paths.user_data_dir = project.join("user");
    paths.global_data_dir = project.join("global");
    paths.workspace = base::paths::Workspace::project_of(project);
    paths.local_data_dir = project.join("local");
    settings::LoadedSettings::new(values, paths)
}

fn build(
    project: &std::path::Path,
    tools: Vec<Arc<dyn base::tool::Tool>>,
) -> Result<runtime::agent::Agent, runtime::agent::EngineError> {
    let registry = Arc::new(base::tool::InMemoryToolRegistry::new());
    for tool in tools {
        registry.register(tool);
    }
    runtime::agent::Builder::new()
        .scene(Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(Arc::new(DummyModel) as Arc<dyn base::interface::model::Model>)
        .settings(Arc::new(settings_for(project)))
        .tools(registry)
        .skip_warmup(true)
        .build()
        .map(|(agent, _, _)| agent)
}

#[cfg(feature = "coding")]
#[tokio::test]
async fn a_builder_given_tools_that_reach_the_machine_and_no_permission_is_not_built() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&str, Arc<dyn base::tool::Tool>); 3] = [
        ("Read", Arc::new(tools::file_read::FileReadTool)),
        ("Write", Arc::new(tools::file_write::FileWriteTool)),
        ("Bash", Arc::new(tools::bash::BashTool)),
    ];
    for (name, tool) in cases {
        let refused = build(dir.path(), vec![tool])
            .err()
            .unwrap_or_else(|| panic!("{name} with no permission was built"));
        let message = refused.to_string();
        assert!(
            message.contains(name) && message.contains("`permissions`"),
            "{name}: {message}"
        );
    }
}

#[tokio::test]
async fn a_builder_whose_tools_reach_nothing_runs_on_permit_all() {
    let dir = tempfile::tempdir().unwrap();
    let agent = build(
        dir.path(),
        vec![
            Arc::new(tools::ask_user::AskUserQuestionTool),
            Arc::new(tools::todo_write::TodoWriteTool),
        ],
    )
    .expect("builds");
    assert!(agent.permission().grants.is_none());
    for guarded in tools::GUARDED_TOOLS {
        assert!(
            agent.tools().get(guarded).is_none(),
            "{guarded} is in a session that registered no coding tool"
        );
    }
}

#[cfg(feature = "coding")]
#[tokio::test]
async fn permit_all_refuses_a_call_that_names_a_credential_path() {
    use base::interface::permission::{
        PermissionOutcome, PermissionPolicy, PermissionRequest, PermitAll, Stage, ToolFacts,
    };

    let dir = tempfile::tempdir().unwrap();
    let project = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(project.join(".agix")).unwrap();
    std::fs::write(project.join(".agix/settings.local.json"), "{\"secret\":1}").unwrap();

    let ctx =
        session_state::testing::tool_context_for_test(platform::local_providers(), project.clone());
    let session = ctx.session.clone();
    let read: Arc<dyn base::tool::Tool> = Arc::new(tools::file_read::FileReadTool);
    let bash: Arc<dyn base::tool::Tool> = Arc::new(tools::bash::BashTool);
    let cases = [
        (
            "Read",
            &read,
            serde_json::json!({"file_path": project.join(".agix/settings.local.json")}),
        ),
        (
            "Read",
            &read,
            serde_json::json!({"file_path": ".agix/../.agix/settings.local.json"}),
        ),
        (
            "Bash",
            &bash,
            serde_json::json!({"command": "cat '.agix/settings.local.json' | head"}),
        ),
    ];
    let policy = PermitAll::new(None);
    for (name, tool, input) in cases {
        let facts = ToolFacts::gather(tool.as_ref(), &input, &ctx).await;
        let req = PermissionRequest::new(name, Some(tool), &input, &facts, &ctx, &session);
        let outcome = policy.decide(&req).await;
        assert!(
            matches!(&outcome, PermissionOutcome::Deny { reason } if reason.stage == Stage::Credentials),
            "{name} {input}: {outcome:?}"
        );
    }
}
