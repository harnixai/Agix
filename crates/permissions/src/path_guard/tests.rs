use super::*;
use base::interface::permission::PathGuard;

/// A project whose path is not in NFC — a folder Finder made, on macOS —
/// still has its settings and secrets kept from a rewind.
#[test]
fn a_path_not_in_nfc_still_meets_the_deny_list() {
    for name in [".agix", ".codix"] {
        let layout = base::paths::Layout::new(name).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project = std::fs::canonicalize(dir.path())
            .unwrap()
            .join("De\u{301}veloppement");
        std::fs::create_dir_all(layout.project_dir(&project)).unwrap();
        let sensitive = base::paths::SensitivePaths::new(None, Some(&project), layout.clone());
        let policy = WritePolicy::new(project.clone(), Arc::new(sensitive));
        let own = format!("{}/settings.json", layout.project_dir_name());
        for rel in [own.as_str(), ".agix/settings.json", ".env"] {
            let got = restore_verdict(&project.join(rel), &policy);
            assert!(got.is_err(), "{name} {rel}: {got:?}");
        }
        assert_eq!(
            restore_verdict(&project.join("notes.txt"), &policy),
            Ok(false)
        );
    }
}

#[tokio::test]
async fn a_restore_is_judged_from_the_calls_context() {
    let dir = tempfile::tempdir().unwrap();
    let project = std::fs::canonicalize(dir.path()).unwrap().join("p");
    std::fs::create_dir_all(&project).unwrap();
    let ctx = session_state::testing::tool_context_for_test(
        base::interface::exec::ExecProviders::in_process(),
        project.clone(),
    );
    let rules = PathRules;
    assert_eq!(
        rules.restore_check(&ctx, &project.join("a.txt")).await,
        Ok(false)
    );
    assert_eq!(
        rules
            .restore_check(&ctx, &dir.path().join("elsewhere.txt"))
            .await,
        Ok(true)
    );
}

#[test]
fn the_scopes_it_hands_out_are_this_crates() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("forge")).unwrap();
    let (scope, dropped) = PathRules.command_writes(&["forge/**".into(), "**".into()], root);
    assert_eq!(dropped, ["**"]);
    assert!(scope.covers("forge/a.yaml", root));
    assert!(!scope.covers("src/main.rs", root));
    assert_eq!(scope.grants().len(), 1);

    let held = PathRules.host_writes(&["out/**".into()], root);
    assert!(held.covers("out/x.txt", root));
    std::fs::create_dir_all(root.join("out")).unwrap();
    assert_eq!(held.fixed_prefixes_within(root), [root.join("out")]);

    let paths = base::paths::SensitivePaths::new(None, Some(root), Default::default());
    assert!(PathRules.reaches_configuration(".git/hooks/pre-commit", root, &paths));
    assert!(!PathRules.reaches_configuration("forge/a.yaml", root, &paths));
}
