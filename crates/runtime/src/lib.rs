//! Agix — agent runtime: turn loop, streaming, tool dispatch, agent lifecycle.

pub mod agent;
pub mod checkpoint;
pub mod checkpoint_settings;
pub mod commands;
pub mod elicitation;
mod elicitation_hooks;
pub mod event_bus;
mod exec;
pub mod hook_executors;
pub mod host_tools;
pub mod module;
pub mod plugin;
pub mod plugin_call;
pub mod prompt_assembly;
mod repeat_guard;
pub mod saved_results;
mod side_model;
pub mod steering;
pub mod streaming;
mod telemetry_model;
mod tool_policy;
pub use agent::turn;
pub use tool_policy::scene_permits;

/// Whether this build carries `RunCode` (the `ptc` feature).
pub const PTC_ENABLED: bool = cfg!(feature = "ptc");
