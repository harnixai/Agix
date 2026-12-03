//! Permission engine — modes, managed layer and the decision on each call, made over the rule
//! language in `rules`, whose modules it re-exports under their old paths.

pub mod policy;

pub use rules::{
    dangerous, error, invocation, path_guard, path_rule, path_safety, rule, rule_string, ruleset,
    shadow, shell, url_rule, write_scope,
};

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
