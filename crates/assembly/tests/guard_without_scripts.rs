//! A script guard — a package's or the settings' — in a build without the
//! script carrier: the engine does not start with it, and a session whose
//! settings or packages bind one is not built, rather than running with the
//! guard gone. Only such a build compiles it:
//! `cargo test -p agix-assembly --no-default-features --features plugin-packages
//! --test guard_without_scripts`.

#![cfg(all(feature = "plugin-packages", not(feature = "scripts")))]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use assembly::embed::{EmbedConfig, Embedded, HostCredentials};
use assembly::session_pool::api::PoolError;
use assembly::session_pool::ProjectSelector;
use base::interface::credentials::{CredentialSource, Secret};
use base::provider::ProviderConfig;
use std::sync::Arc;

struct AnyKey;

impl CredentialSource for AnyKey {
    fn api_key(&self, _provider_id: &str, _config: &ProviderConfig) -> Result<Secret, String> {
        Ok(Secret::new("stub-key"))
    }
}

fn package(root: &std::path::Path, name: &str, point: &str) -> std::path::PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("plugin.toml"),
        format!(
            "[plugin]\nname = \"{name}\"\nversion = \"1.0.0\"\napi_version = \"0.1\"\n\
             description = \"a script on {point}\"\n\n\
             [[script]]\npoint = \"{point}\"\nentry = \"script.js:run\"\n"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("script.js"), "function run(x) { return null; }\n").unwrap();
    dir
}

fn scripts_on(point: &str) -> serde_json::Value {
    serde_json::json!({"scripts": [
        {"path": "/opt/scripts/notes.js", "point": "prompt.block", "entry": "run"},
        {"path": "/opt/scripts/guard.js", "point": point, "entry": "run"}
    ]})
}

async fn started_with(
    plugins: Vec<std::path::PathBuf>,
    settings: Option<serde_json::Value>,
    root: &std::path::Path,
) -> Result<Embedded, String> {
    let data = root.join("data");
    std::fs::create_dir_all(&data).unwrap();
    let mut config = EmbedConfig::new(&data);
    config.credentials = Some(HostCredentials(Arc::new(AnyKey)));
    config.cwd = Some(root.to_path_buf());
    config.plugins = plugins;
    config.settings = settings;
    Embedded::start(config).await.map_err(|e| format!("{e:#}"))
}

async fn started(
    plugins: Vec<std::path::PathBuf>,
    root: &std::path::Path,
) -> Result<Embedded, String> {
    started_with(plugins, None, root).await
}

async fn start_with(
    plugins: Vec<std::path::PathBuf>,
    root: &std::path::Path,
) -> Result<(), String> {
    started(plugins, root).await?.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_package_guarding_tool_calls_does_not_start_without_the_script_carrier() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    let annotates = package(&root, "annotates", "prompt.block");
    start_with(vec![annotates.clone()], &root.join("first"))
        .await
        .unwrap();

    let guards = package(&root, "guards", "tool.around");
    let refused = start_with(vec![annotates, guards], &root.join("second"))
        .await
        .expect_err("started with a guard it cannot run");
    assert!(
        refused.contains("guards")
            && refused.contains("tool.around")
            && refused.contains("`scripts`"),
        "{refused}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_drawing_on_a_guard_taken_up_after_startup_is_not_built() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let embedded = started(Vec::new(), &root).await.unwrap();
    let pool = embedded.pool();
    pool.create_session(None, ProjectSelector::Default, None)
        .await
        .unwrap();

    pool.register_host_plugin(package(&root, "guards", "tool.around"))
        .await
        .unwrap();
    match pool
        .create_session(None, ProjectSelector::Default, None)
        .await
    {
        Err(PoolError::UnitNotBuilt { unit, field }) => {
            assert_eq!(unit, "scripts");
            assert!(
                field.contains("guards") && field.contains("tool.around"),
                "{field}"
            );
        }
        Err(other) => panic!("refused for another reason: {other}"),
        Ok(_) => panic!("a session was built without the guard"),
    }
    embedded.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_binding_a_guard_do_not_start_without_the_script_carrier() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();

    started_with(
        Vec::new(),
        Some(scripts_on("prompt.assemble")),
        &root.join("first"),
    )
    .await
    .unwrap()
    .shutdown()
    .await;

    for (n, point) in ["tool.around", "tool.result", "model.request"]
        .iter()
        .enumerate()
    {
        let refused = started_with(
            Vec::new(),
            Some(scripts_on(point)),
            &root.join(n.to_string()),
        )
        .await
        .err()
        .unwrap_or_else(|| panic!("started with a `{point}` script it cannot run"));
        assert!(
            refused.contains(point) && refused.contains("`scripts`"),
            "{refused}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_whose_project_settings_bind_a_guard_is_not_built() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let project = root.join("project");
    std::fs::create_dir_all(project.join(".agix")).unwrap();
    std::fs::write(
        project.join(".agix").join("settings.json"),
        scripts_on("tool.around").to_string(),
    )
    .unwrap();
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::write(
        root.join("data").join("settings.local.json"),
        serde_json::json!({"app": {"trusted_projects": [project]}}).to_string(),
    )
    .unwrap();

    let embedded = started(Vec::new(), &root).await.unwrap();
    let pool = embedded.pool();
    pool.create_session(None, ProjectSelector::Default, None)
        .await
        .unwrap();
    match pool
        .create_session(None, ProjectSelector::Path(project), None)
        .await
    {
        Err(PoolError::UnitNotBuilt { unit, field }) => {
            assert_eq!(unit, "scripts");
            assert!(field.contains("tool.around"), "{field}");
        }
        Err(other) => panic!("refused for another reason: {other}"),
        Ok(_) => panic!("a session was built without the guard its settings bind"),
    }
    embedded.shutdown().await;
}
