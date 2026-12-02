//! 池操作失败的唯一错误类型 `PoolError`。变体按领域含义划分，不带错误码；
//! 错误码和 `error.data` 的形状由 `server/errors.rs` 一处决定。`Display` 就是
//! 线上的 `message`。

use base::event::{FailureKind, TurnFailure};
use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PoolError {
    #[error("{0}")]
    InvalidRequest(String),
    /// An answer to an MCP server's form that the form's schema refuses; the
    /// question is still open.
    #[error("the answer does not fit the server's requested schema: {}", .problems.join("; "))]
    AnswerOutsideSchema { problems: Vec<String> },
    /// Fields of the session's `options` that cannot stand, which reading
    /// them could not tell: a host tool named like one the session has, an
    /// output schema whose tool the scene denies.
    #[error("options that do not read: {}", InvalidOption::fields(.0))]
    InvalidOptions(Vec<InvalidOption>),
    #[error("{message}")]
    SessionNotFound { session_id: String, message: String },
    /// The recording read was started over since the caller's last read.
    #[error("the recording was started over; its generation is now {generation}")]
    RecordingRestarted { generation: u64 },
    #[error("{}", .0.message)]
    SessionBusy(Busy),
    #[error("unknown scene: {scene}")]
    SceneNotFound { scene: String },
    #[error("scene is not active on this daemon: {scene}")]
    SceneNotActive { scene: String },
    #[error("scene `{scene}` was not added by scene.register")]
    SceneNotRegistered { scene: String },
    #[error("scene mismatch")]
    SceneMismatch {
        session_id: String,
        recorded: String,
        requested: String,
    },
    #[error("scene {scene} has active sessions: {}", .sessions.join(", "))]
    SceneHasActiveSessions {
        scene: String,
        sessions: Vec<String>,
    },
    #[error("project_root does not exist or is not a directory: {}", .path.display())]
    ProjectNotFound { path: PathBuf },
    #[error("scene `{scene}` requires a project; pass project_root")]
    ProjectRequired { scene: String },
    #[error("{0}")]
    ProjectUntrusted(String),
    #[error("sidechain session already ran to completion")]
    SidechainTerminal {
        session_id: String,
        parent_session_id: Option<String>,
        final_state: history::entry::SessionEndState,
    },
    #[error("session `{session_id}` has no task `{task_id}`")]
    TaskNotFound { session_id: String, task_id: String },
    #[error("from_byte is past the end of task `{task_id}`'s output; next_byte is {next_byte}")]
    OutputOutOfRange { task_id: String, next_byte: u64 },
    #[error("{0}")]
    TaskLimit(String),
    /// The session's spawner cannot start a sub-agent on a host's behalf.
    #[error("{0}")]
    SpawnUnsupported(String),
    #[error("{0}")]
    Engine(TurnFailure),
    #[error("{0}")]
    McpServerDenied(String),
    #[error("{0}")]
    McpAuthFailed(String),
    /// A server a host asked to call that is in no state to be called;
    /// `state` is what `mcp.status` says of it.
    #[error("MCP server `{server}` cannot be called: it is {}{}", super::McpServerState::name(*.state), .error.as_deref().map(|e| format!(" ({e})")).unwrap_or_default())]
    McpServerUnavailable {
        server: String,
        state: super::McpServerState,
        error: Option<String>,
    },
    #[error("plugin subsystem unavailable ({status})")]
    PluginsDisabled { status: &'static str },
    #[error("`{method}` belongs to the `{module}` module, which this build does not include")]
    ModuleNotCompiled {
        method: String,
        module: &'static str,
    },
    /// A request field only a unit this build does not include can honour.
    #[error("`{field}` needs the `{unit}` unit, which this build does not include")]
    UnitNotBuilt { unit: &'static str, field: String },
    /// Files a rewind cannot restore as asked; nothing was changed.
    #[error("{} file(s) cannot be restored as asked; nothing was changed", .0.len())]
    RewindPrecondition(Vec<runtime::agent::RewindIssue>),
    #[error("the rewind failed at {}: {}", .0.failed.path, .0.failed.error)]
    RewindFailed(Box<runtime::agent::RewindFailure>),
    /// `session.import` with `keep_ids`: a session of the archive already
    /// exists here; `session.create` with a `session_id` that is a session
    /// of another scene, project or kind, or asked for with options other
    /// than the ones it was created with, which `existing` describes.
    #[error("session `{session_id}` already exists; nothing was written")]
    SessionExists {
        session_id: String,
        existing: Option<super::ExistingSession>,
    },
    /// `exec.run`: the command was not started — the sandbox cannot hold it
    /// and the request does not allow that, or the managed layer refuses it.
    #[error("{0}")]
    ExecRefused(String),
    /// A settings directory another process held for as long as the engine
    /// waits; nothing was written.
    #[error("{0}")]
    SettingsLocked(String),
    /// `if_revision` names a revision the tier no longer has; nothing was
    /// written.
    #[error(
        "the tier changed since revision was read; it is now {revision}, and nothing was written"
    )]
    SettingsConflict { revision: String },
    /// Keys of a settings write that cannot be written; nothing was.
    /// `untrusted_only`: each is refused only because the project is not
    /// trusted.
    #[error("nothing was written: {}", super::settings::rejected_summary(.rejected))]
    SettingsRejected {
        untrusted_only: bool,
        rejected: Vec<super::SettingRejected>,
    },
    /// A provider endpoint that does not list its models.
    #[error("{0}")]
    ModelsUnsupported(String),
    #[error("{0}")]
    Internal(String),
}

