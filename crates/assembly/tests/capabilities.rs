//! 能力位与单元：属于某个单元的能力位只在编进了这个单元的构建里报。最小档用
//! `cargo test -p agix-assembly --no-default-features --test capabilities` 跑。

use assembly::discovery::{capabilities, CAPABILITIES, UNIT_CAPABILITIES};

#[test]
fn a_capability_of_a_unit_is_reported_exactly_when_the_unit_is_built() {
    let modules = assembly::modules::compiled();
    let reported = capabilities();
    for (capability, unit) in UNIT_CAPABILITIES {
        assert_eq!(
            reported.contains(capability),
            modules.contains(unit),
            "{capability} ({unit}), with modules {modules:?}"
        );
        assert!(!CAPABILITIES.contains(capability), "{capability} twice");
    }
}

/// A unit named wrong would leave its capabilities out of every build.
#[test]
fn every_unit_a_capability_names_is_a_module_name() {
    let full = [
        "schedule",
        "history-archive",
        "telemetry",
        "admin-rpc",
        "permissions",
        "hooks",
        "mcp",
        "skills",
        "agents",
        "plugin-packages",
    ];
    for (capability, unit) in UNIT_CAPABILITIES {
        assert!(
            full.contains(unit),
            "{capability}: {unit} is not a module name"
        );
    }
    let modules = assembly::modules::compiled();
    if full.iter().all(|unit| modules.contains(unit)) {
        let reported = capabilities();
        for (capability, _) in UNIT_CAPABILITIES {
            assert!(reported.contains(capability), "{capability}");
        }
    }
}
