//! Agent tests: shared fixtures here, cases grouped by area in the sibling files.

use super::*;

pub(super) fn test_settings() -> settings::LoadedSettings {
    use base::interface::model::ThinkingMode;
    use base::paths::PathSettings;
    use settings::*;
    let mut values = Settings::defaults_for("test");
    values.model.max_tokens = 2000;
    values.model.thinking_mode = ThinkingMode::Auto;
    values.model.effort = None;
    values.telemetry.enabled = false;
    let mut paths = PathSettings::default();
    paths.user_data_dir = "/tmp".into();
    paths.global_data_dir = "/tmp".into();
    paths.workspace = base::paths::Workspace::project_of(std::path::Path::new("/tmp"));
    paths.local_data_dir = "/tmp".into();
    settings::LoadedSettings::new(values, paths)
}

/// The engine's own policy over `settings`, as an embedder that has one gives
/// it: refusing, and saying how to allow it, what it would ask about when
/// nobody can be asked.
pub(super) fn policy_for(
    settings: &settings::LoadedSettings,
    someone_asked: bool,
) -> base::interface::permission::PermissionSet {
    const NO_HOST_TO_ASK: &str = "this session has no host to ask. Allow the call with a \
                                  `permissions.allow` rule in the settings, or choose a \
                                  `permissions.mode`";
    let policy =
        permissions::policy::Policy::from_settings(&settings.permission_settings(), Vec::new());
    let policy = match someone_asked {
        true => policy,
        false => policy.with_no_one_to_ask(NO_HOST_TO_ASK),
    };
    base::interface::permission::PermissionSet::of(Arc::new(policy))
        .with_paths(Arc::new(permissions::path_guard::PathRules))
}

mod modules_and_session;
use modules_and_session::*;
mod registry;
mod turn_loop;
use turn_loop::*;
mod events_and_steering;
mod policies;
use events_and_steering::*;
mod build_snapshot;
mod compacting;
mod compaction_counter;
mod engine_tool_names;
mod exec_providers;
mod prompt_middleware;
mod web_tasks;
