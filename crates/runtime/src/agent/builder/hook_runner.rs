//! What a session's own hooks are built from (`HookSession`), and the ambient
//! fields every hook payload of the session starts from.

use super::*;
use base::context::Session;
use base::interface::hooks::HookSession;

/// The session's hooks configuration, where its command hooks find a bare
/// script name (project > user > global `hooks/`), and the executors behind
/// `"type": "prompt"` / `"type": "agent"` hooks (`crate::hook_executors`).
pub(in crate::agent) fn hook_session(
    session_config: &settings::SessionConfig,
    model: Arc<dyn Model>,
    delegator: Arc<dyn base::interface::delegate::Delegator>,
    session_id: String,
    exec: (
        Arc<dyn base::interface::exec::Process>,
        Arc<dyn base::interface::exec::Network>,
    ),
    telemetry: Arc<dyn TelemetrySink>,
    wake: Option<mpsc::UnboundedReceiver<()>>,
) -> HookSession {
    let settings = session_config.settings();
    // An untrusted project's hooks config is already gone from `settings`;
    // its `hooks/` directory goes too, or a user hook naming a script would
    // run the project's file of that name.
    let project_untrusted = settings.trust().is_untrusted();
    let dirs = settings.paths.config_paths();
    let project_hooks = dirs.project_hooks_dir().filter(|_| !project_untrusted);
    let search_dirs: Vec<_> = project_hooks
        .into_iter()
        .chain([dirs.user_hooks_dir(), dirs.global_hooks_dir()])
        .collect();
    let prompts = Arc::new(crate::hook_executors::ModelPromptHookExecutor::new(
        model,
        session_config.model_name().to_string(),
        settings.values.model.max_tokens,
        Some(session_id.clone()),
    ));
    HookSession {
        session_id,
        config: settings.values.hooks.clone(),
        search_dirs,
        project_untrusted,
        process: exec.0,
        network: exec.1,
        prompts,
        agents: agent_hook_executor(session_config, delegator),
        telemetry,
        wake,
    }
}

fn agent_hook_executor(
    session_config: &settings::SessionConfig,
    delegator: Arc<dyn base::interface::delegate::Delegator>,
) -> Arc<crate::hook_executors::DelegatorHookExecutor> {
    let settings = session_config.settings();
    let cwd = session_config.working_dir().to_path_buf();
    let project = settings.paths.project_root().map(Into::into);
    Arc::new(
        crate::hook_executors::DelegatorHookExecutor::new(delegator, cwd)
            .in_worktrees_of(project, settings.paths.layout.clone()),
    )
}

/// The session's id, cwd, depth, permission mode and open turn, read each
/// time a payload is built. Holds the state weakly: the closure lives in tasks
/// and watchers that must not keep the session alive.
pub(in crate::agent) fn hook_ambient(
    session_id: String,
    cwd: String,
    depth: u32,
    state: Arc<session_state::SessionState>,
    open_turn: crate::turn::OpenTurn,
) -> HookAmbient {
    let state = Arc::downgrade(&state);
    Arc::new(move || {
        let mode = state
            .upgrade()
            .map(|s| crate::turn::hook_permission_mode(s.permission_mode()))
            .unwrap_or_else(|| "default".into());
        HookInput::lifecycle(String::new(), session_id.clone(), cwd.clone(), mode)
            .with_depth(depth)
            .spending_into(open_turn.side_call_node())
    })
}
