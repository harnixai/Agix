//! Phases 4, 6 and 8: hooks, session state and events, wired before any module runs.

use super::*;

impl Builder {
    pub(super) fn wire_hooks(
        &mut self,
        r: &Resolved,
        session: &Transcript,
        exec: &base::interface::exec::ExecProviders,
    ) -> Result<HookWiring, EngineError> {
        let session_config = &r.session_config;
        let delegator = crate::module::LateDelegator::default();
        let session_ended = CancellationToken::new();
        let mut task_wake = None;
        let hooks = match (self.ext.hooks.take(), self.ext.hooks_factory.take()) {
            // Hooks handed in belong to a session above this one, which wired
            // their wake channel already; taking it over would move every
            // rewake of the tree onto this session's tasks.
            (Some(shared), _) => shared,
            (None, Some(factory)) => {
                let wake = tokio::runtime::Handle::try_current().is_ok().then(|| {
                    let (tx, rx) = mpsc::unbounded_channel();
                    task_wake = Some(tx);
                    rx
                });
                let model = r.side.decorate(
                    crate::side_model::SideSource::Own(r.model.clone()),
                    crate::side_model::SideSpend::Caller,
                );
                factory.build(hook_session(
                    session_config,
                    model,
                    Arc::new(delegator.clone()),
                    session.session_id_str().to_string(),
                    hook_exec(
                        exec,
                        self.host.exec.is_some(),
                        &session_config.settings().paths.layout,
                    ),
                    r.telemetry.clone(),
                    wake,
                ))
            }
            (None, None)
                if base::interface::hooks::configures_hooks(
                    session_config.settings().values.hooks.as_ref(),
                ) =>
            {
                return Err(EngineError::Internal(
                    "settings configure `hooks`, but this engine was given no hooks \
                     implementation (the `hooks` unit is not built); without one they would \
                     never run"
                        .into(),
                ))
            }
            (None, None) => Arc::new(base::interface::hooks::NoHooks),
        };
        Ok(HookWiring {
            delegator,
            session_ended,
            hooks,
            task_wake,
        })
    }

    pub(super) fn engine_config(
        &self,
        session_config: &settings::SessionConfig,
        scene: &SceneSpec,
        session_id: &str,
    ) -> Arc<base::context::EngineConfig> {
        let settings = session_config.settings();
        Arc::new({
            let mut c = session_config.engine_config();
            let paths = settings.paths.config_paths();
            c.tool_results.dir = self.spec.tool_results_dir.clone().or_else(|| {
                (self.spec.agent_depth == 0 && paths.local_data_dir.is_absolute())
                    .then(|| paths.tool_results_dir(session_id))
            });
            c.path_style = settings
                .values
                .prompt
                .path_style
                .unwrap_or(scene.path_style);
            c.deferred_tools = Arc::new(
                scene
                    .tools
                    .deferred
                    .iter()
                    // `ToolSearch` is the only way back to a deferred schema; a host
                    // that bound an output schema wants `StructuredOutput` whole.
                    .filter(|n| *n != "ToolSearch")
                    .filter(|n| *n != "StructuredOutput" || self.spec.output_schema.is_none())
                    .cloned()
                    .chain(
                        self.spec
                            .host_tools
                            .iter()
                            .filter(|d| d.deferred)
                            .map(|d| d.name.clone()),
                    )
                    .collect(),
            );
            c
        })
    }

