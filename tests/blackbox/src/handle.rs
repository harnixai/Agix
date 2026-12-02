//! A running daemon, and the connection to it.
//!
//! What a scenario needs from a daemon is a socket to talk to. How that
//! daemon came to exist is this module's business and nobody else's, which is
//! what lets one case run against a server built in this process and against
//! a spawned `agixd` without knowing which it got.
//!
//! The in-process build goes through `load_daemon_config` and
//! `daemon::assemble::pool` — the same two calls `main.rs` makes — rather
//! than assembling a pool by hand: the settings merge, the path resolution,
//! the history layout and the startup steps are all things a daemon-level
//! test is supposed to be exercising, and a harness that shortcuts them
//! tests its own shortcut.
//!
//! It takes its paths as arguments where `main.rs` reads the environment.
//! That is not a shortcut but a requirement: environment variables belong to
//! the whole process, and several of these run at once in one test binary.
//! The spawned build uses the environment, because a child process has one of
//! its own — which is also why it is the only mode that can answer anything
//! about startup, discovery, exit, or a binary built with other features.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use daemon::config::{load_daemon_config, DaemonPaths, StaticDaemonPaths};
use daemon::{DaemonServer, SessionPool};
use model::client::{AnthropicClient, AuthMode, HttpAnthropicClient};
use rpc_client::DaemonRpcClient;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::world::World;
use crate::ModelEndpoint;

/// Where the daemon under test lives.
///
/// The difference is not meant to be visible to a scenario. Where it is —
/// carriers, startup, discovery, exit — that is the point of having two.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    InProcess,
    Spawned,
}

pub struct DaemonOptions {
    pub mode: Mode,
    pub scene: String,
    /// The daemon's own working directory — the project a session gets when
    /// `session.create` names none.
    pub project: PathBuf,
    pub session_cap: usize,
    pub prompt_timeout: Duration,
    /// The discovery entry this daemon writes, in the modes that write one.
    pub instance: String,
    /// Which `agixd` to spawn. `None` takes the one built beside this
    /// test; a carrier case names another.
    pub binary: Option<PathBuf>,
    /// Extra arguments for a spawned daemon. Ignored in this process, which
    /// has no command line to put them on.
    pub extra_args: Vec<String>,
    /// Environment variables set for a spawned daemon, over the ones it
    /// inherits — a secret an `mcp.servers` entry names by its variable,
    /// say. Ignored in this process, whose environment is every test's.
    pub env: Vec<(String, String)>,
    /// The MCP policy file to enforce in place of the machine's managed one:
    /// `--mcp-policy` for a spawned daemon, the same config field `main.rs`
    /// sets from it for one in this process.
    pub mcp_policy: Option<PathBuf>,
    /// What an embedder hands `daemon::Assembly` in Rust: its own scenes and
    /// plugins. Only in this process: a spawned daemon has no way to be given
    /// Rust code.
    pub host: Host,
}

/// The Rust a host builds into its daemon.
#[derive(Clone, Default)]
pub struct Host {
    /// Served beside the built-in scenes.
    pub scenes: Vec<Arc<base::interface::scene::SceneSpec>>,
    /// Added to every session the daemon builds.
    pub plugins: Vec<Arc<dyn runtime::plugin::Plugin>>,
}

impl DaemonOptions {
    pub fn new(project: PathBuf) -> Self {
        Self {
            mode: Mode::InProcess,
            scene: "code".to_string(),
            project,
            session_cap: 8,
            prompt_timeout: Duration::from_secs(10),
            instance: "harness".to_string(),
            binary: None,
            extra_args: Vec::new(),
            env: Vec::new(),
            mcp_policy: None,
            host: Host::default(),
        }
    }

    pub fn session_cap(mut self, cap: usize) -> Self {
        self.session_cap = cap;
        self
    }

    /// Whole seconds for a spawned daemon, which takes it on the command line.
    pub fn prompt_timeout(mut self, timeout: Duration) -> Self {
        self.prompt_timeout = timeout;
        self
    }

    pub fn mcp_policy(mut self, path: PathBuf) -> Self {
        self.mcp_policy = Some(path);
        self
    }

    /// Spawn this binary instead of the one beside the test. The carriers
    /// are compile-time features, so a case about one is a case about a
    /// different build — there is no way to ask for it at runtime.
    pub fn binary(mut self, path: PathBuf) -> Self {
        self.binary = Some(path);
        self.mode = Mode::Spawned;
        self
    }

    pub fn mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    pub fn scene(mut self, scene: &str) -> Self {
        self.scene = scene.to_string();
        self
    }

