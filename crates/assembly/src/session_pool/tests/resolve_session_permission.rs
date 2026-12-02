//! `resolve_session_permission_tests` 原样搬来的用例。

use super::*;
#[cfg(feature = "telemetry")]
use base::recorder::Divergence;

fn asking_for(mode: &str) -> SessionOptions {
    SessionOptions {
        settings: serde_json::json!({"permissions": {"mode": mode}})
            .as_object()
            .cloned(),
        ..Default::default()
    }
}

fn defaults() -> settings::LoadedSettings {
    settings::LoadedSettings::new(
        Settings::defaults_for("claude-sonnet-4-6"),
        base::paths::PathSettings::default(),
    )
}

#[cfg(feature = "permissions")]
#[tokio::test]
async fn input_validation_still_refuses_under_bypass() {
    let ctx = session_state::testing::tool_context_for_test(
        base::interface::exec::ExecProviders::in_process(),
        std::env::temp_dir(),
    );
    let tools = Arc::new(base::tool::InMemoryToolRegistry::new());
    tools::register_builtin_tools(&tools);
    tools::register_coding_tools(&tools);
    tools::register_plan_mode_tools(&tools);
    // Input validation is the runtime's, once, before the policy is asked;
    // under bypass it still refuses what the tool rejects.
    assert!(tools
        .get("Bash")
        .unwrap()
        .validate_input(&serde_json::json!({"command": "  "}), &ctx)
        .await
        .is_err());
}

#[cfg(feature = "telemetry")]
#[test]
fn a_session_clock_is_the_hosts_start_else_the_recordings_else_the_machines() {
    let date = |env: Option<Arc<dyn base::interface::environment::Environment>>| {
        env.map(|e| e.now().date().to_string())
    };
    let asked = SessionOptions {
        clock: Some(crate::session_pool::api::ClockOptions {
            start: "2026-10-28T09:00:00Z".into(),
        }),
        ..Default::default()
    };
    assert_eq!(
        date(session_clock(Some(&asked), None, "s")),
        Some("2026-10-28".into())
    );

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("rec")).unwrap();
    std::fs::write(
        root.path().join("rec/calls.jsonl"),
        "{\"type\":\"recording\",\"version\":1,\"name\":\"rec\",\"session_id\":\"s0\",\
             \"created_at\":1761955200000,\"engine_version\":\"x\"}\n",
    )
    .unwrap();
    let recorder = |mode, name: Option<&str>| RecorderConfig {
        mode,
        name: name.map(str::to_string),
        root: root.path().to_path_buf(),
        on_divergence: Divergence::Warn,
    };
    let replay = recorder(RecorderMode::Replay, Some("rec"));
    assert_eq!(
        date(session_clock(None, Some(&replay), "s")),
        Some("2025-11-01".into())
    );
    assert_eq!(
        date(session_clock(Some(&asked), Some(&replay), "s")),
        Some("2026-10-28".into()),
        "what the host asked for wins"
    );
    assert!(session_clock(
        None,
        Some(&recorder(RecorderMode::Record, Some("rec"))),
        "s"
    )
    .is_none());
    assert!(
        session_clock(None, Some(&recorder(RecorderMode::Replay, None)), "no-such").is_none(),
        "no recording, no shift"
    );
    let garbled = SessionOptions {
        clock: Some(crate::session_pool::api::ClockOptions {
            start: "yesterday".into(),
        }),
        ..Default::default()
    };
    assert!(session_clock(Some(&garbled), None, "s").is_none());
}

/// A client asking for a *more permissive* mode than the daemon is
/// configured with gets clamped, not obeyed.
#[test]
fn session_options_cannot_loosen_an_asking_settings_default() {
    let opts = asking_for("bypassPermissions");
    assert_eq!(
        effective_permission_mode(&defaults(), opts.requested_permission_mode()),
        base::permission::PermissionMode::Default,
        "the request should clamp down to the configured mode"
    );
}

/// ...unless the operator explicitly says clients are as trusted as the
/// daemon itself.
#[test]
fn allow_client_permission_override_restores_client_wins() {
    let mut settings = defaults();
    settings.values.permissions.client_may_loosen = true;
    let opts = asking_for("bypassPermissions");
    assert_eq!(
        effective_permission_mode(&settings, opts.requested_permission_mode()),
        base::permission::PermissionMode::BypassPermissions
    );
}

