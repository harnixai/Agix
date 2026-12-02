//! 单元没编进来时对设置与 `options` 的裁决。`off.rs` 在任何构建里都编进这里测，缺省构建也测得到。

use super::*;
use crate::session_pool::api::{RecorderOptions, SessionOptions, TelemetryOptions};
use base::recorder::{Divergence, RecorderConfig, RecorderMode};
use serde_json::json;
use settings::Settings;

#[path = "telemetry/off.rs"]
#[allow(dead_code)]
mod telemetry_off;

#[path = "memory/off.rs"]
mod memory_off;

fn loaded() -> LoadedSettings {
    LoadedSettings::new(
        Settings::defaults_for("test-model"),
        base::paths::PathSettings::default(),
    )
}

fn with_recorder(mode: RecorderMode) -> LoadedSettings {
    let mut settings = loaded();
    settings.values.recorder = Some(RecorderConfig {
        mode,
        name: None,
        root: "/tmp/recordings".into(),
        on_divergence: Divergence::Warn,
    });
    settings
}

fn telemetry_missing() -> UnitMissing {
    UnitMissing {
        unit: "telemetry",
        setting: "recorder.mode".into(),
    }
}

fn recorder(mode: &str) -> RecorderOptions {
    serde_json::from_value(json!({ "mode": mode })).unwrap()
}

#[test]
fn a_replaying_recorder_in_settings_fails_startup_naming_the_unit() {
    for mode in [RecorderMode::Replay, RecorderMode::Rerun] {
        let missing = telemetry_off::ignored_settings(&with_recorder(mode)).unwrap_err();
        assert_eq!(missing, telemetry_missing());
        assert!(
            missing.to_string().contains("`telemetry` unit"),
            "{missing}"
        );
    }
}

#[test]
fn a_recording_recorder_and_a_set_telemetry_block_are_ignored_with_a_warning() {
    assert_eq!(telemetry_off::ignored_settings(&loaded()), Ok(vec![]));
    assert_eq!(
        telemetry_off::ignored_settings(&with_recorder(RecorderMode::Record)),
        Ok(vec!["recorder"])
    );
    let (configured, _) = loaded().overlay(
        json!({"telemetry": {"enabled": true}}).as_object().unwrap(),
        settings::overlay::Subject::Host,
        &crate::settings_sections::all(),
    );
    assert_eq!(
        telemetry_off::ignored_settings(&configured),
        Ok(vec!["telemetry"])
    );
}

#[test]
fn a_session_asking_to_replay_is_refused_and_recording_is_dropped() {
    for mode in ["replay", "rerun"] {
        let mut options = SessionOptions {
            recorder: Some(recorder(mode)),
            ..Default::default()
        };
        assert_eq!(
            telemetry_off::screen_options(&mut options),
            Err(telemetry_missing())
        );
    }
    let mut options = SessionOptions {
        recorder: Some(recorder("record")),
        telemetry: Some(TelemetryOptions {
            output: "/tmp/t.jsonl".into(),
        }),
        ..Default::default()
    };
    assert_eq!(telemetry_off::screen_options(&mut options), Ok(()));
    assert!(options.recorder.is_none() && options.telemetry.is_none());
}

#[test]
fn the_built_unit_honours_what_the_missing_one_refuses() {
    let mut options = SessionOptions {
        recorder: Some(recorder("replay")),
        ..Default::default()
    };
    let screened = telemetry::screen_options(&mut options);
    let ignored = telemetry::ignored_settings(&with_recorder(RecorderMode::Replay));
    assert_eq!(screened.is_ok(), cfg!(feature = "telemetry"));
    assert_eq!(ignored.is_ok(), cfg!(feature = "telemetry"));
    assert_eq!(
        compiled().contains(&"telemetry"),
        cfg!(feature = "telemetry")
    );
    assert_eq!(
        crate::modules::compiled().contains(&"telemetry"),
        cfg!(feature = "telemetry")
    );
}

fn with_memory_block() -> LoadedSettings {
    loaded()
        .overlay(
            json!({"memory": {"enabled": true}}).as_object().unwrap(),
            settings::overlay::Subject::Host,
            &crate::settings_sections::all(),
        )
        .0
}

#[test]
fn a_set_memory_block_is_ignored_with_a_warning_and_the_session_keeps_nothing() {
    assert_eq!(memory_off::ignored_settings(&loaded()), Ok(vec![]));
    let configured = with_memory_block();
    assert_eq!(
        memory_off::ignored_settings(&configured),
        Ok(vec!["memory"])
    );
    let store = memory_off::store_for(&configured);
    assert!(!store.keeps());
    assert_eq!(store.room(), 0);
    assert_eq!(store.system_prompt(), None);
}

#[test]
fn a_session_asking_for_memory_has_it_dropped_and_keeps_the_rest() {
    let mut options = SessionOptions {
        settings: Some(
            json!({"memory": {"extract": false}, "model": {"effort": "low"}})
                .as_object()
                .unwrap()
                .clone(),
        ),
        ..Default::default()
    };
    memory_off::screen_options(&mut options);
    let settings = options.settings.unwrap();
    assert!(!settings.contains_key("memory"));
    assert!(settings.contains_key("model"));
}

#[test]
fn the_built_memory_unit_keeps_what_the_missing_one_drops() {
    let configured = with_memory_block();
    assert_eq!(
        memory::ignored_settings(&configured).unwrap().is_empty(),
        cfg!(feature = "memory")
    );
    assert_eq!(
        memory::store_for(&configured).keeps(),
        cfg!(feature = "memory")
    );
    assert_eq!(compiled().contains(&"memory"), cfg!(feature = "memory"));
}
