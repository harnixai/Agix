//! 单元没编进来时对设置与 `options` 的裁决。`off.rs` 在任何构建里都编进这里测，缺省构建也测得到。

use super::*;
use crate::session_pool::api::{RecorderOptions, SessionOptions, TelemetryOptions};
use base::recorder::{Divergence, RecorderConfig, RecorderMode};
use serde_json::json;
use settings::Settings;

#[path = "telemetry/off.rs"]
#[allow(dead_code)]
mod telemetry_off;

#[path = "hooks/off.rs"]
#[allow(dead_code)]
mod hooks_off;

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

fn layered(block: serde_json::Value) -> LoadedSettings {
    let (configured, _) = loaded().overlay(
        block.as_object().unwrap(),
        settings::overlay::Subject::Host,
        &crate::settings_sections::all(),
    );
    configured
}

fn hooks_missing(setting: &str) -> UnitMissing {
    UnitMissing {
        unit: "hooks",
        setting: setting.into(),
    }
}

#[test]
fn configured_hooks_fail_startup_naming_the_unit() {
    let configured = layered(json!({"hooks": {
        "PreToolUse": [{"type": "command", "command": "echo hi"}]
    }}));
    let missing = hooks_off::ignored_settings(&configured).unwrap_err();
    assert_eq!(missing, hooks_missing("hooks"));
    assert!(missing.to_string().contains("`hooks` unit"), "{missing}");
}

#[test]
fn absent_or_empty_hooks_start_with_at_most_a_warning() {
    assert_eq!(hooks_off::ignored_settings(&loaded()), Ok(vec![]));
    let empty = layered(json!({"hooks": {"PreToolUse": []}}));
    assert_eq!(hooks_off::ignored_settings(&empty), Ok(vec!["hooks"]));
}

#[test]
fn a_write_that_would_configure_hooks_is_refused_and_removing_them_is_not() {
    let hook = json!([{"type": "command", "command": "echo hi"}]);
    assert_eq!(
        hooks_off::check_write("hooks.PreToolUse", &hook),
        Err(hooks_missing("hooks.PreToolUse"))
    );
    assert_eq!(
        hooks_off::check_write("hooks", &json!({})),
        Err(hooks_missing("hooks"))
    );
    assert_eq!(hooks_off::check_write("hooks", &json!(null)), Ok(()));
    assert_eq!(hooks_off::check_write("hookshot", &hook), Ok(()));
}

#[test]
fn the_built_hooks_unit_honours_what_the_missing_one_refuses() {
    let configured = layered(json!({"hooks": {
        "Stop": [{"type": "command", "command": "echo hi"}]
    }}));
    assert_eq!(
        hooks::ignored_settings(&configured).is_ok(),
        cfg!(feature = "hooks")
    );
    assert_eq!(refuse_unbuilt(&configured).is_ok(), cfg!(feature = "hooks"));
    assert_eq!(compiled().contains(&"hooks"), cfg!(feature = "hooks"));
    assert_eq!(
        crate::modules::compiled().contains(&"hooks"),
        cfg!(feature = "hooks")
    );
}