/// One field of `options` that cannot stand, as `error.data.invalid_options`
/// lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct InvalidOption {
    pub field: String,
    pub error: String,
}

impl InvalidOption {
    pub fn new(field: impl Into<String>, error: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            error: error.into(),
        }
    }

    fn fields(all: &[Self]) -> String {
        all.iter()
            .map(|o| o.field.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

impl PoolError {
    pub(crate) fn session_not_found(session_id: &str) -> Self {
        Self::session_gone(session_id, format!("session not found: {session_id}"))
    }

    pub(crate) fn no_session(session_id: &str) -> Self {
        Self::session_gone(session_id, format!("no session `{session_id}`"))
    }

    pub(crate) fn session_gone(session_id: &str, message: impl Into<String>) -> Self {
        Self::SessionNotFound {
            session_id: session_id.to_string(),
            message: message.into(),
        }
    }

    pub(crate) fn engine_stopped(side_effects: bool) -> Self {
        Self::Engine(
            TurnFailure::new(
                FailureKind::EngineStopped,
                "engine stopped before the turn completed",
            )
            .with_side_effects(side_effects),
        )
    }

    pub(crate) fn session_closed(side_effects: bool) -> Self {
        Self::Engine(
            TurnFailure::new(
                FailureKind::SessionClosed,
                "the session was closed before the turn completed",
            )
            .with_side_effects(side_effects),
        )
    }

    /// The engine did not take or answer a request outside a turn.
    pub(crate) fn engine_unreachable(message: impl Into<String>) -> Self {
        Self::Engine(TurnFailure::new(FailureKind::EngineUnreachable, message))
    }
}

/// What the session is doing that keeps it from taking the request — the
/// session's state, not which method was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum BusyReason {
    TurnRunning,
    Rebuilding,
    BackgroundTasks,
    PreviousEngine,
    /// A look at or a change to the session's context is under way.
    ContextOperation,
    /// A rewind is under way.
    Rewinding,
    /// A `session.import` keeping ids is writing this id.
    Importing,
}

/// Why a session cannot take what was asked of it right now.
#[derive(Debug, Clone)]
pub struct Busy {
    pub session_id: String,
    pub reason: BusyReason,
    /// Set exactly when `reason` is `TurnRunning`.
    pub current_turn_id: Option<String>,
    pub running_task_ids: Vec<String>,
    pub message: String,
}

impl Busy {
    const MESSAGE: &'static str = "session is busy";

    fn new(session_id: &str, reason: BusyReason, message: String) -> Self {
        Self {
            session_id: session_id.to_string(),
            reason,
            current_turn_id: None,
            running_task_ids: Vec::new(),
            message,
        }
    }

    pub(crate) fn turn_running(session_id: &str, turn_id: &str) -> Self {
        Self {
            current_turn_id: Some(turn_id.to_string()),
            ..Self::new(session_id, BusyReason::TurnRunning, Self::MESSAGE.into())
        }
    }

    pub(crate) fn rebuilding(session_id: &str) -> Self {
        Self::new(session_id, BusyReason::Rebuilding, Self::MESSAGE.into())
    }

    pub(crate) fn context_operation(session_id: &str) -> Self {
        Self::new(
            session_id,
            BusyReason::ContextOperation,
            Self::MESSAGE.into(),
        )
    }

    pub(crate) fn rewinding(session_id: &str) -> Self {
        Self::new(session_id, BusyReason::Rewinding, Self::MESSAGE.into())
    }

    pub(crate) fn importing(session_id: &str) -> Self {
        Self::new(
            session_id,
            BusyReason::Importing,
            "a session.import is writing this session id".into(),
        )
    }

    pub(crate) fn previous_engine(session_id: &str, message: impl Into<String>) -> Self {
        Self::new(session_id, BusyReason::PreviousEngine, message.into())
    }

    /// A sidechain a sub-agent of this process still writes.
    pub(crate) fn sub_agent_running(session_id: &str) -> Self {
        Self::new(
            session_id,
            BusyReason::BackgroundTasks,
            format!(
                "{}: it is a sub-agent that is still running; stop its task or wait for it",
                Self::MESSAGE
            ),
        )
    }

    /// `host_calls`: a host's `plugin.call` runs in the session, which has
    /// no task to list until the function starts.
    pub(crate) fn background_tasks(
        session_id: &str,
        running_task_ids: Vec<String>,
        host_calls: bool,
    ) -> Self {
        let message = match host_calls {
            true => format!("{}: a host plugin.call is running in it", Self::MESSAGE),
            false => Self::MESSAGE.into(),
        };
        Self {
            running_task_ids,
            ..Self::new(session_id, BusyReason::BackgroundTasks, message)
        }
    }
}
