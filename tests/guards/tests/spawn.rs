//! Production code hands tokio its tasks only through `agix-spawn`, which
//! boxes the future (or the blocking closure) first. tokio compiles its task
//! machinery once for every type it is handed, so a direct `tokio::spawn`
//! adds a copy of it per call site; through `agix-spawn` there is one per
//! output type. Test code and test-support packages under `tests/` may spawn
//! however they like.

use guards::{ws, Hit};

const DIRECT: &[(&str, &str)] = &[
    ("tokio::spawn(", "spawn::task"),
    ("tokio::task::spawn(", "spawn::task"),
    ("tokio::task::spawn_blocking(", "spawn::blocking"),
    (".spawn(async", "spawn::task_on / spawn::task_in"),
    (".spawn_blocking(", "spawn::blocking_on"),
];

#[test]
fn production_code_spawns_through_agix_spawn() {
    let mut found = Vec::new();
    for file in ws()
        .production()
        .filter(|f| f.package != "spawn" && !ws().package(&f.package).dir.starts_with("tests/"))
    {
        for (i, line) in file.text.lines().enumerate() {
            let n = i + 1;
            if file.is_test_line(n) || line.trim_start().starts_with("//") {
                continue;
            }
            for (pattern, instead) in DIRECT {
                if line.contains(pattern) {
                    let hit = Hit {
                        file: file.rel.clone(),
                        line: n,
                        snippet: line.trim().to_string(),
                    };
                    found.push(format!("{hit}  (use {instead})"));
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "tokio spawned directly; go through `agix-spawn` so tokio's task code is not compiled \
         once per call site:\n  {}",
        found.join("\n  ")
    );
}
