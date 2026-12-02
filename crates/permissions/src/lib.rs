//! Permission engine — rule matching, mode dispatch, path safety.

pub mod dangerous;
mod dangerous_variable;
pub mod error;
pub mod invocation;
pub mod path_guard;
pub mod path_rule;
pub mod path_safety;
pub mod policy;
pub mod rule;
pub mod rule_string;
pub mod ruleset;
pub mod shadow;
pub mod shell;
pub mod url_rule;
pub mod write_scope;

use base::interface::permission::PermissionSet;
use std::sync::Arc;

/// A session's whole permission as an assembled session has it: `policy`
/// judging its calls and keeping its grants, and [`path_guard::PathRules`]
/// judging the writes the engine makes on its own — narrow-only grants,
/// rewind restores, a plugin command's `writes` — which
/// `PermissionSet::of(policy)` alone refuses.
pub fn session_set(policy: policy::Policy) -> PermissionSet {
    PermissionSet::of(Arc::new(policy)).with_paths(Arc::new(path_guard::PathRules))
}
