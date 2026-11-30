//! `plugin.call` held tighter than the session for one call: `network: false`
//! keeps the call's sandboxed commands off the network and refuses them when
//! the sandbox cannot hold them to that, and `deny_read` keeps a directory
//! from the call's file tools and commands alike. Only what the RPC shows.

use blackbox::{LiveConfig, LiveRun, ProviderStub};
use serde_json::{json, Value};
use test_runner::plugin_fixture::{file_url, package_dir};

const MANIFEST: &str = r#"
[plugin]
name = "gate"
version = "1.0.0"
api_version = "0.1"

[[function]]
name = "shell"
entry = "gate.js:shell"
description = "runs one command"
writes = ["out/**"]

[[function]]
name = "read"
entry = "gate.js:read"
description = "reads one file"

[[function]]
name = "fetch"
entry = "gate.js:fetch"
description = "fetches a page"
"#;

const GATE_JS: &str = r#"
async function shell(input, ctx) {
  try { await tools.Bash({ command: input.command }); return "ran"; }
  catch (e) { return String(e.message || e); }
}
async function read(input, ctx) {
  try { return (await tools.Read({ file_path: input.path })).content; }
  catch (e) { return String(e.message || e); }
}
async function fetch(input, ctx) {
  try { await tools.WebFetch({ url: "https://example.invalid/", prompt: "x" }); return "fetched"; }
  catch (e) { return String(e.message || e); }
}
"#;

async fn with_gate(name: &str, stub: &ProviderStub, settings: Value) -> anyhow::Result<LiveRun> {
    let mut run = LiveRun::builder(name)
        .config(LiveConfig::for_endpoint(
            &stub.base_url(),
            blackbox::ModelEndpoint::model(stub),
        ))
        .settings(settings)
        .start()
        .await?;
    let source = tempfile::tempdir()?;
    std::fs::write(source.path().join("plugin.toml"), MANIFEST)?;
    std::fs::write(source.path().join("gate.js"), GATE_JS)?;
    let (archive, _) = package_dir(source.path(), run.world.root(), "gate")?;
    let installed = run
        .client
        .plugin_install_and_enable(
            json!({ "name": "gate", "version": "1.0.0", "download_url": file_url(&archive) }),
        )
        .await?;
    anyhow::ensure!(
        installed
            .result
            .as_ref()
            .is_some_and(|r| r["success"] == true),
        "install: {installed:?}"
    );
    Ok(run)
}

/// What the function answered, or the protocol error.
async fn call(run: &mut LiveRun, function: &str, input: Value, extra: Value) -> Value {
    let mut params = json!({
        "function": function, "cwd": run.project, "input": input, "writes": true,
        "permission_rules": [{ "source": "session", "behavior": "allow", "tool_name": "Bash" }],
    });
    if let (Some(p), Some(e)) = (params.as_object_mut(), extra.as_object()) {
        p.extend(e.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    let response = run.client.call("plugin.call", params).await.unwrap();
    match response.error {
        Some(error) => json!({ "error": error.message }),
        None => response.result.unwrap_or_default()["value"].clone(),
    }
}

fn connect_to(port: u16) -> Value {
    json!({ "command": format!("exec 3<>/dev/tcp/127.0.0.1/{port}") })
}

async fn listener() -> anyhow::Result<u16> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            drop(stream);
        }
    });
    Ok(port)
}

#[tokio::test(flavor = "multi_thread")]
async fn network_false_keeps_the_calls_commands_and_fetches_off_the_network() -> anyhow::Result<()>
{
    let stub = ProviderStub::start().await?;
    let port = listener().await?;
    let mut run = with_gate("limits-net", &stub, json!({})).await?;

    let open = call(&mut run, "gate.shell", connect_to(port), json!({})).await;
    assert_eq!(open, "ran");
    let cut = call(
        &mut run,
        "gate.shell",
        connect_to(port),
        json!({ "network": false }),
    )
    .await;
    assert_ne!(cut, "ran", "connected with the network cut");
    let fetched = call(
        &mut run,
        "gate.fetch",
        json!({}),
        json!({ "network": false }),
    )
    .await;
    assert!(
        fetched.as_str().is_some_and(|m| m.contains("denied")),
        "{fetched}"
    );
    run.finish().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn network_false_refuses_a_command_when_the_sandbox_is_off() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let port = listener().await?;
    let mut run = with_gate(
        "limits-unsandboxed",
        &stub,
        json!({ "sandbox": { "enabled": false } }),
    )
    .await?;
    let cut = call(
        &mut run,
        "gate.shell",
        connect_to(port),
        json!({ "network": false }),
    )
    .await;
    assert!(
        cut.as_str()
            .is_some_and(|m| m.contains("cuts the network") && m.contains("sandbox")),
        "{cut}"
    );
    let open = call(&mut run, "gate.shell", connect_to(port), json!({})).await;
    assert_eq!(open, "ran");
    run.finish().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn deny_read_keeps_a_directory_from_file_tools_and_commands() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let mut run = with_gate("limits-read", &stub, json!({})).await?;
    let held = run.project.join("held");
    std::fs::create_dir_all(&held)?;
    let secret = held.join("f.txt");
    std::fs::write(&secret, "HELD-CONTENT")?;
    let deny = json!({ "deny_read": [held] });

    let read = call(&mut run, "gate.read", json!({ "path": secret }), json!({})).await;
    assert!(
        read.as_str().is_some_and(|c| c.contains("HELD-CONTENT")),
        "{read}"
    );
    let read = call(
        &mut run,
        "gate.read",
        json!({ "path": secret }),
        deny.clone(),
    )
    .await;
    assert!(
        !read.as_str().unwrap_or_default().contains("HELD-CONTENT"),
        "{read}"
    );
    let cat = json!({ "command": format!("cat '{}'", secret.display()) });
    let shown = call(&mut run, "gate.shell", cat.clone(), json!({})).await;
    assert_eq!(shown, "ran");
    let shown = call(&mut run, "gate.shell", cat, deny).await;
    assert_ne!(shown, "ran", "read a denied file");

    let relative = call(
        &mut run,
        "gate.read",
        json!({ "path": secret }),
        json!({ "deny_read": ["held"] }),
    )
    .await;
    assert!(
        relative["error"]
            .as_str()
            .is_some_and(|m| m.contains("deny_read")),
        "{relative}"
    );
    run.finish().await;
    Ok(())
}
