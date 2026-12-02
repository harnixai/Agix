//! Building a running engine out of a configuration.
//!
//! The order these pieces go together in, and what they default to, is the
//! engine's knowledge rather than its embedder's: read the settings, resolve
//! the provider routing, build the credentials and the client, place the
//! history roots, build the [`SessionPool`], then run
//! the startup steps a session silently misses without — plugin components,
//! MCP connection, the janitor. A step nobody performs is no compile error, so
//! this is the one place that knows: `main.rs` is a command line and a set of
//! listeners on top of it, and a host embedding the daemon hands over a
//! [`DaemonConfig`] and gets back an engine.
//!
//! What stays out: anything with a process to itself. Discovery locks,
//! listeners, signal handling and startup telemetry belong to whatever *runs*
//! a daemon, and a host embedding one has its own answers for all four.

use std::path::PathBuf;
use std::sync::Arc;

use base::interface::credentials::CredentialSource;
use base::interface::permission::PermissionPolicy;
use base::interface::scene::SceneSpec;
use model::client::{AnthropicClient, AuthMode, HttpAnthropicClient, NoCredentialsClient};
use tracing::{info, warn};

use crate::config::DaemonConfig;
pub use crate::session_pool::McpOptions;
use crate::session_pool::{SessionCustomizer, SessionPool};

/// The parts of an assembly a caller may legitimately differ on.
///
/// Deliberately small. Every field here is either something the process knows
/// and the configuration cannot (the working directory), or a seam a test or
/// a host genuinely substitutes (the model, the store, the permission). The
/// rest of the assembly is not configurable, because a host choosing its own
/// order for it is the problem this module exists to remove.
#[derive(Default)]
pub struct Assembly {
    /// The project new sessions belong to when they name none. `None` is the
    /// process's own working directory.
    pub cwd: Option<PathBuf>,
    /// Scenes to activate beyond the one the pool is built with. An unknown
    /// name fails the assembly rather than quietly starting with fewer
    /// scenes than asked for.
    pub extra_scenes: Vec<String>,
    /// Scenes the host defines beyond the built-in ones. Registered before
    /// `extra_scenes` is read, so they can be named there; otherwise they are
    /// available to `scene.activate`.
    pub scenes: Vec<Arc<SceneSpec>>,
    /// Where model calls go. `None` builds an Anthropic client keyed, on its
    /// first call, from `ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_API_KEY`, else from
    /// `credentials` asked for provider `"default"`; it is called only for a
    /// pair whose settings define no provider.
    pub model_client: Option<Arc<dyn AnthropicClient>>,
    /// Keys for whatever the configuration leaves unset: a provider entry
    /// with neither `api_key` nor `api_key_env` is answered from here, as is
    /// the default client when the environment has no key. For a host that
    /// keeps credentials in a vault or keychain rather than on disk.
    pub credentials: Option<Arc<dyn base::interface::credentials::CredentialSource>>,
    /// The network the `auth: "host"` providers' requests go out through,
    /// without credentials: the host adds them. Without one, such a provider
    /// does not route.
    pub model_network: Option<Arc<dyn base::interface::exec::Network>>,
    /// Where transcripts live.
    pub transcripts: Transcripts,
    /// Over the settings' `app.history` for the store this assembly
    /// opens (`Transcripts::UnderGlobalRoot`); `None` leaves it to them.
    pub history: Option<settings::HistoryLocation>,
    /// The host's own say on every call, weighed as one more tier of rules:
    /// its deny stands in every mode, its permit is one allow rule.
    pub host_policy: Option<Arc<dyn PermissionPolicy>>,
    /// Rust plugins every session this pool builds is built with, in order.
    pub plugins: Vec<Arc<dyn runtime::plugin::Plugin>>,
    /// The host's own plugin packages, each an unpacked package directory:
    /// checked like an install and loaded in place of an installed package
    /// of the same name. One that does not load fails the assembly; with
    /// plugins switched off by settings none is loaded.
    pub host_plugins: Vec<PathBuf>,
    /// The JavaScript libraries the host gives plugin code: a package's
    /// commands and functions get those its `uses` names, and a package
    /// naming one not here does not install or load. A library that cannot
    /// be installed — its namespace not a new global, the engine's name or
    /// another library's, a function path not dotted identifiers or given
    /// twice — fails the assembly.
    pub js_libs: Vec<base::interface::host_js::HostJsLib>,
    /// The host's last word on every session engine — see
    /// [`SessionCustomizer`].
    pub customize_session: Option<SessionCustomizer>,
    /// MCP: where sign-ins are kept, the OAuth client, the enterprise IdP
    /// and the policy. An empty struct in a build without the `mcp` module.
    pub mcp: McpOptions,
}

