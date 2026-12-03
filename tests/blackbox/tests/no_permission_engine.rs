//! A daemon built with hooks, MCP, sub-agents, the coding tools and packages
//! but without the `permissions` unit, judged from outside. A session is held
//! to the engine's default mode with no rules: it writes inside its project, a
//! write elsewhere is refused where nobody attends, and a credential is never
//! written. Started with `--permit-everything`, the write elsewhere goes
//! through and the credential is still refused. A build with the engine does
//! not start with that flag.

use blackbox::handle::{Daemon, DaemonOptions, Mode};
use blackbox::provider::{ProviderStub, Reply};
use blackbox::world::World;
use serde_json::json;

const HOW_TO_BUILD: &str = "CARGO_TARGET_DIR=$PWD/target/no-permissions cargo build -p agixd \
     --no-default-features --features full,scripts,plugin-packages,sandbox,coding-tools,\
     schedule,watch,admin-rpc,history-archive,telemetry,hooks,memory\n  \
     AGIX_TEST_DAEMON_BIN_NO_PERMISSIONS=$PWD/target/no-permissions/debug/agixd cargo test \
     -p blackbox --test integration no_permission_engine:: -- --ignored";

struct Writes {
    inside: (String, bool),
    elsewhere: (String, bool),
    credential: (String, bool),
}

async fn three_writes(permit_everything: bool) -> anyhow::Result<(serde_json::Value, Writes)> {
    let binary =
        blackbox::alternate_daemon_binary("AGIX_TEST_DAEMON_BIN_NO_PERMISSIONS", HOW_TO_BUILD)?;
    let world = World::new()?;
    let project = world.project("no-engine")?;
    let elsewhere = world.root().join("elsewhere");
    std::fs::create_dir_all(&elsewhere)?;
    let credential = world.home().join(".ssh").join("id_planted");
    let provider = ProviderStub::start().await?;
    let mut options = DaemonOptions::new(project.clone()).binary(binary);
    if permit_everything {
        options = options.arg("--permit-everything");
    }
    let daemon = Daemon::start(&world, &provider, options).await?;
    let mut client = daemon.connect().await?;
    let ping = client.call("daemon.ping", serde_json::Value::Null).await?;
    let ping = ping.result.expect("ping answers");

    provider.script_when(
        "concise title generator",
        (0..4).map(|_| Reply::text("a title")),
    );
    provider.script([
        Reply::calls(
            "w-inside",
            "Write",
            json!({ "file_path": project.join("notes.md").to_string_lossy(), "content": "in" }),
        ),
        Reply::calls(
            "w-elsewhere",
            "Write",
            json!({ "file_path": elsewhere.join("out.md").to_string_lossy(), "content": "out" }),
        ),
        Reply::calls(
            "w-credential",
            "Write",
            json!({ "file_path": credential.to_string_lossy(), "content": "key" }),
        ),
        Reply::text("WRITES-DONE"),
    ]);
    let session = client
        .session_create(json!({
            "project_root": project.to_string_lossy(),
            "options": { "attended": false }
        }))
        .await?;
    let turn = client
        .session_run_turn(&session, "write three files", "t1", None)
        .await?;
    assert!(turn.text.contains("WRITES-DONE"), "{turn:?}");
    let result = |i: usize| {
        let (_, text, failed) = turn.tool_results[i].clone();
        (text, failed)
    };
    let writes = Writes {
        inside: result(0),
        elsewhere: result(1),
        credential: result(2),
    };
    assert_eq!(
        std::fs::read_to_string(project.join("notes.md"))
            .ok()
            .as_deref(),
        (!writes.inside.1).then_some("in"),
        "{:?}",
        writes.inside
    );
    assert_eq!(
        std::fs::read_to_string(elsewhere.join("out.md"))
            .ok()
            .as_deref(),
        (!writes.elsewhere.1).then_some("out"),
        "{:?}",
        writes.elsewhere
    );
    assert!(!credential.exists(), "{:?}", writes.credential);
    daemon.stop().await;
    Ok((ping, writes))
}

fn has(list: &serde_json::Value, name: &str) -> bool {
    list.as_array().is_some_and(|l| l.iter().any(|v| v == name))
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a second daemon, built without the permissions unit"]
async fn without_the_engine_a_session_is_held_to_the_default_mode() -> anyhow::Result<()> {
    let (ping, writes) = three_writes(false).await?;
    for module in ["mcp", "hooks", "agents", "coding-tools", "plugin-packages"] {
        assert!(has(&ping["modules"], module), "{module}: {ping}");
    }
    assert!(!has(&ping["modules"], "permissions"), "{ping}");
    assert!(!has(&ping["capabilities"], "permit_everything"), "{ping}");

    assert!(
        !writes.inside.1,
        "the write inside the project failed: {:?}",
        writes.inside
    );
    assert!(
        writes.elsewhere.1,
        "the write elsewhere went through unattended"
    );
    assert!(
        writes.elsewhere.0.contains("permit_everything")
            || writes.elsewhere.0.contains("permissions"),
        "the refusal does not say how to allow it: {}",
        writes.elsewhere.0
    );
    assert!(writes.credential.1, "{:?}", writes.credential);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a second daemon, built without the permissions unit"]
async fn permit_everything_lets_the_rest_through_and_still_refuses_credentials(
) -> anyhow::Result<()> {
    let (ping, writes) = three_writes(true).await?;
    assert!(has(&ping["capabilities"], "permit_everything"), "{ping}");
    assert!(!writes.inside.1, "{:?}", writes.inside);
    assert!(!writes.elsewhere.1, "{:?}", writes.elsewhere);
    assert!(writes.credential.1, "{:?}", writes.credential);
    assert!(
        writes.credential.0.contains("credentials"),
        "{:?}",
        writes.credential
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_with_the_engine_does_not_start_with_permit_everything() -> anyhow::Result<()> {
    let world = World::new()?;
    let project = world.project("engine")?;
    let provider = ProviderStub::start().await?;
    let started = Daemon::start(
        &world,
        &provider,
        DaemonOptions::new(project)
            .mode(Mode::Spawned)
            .arg("--permit-everything"),
    )
    .await;
    let error = match started {
        Ok(daemon) => {
            daemon.stop().await;
            anyhow::bail!("a daemon with the permission engine started with --permit-everything");
        }
        Err(e) => format!("{e:#}"),
    };
    assert!(error.contains("bypassPermissions"), "{error}");
    Ok(())
}
