//! 单元没编进来时对设置与 `options` 的裁决。`off.rs` 在任何构建里都在这里测：单元编进来时按路径
//! 另编一份，没编进来时它就是 `units::<单元>` 本身。

use super::*;
use crate::session_pool::api::{PoolError, RecorderOptions, SessionOptions, TelemetryOptions};
use base::recorder::{Divergence, RecorderConfig, RecorderMode};
use serde_json::json;
use settings::Settings;

#[cfg(feature = "telemetry")]
#[path = "telemetry/off.rs"]
#[allow(dead_code)]
mod telemetry_off;
#[cfg(not(feature = "telemetry"))]
use super::telemetry as telemetry_off;

#[cfg(feature = "hooks")]
#[path = "hooks/off.rs"]
#[allow(dead_code)]
mod hooks_off;
#[cfg(not(feature = "hooks"))]
use super::hooks as hooks_off;

#[cfg(feature = "memory")]
#[path = "memory/off.rs"]
#[allow(dead_code)]
mod memory_off;
#[cfg(not(feature = "memory"))]
use super::memory as memory_off;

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

#[cfg(feature = "permissions")]
#[path = "permissions/off.rs"]
#[allow(dead_code)]
mod permissions_off;
#[cfg(not(feature = "permissions"))]
use super::permissions as permissions_off;

fn permissions_missing(setting: &str) -> UnitMissing {
    UnitMissing {
        unit: "permissions",
        setting: setting.into(),
    }
}

fn managed(edit: impl FnOnce(&mut base::permission::ManagedSettings)) -> LoadedSettings {
    let mut settings = loaded();
    let mut layer = base::permission::ManagedSettings {
        origin: "/etc/agix/managed-settings.json".into(),
        ..Default::default()
    };
    edit(&mut layer);
    settings.managed = Some(layer);
    settings
}

#[test]
fn a_mode_or_a_rule_in_any_layer_fails_startup_naming_the_unit() {
    let refused = [
        (
            layered(json!({"permissions": {"mode": "acceptEdits"}})),
            "permissions.mode",
        ),
        (
            layered(json!({"permissions": {"allow": ["Bash(git status:*)"]}})),
            "permissions.allow",
        ),
        (
            layered(json!({"permissions": {"allow_exact": ["Bash(ls)"]}})),
            "permissions.allow_exact",
        ),
        (
            layered(json!({"permissions": {"ask": ["WebFetch"]}})),
            "permissions.ask",
        ),
        (
            layered(json!({"permissions": {"deny": ["Bash(rm:*)"]}})),
            "permissions.deny",
        ),
        (
            managed(|m| {
                m.rules = vec![base::permission::PermissionRuleEntry {
                    tool: "Bash(curl:*)".into(),
                    action: base::permission::RuleBehavior::Deny,
                    matching: base::interface::permission::GrantMatch::Pattern,
                }]
            }),
            "managed permissions",
        ),
        (
            managed(|m| m.error = Some("does not parse".into())),
            "managed permissions",
        ),
        (
            managed(|m| {
                m.values = json!({"permissions": {"mode": "plan"}})
                    .as_object()
                    .cloned()
                    .unwrap()
            }),
            "managed permissions.mode",
        ),
    ];
    for (settings, setting) in refused {
        let missing = permissions_off::ignored_settings(&settings).unwrap_err();
        assert_eq!(missing, permissions_missing(setting));
        assert!(
            missing.to_string().contains("`permissions` unit"),
            "{missing}"
        );
        assert_eq!(
            permissions_off::refuse_session(&settings, base::permission::PermissionMode::Default),
            Err(permissions_missing(setting))
        );
    }
}

#[test]
fn permissions_left_as_they_come_start_with_at_most_a_warning() {
    assert_eq!(permissions_off::ignored_settings(&loaded()), Ok(vec![]));
    let harmless = layered(json!({"permissions": {
        "mode": "default",
        "allow": [],
        "prompt_timeout_secs": 30
    }}));
    assert_eq!(
        permissions_off::ignored_settings(&harmless),
        Ok(vec!["permissions"])
    );
    assert_eq!(
        permissions_off::ignored_settings(&managed(|m| m.disable_bypass = true)),
        Ok(vec![])
    );
}

