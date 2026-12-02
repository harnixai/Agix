//! 每个会话起步时的工具：碰本机文件与进程的工具只随 `coding-tools`（它带上权限单元）进来，
//! 不随 `agix-tools/coding`；网页工具、`StructuredOutput`、cron 工具、`RunCode` 只随 assembly 的
//! `web`、`structured-output`、`schedule`、`ptc` 进来，不随 `tools` 与 `runtime` 的同名开关——
//! 那些开关构建图里任何一个 crate 都能打开。合并开关的场景用
//! `cargo test -p agix-assembly --no-default-features --features tools/coding --test session_tools`
//! 与下面 UNIT-TOOLS 注释里的那条命令跑。

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[test]
fn the_guarded_tools_come_only_with_the_coding_tools_unit() {
    let modules = assembly::modules::compiled();
    let coding = modules.contains(&"coding-tools");
    assert!(!coding || modules.contains(&"permissions"), "{modules:?}");
    let tools = assembly::modules::session_tools();
    for name in tools::GUARDED_TOOLS {
        let expected = coding && !name.ends_with("Worktree");
        assert_eq!(
            tools.get(name).is_some(),
            expected,
            "{name}, with modules {modules:?}"
        );
    }
}

struct Silent;

#[async_trait::async_trait]
impl base::interface::model::Model for Silent {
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
        Ok(Box::new(futures::stream::empty()))
    }
}

/// UNIT-TOOLS: the engine's tool groups come with the assembly's features —
/// `web`, `structured-output`, `schedule`, `ptc` — not with `tools`' or
/// `runtime`'s, which any crate in the build graph can switch on. Run with
/// those switched on and the assembly's off:
/// `cargo test -p agix-assembly --no-default-features --features
/// tools/web,tools/cron,tools/structured-output,runtime/web,runtime/cron,runtime/ptc,runtime/structured-output
/// --test session_tools`.
fn session(
    home: &std::path::Path,
    schema: bool,
) -> Result<runtime::agent::Agent, runtime::agent::EngineError> {
    let mut paths = base::paths::PathSettings::default();
    paths.global_data_dir = home.join("global");
    paths.user_data_dir = home.join("scene");
    let settings = settings::LoadedSettings::new(settings::Settings::defaults_for("test"), paths);
    let tools = assembly::modules::session_tools();
    for name in tools::GUARDED_TOOLS {
        tools.remove(name);
    }
    let mut builder = runtime::agent::Builder::new()
        .scene(std::sync::Arc::new(scene::code::spec(
            scene::code::Interaction::Interactive,
        )))
        .model(std::sync::Arc::new(Silent))
        .tools(tools)
        .tool_groups(assembly::modules::tool_groups())
        .settings(std::sync::Arc::new(settings))
        .skip_warmup(true);
    if schema {
        builder = builder.output_schema(serde_json::json!({"type": "object"}));
    }
    builder.build().map(|(agent, _, _)| agent)
}

#[tokio::test]
async fn the_tool_groups_come_only_with_the_assemblys_features() {
    let home = tempfile::tempdir().unwrap();
    let agent = session(home.path(), false).expect("the session builds");
    let tools = agent.tools();
    for (names, feature, built) in [
        (&["WebSearch", "WebFetch"][..], "web", cfg!(feature = "web")),
        (
            &["CronCreate", "CronDelete", "CronList"][..],
            "schedule",
            cfg!(feature = "schedule"),
        ),
        (&["RunCode"][..], "ptc", cfg!(feature = "ptc")),
    ] {
        for name in names {
            assert_eq!(
                tools.get(name).is_some(),
                built,
                "{name}, with the assembly's `{feature}` {}",
                if built { "on" } else { "off" }
            );
        }
    }
    assert!(tools.get("StructuredOutput").is_none());
    let with_schema = session(home.path(), true);
    match (cfg!(feature = "structured-output"), with_schema) {
        (true, Ok(agent)) => assert!(agent.tools().get("StructuredOutput").is_some()),
        (false, Err(runtime::agent::EngineError::OutputSchema(_))) => {}
        (built, other) => panic!(
            "an output schema with `structured-output` {}: {:?}",
            if built { "on" } else { "off" },
            other.map(|_| "built")
        ),
    }
}