/// Where a pool keeps transcripts.
///
/// `Nowhere` is a real mode, not a test shortcut: it is what a daemon falls
/// into when the store cannot be opened at startup, and a session read or
/// branch has no possible answer there. Expressible here so that mode is
/// reachable through this entry point rather than only by assembling a pool
/// by hand — which is the thing this module exists to stop.
#[derive(Default)]
pub enum Transcripts {
    /// Under the config's own global root.
    #[default]
    UnderGlobalRoot,
    /// This store, wherever the caller put it.
    In(Arc<dyn history::store::HistoryStore>),
    /// No persistence at all.
    Nowhere,
}

/// A pool that is built, wired and serving.
///
/// Several pools can share one process, each on its own configuration. The
/// one exception is the OpenTelemetry exporter (`otel` feature): it installs
/// process-wide providers, so the first endpoint any pool starts it on is the
/// one every pool reports to, and a different endpoint is warned about once.
///
/// "Serving" is the part a caller cannot see and would not think to do: the
/// returned pool has already loaded its plugin components, kicked off MCP
/// connection in the background, and started its janitor. A pool missing any
/// of those looks identical and behaves subtly worse — sessions with no
/// plugin tools, servers that never connect, sessions that never expire.
pub async fn pool(
    config: &DaemonConfig,
    scene: Arc<SceneSpec>,
    assembly: Assembly,
) -> anyhow::Result<Arc<SessionPool>> {
    crate::plugins::host_libraries::check(&assembly.js_libs, config.paths.layout().engine())?;
    let managed = managed_settings(config);
    let settings = Arc::new(
        config
            .settings
            .clone()
            .with_managed(managed.settings.clone(), &crate::settings_sections::all()),
    );
    platform::configure_system_proxy(settings.values.app.system_proxy);
    check_unbuilt(&settings)?;

    let credentials: Arc<dyn CredentialSource> = match &assembly.credentials {
        Some(host) => Arc::new(base::interface::credentials::ConfigThen(host.clone())),
        None => Arc::new(base::interface::credentials::ConfigCredentials),
    };
    let client = match assembly.model_client {
        Some(client) => client,
        None => default_anthropic_client(assembly.credentials.clone(), &config.paths.layout())?,
    };
    // Validation, not a value: every session's router is built by its own
    // `(project, scene)` binding from that pair's settings. What this still
    // does is fail startup loudly on a daemon whose own project's providers
    // do not route, rather than letting every session quietly fall back to
    // the built-in provider.
    validate_task_router_config(&settings.values, &client, assembly.model_network.as_ref())?;
    if matches!(
        settings.values.permissions.mode,
        base::permission::PermissionMode::BypassPermissions
    ) {
        warn!(
            "permissions.mode = bypassPermissions — no permission rule is consulted for \
             any tool call in any session; this daemon is trusting its host to sandbox it"
        );
    }

    let cwd = assembly
        .cwd
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

    let history_store = match assembly.transcripts {
        Transcripts::UnderGlobalRoot => {
            default_history_store(&settings, &cwd, assembly.history).await
        }
        Transcripts::In(store) => Some(store),
        Transcripts::Nowhere => None,
    };

    let mut pool = SessionPool::builder(
        settings.values.app.session_cap,
        settings.values.app.session_idle_timeout_secs,
        client,
        settings,
        scene,
        assembly.host_policy,
        cwd,
        history_store,
        config.paths.clone(),
    )
    .credentials(credentials)
    .model_relay(assembly.model_network.clone())
    .managed_settings(managed)
    .host_changes(&own_settings_on_disk(config), config)
    .plugins(assembly.plugins)
    .host_libraries(assembly.js_libs);
    if let Some(customize) = assembly.customize_session {
        pool = pool.session_customizer(customize);
    }
    pool = pool.mcp(assembly.mcp.resolve(config)?);
    let pool = pool.build();

    take_up_scenes(&pool, assembly.scenes, &assembly.extra_scenes).await?;
    take_up_plugins(&pool, &assembly.host_plugins).await?;

    // Backgrounded: a slow or unreachable server can never delay startup, and
    // a failure warns and emits `mcp_connect_failed` rather than aborting.
    pool.connect_mcp_servers_in_background();

    pool.start_janitor();
    #[cfg(feature = "watch")]
    pool.start_config_watcher();
    pool.start_scheduler();

    Ok(pool)
}

