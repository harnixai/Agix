//! `script_binding_tests` 原样搬来的用例。

use super::*;
use crate::session_pool::parts::factory::{operator_script_bindings, refuse_unrunnable_guards};
use base::interface::script::ScriptBinding;
use base::permission::ProjectTrust;

#[test]
fn a_relative_binding_does_not_reach_into_an_untrusted_project() {
    let binding = |path: &str| ScriptBinding {
        path: path.into(),
        point: "prompt.block".into(),
        entry: "block".into(),
        timeout_ms: None,
        calls_per_turn: None,
    };
    let mut values = Settings::defaults_for("m");
    values.set_section(&crate::settings_sections::ScriptBindings(vec![
        binding("scripts/x.js"),
        binding("/opt/agix/y.js"),
    ]));
    let paths = |trust: ProjectTrust| {
        let settings =
            settings::LoadedSettings::new(values.clone(), base::paths::PathSettings::default())
                .with_project_layer(settings::trust::ProjectLayer {
                    trust,
                    ..Default::default()
                });
        operator_script_bindings(&settings)
            .into_iter()
            .map(|b| b.path)
            .collect::<Vec<_>>()
    };

    assert_eq!(
        paths(ProjectTrust::Untrusted),
        [PathBuf::from("/opt/agix/y.js")]
    );
    for trust in [ProjectTrust::Trusted, ProjectTrust::NoProject] {
        assert_eq!(paths(trust).len(), 2);
    }
}

#[test]
fn a_packages_guard_without_the_script_carrier_is_refused() {
    let package = |name: &str, point: &str| crate::plugins::PackageScripts {
        name: name.into(),
        root: PathBuf::from("/opt/plugins").join(name),
        bindings: vec![ScriptBinding {
            path: "scripts/x.js".into(),
            point: point.into(),
            entry: "run".into(),
            timeout_ms: None,
            calls_per_turn: None,
        }],
    };
    let annotates = || package("notes", "prompt.assemble");
    assert!(refuse_unrunnable_guards(&[annotates()], false).is_ok());

    for point in ["tool.around", "tool.result", "model.message"] {
        let guards = || package("forge", point);
        assert!(refuse_unrunnable_guards(&[annotates(), guards()], true).is_ok());
        let missing = refuse_unrunnable_guards(&[annotates(), guards()], false).unwrap_err();
        assert_eq!(missing.unit, "scripts");
        let said = missing.to_string();
        assert!(
            said.contains("forge") && said.contains(point) && said.contains("`scripts`"),
            "{said}"
        );
    }
}
