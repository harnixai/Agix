//! `telemetry` 单元编进来时：池级与会话级的遥测管道（JSONL 文件，配了 OTLP 端点时再加 OTel）、
//! 模型调用的录制与回放包装、启动计时。签名与 `off.rs` 一致。

use crate::session_pool::api::SessionOptions;
use crate::session_pool::SessionPool;
use crate::units::UnitMissing;
use base::interface::model::Model;
use base::recorder::RecorderConfig;
use base::telemetry::{NoTelemetry, StartupTimingPayload, TelemetrySink};
use settings::LoadedSettings;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use telemetry::file_recorder::FileRecorder;
use telemetry::recorder::{Recorder, RecorderModel};
use telemetry::{TelemetryHandle, TelemetryRecorder};
use tracing::{info, warn};

/// Shared by every engine a session runs on in this process, so a rebuild
/// appends to the recording and continues a replay where it stood.
pub(crate) type RecorderShare = Arc<Recorder>;

pub(crate) fn new_recorder() -> RecorderShare {
    Recorder::new()
}

/// `inner`, the client of `provider_id`, recording or replaying as `config` says.
pub(crate) fn wrap_recorder(
    inner: Arc<dyn Model>,
    provider_id: &str,
    config: &RecorderConfig,
    share: &RecorderShare,
) -> Arc<dyn Model> {
    Arc::new(
        RecorderModel::shared(
            inner,
            Some(config.clone()),
            env!("CARGO_PKG_VERSION"),
            share.clone(),
        )
        .with_provider_id(provider_id),
    )
}

/// When the recording `name` under `root` began, in ms since the epoch.
pub(crate) fn recording_started_at(root: &Path, name: &str) -> Option<u64> {
    telemetry::recorder::recorded_at(root, name)
}

pub(crate) fn ignored_settings(_: &LoadedSettings) -> Result<Vec<&'static str>, UnitMissing> {
    Ok(Vec::new())
}

pub(crate) fn screen_options(_: &mut SessionOptions) -> Result<(), UnitMissing> {
    Ok(())
}

/// The pool-level sink: one `pool.jsonl` in the project's `state/telemetry/`,
/// for what happens before any session's own sink exists. Records nothing
/// when telemetry is off or `local_data_dir` is not absolute.
pub(crate) fn pool_sink(settings: &LoadedSettings) -> Arc<dyn TelemetrySink> {
    #[cfg(feature = "otel")]
    for name in OTLP_HEADER_VARIABLES {
        base::interface::exec::env::hold_back_credential(name);
    }
    let dir = &settings.paths.local_data_dir;
    if !settings.values.telemetry.enabled || !dir.is_absolute() {
        return Arc::new(NoTelemetry);
    }
    let path = settings
        .paths
        .config_paths()
        .telemetry_dir()
        .join("pool.jsonl");
    let rec = match FileRecorder::new(&path) {
        Ok(rec) => {
            base::paths::ensure_local_data_gitignore(dir);
            rec
        }
        Err(e) => {
            warn!(path = %path.display(), error = %e, "could not open pool-level telemetry file; pool-level events record nothing");
            return Arc::new(NoTelemetry);
        }
    };
    sink_of(pipeline(rec, settings))
}

/// The session's sink: `options.telemetry.output`, else `<session-id>.jsonl`
/// in the project's `state/telemetry/`, plus OTel when an endpoint is
/// configured. Records nothing when telemetry is off.
pub(crate) fn session_sink(
    settings: &LoadedSettings,
    options: Option<&SessionOptions>,
    session_id: &str,
) -> Arc<dyn TelemetrySink> {
    // Without an absolute `local_data_dir` (tests, embedders that never set
    // `paths`) the default file would land under the process's working
    // directory, perhaps a user's repository: record nothing instead.
    let path = match options.and_then(|o| o.telemetry.as_ref()) {
        Some(t) => Some(PathBuf::from(&t.output)),
        None => {
            let paths = settings.paths.config_paths();
            paths
                .local_data_dir
                .is_absolute()
                .then(|| paths.telemetry_dir().join(format!("{session_id}.jsonl")))
        }
    };
    let Some(path) = path.filter(|_| settings.values.telemetry.enabled) else {
        return Arc::new(NoTelemetry);
    };
    match FileRecorder::new(&path) {
        Ok(rec) => {
            let data_dir = &settings.paths.local_data_dir;
            if data_dir.is_absolute() && path.starts_with(data_dir) {
                base::paths::ensure_local_data_gitignore(data_dir);
            }
            sink_of(pipeline(rec, settings))
        }
        Err(e) => {
            warn!(
                path = %path.display(),
                error = %e,
                "could not open the session telemetry file; this session records nothing"
            );
            Arc::new(NoTelemetry)
        }
    }
}

