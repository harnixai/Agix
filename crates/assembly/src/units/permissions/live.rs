//! `permissions` 单元编进来时：会话的权限是 `permissions::policy::Policy`（各层规则、
//! 模式、managed 层，宿主的策略作为一层规则），引擎自己的写路径判断交给 `PathRules`；
//! `EnterPlanMode` / `ExitPlanMode` 随它注册，`session.setPermissionMode` 与 `exec.*`
//! 照常服务。签名与 `off.rs` 一致。

use crate::session_pool::api::PoolError;
use crate::units::UnitMissing;
use base::interface::permission::{PermissionPolicy, PermissionSet};
use settings::LoadedSettings;
use std::sync::Arc;

/// A new session's permission: a `Policy` over every tier's rules — its
/// `options.settings` among them — and the host's policy, keeping its own
/// grants.
pub(crate) fn session_permission(
    host: Option<&Arc<dyn PermissionPolicy>>,
    settings: &LoadedSettings,
) -> PermissionSet {
    PermissionSet::of(Arc::new(
        permissions::policy::Policy::from_settings(&settings.permission_settings(), Vec::new())
            .with_host(host.cloned()),
    ))
    .with_paths(Arc::new(permissions::path_guard::PathRules))
}

pub(crate) fn register_plan_mode_tools(reg: &base::tool::InMemoryToolRegistry) {
    tools::register_plan_mode_tools(reg);
}

/// Why the managed layer cannot be honoured, when it cannot.
pub(crate) fn managed_unreadable(
    managed: &Option<base::permission::ManagedSettings>,
) -> Option<String> {
    permissions::policy::ManagedLayer::from(managed)
        .unreadable()
        .map(str::to_string)
}

pub(crate) fn refuse_session(
    _settings: &LoadedSettings,
    _mode: base::permission::PermissionMode,
) -> Result<(), UnitMissing> {
    Ok(())
}

pub(crate) fn serves(_method: &'static str) -> Result<(), PoolError> {
    Ok(())
}

/// `Ok` when the embedder may turn on `exec.*`.
pub(crate) fn serves_host_exec() -> Result<(), UnitMissing> {
    Ok(())
}

pub(crate) fn ignored_settings(_: &LoadedSettings) -> Result<Vec<&'static str>, UnitMissing> {
    Ok(Vec::new())
}

pub(crate) fn check_write(_key: &str, _value: &serde_json::Value) -> Result<(), UnitMissing> {
    Ok(())
}

pub(crate) fn settings_problems(
    _layer: &serde_json::Map<String, serde_json::Value>,
) -> Vec<(String, String)> {
    Vec::new()
}