    pub fn arg(mut self, arg: impl Into<String>) -> Self {
        self.extra_args.push(arg.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    pub fn host(mut self, host: Host) -> Self {
        self.host = host;
        self
    }
}

pub struct Daemon {
    socket: PathBuf,
    running: Running,
}

enum Running {
    InProcess {
        pool: Option<Arc<SessionPool>>,
        cancel: CancellationToken,
        serving: Option<JoinHandle<anyhow::Result<()>>>,
    },
    Spawned {
        child: tokio::process::Child,
        stderr: PathBuf,
    },
}

impl Daemon {
    pub async fn start(
        world: &World,
        provider: &dyn ModelEndpoint,
        opts: DaemonOptions,
    ) -> anyhow::Result<Self> {
        match opts.mode {
            Mode::InProcess => Self::start_in_process(world, provider, opts).await,
            Mode::Spawned => Self::start_spawned(world, provider, opts).await,
        }
    }

    async fn start_in_process(
        world: &World,
        provider: &dyn ModelEndpoint,
        opts: DaemonOptions,
    ) -> anyhow::Result<Self> {
        let paths =
            StaticDaemonPaths::with_project(world.config_root(&opts.scene), opts.project.clone())
                .with_global(world.global_root());
        std::fs::create_dir_all(paths.config_root())?;

        let socket = world.socket();
        let config = load_daemon_config(
            provider.model(),
            Some(serde_json::json!({
                "permissions": {"prompt_timeout_secs": opts.prompt_timeout.as_secs()}
            })),
            Some(&socket),
            &opts.scene,
            &paths,
        );

        let client: Arc<dyn AnthropicClient> = Arc::new(HttpAnthropicClient::with_base(
            AuthMode::ApiKey("harness".to_string()),
            provider.base_url(),
        )?);

        let mut registry = scene::SceneRegistry::new();
        registry.register_builtin(&Default::default());
        let agent_scene = registry
            .resolve(&opts.scene)
            .ok_or_else(|| anyhow::anyhow!("unknown scene `{}`", opts.scene))?;

        let mut config = config;
        config.settings.values.app.session_cap = opts.session_cap;
        config.mcp_policy_path = opts.mcp_policy.clone();

        // The same entry point `main.rs` uses, for the same reason a scenario
        // exists: a harness that assembled its own pool would be testing its
        // own assembly. Only the three things a spawned daemon would take
        // from its own process differ here — the project it serves, the model
        // it talks to, and how long an unanswered prompt may block.
        let pool = daemon::assemble::pool(
            &config,
            agent_scene,
            daemon::Assembly {
                cwd: Some(opts.project.clone()),
                model_client: Some(client),
                credentials: Some(crate::stub_credentials().0),
                extra_scenes: opts.host.scenes.iter().map(|s| s.id.clone()).collect(),
                scenes: opts.host.scenes.clone(),
                plugins: opts.host.plugins.clone(),
                ..Default::default()
            },
        )
        .await?;

        let cancel = CancellationToken::new();
        let server = Arc::new(DaemonServer::new(pool.clone(), cancel.clone()));

        let serving = {
            let socket = socket.clone();
            tokio::spawn(async move { server.serve_unix(&socket).await })
        };

        let mut daemon = Self {
            socket,
            running: Running::InProcess {
                pool: Some(pool),
                cancel,
                serving: Some(serving),
            },
        };
        daemon.wait_until_answering().await?;
        Ok(daemon)
    }

    async fn start_spawned(
        world: &World,
        provider: &dyn ModelEndpoint,
        opts: DaemonOptions,
    ) -> anyhow::Result<Self> {
        anyhow::ensure!(
            opts.host.scenes.is_empty() && opts.host.plugins.is_empty(),
            "a host's own scenes and plugins reach only a daemon built in this process"
        );
        let (mut cmd, socket, stderr_path) = spawn_command(world, provider, &opts).await?;
        let child = cmd.spawn()?;
        let mut daemon = Self {
            socket,
            running: Running::Spawned {
                child,
                stderr: stderr_path,
            },
        };
        daemon.wait_until_answering().await?;
        Ok(daemon)
    }

    /// Start a daemon that is expected not to stay up, and report how it
    /// ended. The refusals worth testing — a network listener with no token,
    /// a `scripts` section in a build with no script engine — are all
    /// startup failures, and a harness that only knows how to wait for a
    /// healthy daemon cannot observe any of them.
    pub async fn spawn_and_wait(
        world: &World,
        provider: &dyn ModelEndpoint,
        opts: DaemonOptions,
        timeout: Duration,
    ) -> anyhow::Result<(std::process::ExitStatus, String)> {
        let (mut cmd, _socket, stderr_path) = spawn_command(world, provider, &opts).await?;
        let mut child = cmd.spawn()?;
        let status = match tokio::time::timeout(timeout, child.wait()).await {
            Ok(status) => status?,
            Err(_) => {
                let _ = child.kill().await;
                anyhow::bail!(
                    "daemon was still running after {timeout:?}; it was expected to refuse to start"
                )
            }
        };
        Ok((
            status,
            std::fs::read_to_string(&stderr_path).unwrap_or_default(),
        ))
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// What a spawned daemon wrote to stderr — empty for an in-process one,
    /// which has no separate stream to write to.
    pub fn stderr(&self) -> String {
        match &self.running {
            Running::Spawned { stderr, .. } => std::fs::read_to_string(stderr).unwrap_or_default(),
            Running::InProcess { .. } => String::new(),
        }
    }

    /// A spawned daemon's process id — `None` for one in this process, whose
    /// CPU and memory cannot be told apart from the harness's.
    pub fn pid(&self) -> Option<u32> {
        match &self.running {
            Running::Spawned { child, .. } => child.id(),
            Running::InProcess { .. } => None,
        }
    }

    /// The session pool of a daemon in this process, for the knobs only an
    /// embedder has (how long a sign-in may take, say); `None` when spawned.
    pub fn pool(&self) -> Option<&Arc<SessionPool>> {
        match &self.running {
            Running::InProcess { pool, .. } => pool.as_ref(),
            Running::Spawned { .. } => None,
        }
    }

    pub async fn connect(&self) -> anyhow::Result<DaemonRpcClient> {
        DaemonRpcClient::connect(&self.socket).await
    }

    /// Wait for the daemon to exit on its own — after `daemon.shutdown`, say.
    /// `None` means it was still running when the wait ran out.
    pub async fn wait_for_exit(&mut self, timeout: Duration) -> Option<std::process::ExitStatus> {
        match &mut self.running {
            Running::Spawned { child, .. } => {
                tokio::time::timeout(timeout, child.wait()).await.ok()?.ok()
            }
            // Nothing to exit: the server is a task in this process, and
            // `daemon.shutdown` cancels it rather than ending anything.
            Running::InProcess { .. } => None,
        }
    }

    /// `SIGKILL` a spawned daemon: no shutdown, no hooks, no `Drop` — what a
    /// crash the panic hook never saw looks like from outside.
    pub async fn kill(&mut self) {
        if let Running::Spawned { child, .. } = &mut self.running {
            let _ = child.kill().await;
        }
    }

    pub async fn stop(mut self) {
        self.halt().await;
    }

    /// [`stop`](Self::stop) a spawned daemon, reaping it here rather than
    /// through tokio for what the kernel counted against it over its whole
    /// life — start-up included. `None` for one in this process, which has
    /// nothing of its own to count.
    pub async fn stop_and_count(self) -> Option<crate::Spent> {
        let Running::Spawned { child, .. } = self.running else {
            return None;
        };
        let pid = child.id()?;
        if let Ok(mut client) = DaemonRpcClient::connect(&self.socket).await {
            let _ = client.daemon_shutdown().await;
        }
        // Reaped below, so tokio must neither wait for it nor kill the pid
        // on drop, when the number may already be someone else's.
        std::mem::forget(child);
        let reaped =
            tokio::task::spawn_blocking(move || crate::reap(pid, Duration::from_secs(5))).await;
        Some(reaped.ok()?.ok()?.spent)
    }

    /// [`stop`](Self::stop), for a holder that starts another in its place.
    pub async fn halt(&mut self) {
        match &mut self.running {
            Running::InProcess {
                pool,
                cancel,
                serving,
            } => {
                // The pool goes with the server: a restart in the same world
                // must not find the old one still holding its sessions.
                pool.take();
                cancel.cancel();
                // Waited for, not just aborted: until the task is dropped its
                // listener still answers, and the next daemon's bind refuses
                // a socket something answers on.
                if let Some(task) = serving.take() {
                    task.abort();
                    let _ = task.await;
                }
            }
            Running::Spawned { child, .. } => {
                // Ask first: the daemon removes its lock and discovery entry
                // on the way out, and a killed one leaves both behind, which
                // the next case in the same world would then read.
                if let Ok(mut client) = DaemonRpcClient::connect(&self.socket).await {
                    let _ = client.daemon_shutdown().await;
                }
                if tokio::time::timeout(Duration::from_secs(5), child.wait())
                    .await
                    .is_err()
                {
                    let _ = child.kill().await;
                }
            }
        }
    }

    /// Connected and answering, not merely listening. A spawned daemon has a
    /// socket well before it has a session pool, and a case that raced it
    /// would fail somewhere unrelated to what it was testing.
    async fn wait_until_answering(&mut self) -> anyhow::Result<()> {
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        loop {
            if let Ok(mut client) = DaemonRpcClient::connect(&self.socket).await {
                if let Ok(resp) = client.call("daemon.ping", serde_json::Value::Null).await {
                    if resp.error.is_none() {
                        return Ok(());
                    }
                }
            }
            // A daemon that has exited, or a server task that has ended, will
            // never answer, and why is in its stderr or the task's result
            // rather than in a timeout two minutes from now.
            match &mut self.running {
                Running::Spawned { child, .. } => {
                    if let Ok(Some(status)) = child.try_wait() {
                        anyhow::bail!("daemon exited during startup ({status})\n{}", self.stderr());
                    }
                }
                Running::InProcess { serving, .. } => {
                    if let Some(ended) = serving.take_if(|task| task.is_finished()) {
                        let why = match ended.await {
                            Ok(Ok(())) => "it returned without an error".to_string(),
                            Ok(Err(e)) => format!("{e:#}"),
                            Err(e) => e.to_string(),
                        };
                        anyhow::bail!(
                            "server on {} stopped during startup: {why}",
                            self.socket.display()
                        );
                    }
                }
            }
            if std::time::Instant::now() > deadline {
                anyhow::bail!(
                    "daemon never answered on {}\nstderr:\n{}",
                    self.socket.display(),
                    self.stderr()
                );
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

type SpawnPlan = (tokio::process::Command, PathBuf, PathBuf);

/// The command line and environment a spawned daemon gets. Everything the
/// in-process build receives as an argument is passed here instead, which is
/// the whole difference between the two modes.
async fn spawn_command(
    world: &World,
    provider: &dyn ModelEndpoint,
    opts: &DaemonOptions,
) -> anyhow::Result<SpawnPlan> {
    std::fs::create_dir_all(world.config_root(&opts.scene))?;
    let socket = world.socket();
    let stderr_path = world.root().join(format!("{}.stderr", opts.instance));
    let stderr = std::fs::File::create(&stderr_path)?;

    let binary = match &opts.binary {
        Some(path) => path.clone(),
        None => daemon_binary()?,
    };
    let mut cmd = tokio::process::Command::new(binary);
    cmd.arg("--socket")
        .arg(&socket)
        .arg("--scene")
        .arg(&opts.scene)
        .arg("--instance")
        .arg(&opts.instance)
        .arg("--model")
        .arg(provider.model())
        .arg("--session-cap")
        .arg(opts.session_cap.to_string())
        .arg("--permission-prompt-timeout")
        .arg(opts.prompt_timeout.as_secs().to_string());
    if let Some(policy) = &opts.mcp_policy {
        cmd.arg("--mcp-policy").arg(policy);
    }
    cmd.args(&opts.extra_args)
        .current_dir(&opts.project)
        .env("HOME", world.home())
        .env("AGIX_CONFIG_HOME", world.global_root())
        .env("ANTHROPIC_BASE_URL", provider.base_url().as_str())
        .env("ANTHROPIC_AUTH_TOKEN", "harness")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("AGIX_DAEMON_TOKEN")
        .envs(opts.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr))
        // A panicking case must not leave a daemon behind holding the socket
        // the next one will try to bind.
        .kill_on_drop(true);

    Ok((cmd, socket, stderr_path))
}

/// The `agixd` to spawn.
///
/// `AGIX_TEST_DAEMON_BIN` first, because the carrier matrix is exactly the
/// case where the binary under test is *not* the one this test binary was
/// built alongside. Otherwise the nearest `agixd` in or above the test
/// executable's directory: cargo puts test executables in `deps/` or, with a
/// separate build directory, deeper under `build/`, and the daemon above them.
pub fn daemon_binary() -> anyhow::Result<PathBuf> {
    if let Ok(path) = std::env::var("AGIX_TEST_DAEMON_BIN") {
        let path = PathBuf::from(path);
        anyhow::ensure!(
            path.exists(),
            "AGIX_TEST_DAEMON_BIN points at {}, which does not exist",
            path.display()
        );
        return Ok(path);
    }

    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| anyhow::anyhow!("test executable has no directory"))?;
    dir.ancestors()
        .map(|d| d.join("agixd"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no daemon binary next to {} or above it — build one with `cargo build -p \
                 agixd`, or point AGIX_TEST_DAEMON_BIN at the one to test",
                dir.display()
            )
        })
}

/// A daemon built with features this test binary was not built with.
///
/// It cannot be found by looking beside the test executable: both builds
/// produce a binary called `agixd`, so the second one has to be built
/// into a target directory of its own and named here. CI does that; a
/// developer running these by hand is told how.
pub fn alternate_daemon_binary(var: &str, how_to_build: &str) -> anyhow::Result<PathBuf> {
    let path = std::env::var(var).map_err(|_| {
        anyhow::anyhow!(
            "{var} is not set, so there is no daemon to run this against.\n\
             Build one and point at it:\n  {how_to_build}"
        )
    })?;
    let path = PathBuf::from(path);
    anyhow::ensure!(
        path.exists(),
        "{var} points at {}, which does not exist",
        path.display()
    );
    Ok(path)
}
