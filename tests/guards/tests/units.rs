//! Where the optional units show in the source: the turn loop and the crates
//! around it know no unit and no feature; the assembly decides which units are
//! compiled in only in the places listed here.
//!
//! A unit is a part of the engine a build may leave out (`docs/build_profiles.md`).
//! The kernel reaches the four that have a crate (`telemetry`, `hooks`, `memory`,
//! `permissions`) only through contracts in `base`, and the assembly names a
//! unit's feature in `#[cfg]` only where it wires that unit in or serves its
//! methods, so a new unit cannot spread through the pool as scattered `#[cfg]`.

use guards::allow::{self, Finding};
use guards::{par_flat_map, scan, ws, SourceFile, View};

const TURN_DIR: &str = "crates/runtime/src/agent/turn/";
const ASSEMBLY_SRC: &str = "crates/assembly/src/";

const UNIT_CRATES: &[&str] = &["telemetry", "hooks", "memory", "permissions"];
const KERNEL_AND_MODULES: &[&str] = &[
    "runtime",
    "agents",
    "skills",
    "session",
    "compaction",
    "scene",
];
const UNIT_FEATURES: &[&str] = &[
    "telemetry",
    "hooks",
    "memory",
    "permissions",
    "coding-tools",
    "schedule",
    "watch",
    "admin-rpc",
    "history-archive",
];

/// Where assembly's production code may name a unit feature in a `cfg`, each
/// with why. A path ending in `/` is a directory.
const CFG_LOCATIONS: &[(&str, &str)] = &[
    (
        "units/",
        "the units' own live/off pairs and the seam that picks them",
    ),
    (
        "server/methods/",
        "a method's handler exists only with the unit that serves it",
    ),
    (
        "modules.rs",
        "the module list names the units a session is assembled with",
    ),
    (
        "assemble.rs",
        "the one place a session's units are put together",
    ),
    (
        "embed.rs",
        "the embedding entry's report of which units it runs",
    ),
    ("doctor.rs", "doctor reports each unit's state"),
    (
        "lib.rs",
        "the crate's module declarations: a unit's modules exist only with it",
    ),
    ("watch_hub/", "the file watcher is the `watch` unit"),
    (
        "session_pool/builder.rs",
        "the pool is built with the units that are compiled in",
    ),
    (
        "session_pool/mod.rs",
        "the pool's module declarations for gated parts",
    ),
    (
        "session_pool/pool_telemetry.rs",
        "the telemetry-gated facade module",
    ),
    (
        "session_pool/facade/",
        "facade methods that exist only with the unit that serves them",
    ),
    (
        "session_pool/parts/scheduler/",
        "the scheduler is the `schedule` unit",
    ),
    (
        "session_pool/parts/bindings/mod.rs",
        "script bindings of a unit's methods",
    ),
    ("session_pool/parts/events.rs", "daemon events a unit emits"),
    (
        "session_pool/parts/live.rs",
        "the live-session registry's unit-backed fields",
    ),
    (
        "session_pool/parts/phase.rs",
        "the startup phases a unit adds",
    ),
    (
        "session_pool/parts/scenes.rs",
        "the scene catalog's admin methods",
    ),
    (
        "session_pool/parts/specs.rs",
        "the spec store's settings checks per unit",
    ),
    (
        "session_pool/parts/mcp_hub/",
        "the MCP hub's permission-gated halves",
    ),
];

fn in_listed_location(rel: &str) -> bool {
    let local = rel.strip_prefix(ASSEMBLY_SRC).unwrap_or(rel);
    CFG_LOCATIONS.iter().any(|(loc, _)| {
        if loc.ends_with('/') {
            local.starts_with(loc)
        } else {
            local == *loc
        }
    })
}

fn production(packages: &'static [&str]) -> impl Iterator<Item = &'static SourceFile> {
    ws().production()
        .filter(move |f| packages.contains(&f.package.as_str()))
}

#[test]
fn the_turn_loop_names_no_feature() {
    let files: Vec<&SourceFile> = ws()
        .production()
        .filter(|f| f.rel.starts_with(TURN_DIR))
        .collect();
    allow::non_vacuous("units::turn files", files.len(), 5);
    let found = par_flat_map(files, |f| {
        scan::cfg_features(f, View::Prod)
            .into_iter()
            .map(|(name, hit)| Finding {
                key: format!("{} feature = \"{name}\"", f.rel),
                hit,
            })
            .collect()
    });
    allow::check(
        "units::TURN_HAS_NO_FEATURES",
        found,
        &[],
        "the turn loop reaches a unit through the contract in `base`; the assembly decides \
         whether one is behind it",
    );
}

#[test]
fn the_kernel_and_the_modules_name_no_unit_crate() {
    let files: Vec<&SourceFile> = production(KERNEL_AND_MODULES).collect();
    allow::non_vacuous("units::kernel files", files.len(), 100);
    let found = par_flat_map(files, |f| {
        scan::crate_paths(f, View::Prod)
            .into_iter()
            .filter(|(path, _)| {
                path.first()
                    .is_some_and(|first| UNIT_CRATES.contains(&first.as_str()))
            })
            .map(|(path, hit)| Finding {
                key: format!("{} {}", f.rel, path.join("::")),
                hit,
            })
            .collect()
    });
    allow::check(
        "units::NO_UNIT_CRATE_IN_THE_KERNEL",
        found,
        &[],
        "use the contract in `base` (`base::telemetry`, `base::interface::hooks`, \
         `base::interface::memory_contracts`, `base::interface::permission`) instead",
    );
}

#[test]
fn a_unit_feature_is_named_in_a_cfg_only_where_the_assembly_wires_units() {
    let files: Vec<&SourceFile> = production(&["assembly"]).collect();
    allow::non_vacuous("units::assembly files", files.len(), 100);
    let found = par_flat_map(files, |f| {
        scan::cfg_features(f, View::Prod)
            .into_iter()
            .filter(|(name, _)| UNIT_FEATURES.contains(&name.as_str()))
            .filter(|_| !in_listed_location(&f.rel))
            .map(|(name, hit)| Finding {
                key: format!("{} feature = \"{name}\"", f.rel),
                hit,
            })
            .collect()
    });
    allow::check(
        "units::CFG_LOCATIONS",
        found,
        &[],
        "put the unit-specific code behind the unit's live/off pair in `units/`, or list the \
         location in CFG_LOCATIONS with why a `cfg` belongs there",
    );
}

#[test]
fn every_listed_cfg_location_still_names_a_unit_feature() {
    let mut used = std::collections::BTreeSet::new();
    for f in production(&["assembly"]) {
        if scan::cfg_features(f, View::Prod)
            .iter()
            .any(|(name, _)| UNIT_FEATURES.contains(&name.as_str()))
        {
            for (i, (loc, _)) in CFG_LOCATIONS.iter().enumerate() {
                let local = f.rel.strip_prefix(ASSEMBLY_SRC).unwrap_or(&f.rel);
                if (loc.ends_with('/') && local.starts_with(loc)) || local == *loc {
                    used.insert(i);
                }
            }
        }
    }
    let stale: Vec<&str> = CFG_LOCATIONS
        .iter()
        .enumerate()
        .filter(|(i, _)| !used.contains(i))
        .map(|(_, (loc, _))| *loc)
        .collect();
    assert!(
        stale.is_empty(),
        "CFG_LOCATIONS lists {stale:?}, where no unit feature is named in a `cfg` any more: \
         take them off"
    );
}
