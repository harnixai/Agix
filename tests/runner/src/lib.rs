//! The harness the integration tests share.
//!
//! A library and no binary: what `tests/*.rs` builds sessions with — a
//! scripted model, a session driver, the fixture plumbing.

pub mod api_runner;
pub mod fixture;
pub mod mutations;
pub mod plugin_fixture;
pub mod script;
pub mod script_session;
pub mod scripted_model;
pub mod sections;

/// The engine's own policy over `settings`, as the daemon gives a session:
/// with `asking` false, a call it would ask about is refused, saying how to
/// allow it.
pub fn engine_permission(
    settings: &settings::LoadedSettings,
    asking: bool,
) -> base::interface::permission::PermissionSet {
    const NO_HOST_TO_ASK: &str = "this session has no host to ask. Allow the call with a \
                                  `permissions.allow` rule in the settings, or choose a \
                                  `permissions.mode`";
    let policy =
        permissions::policy::Policy::from_settings(&settings.permission_settings(), Vec::new());
    let policy = match asking {
        true => policy,
        false => policy.with_no_one_to_ask(NO_HOST_TO_ASK),
    };
    base::interface::permission::PermissionSet::of(std::sync::Arc::new(policy))
        .with_paths(std::sync::Arc::new(permissions::path_guard::PathRules))
}