/// What the settings ask of modules and units this build does not include: a
/// warning for each section ignored, `Err` for one that cannot be.
fn check_unbuilt(settings: &settings::LoadedSettings) -> anyhow::Result<()> {
    for (section, module) in crate::modules::unassembled_settings(&settings.values) {
        tracing::warn!(
            section,
            module,
            "settings configure a module this build does not include; ignored"
        );
    }
    crate::units::check(settings)?;
    Ok(())
}

async fn take_up_scenes(
    pool: &SessionPool,
    scenes: Vec<Arc<SceneSpec>>,
    extra_scenes: &[String],
) -> anyhow::Result<()> {
    for scene in scenes {
        pool.register_scene(scene);
    }
    for extra in extra_scenes {
        if extra == pool.scene_id() {
            continue; // already active; not an error to repeat it
        }
        pool.activate_scene(extra)
            .await
            .map_err(|e| anyhow::anyhow!("scene `{extra}`: {e}"))?;
    }
    Ok(())
}

/// The host's own packages registered and every package taken up before
/// anything can create a session: a session built while this is still running
/// would be missing every plugin tool, with nothing to indicate why. A package
/// whose guard this build cannot run fails startup.
async fn take_up_plugins(pool: &SessionPool, host_plugins: &[PathBuf]) -> anyhow::Result<()> {
    register_host_plugins(pool, host_plugins).await?;
    pool.load_plugins().await;
    pool.refuse_unrunnable_guards()?;
    Ok(())
}

