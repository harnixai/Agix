//! 录制目录与会话时钟。

use super::*;

/// Where recordings go: what the caller asked for, else what this deployment
/// configured, else the conventional user-level directory.
///
/// The per-call override stays because a test harness points recordings at a
/// fixture directory; a host that simply wants recording on should not have to
/// invent a path, so `settings.recorder` is consulted next.
pub(super) fn recordings_root(
    settings: &settings::LoadedSettings,
    requested: Option<&str>,
) -> PathBuf {
    if let Some(dir) = requested {
        return PathBuf::from(dir);
    }
    if let Some(recorder) = &settings.values.recorder {
        return recorder.root.clone();
    }
    base::paths::ConfigPaths::from_settings(&settings.paths).global_recordings_dir()
}

/// `options` as a session's spec keeps them: what this build cannot honour
/// refused or left out, and a recording recorder's omitted `dir` set to the
/// root it records under now, so a session goes on recording where it started
/// whatever the settings say later.
pub(super) fn options_to_keep(
    options: Option<&SessionOptions>,
    settings: &settings::LoadedSettings,
) -> Result<Option<SessionOptions>, CreateError> {
    let Some(mut options) = options.cloned() else {
        return Ok(None);
    };
    crate::units::telemetry::screen_options(&mut options).map_err(CreateError::UnitNotBuilt)?;
    crate::units::memory::screen_options(&mut options);
    if let Some(recorder) = options.recorder.as_mut().filter(|r| r.records()) {
        if recorder.dir.is_none() {
            recorder.dir = Some(recordings_root(settings, None).display().to_string());
        }
    }
    Ok(Some(options))
}

/// Where the recording of `session_id` is written: its root and its name, the
/// session id when the recorder names none. `None` for a session that does
/// not record.
#[cfg_attr(
    not(any(feature = "telemetry", feature = "history-archive")),
    allow(dead_code)
)]
pub(super) fn recording_location(
    recorder: Option<&api::RecorderOptions>,
    settings: &settings::LoadedSettings,
    session_id: &str,
) -> Option<(PathBuf, String)> {
    let recorder = recorder.filter(|r| r.records() && r.problems().is_empty())?;
    Some((
        recordings_root(settings, recorder.dir.as_deref()),
        recorder
            .name
            .clone()
            .unwrap_or_else(|| session_id.to_string()),
    ))
}

/// The clock a session's kept time comes from, when it is not the machine's: the start the
/// host asked for, else — replaying — the moment the recording began, so the date in the
/// prompt is the one the recording's prompt carried.
pub(super) fn session_clock(
    options: Option<&SessionOptions>,
    recorder: Option<&RecorderConfig>,
    session_id: &str,
) -> Option<Arc<dyn base::interface::environment::Environment>> {
    use base::interface::environment::ShiftedEnvironment;
    if let Some(clock) = options.and_then(|o| o.clock.as_ref()) {
        match time::OffsetDateTime::parse(
            &clock.start,
            &time::format_description::well_known::Rfc3339,
        ) {
            Ok(start) => return Some(Arc::new(ShiftedEnvironment::starting_at(start))),
            Err(e) => {
                tracing::warn!(start = %clock.start, error = %e, "clock.start is not RFC 3339; using the machine's clock")
            }
        }
    }
    let recorder = recorder.filter(|r| r.mode == RecorderMode::Replay)?;
    let name = recorder.name.as_deref().unwrap_or(session_id);
    let started = crate::units::telemetry::recording_started_at(&recorder.root, name)?;
    ShiftedEnvironment::starting_at_ms(started)
        .map(|e| Arc::new(e) as Arc<dyn base::interface::environment::Environment>)
}