    pub(super) fn config_and_exec(
        &self,
        session_config: &settings::SessionConfig,
        scene: &SceneSpec,
        session_id: &str,
    ) -> Result<
        (
            Arc<base::context::EngineConfig>,
            base::interface::exec::ExecProviders,
        ),
        EngineError,
    > {
        let config = self.engine_config(session_config, scene, session_id);
        let exec = match (&self.host.exec, &self.spec.process_groups) {
            (Some(_), Some(_)) => Err(EngineError::Internal(
                "Builder::exec and Builder::process_groups are both set; record groups in \
                 the providers you pass (platform::local_providers_with_ledger)"
                    .into(),
            )),
            (Some(exec), None) => Ok(exec.clone()),
            (None, groups) => Ok(crate::exec::providers_for(&config, groups.as_ref())),
        }?;
        Ok((config, exec))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn wire_session_state(
        &self,
        session_config: &settings::SessionConfig,
        config: &Arc<base::context::EngineConfig>,
        attended: bool,
        session: &Transcript,
        hooks: &Arc<dyn Hooks>,
        instruction_files: &[PathBuf],
        exec: base::interface::exec::ExecProviders,
    ) -> Result<SessionWiring, EngineError> {
        let agent_depth = self.spec.agent_depth;
        // One `SessionState` per session, shared by every tool call: none of
        // its state works unless it survives from one call to the next.
        let settings = session_config.settings();
        prepare_scratchpad(&settings.paths.config_paths().scratchpad_dir());
        prepare_local_data_gitignore(&settings.paths);
        prepare_working_dir(session_config.workspace());
        let session_env = session_env(session_config, config, attended, &self.host.skill_dirs);
        let (session_state, generation, injected_state) = match self.spec.session_state.clone() {
            Some((state, generation)) => (state, generation, true),
            None => (Arc::new(session_state::SessionState::new()), 0, false),
        };
        let open_turn = crate::turn::OpenTurn::within(
            base::context::session::Session::ledger(session_state.as_ref())
                .spent
                .clone(),
        );
        let hook_ambient = hook_ambient(
            session.session_id_str().to_string(),
            session_config.working_dir().display().to_string(),
            agent_depth,
            session_state.clone(),
            open_turn.clone(),
        );

        // One watcher per session tree, started by its root: a delegate shares
        // the root's runner, and a watcher of its own would fire every
        // `FileChanged` once more for each sub-agent ever spawned. The files a
        // session loads as instructions are added when it loads them
        // (`inject_session_context`); the instruction file is known now.
        if agent_depth == 0 && hooks.has_hooks_for(HookEvent::FileChanged) {
            if let Err(e) = hooks.start_watching(instruction_files, hook_ambient.clone()) {
                tracing::warn!(error = %e, "failed to start FileChanged watcher");
            }
        }
        Ok(SessionWiring {
            state: session_state,
            generation,
            injected: injected_state,
            env: session_env,
            mode_ceiling: mode_ceiling(session_config),
            engine_git: Arc::new(crate::exec::engine_git_for(
                config,
                &exec,
                session.session_id_str(),
            )),
            exec,
            ambient: hook_ambient,
            open_turn,
        })
    }

    pub(super) fn wire_events(&mut self) -> EventWiring {
        let (primary_tx, event_rx) = mpsc::unbounded_channel();
        let event_tx = crate::event_bus::EventBus::with_sinks(
            primary_tx,
            std::mem::take(&mut self.ext.event_sinks),
        );
        // Created before the modules run, because a sub-agent's permission
        // prompts are registered in this same map — see
        // `agents::delegate::DelegateEnv::capture`.
        let pending_permissions: PendingPermissions =
            Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let pending_questions: crate::elicitation::PendingQuestions = Default::default();
        let pending_mcp: crate::elicitation::PendingMcpAnswers = Default::default();
        let pending_host_calls: crate::host_tools::PendingHostCalls = Default::default();
        let pending_host_progress: crate::host_tools::PendingHostProgress = Default::default();
        let host_calls = self.ext.host_calls.take().unwrap_or_else(|| {
            Arc::new(crate::host_tools::ChannelHostCalls::new(
                event_tx.clone(),
                pending_host_calls.clone(),
                pending_host_progress.clone(),
            ))
        });
        EventWiring {
            tx: event_tx,
            rx: event_rx,
            pending_permissions,
            pending_questions,
            pending_mcp,
            pending_host_calls,
            pending_host_progress,
            host_calls,
            host_tools: Default::default(),
        }
    }
}

/// Hooks run their commands on the session's process provider. Their HTTP
/// goes through the host's network when the host supplied the providers; the
/// session's own egress policy bounds where the model may reach, which is not
/// where an operator's hook endpoint (often `localhost`) may be.
fn hook_exec(
    exec: &base::interface::exec::ExecProviders,
    host_supplied: bool,
    layout: &base::paths::Layout,
) -> (
    Arc<dyn base::interface::exec::Process>,
    Arc<dyn base::interface::exec::Network>,
) {
    let network: Arc<dyn base::interface::exec::Network> = if host_supplied {
        exec.network.clone()
    } else {
        Arc::new(platform::LocalNetwork::default().with_user_agent(layout.user_agent()))
    };
    (exec.process.clone(), network)
}

pub(super) fn bind_tools(
    session_env: base::context::SessionEnv,
    ceiling: session_state::ModeCeiling,
    exec: &base::interface::exec::ExecProviders,
    generation: u64,
    tools: &Arc<InMemoryToolRegistry>,
    session_state: &Arc<session_state::SessionState>,
    injected_state: bool,
) -> session_state::EngineAttachment {
    let attachment = session_state::EngineAttachment::new(session_env, exec.clone(), generation)
        .with_tools(&(tools.clone() as Arc<dyn base::tool::ToolRegistry>))
        .with_mode_ceiling(ceiling);
    if !injected_state {
        session_state.attach(attachment.clone());
    }
    attachment
}

/// The widest mode plan mode may return the session to: any where clients
/// may loosen the settings, else the mode the session was decided to run in.
fn mode_ceiling(session_config: &settings::SessionConfig) -> session_state::ModeCeiling {
    let settings = session_config.settings();
    let widest = if settings.values.permissions.client_may_loosen {
        base::permission::PermissionMode::BypassPermissions
    } else {
        session_config.permission_mode()
    };
    session_state::ModeCeiling::new(widest, settings.bypass_disabled())
}

/// What this engine's settings and scene make of the session's env.
pub(super) fn session_env(
    session_config: &settings::SessionConfig,
    config: &base::context::EngineConfig,
    attended: bool,
    skill_dirs: &super::super::host::HostSkillDirs,
) -> base::context::SessionEnv {
    let settings = session_config.settings();
    let cwd = session_config.working_dir().to_path_buf();
    let resolve = |dir: &std::path::PathBuf| cwd.join(dir);
    let worktree_git = session_config.worktree_git();
    base::context::SessionEnv {
        additional_writable_dirs: settings
            .values
            .files
            .extra_dirs
            .iter()
            .map(resolve)
            .chain(config.sandbox.paths.state_working_dirs())
            .chain(
                worktree_git
                    .iter()
                    .flat_map(base::paths::WorktreeGit::writable),
            )
            .collect(),
        read_directories: settings
            .values
            .files
            .read_dirs_listed()
            .map(resolve)
            .chain(config.sandbox.paths.readable_state_root())
            .chain(worktree_git.map(|git| git.dir))
            .collect(),
        read_anywhere: settings.values.files.reads_anywhere(),
        cache_directories: settings.values.sandbox.cache_dirs.paths(&cwd),
        unattended: !attended,
        base_mode: config.permission_mode,
        skill_dirs: skill_dirs.readable.clone(),
        protected_dirs: skill_dirs.protected.clone(),
        refusal_rule_roots: session_config
            .worktree()
            .and(settings.paths.project_root())
            .map(std::path::Path::to_path_buf)
            .into_iter()
            .collect(),
        cwd,
    }
}

/// A session without a project works in a directory of its own, which has to
/// exist before its first command runs there.
pub(super) fn prepare_working_dir(workspace: &base::paths::Workspace) {
    if let base::paths::Workspace::Scratch(dir) = workspace {
        if dir.is_absolute() {
            let _ = std::fs::create_dir_all(dir);
        }
    }
}

/// The project directory's `.gitignore` keeps out what the session will
/// write there for this machine alone ([`base::paths::local_data_gitignore`]),
/// before any of it is written. Without a project the directory is the state
/// root, which no repository holds.
pub(super) fn prepare_local_data_gitignore(paths: &base::paths::PathSettings) {
    let dir = &paths.local_data_dir;
    if let Some(project) = paths.project_root().filter(|_| dir.is_absolute()) {
        base::paths::ensure_project_data_gitignore(dir, project);
    }
}

/// The prompt tells the model the scratchpad is there to write into, so it
/// has to exist before a shell redirect into it; its `.gitignore` keeps it out
/// of the project's git status. A relative `local_data_dir` (tests, embedders
/// that never set `paths`) would land in the process's working directory, so
/// nothing is created then.
pub(super) fn prepare_scratchpad(dir: &std::path::Path) {
    if !dir.is_absolute() || dir.is_dir() {
        return;
    }
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::fs::write(dir.join(".gitignore"), "*\n");
    }
}