#[test]
fn a_mode_recorded_for_a_session_refuses_to_build_it() {
    assert_eq!(
        permissions_off::refuse_session(&loaded(), base::permission::PermissionMode::Plan),
        Err(permissions_missing("permissions.mode"))
    );
    assert_eq!(
        permissions_off::refuse_session(&loaded(), base::permission::PermissionMode::Default),
        Ok(())
    );
}

#[test]
fn a_write_under_permissions_is_refused_and_removing_one_is_not() {
    assert_eq!(
        permissions_off::check_write("permissions.mode", &json!("plan")),
        Err(permissions_missing("permissions.mode"))
    );
    assert_eq!(
        permissions_off::check_write("permissions", &json!({"deny": ["Bash"]})),
        Err(permissions_missing("permissions"))
    );
    assert_eq!(
        permissions_off::check_write("permissions.allow", &json!(null)),
        Ok(())
    );
    assert_eq!(
        permissions_off::check_write("permissionsx", &json!(1)),
        Ok(())
    );
}

#[test]
fn a_session_asking_for_a_mode_or_rules_is_refused() {
    let problems = |layer: serde_json::Value| {
        permissions_off::settings_problems(layer.as_object().unwrap())
            .into_iter()
            .map(|(field, _)| field)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        problems(json!({"permissions": {"mode": "bypassPermissions", "deny": ["Bash"]}})),
        ["permissions.deny", "permissions.mode"]
    );
    assert!(problems(json!({"permissions": {"mode": "default", "allow": []}})).is_empty());
    assert!(problems(json!({"model": {"effort": "low"}})).is_empty());
}

#[test]
fn host_exec_and_the_mode_method_need_the_unit() {
    assert_eq!(
        permissions_off::serves_host_exec(),
        Err(permissions_missing("host_exec"))
    );
    assert!(matches!(
        permissions_off::serves("session.setPermissionMode"),
        Err(PoolError::ModuleNotCompiled {
            module: "permissions",
            ..
        })
    ));
    let host_exec = permissions::serves_host_exec();
    assert_eq!(host_exec.is_ok(), cfg!(feature = "permissions"));
}

#[test]
fn the_built_permissions_unit_honours_what_the_missing_one_refuses() {
    let configured = layered(json!({"permissions": {"deny": ["Bash(rm:*)"]}}));
    assert_eq!(
        permissions::ignored_settings(&configured).is_ok(),
        cfg!(feature = "permissions")
    );
    assert_eq!(
        refuse_unbuilt(&configured).is_ok(),
        cfg!(feature = "permissions")
    );
    assert_eq!(
        compiled().contains(&"permissions"),
        cfg!(feature = "permissions")
    );
    assert_eq!(
        crate::modules::compiled().contains(&"permissions"),
        cfg!(feature = "permissions")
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

fn scripts_on(point: &str) -> LoadedSettings {
    layered(json!({"scripts": [
        {"path": "/opt/scripts/notes.js", "point": "prompt.block", "entry": "run"},
        {"path": "/opt/scripts/guard.js", "point": point, "entry": "run"}
    ]}))
}

#[test]
fn a_scripts_guard_without_the_carrier_fails_naming_scripts_and_the_prompt_points_do_not() {
    for point in [
        "tool.around",
        "tool.result",
        "model.request",
        "model.message",
        "memory.retrieval_hook",
    ] {
        let missing = refuse_unrunnable_scripts(&scripts_on(point), false).unwrap_err();
        assert_eq!(missing.unit, "scripts");
        let said = missing.to_string();
        assert!(
            said.contains("scripts[1]") && said.contains(point) && said.contains("`scripts`"),
            "{said}"
        );
        assert_eq!(refuse_unrunnable_scripts(&scripts_on(point), true), Ok(()));
    }
    for point in [
        "prompt.assemble",
        "prompt.block",
        "prompt.context",
        "prompt.variable",
    ] {
        assert_eq!(refuse_unrunnable_scripts(&scripts_on(point), false), Ok(()));
    }
    assert_eq!(
        refuse_unbuilt(&scripts_on("tool.around")).is_ok(),
        cfg!(feature = "scripts")
    );
    assert_eq!(
        check(&scripts_on("tool.around")).is_ok(),
        cfg!(feature = "scripts")
    );
}
