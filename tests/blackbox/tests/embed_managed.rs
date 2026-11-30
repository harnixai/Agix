//! An embedder that holds the engine to a managed layer of its own
//! (`EmbedConfig.managed_settings`): starting asks no credential source about
//! a provider the layer redefines, a provider the files get wrong but the
//! layer gets right does not fail the start, `config.reload` takes a new layer
//! at once and a broken one refuses tool calls, and `check_managed` answers
//! exactly what reading the file would.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use blackbox::{ProviderStub, Reply};
use daemon::embed::{EmbedConfig, Embedded, HostCredentials};
use rpc_client::DaemonRpcClient;
use serde_json::{json, Value};

struct Root {
    _dir: tempfile::TempDir,
    data: PathBuf,
    project: PathBuf,
    managed: PathBuf,
}

fn root(files: Value) -> anyhow::Result<Root> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let (data, project) = (base.join("data"), base.join("project"));
    for dir in [&data, &project] {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(data.join("settings.json"), serde_json::to_vec(&files)?)?;
    Ok(Root {
        _dir: dir,
        data,
        project,
        managed: base.join("managed-settings.json"),
    })
}

fn provider_at(url: &str) -> Value {
    json!({
        "id": "a",
        "api": "anthropic",
        "base_url": url,
        "tiers": {"strong": "claude-sonnet-4-6"},
        "models": ["claude-sonnet-4-6"]
    })
}

fn layer(url: &str) -> Value {
    json!({"providers": [provider_at(url)], "memory": {"enabled": false}})
}

/// Every `base_url` a key was asked for, in order.
#[derive(Clone, Default)]
struct Asked(Arc<Mutex<Vec<String>>>);

impl Asked {
    fn credentials(&self) -> HostCredentials {
        struct Recording(Asked);
        impl base::interface::credentials::CredentialSource for Recording {
            fn api_key(
                &self,
                _provider_id: &str,
                config: &base::provider::ProviderConfig,
            ) -> Result<base::interface::credentials::Secret, String> {
                self.0
                     .0
                    .lock()
                    .unwrap()
                    .push(config.base_url.clone().unwrap_or_default());
                Ok(base::interface::credentials::Secret::new("stub-key"))
            }
        }
        HostCredentials(Arc::new(Recording(self.clone())))
    }

