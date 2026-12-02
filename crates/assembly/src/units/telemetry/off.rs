//! `telemetry` 单元没编进来时：签名与 `live.rs` 一致，什么都不记、不录。设置里的 `telemetry`
//! 段与录制警告并忽略；回放与重跑会把确定的运行变成真实计费的模型调用，所以拒绝而不是忽略。

use crate::session_pool::api::SessionOptions;
use crate::session_pool::SessionPool;
use crate::units::UnitMissing;
use base::interface::model::Model;
use base::recorder::{RecorderConfig, RecorderMode};
use base::telemetry::{NoTelemetry, TelemetrySink};
use settings::LoadedSettings;
use std::path::Path;
use std::sync::Arc;
use tracing::warn;

const UNIT: &str = "telemetry";

fn replay_missing() -> UnitMissing {
    UnitMissing {
        unit: UNIT,
        setting: "recorder.mode".into(),
    }
}

#[derive(Clone, Default)]
pub(crate) struct RecorderShare;

pub(crate) fn new_recorder() -> RecorderShare {
    RecorderShare
}

pub(crate) fn wrap_recorder(
    inner: Arc<dyn Model>,
    _provider_id: &str,
    _config: &RecorderConfig,
    _share: &RecorderShare,
) -> Arc<dyn Model> {
    inner
}

pub(crate) fn recording_started_at(_root: &Path, _name: &str) -> Option<u64> {
    None
}

/// `Err` for a `recorder` that replays or reruns; the sections ignored
/// otherwise.
pub(crate) fn ignored_settings(
    settings: &LoadedSettings,
) -> Result<Vec<&'static str>, UnitMissing> {
    let mut ignored = Vec::new();
    if let Some(recorder) = &settings.values.recorder {
        if recorder.mode != RecorderMode::Record {
            return Err(replay_missing());
        }
        ignored.push("recorder");
    }
    if settings.sets("telemetry") {
        ignored.push("telemetry");
    }
    Ok(ignored)
}

/// `options` without what this build cannot honour: `Err` for a replaying or
/// rerunning `recorder`; a recording one and `telemetry` are dropped with a
/// warning.
pub(crate) fn screen_options(options: &mut SessionOptions) -> Result<(), UnitMissing> {
    if let Some(recorder) = &options.recorder {
        if !recorder.records() {
            return Err(replay_missing());
        }
        warn!(
            unit = UNIT,
            "options.recorder: this build does not record; ignored"
        );
        options.recorder = None;
    }
    if options.telemetry.take().is_some() {
        warn!(
            unit = UNIT,
            "options.telemetry: this build records no telemetry; ignored"
        );
    }
    Ok(())
}

pub(crate) fn pool_sink(_settings: &LoadedSettings) -> Arc<dyn TelemetrySink> {
    Arc::new(NoTelemetry)
}

pub(crate) fn session_sink(
    _settings: &LoadedSettings,
    _options: Option<&SessionOptions>,
    _session_id: &str,
) -> Arc<dyn TelemetrySink> {
    Arc::new(NoTelemetry)
}

pub(crate) struct StartupClock;

impl StartupClock {
    pub(crate) fn start() -> Self {
        Self
    }

    pub(crate) fn checkpoint(&self, _name: &str) -> f64 {
        0.0
    }

    pub(crate) fn record(&self, _pool: &SessionPool, _config_loaded_ms: f64, _pool_built_ms: f64) {}
}
