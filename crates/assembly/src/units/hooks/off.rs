//! `hooks` 单元没编进来时：签名与 `live.rs` 一致。会话跑在引擎的 `NoHooks` 上；hook 是
//! 护栏，任何一层设置配了 hook 就启动失败、建会话失败，`config.set` 写 `hooks.*` 被拒，
//! 而不是悄悄不跑。`daemon.setHooks` / `session.respondHook` 答 `METHOD_NOT_FOUND`。

use crate::session_pool::api::PoolError;
use crate::session_pool::parts::hosts::{HookEntry, HostConnections};
use crate::units::UnitMissing;
use base::interface::hooks::{configures_hooks, HookEvent, HooksFactory};
use base::interface::host_call::HostId;
use settings::LoadedSettings;
use std::sync::Arc;

const UNIT: &str = "hooks";

pub(crate) const HOSTED_EVENTS: &[HookEvent] = &[];

pub(crate) struct HooksUnit;

impl HooksUnit {
    pub(crate) fn new(_hosts: &HostConnections) -> Self {
        Self
    }

    pub(crate) fn factory(&self) -> Option<Arc<dyn HooksFactory>> {
        None
    }

    pub(crate) async fn drain(&self, _deadline: tokio::time::Instant) {}
}

#[derive(Default)]
pub(crate) struct HostHooks(());

impl HostHooks {
    pub(crate) fn new(
        _host: HostId,
        entries: Vec<HookEntry>,
        _slots: &Arc<tokio::sync::Semaphore>,
    ) -> Self {
        // The entry's delivery fields are the live unit's to read; naming them here keeps the
        // struct identical in both builds without a `dead_code` allowance.
        entries
            .into_iter()
            .for_each(|h| drop((h.tools, h.timeout, h.on_error)));
        Self(())
    }

    pub(crate) fn is_empty(&self) -> bool {
        true
    }
}

pub(crate) fn serves(method: &'static str) -> Result<(), PoolError> {
    Err(PoolError::ModuleNotCompiled {
        method: method.to_string(),
        module: UNIT,
    })
}

/// `Err` when any layer configures a hook.
pub(crate) fn ignored_settings(
    settings: &LoadedSettings,
) -> Result<Vec<&'static str>, UnitMissing> {
    if configures_hooks(settings.values.hooks.as_ref()) {
        return Err(UnitMissing {
            unit: UNIT,
            setting: UNIT.into(),
        });
    }
    Ok(if settings.sets(UNIT) {
        vec![UNIT]
    } else {
        Vec::new()
    })
}

/// `Err` for a write that would configure hooks; removing them is allowed.
pub(crate) fn check_write(key: &str, value: &serde_json::Value) -> Result<(), UnitMissing> {
    let ours = key == UNIT || key.starts_with("hooks.");
    if ours && !value.is_null() {
        return Err(UnitMissing {
            unit: UNIT,
            setting: key.to_string(),
        });
    }
    Ok(())
}

pub(crate) fn config_problems(_config: &serde_json::Value) -> Option<String> {
    Some("this build does not include the `hooks` unit; no hook runs".into())
}

pub(crate) fn fail_open(_config: &serde_json::Value) -> Vec<String> {
    Vec::new()
}