/// Tightening is always allowed, in both directions of the comparison:
/// a `bypassPermissions` daemon still honors a client that wants to be
/// asked.
#[test]
fn a_client_may_always_tighten() {
    let mut settings = defaults();
    settings.values.permissions.mode = base::permission::PermissionMode::BypassPermissions;
    let opts = asking_for("plan");
    assert_eq!(
        effective_permission_mode(&settings, opts.requested_permission_mode()),
        base::permission::PermissionMode::Plan
    );
}

#[cfg(feature = "permissions")]
#[test]
fn auto_and_yolo_are_no_session_mode() {
    for spelling in ["auto", "yolo"] {
        let opts = asking_for(spelling);
        assert_eq!(opts.requested_permission_mode(), None);
        let fields: Vec<_> = opts
            .settings_problems()
            .into_iter()
            .map(|(f, _)| f)
            .collect();
        assert_eq!(fields, ["settings.permissions.mode"], "{spelling}");
    }
}

#[test]
fn settings_ask_default_is_overridable_per_session_without_becoming_allow_all() {
    let opts = asking_for("dontAsk");
    assert_eq!(
        effective_permission_mode(&defaults(), opts.requested_permission_mode()),
        base::permission::PermissionMode::DontAsk
    );
}

#[test]
fn effective_mode_prefers_session_options_then_settings_then_ask() {
    use base::permission::PermissionMode;
    let mut settings = defaults();
    assert_eq!(
        effective_permission_mode(&settings, None),
        PermissionMode::Default,
        "an unconfigured daemon asks"
    );

    settings.values.permissions.mode = PermissionMode::BypassPermissions;
    assert_eq!(
        effective_permission_mode(&settings, None),
        PermissionMode::BypassPermissions
    );

    let opts = asking_for("plan");
    assert_eq!(
        effective_permission_mode(&settings, opts.requested_permission_mode()),
        PermissionMode::Plan,
        "a per-session mode wins over the settings default"
    );
}

/// The mode the managed layer sets is what every session gets, even where the
/// settings let a client loosen.
#[test]
fn a_managed_mode_holds_over_a_session_that_may_loosen() {
    use base::permission::PermissionMode;
    let mut settings = defaults();
    settings.values.permissions.client_may_loosen = true;
    let settings = settings.with_managed(
        Some(settings::managed::from_value(
            "managed",
            serde_json::json!({"permissions": {"mode": "plan"}}),
            &crate::settings_sections::all(),
        )),
        &crate::settings_sections::all(),
    );
    assert_eq!(settings.values.permissions.mode, PermissionMode::Plan);
    let settings = Arc::new(settings);
    for asked in ["acceptEdits", "bypassPermissions"] {
        let opts = asking_for(asked);
        let (laid, clamped) = crate::session_pool::parts::factory::session_settings(
            &settings,
            opts.settings.as_ref(),
            opts.requested_permission_mode(),
        );
        assert_eq!(laid.permission_mode(), PermissionMode::Plan, "{asked}");
        assert_eq!(
            clamped.first().map(|c| c.field.as_str()),
            Some("settings.permissions.mode"),
            "{asked}"
        );
    }
}

/// A session's own effort the managed layer sets otherwise is held, reported
/// by its key, and not reported as the session's choice.
#[test]
fn a_managed_effort_holds_the_session_s_own_and_is_reported() {
    use crate::session_pool::parts::factory::{held_keys, reasoning_report};
    use crate::session_pool::parts::specs::SessionSpec;
    let settings = Arc::new(defaults().with_managed(
        Some(settings::managed::from_value(
            "managed",
            serde_json::json!({"model": {"effort": "low"}}),
            &crate::settings_sections::all(),
        )),
        &crate::settings_sections::all(),
    ));
    let mut spec = SessionSpec::default();
    spec.change_layer(|layer| {
        layer.insert(
            "model".into(),
            serde_json::json!({"effort": "high", "thinking": "off"}),
        );
    });
    let held = held_keys(&settings, &spec, &["model.effort", "model.thinking"]);
    assert_eq!(
        held,
        [crate::session_pool::api::ClampedOption {
            field: "settings.model.effort".into(),
            requested: serde_json::json!("high"),
            applied: serde_json::json!("low"),
        }]
    );
    let report = reasoning_report(&settings, &spec);
    assert_eq!(report.effort, Some(base::interface::model::Effort::Low));
    assert_eq!(report.effort_source, runtime::agent::ChoiceSource::Settings);
    assert_eq!(report.thinking, base::interface::model::ThinkingMode::Off);
    assert_eq!(
        report.thinking_source,
        runtime::agent::ChoiceSource::Session
    );
}
