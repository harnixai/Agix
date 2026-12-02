//! `memory` 单元没编进来时：签名与 `live.rs` 一致，会话没有持久记忆（`NoMemory`），
//! 不召回、不抽取、提示词里没有记忆。设置与 `options.settings` 里的 `memory` 段警告并忽略。

use crate::session_pool::api::SessionOptions;
use crate::units::UnitMissing;
use base::interface::memory_contracts::{DurableStore, NoMemory};
use settings::LoadedSettings;
use std::sync::Arc;
use tracing::warn;

const UNIT: &str = "memory";

pub(crate) fn store_for(_settings: &LoadedSettings) -> Arc<dyn DurableStore> {
    Arc::new(NoMemory)
}

pub(crate) fn ignored_settings(
    settings: &LoadedSettings,
) -> Result<Vec<&'static str>, UnitMissing> {
    Ok(if settings.sets(UNIT) {
        vec![UNIT]
    } else {
        Vec::new()
    })
}

/// `options` without a `memory` block in its settings, dropped with a warning.
pub(crate) fn screen_options(options: &mut SessionOptions) {
    let dropped = options
        .settings
        .as_mut()
        .and_then(|settings| settings.remove(UNIT));
    if dropped.is_some() {
        warn!(
            unit = UNIT,
            "options.settings.memory: this build keeps no durable memory; ignored"
        );
    }
}
