//! `memory` 单元编进来时：会话的持久记忆是项目与全局两处记忆目录上的 `MemoryStore`，
//! 召回、抽取、提示词片段与索引都由它提供。签名与 `off.rs` 一致。

use crate::session_pool::api::SessionOptions;
use crate::units::UnitMissing;
use base::interface::memory_contracts::DurableStore;
use base::paths::ConfigPaths;
use settings::LoadedSettings;
use std::sync::Arc;

/// The store a session on `settings` keeps its memories in; its delegates
/// inherit it.
pub(crate) fn store_for(settings: &LoadedSettings) -> Arc<dyn DurableStore> {
    Arc::new(memory::MemoryStore::for_paths(&ConfigPaths::from_settings(
        &settings.paths,
    )))
}

pub(crate) fn ignored_settings(_: &LoadedSettings) -> Result<Vec<&'static str>, UnitMissing> {
    Ok(Vec::new())
}

pub(crate) fn screen_options(_: &mut SessionOptions) {}