async fn register_host_plugins(pool: &SessionPool, dirs: &[PathBuf]) -> anyhow::Result<()> {
    if dirs.is_empty() {
        return Ok(());
    }
    if pool.plugin_status() != crate::plugins::PluginStatus::Enabled {
        warn!(
            count = dirs.len(),
            status = pool.plugin_status().as_str(),
            "plugins are off; the host's own plugin packages are not loaded"
        );
        return Ok(());
    }
    for dir in dirs {
        pool.register_host_plugin(dir)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    Ok(())
}

/// The daemon's own pair's settings as they are on disk, read the way
/// `load_daemon_config` read them — the `cli` layer included, the managed
/// layer not — so what differs from `config.settings` is what the host
/// changed afterwards.
fn own_settings_on_disk(config: &DaemonConfig) -> settings::LoadedSettings {
    let paths = &config.paths;
    crate::settings_source::read_pair(crate::settings_source::PairRead {
        global_root: paths.global_root(),
        scene_root: paths.config_root(),
        project: Some(&paths.project_root()),
        layout: &paths.layout(),
        scene: &config.settings.paths.scope,
        default_model: &config.settings.default_model,
        above: crate::settings_source::Above {
            cli: config.cli_settings.as_ref(),
            managed: None,
        },
    })
}

/// The managed settings file this pool reads — the one the config names,
/// which must exist, else the platform's — whether it must exist, and what is
/// in it. Settings that already carry a managed layer (an embedder's
/// `Tier::Managed` source) keep it when there is no file.
fn managed_settings(config: &DaemonConfig) -> crate::session_pool::ManagedSource {
    let (path, required) = match &config.managed_settings_path {
        Some(path) => (path.clone(), true),
        None => (config.paths.layout().managed_settings_file(), false),
    };
    let fallback = config.settings.managed.clone();
    let settings =
        crate::settings_source::read_managed(&path, required).or_else(|| fallback.clone());
    crate::session_pool::ManagedSource {
        path,
        required,
        settings,
        fallback,
    }
}

/// Whether the daemon's own pair's providers route and build, as its
/// sessions will see them: with the managed layer on top.
fn validate_task_router_config(
    settings: &settings::Settings,
    client: &Arc<dyn AnthropicClient>,
    relay: Option<&Arc<dyn base::interface::exec::Network>>,
) -> anyhow::Result<()> {
    let order = crate::model_router::check_routing(settings, client, relay)
        .map_err(|e| anyhow::anyhow!("the providers in settings do not route: {e}"))?;
    info!(?order, "model providers");
    Ok(())
}

/// The client of the provider the engine supplies when the settings define
/// none. Its key is looked up on its first call, not here: the built-in
/// provider routes only for a `(project, scene)` pair whose settings define
/// no provider, so a daemon whose pairs all define their own never asks for
/// a key it would not use.
fn default_anthropic_client(
    host: Option<Arc<dyn CredentialSource>>,
    layout: &base::paths::Layout,
) -> anyhow::Result<Arc<dyn AnthropicClient>> {
    let base = match std::env::var("ANTHROPIC_BASE_URL").ok() {
        Some(mut url) => {
            // Ensure trailing slash so Url::join appends instead of replacing
            if !url.ends_with('/') {
                url.push('/');
            }
            let url = url::Url::parse(&url)
                .map_err(|e| anyhow::anyhow!("invalid ANTHROPIC_BASE_URL: {e}"))?;
            model::client::messages_url(&url)
                .map_err(|e| anyhow::anyhow!("invalid ANTHROPIC_BASE_URL: {e}"))?;
            Some(url)
        }
        None => None,
    };
    let user_agent = layout.user_agent();
    Ok(Arc::new(KeyedOnUse::new(move || {
        keyed_default_client(host.as_deref(), base.clone(), &user_agent)
    })))
}

/// Keyed from the environment, else from the host's source, asked for
/// provider `"default"`. With no key anywhere (an empty one counts as none)
/// it is a [`NoCredentialsClient`]: a turn that reaches the default provider
/// fails with `no_credentials` before anything is sent.
fn keyed_default_client(
    host: Option<&dyn CredentialSource>,
    base: Option<url::Url>,
    user_agent: &str,
) -> Built {
    let none = base::provider::ProviderConfig::default();
    let api_key = base::interface::credentials::EnvCredentials::anthropic()
        .api_key("default", &none)
        .or_else(|env| match host {
            Some(host) => host.api_key("default", &none),
            None => Err(env),
        })
        .ok()
        .map(|key| key.expose().to_string())
        .filter(|key| !key.is_empty());
    let Some(api_key) = api_key else {
        warn!(
            "no ANTHROPIC_AUTH_TOKEN or ANTHROPIC_API_KEY, and the host supplied no \
             credentials: turns on the default provider will fail with no_credentials"
        );
        return Built::Keyless(Arc::new(NoCredentialsClient::new(NO_DEFAULT_KEY)));
    };
    let auth = AuthMode::ApiKey(api_key);
    let client = match base {
        Some(base) => HttpAnthropicClient::with_base(auth, base),
        None => HttpAnthropicClient::new(auth),
    };
    match client {
        Ok(client) => Built::Keyed(Arc::new(client.with_network(Arc::new(
            platform::LocalNetwork::default().with_user_agent(user_agent),
        )))),
        Err(e) => Built::Keyless(Arc::new(NoCredentialsClient::new(format!(
            "provider `default` cannot be reached: {e}"
        )))),
    }
}

const NO_DEFAULT_KEY: &str = "provider `default` has no API key: set ANTHROPIC_AUTH_TOKEN or \
    ANTHROPIC_API_KEY (any non-empty value for an ANTHROPIC_BASE_URL gateway that needs none), \
    configure a provider with `api_key_env` in settings, or have the host supply one through \
    its CredentialSource; the request was not sent";

enum Built {
    Keyed(Arc<dyn AnthropicClient>),
    Keyless(Arc<dyn AnthropicClient>),
}

/// A client built when it is first called. A keyed one is kept; a key-less
/// one serves only that call, so a key the host supplies later is picked up
/// without a restart.
struct KeyedOnUse(Arc<KeyedOnUseInner>);

struct KeyedOnUseInner {
    build: Box<dyn Fn() -> Built + Send + Sync>,
    keyed: std::sync::Mutex<Option<Arc<dyn AnthropicClient>>>,
}

impl KeyedOnUseInner {
    fn kept(&self) -> Option<Arc<dyn AnthropicClient>> {
        self.keyed.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Holds the lock while building, so calls that arrive together ask the
    /// credential source once.
    fn kept_or_built(&self) -> Arc<dyn AnthropicClient> {
        let mut keyed = self.keyed.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = &*keyed {
            return client.clone();
        }
        match (self.build)() {
            Built::Keyed(client) => {
                *keyed = Some(client.clone());
                client
            }
            Built::Keyless(client) => client,
        }
    }
}

impl KeyedOnUse {
    fn new(build: impl Fn() -> Built + Send + Sync + 'static) -> Self {
        Self(Arc::new(KeyedOnUseInner {
            build: Box::new(build),
            keyed: std::sync::Mutex::new(None),
        }))
    }

    /// Building asks a credential source, which may block on a keychain or
    /// its prompt, so it runs off the async workers.
    async fn client(&self) -> Arc<dyn AnthropicClient> {
        if let Some(client) = self.0.kept() {
            return client;
        }
        let inner = self.0.clone();
        match tokio::task::spawn_blocking(move || inner.kept_or_built()).await {
            Ok(client) => client,
            Err(e) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
            Err(_) => Arc::new(NoCredentialsClient::new(
                "the engine is shutting down; the request was not sent",
            )),
        }
    }
}

impl AnthropicClient for KeyedOnUse {
    fn stream_messages(&self, req: model::types::MessagesRequest) -> model::client::EventStream {
        use futures::StreamExt;
        let this = KeyedOnUse(self.0.clone());
        Box::pin(
            futures::stream::once(async move { this.client().await.stream_messages(req) })
                .flatten(),
        )
    }

    fn count_tokens<'a>(
        &'a self,
        req: &'a model::types::MessagesRequest,
    ) -> model::client::CountFuture<'a> {
        Box::pin(async move { self.client().await.count_tokens(req).await })
    }
}

