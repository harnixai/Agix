//! Lifecycle hook runner — event callbacks (Command / Prompt / HTTP / Agent).
//!
//! The engine holds `base::interface::hooks::Hooks`; this crate implements it
//! ([`Shared`]) and builds a session's runner from its settings ([`Factory`]).
//! No hooks registered = zero overhead (noop runner).

pub mod catalog;
pub mod config;
pub mod factory;
pub mod payload;
pub mod runner;
pub mod watcher;

pub use config::{
    is_wired, parse_hooks_settings, takes_context, HookConfig, HookEvent, HooksParseReport,
    HooksSettings, OnError, UNWIRED_EVENTS,
};
pub use factory::{Factory, Shared};
pub use payload::{HookAmbient, HookDecision, HookInput, HookResponse};
pub use runner::{
    tool_matches, BackgroundHooks, HookExec, HookRunReport, HookRunner, HostHook, HostHookSource,
    HOSTED_EVENTS,
};