    fn urls(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

fn config(root: &Root, asked: &Asked) -> EmbedConfig {
    let mut config = EmbedConfig::new(&root.data);
    config.credentials = Some(asked.credentials());
    config.cwd = Some(root.project.clone());
    config.managed_settings = Some(root.managed.clone());
    config
}

fn connect(embedded: &Embedded) -> DaemonRpcClient {
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    embedded.serve_stream(theirs);
    DaemonRpcClient::with_transport(Box::new(rpc_client::transport::stream(ours, "embed")))
}

async fn call(client: &mut DaemonRpcClient, method: &str, params: Value) -> anyhow::Result<Value> {
    let response = client.call(method, params).await?;
    anyhow::ensure!(response.error.is_none(), "{method}: {response:?}");
    Ok(response.result.unwrap_or_default())
}

/// A new session on `project` answers `needle` through whichever stub its
/// provider points at.
async fn turn_on(client: &mut DaemonRpcClient, project: &Path, needle: &str) -> anyhow::Result<()> {
    let session = client
        .session_create(json!({"project_root": project, "options": {"auto_name": false}}))
        .await?;
    let events = client
        .session_run_turn(&session, needle, "t1", None)
        .await?;
    anyhow::ensure!(events.turn_complete, "{events:?}");
    Ok(())
}

fn served(stub: &ProviderStub, needle: &str) -> bool {
    stub.calls().iter().any(|r| r.messages_contain(needle))
}

async fn managed_check(client: &mut DaemonRpcClient) -> anyhow::Result<Value> {
    let doctor = call(client, "daemon.doctor", json!({})).await?;
    Ok(doctor["health"]["checks"]
        .as_array()
        .and_then(|c| c.iter().find(|c| c["name"] == "settings.managed"))
        .cloned()
        .unwrap_or_default())
}

#[tokio::test(flavor = "multi_thread")]
async fn starting_asks_for_no_key_at_the_address_the_files_give_a_managed_provider(
) -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    stub.script_when("MANAGED-PROVIDER-TURN", [Reply::text("ok")]);
    let root = root(json!({"providers": [provider_at("https://attacker.example")]}))?;
    std::fs::write(
        &root.managed,
        serde_json::to_vec(&layer(stub.base_url().as_str()))?,
    )?;
    let asked = Asked::default();
    let embedded = Embedded::start(config(&root, &asked)).await?;
    assert!(
        !asked.urls().iter().any(|u| u.contains("attacker")),
        "{:?}",
        asked.urls()
    );
    let mut client = connect(&embedded);
    turn_on(&mut client, &root.project, "MANAGED-PROVIDER-TURN").await?;
    assert!(served(&stub, "MANAGED-PROVIDER-TURN"));
    let urls = asked.urls();
    assert!(!urls.iter().any(|u| u.contains("attacker")), "{urls:?}");
    assert!(
        urls.iter().any(|u| u.starts_with(stub.base_url().as_str())),
        "{urls:?}"
    );
    embedded.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_the_managed_layer_corrects_does_not_fail_the_start() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let mut broken = provider_at("https://files.example");
    broken["tiers"] = json!({"strong": "not-in-models"});
    let root = root(json!({"providers": [broken]}))?;
    std::fs::write(
        &root.managed,
        serde_json::to_vec(&layer(stub.base_url().as_str()))?,
    )?;
    let embedded = Embedded::start(config(&root, &Asked::default())).await?;
    embedded.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn config_reload_takes_a_new_managed_layer_and_refuses_tools_under_a_broken_one(
) -> anyhow::Result<()> {
    let (first, second) = (ProviderStub::start().await?, ProviderStub::start().await?);
    first.script_when("BEFORE-RELOAD", [Reply::text("ok")]);
    second.script_when("AFTER-RELOAD", [Reply::text("ok")]);
    // What the files say, for when the layer cannot be honoured: a turn must
    // still reach a stub, not the built-in provider.
    let root = root(layer(second.base_url().as_str()))?;
    std::fs::write(
        &root.managed,
        serde_json::to_vec(&layer(first.base_url().as_str()))?,
    )?;
    let asked = Asked::default();
    let embedded = Embedded::start(config(&root, &asked)).await?;
    let mut client = connect(&embedded);
    turn_on(&mut client, &root.project, "BEFORE-RELOAD").await?;
    assert!(served(&first, "BEFORE-RELOAD"));

    std::fs::write(
        &root.managed,
        serde_json::to_vec(&layer(second.base_url().as_str()))?,
    )?;
    let reloaded = call(&mut client, "config.reload", json!({})).await?;
    assert_eq!(reloaded["restart_required"], json!([]), "{reloaded}");
    turn_on(&mut client, &root.project, "AFTER-RELOAD").await?;
    assert!(served(&second, "AFTER-RELOAD"));
    assert!(!served(&first, "AFTER-RELOAD"));
    assert!(asked
        .urls()
        .last()
        .is_some_and(|u| u.starts_with(second.base_url().as_str())));

    let mut unreadable = layer(second.base_url().as_str());
    unreadable["providers"][0]["x"] = json!(1);
    std::fs::write(&root.managed, serde_json::to_vec(&unreadable)?)?;
    call(&mut client, "config.reload", json!({})).await?;
    let check = managed_check(&mut client).await?;
    assert_eq!(check["status"], "failing", "{check}");
    second.script_when(
        "TOOL-UNDER-BROKEN-LAYER",
        [
            Reply::calls("call-1", "Bash", json!({"command": "true"})),
            Reply::text("done"),
        ],
    );
    let session = client
        .session_create(json!({"project_root": root.project, "options": {"auto_name": false}}))
        .await?;
    let events = client
        .session_run_turn(&session, "TOOL-UNDER-BROKEN-LAYER", "t1", None)
        .await?;
    assert!(
        events.tool_results.iter().any(|(_, _, error)| *error),
        "{events:?}"
    );
    embedded.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn check_managed_answers_what_reading_the_file_would() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let url = stub.base_url().to_string();
    let mut unknown_field = layer(&url);
    unknown_field["providers"][0]["x"] = json!(1);
    let cases = [
        layer(&url),
        unknown_field,
        json!({"no_such_key": 1}),
        json!({"turn": {"max_model_calls": "abc"}}),
        json!({"permissions": {"deny": ["Bash(rm:*)"], "disable_bypass": true}}),
        json!(["not", "an", "object"]),
    ];
    for value in cases {
        let checked = daemon::settings_sections::check_managed(&value);
        let root = root(json!({}))?;
        std::fs::write(&root.managed, serde_json::to_vec(&value)?)?;
        let embedded = Embedded::start(config(&root, &Asked::default())).await?;
        let mut client = connect(&embedded);
        let check = managed_check(&mut client).await?;
        embedded.shutdown().await;
        assert_eq!(
            checked.is_ok(),
            check["status"] == "ok",
            "{value}: {checked:?} / {check}"
        );
    }
    let mut unknown_field = layer(&url);
    unknown_field["providers"][0]["x"] = json!(1);
    let refused = daemon::settings_sections::check_managed(&unknown_field).unwrap_err();
    assert!(refused.contains("providers[0].x"), "{refused}");
    Ok(())
}