/// Transcripts under the global root, or in their projects where `location`
/// (else `app.history`) and the project's trust say.
///
/// `None` — logged, not fatal — when the store cannot be opened: a daemon
/// that runs without persistence is degraded, and one that refuses to start
/// is unavailable.
async fn default_history_store(
    settings: &settings::LoadedSettings,
    cwd: &std::path::Path,
    location: Option<settings::HistoryLocation>,
) -> Option<Arc<dyn history::store::HistoryStore>> {
    let global_dir = &settings.paths.global_data_dir;
    let projects = crate::project_history::ProjectHistoryPolicy::new(
        location.unwrap_or(settings.values.app.history),
        settings.paths.layout.clone(),
        global_dir.clone(),
        settings.cli_layer.clone(),
        settings.managed.clone(),
    );
    let roots = history::path::HistoryRoots::under(global_dir);
    match history::store::JsonlHistoryStore::with_roots(cwd, roots).await {
        Ok(store) => Some(Arc::new(store.with_project_history(Arc::new(projects)))),
        Err(e) => {
            warn!(error = %e, "failed to initialize session history store; sessions will be in-memory only for this run");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;
    use model::mock::MockAnthropicClient;
    use model::types::MessagesRequest;
    use std::sync::atomic::{AtomicUsize, Ordering};

    async fn call(
        client: &KeyedOnUse,
    ) -> Vec<Result<model::stream::StreamEvent, model::error::AnthropicError>> {
        client
            .stream_messages(MessagesRequest::minimal("m", "u"))
            .collect()
            .await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_keyed_client_is_built_on_the_first_call_and_kept() {
        let builds = Arc::new(AtomicUsize::new(0));
        let mock = Arc::new(MockAnthropicClient::new());
        mock.push_text("one");
        mock.push_text("two");
        let client = KeyedOnUse::new({
            let (builds, mock) = (builds.clone(), mock.clone());
            move || {
                builds.fetch_add(1, Ordering::SeqCst);
                Built::Keyed(mock.clone())
            }
        });
        assert_eq!(builds.load(Ordering::SeqCst), 0);

        let (first, second) = (call(&client).await, call(&client).await);
        client
            .count_tokens(&MessagesRequest::minimal("m", "u"))
            .await
            .unwrap();

        assert!(first.iter().chain(&second).all(Result::is_ok));
        assert_eq!(mock.calls(), 2);
        assert_eq!(builds.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_key_that_arrives_after_a_keyless_call_is_picked_up() {
        let builds = Arc::new(AtomicUsize::new(0));
        let mock = Arc::new(MockAnthropicClient::new());
        mock.push_text("keyed");
        let client = KeyedOnUse::new({
            let (builds, mock) = (builds.clone(), mock.clone());
            move || match builds.fetch_add(1, Ordering::SeqCst) {
                0 => Built::Keyless(Arc::new(NoCredentialsClient::new("no key yet"))),
                _ => Built::Keyed(mock.clone()),
            }
        });

        let keyless = call(&client).await;
        assert!(matches!(
            keyless.as_slice(),
            [Err(model::error::AnthropicError::NoCredentials(_))]
        ));
        let keyed = call(&client).await;
        assert!(keyed.iter().all(Result::is_ok), "{keyed:?}");
        call(&client).await;

        assert_eq!(builds.load(Ordering::SeqCst), 2);
        assert_eq!(mock.calls(), 2);
    }
}
