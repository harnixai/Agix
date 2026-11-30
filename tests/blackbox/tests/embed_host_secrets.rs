//! An embedder that names its own secrets (`EmbedConfig.host_secrets`): a
//! variable of the process a pattern covers is not in the environment of the
//! model's `Bash`, unless `sandbox.env.allow` names it; a pattern that would
//! hold back what every command needs fails the start.

use std::path::PathBuf;

use blackbox::{ProviderStub, Reply};
use daemon::embed::{EmbedConfig, EmbedError, Embedded};
use rpc_client::DaemonRpcClient;
use serde_json::{json, Value};

const SECRET: &str = "AGIXTEST_HOSTSECRET_X";
const VALUE: &str = "host-secret-canary-6d1f";

struct Root {
    _dir: tempfile::TempDir,
    data: PathBuf,
    project: PathBuf,
}

fn root(stub: &ProviderStub) -> anyhow::Result<Root> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let (data, project) = (base.join("data"), base.join("project"));
    for dir in [&data, &project] {
        std::fs::create_dir_all(dir)?;
    }
    let settings = json!({
        "providers": [{
            "id": "stub",
            "api": "anthropic",
            "base_url": stub.base_url().as_str(),
            "tiers": {"strong": "claude-sonnet-4-6"},
            "models": ["claude-sonnet-4-6"]
        }],
        "memory": {"enabled": false},
        "permissions": {"allow": ["Bash(env)"]}
    });
    std::fs::write(data.join("settings.json"), serde_json::to_vec(&settings)?)?;
    Ok(Root {
        _dir: dir,
        data,
        project,
    })
}

fn config(root: &Root, settings: Option<Value>) -> EmbedConfig {
    let mut config = EmbedConfig::new(&root.data);
    config.credentials = Some(blackbox::stub_credentials());
    config.cwd = Some(root.project.clone());
    config.host_secrets = vec!["AGIXTEST_HOSTSECRET_*".into()];
    config.settings = settings;
    config
}

fn connect(embedded: &Embedded) -> DaemonRpcClient {
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    embedded.serve_stream(theirs);
    DaemonRpcClient::with_transport(Box::new(rpc_client::transport::stream(ours, "embed")))
}

/// What the model's `env` printed in a session of `embedded`.
async fn env_seen(
    embedded: &Embedded,
    stub: &ProviderStub,
    needle: &str,
) -> anyhow::Result<String> {
    let mut client = connect(embedded);
    stub.script_when(
        needle,
        [
            Reply::calls("env-1", "Bash", json!({"command": "env"})),
            Reply::text("done"),
        ],
    );
    let session = client
        .session_create(json!({"options": {"auto_name": false}}))
        .await?;
    let events = client
        .session_run_turn(&session, needle, "t1", None)
        .await?;
    anyhow::ensure!(events.turn_complete, "{events:?}");
    let (_, output, error) = events
        .tool_results
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("no tool result: {events:?}"))?;
    anyhow::ensure!(!error, "env failed: {output}");
    anyhow::ensure!(output.contains("PATH="), "{output}");
    Ok(output)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_secret_is_not_in_a_commands_environment_unless_allowed() -> anyhow::Result<()> {
    // SAFETY: set once, before any engine in this test starts; no other test
    // reads this name.
    unsafe { std::env::set_var(SECRET, VALUE) };
    let stub = ProviderStub::start().await?;
    let root = root(&stub)?;

    let embedded = Embedded::start(config(&root, None)).await?;
    let seen = env_seen(&embedded, &stub, "HOST-SECRET-HELD").await?;
    embedded.shutdown().await;
    assert!(!seen.contains(VALUE), "{seen}");

    let allowed = json!({"sandbox": {"env": {"allow": [SECRET]}}});
    let embedded = Embedded::start(config(&root, Some(allowed))).await?;
    let seen = env_seen(&embedded, &stub, "HOST-SECRET-ALLOWED").await?;
    embedded.shutdown().await;
    assert!(seen.contains(VALUE), "{seen}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pattern_covering_what_every_command_needs_fails_the_start() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let root = root(&stub)?;
    for pattern in ["PA*", "HOME", "", "X-Y"] {
        let mut config = config(&root, None);
        config.host_secrets = vec![pattern.into()];
        match Embedded::start(config).await {
            Err(EmbedError::InvalidHostSecret { pattern: named, .. }) => {
                assert_eq!(named, pattern)
            }
            Err(other) => panic!("{pattern}: {other}"),
            Ok(_) => panic!("{pattern} was taken"),
        }
    }
    Ok(())
}
