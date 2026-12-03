//! `permissions` 单元没编进来时：签名与 `live.rs` 一致。会话的策略是 `PermitAll`——没有
//! 任何规则的 default 模式：不出会话工作范围的调用放行，其余有人值守时询问、无人值守时拒绝；
//! PreToolUse hook 的拦截、工具自己的拒绝与宿主策略的拒绝照样生效。宿主打开
//! `EmbedConfig.permit_everything` 时，它作为宿主策略把其余的也放行（`PermitAll::everything`）。
//! 引擎自己的写路径判断与编了引擎时一样，用 `rules` 的 `PathRules`。规则与模式是护栏：任何一层
//! 设置或 managed 层配了，启动失败、建会话失败，`config.set` 写 `permissions.*` 与
//! `session.create` 的 `options.settings.permissions` 被拒，而不是悄悄放行。plan mode 的工具
//! 不注册，`session.setPermissionMode` 答 `METHOD_NOT_FOUND`，`EmbedConfig.host_exec` 启动失败。

use crate::session_pool::api::PoolError;
use crate::units::UnitMissing;
use base::interface::permission::{PermissionPolicy, PermissionSet, PermitAll};
use settings::LoadedSettings;
use std::sync::Arc;

const UNIT: &str = "permissions";

/// The managed layer as the last read of it left it.
pub(crate) type ManagedNow = Arc<std::sync::RwLock<Option<base::permission::ManagedSettings>>>;

pub(crate) fn session_permission(
    host: Option<&Arc<dyn PermissionPolicy>>,
    _settings: &LoadedSettings,
    _managed: Option<&ManagedNow>,
) -> PermissionSet {
    PermissionSet::without_grants(Arc::new(PermitAll::new(host.cloned())))
        .with_paths(Arc::new(rules::path_guard::PathRules))
}

pub(crate) fn register_plan_mode_tools(_reg: &base::tool::InMemoryToolRegistry) {}

pub(crate) fn managed_unreadable(
    managed: &Option<base::permission::ManagedSettings>,
) -> Option<String> {
    managed.as_ref().and_then(|m| m.error.clone())
}

/// `Err` when the session itself — its own settings, or a mode recorded for
/// it — asks for what only the permission engine can hold it to.
pub(crate) fn refuse_session(
    settings: &LoadedSettings,
    mode: base::permission::PermissionMode,
) -> Result<(), UnitMissing> {
    ignored_settings(settings)?;
    match mode {
        base::permission::PermissionMode::Default => Ok(()),
        _ => Err(UnitMissing {
            unit: UNIT,
            setting: "permissions.mode".into(),
        }),
    }
}

pub(crate) fn serves(method: &'static str) -> Result<(), PoolError> {
    Err(PoolError::ModuleNotCompiled {
        method: method.to_string(),
        module: UNIT,
    })
}

pub(crate) fn serves_permit_everything() -> Result<(), String> {
    Ok(())
}

pub(crate) fn serves_host_exec() -> Result<(), UnitMissing> {
    Err(UnitMissing {
        unit: UNIT,
        setting: "host_exec".into(),
    })
}

/// `Err` when any layer or the managed layer configures a mode or a rule.
pub(crate) fn ignored_settings(
    settings: &LoadedSettings,
) -> Result<Vec<&'static str>, UnitMissing> {
    if let Some(setting) = settings.permission_setting_in_force() {
        return Err(UnitMissing {
            unit: UNIT,
            setting: setting.into(),
        });
    }
    Ok(if settings.sets(UNIT) {
        vec![UNIT]
    } else {
        Vec::new()
    })
}

/// `Err` for a write under `permissions`; removing a value is allowed.
pub(crate) fn check_write(key: &str, value: &serde_json::Value) -> Result<(), UnitMissing> {
    let ours = key == UNIT || key.starts_with("permissions.");
    if ours && !value.is_null() {
        return Err(UnitMissing {
            unit: UNIT,
            setting: key.to_string(),
        });
    }
    Ok(())
}

/// A session's own `permissions` that set a mode other than `default` or
/// any rule.
pub(crate) fn settings_problems(
    layer: &serde_json::Map<String, serde_json::Value>,
) -> Vec<(String, String)> {
    let Some(block) = layer.get(UNIT).and_then(|b| b.as_object()) else {
        return Vec::new();
    };
    block
        .iter()
        .filter(|(key, value)| match key.as_str() {
            "mode" => !value.is_null() && *value != "default",
            "allow" | "allow_exact" | "ask" | "deny" => {
                !value.is_null() && value.as_array().is_none_or(|rules| !rules.is_empty())
            }
            _ => false,
        })
        .map(|(key, _)| {
            (
                format!("permissions.{key}"),
                "this build does not include the `permissions` unit".to_string(),
            )
        })
        .collect()
}