fn sink_of(handle: Option<TelemetryHandle>) -> Arc<dyn TelemetrySink> {
    match handle {
        Some(handle) => Arc::new(handle),
        None => Arc::new(NoTelemetry),
    }
}

/// `file`, and the OTel exporter when one is configured, behind one handle.
fn pipeline(file: FileRecorder, settings: &LoadedSettings) -> Option<TelemetryHandle> {
    let mut recorders: Vec<Arc<dyn TelemetryRecorder>> = vec![Arc::new(file)];
    if let Some(otel) = otel_sink(settings) {
        recorders.push(otel);
    }
    let config = telemetry::TelemetryConfig {
        enabled: true,
        mode: telemetry::TelemetryMode::Enabled,
        default_event_enabled: true,
        ..Default::default()
    };
    match telemetry::spawn(config, recorders) {
        Ok((handle, consumer)) => {
            tokio::spawn(consumer);
            Some(handle)
        }
        Err(e) => {
            warn!(error = %e, "failed to start a telemetry pipeline; it records nothing");
            None
        }
    }
}

/// How long the process took from reading its configuration to serving.
pub(crate) struct StartupClock(telemetry::perf::PerfCollector);

impl StartupClock {
    pub(crate) fn start() -> Self {
        Self(telemetry::perf::PerfCollector::new())
    }

    /// Milliseconds since `start`.
    pub(crate) fn checkpoint(&self, name: &str) -> f64 {
        self.0.checkpoint(name)
    }

    /// Log the startup and record it in `pool`'s telemetry.
    pub(crate) fn record(&self, pool: &SessionPool, config_loaded_ms: f64, pool_built_ms: f64) {
        let total_startup_ms = self.0.elapsed_ms() as u64;
        let timing = StartupTimingPayload {
            total_startup_ms,
            config_load_ms: config_loaded_ms as u64,
            pool_build_ms: (pool_built_ms - config_loaded_ms).max(0.0) as u64,
        };
        info!(total_ms = total_startup_ms, ?timing, "startup complete");
        pool.record_startup(timing);
    }
}

/// The OTLP exporter, or `None` when no endpoint is configured. Every
/// session shares the process-wide exporter (`crate::telemetry_otel`), which
/// only the process's shutdown stops.
#[cfg(feature = "otel")]
fn otel_sink(settings: &LoadedSettings) -> Option<Arc<dyn TelemetryRecorder>> {
    let endpoint = settings
        .values
        .telemetry
        .otlp_endpoint
        .clone()
        .or_else(|| std::env::var("OTEL_EXPORTER_OTLP_ENDPOINT").ok())
        .filter(|e| !e.trim().is_empty())?;
    crate::telemetry_otel::process_exporter(&endpoint, &settings.paths.layout.product_id())
        .map(|e| e as Arc<dyn TelemetryRecorder>)
}

#[cfg(not(feature = "otel"))]
fn otel_sink(settings: &LoadedSettings) -> Option<Arc<dyn TelemetryRecorder>> {
    if settings
        .values
        .telemetry
        .otlp_endpoint
        .as_deref()
        .is_some_and(|e| !e.trim().is_empty())
    {
        warn!(
            "an OTLP endpoint is configured but this build has no OpenTelemetry support; \
             rebuild with `--features otel`"
        );
    }
    None
}

/// What the OTLP exporter reads its request headers from — where a
/// collector's API key goes — so a build that exports holds them back from
/// every child process, whether or not this pool exports.
#[cfg(feature = "otel")]
const OTLP_HEADER_VARIABLES: &[&str] = &[
    "OTEL_EXPORTER_OTLP_HEADERS",
    "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
    "OTEL_EXPORTER_OTLP_METRICS_HEADERS",
    "OTEL_EXPORTER_OTLP_LOGS_HEADERS",
];
