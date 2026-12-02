//! The executors a host injects so prompt and agent hooks can run: the hooks
//! crate does not depend on a model client or on delegation itself. The
//! traits are `base`'s, so a session provides them without naming this crate.

pub use base::interface::hooks::{AgentHookError, AgentHookExecutor, PromptHookExecutor};
