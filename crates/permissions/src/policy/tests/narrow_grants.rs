//! A narrow-only grant — a project's, a plugin's or a host's skill's — is
//! kept only when it narrows its tool to content inside the project, a
//! program or a registrable domain.

use super::*;
use base::interface::permission::{Grant, GrantError, GrantScope, PermissionGrants};

fn grant(tool: &str, content: &str, root: &std::path::Path) -> Grant {
    Grant::new(tool, Some(content.into()), GrantScope::Turn).narrow_only_within(root.to_path_buf())
}

#[tokio::test]
async fn a_grant_reaching_as_far_as_the_bare_tool_or_out_of_the_project_is_too_broad() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let policy = Policy::empty();
    let broad = [
        ("Bash", "*"),
        ("Write", "**"),
        ("Edit", "/**"),
        ("Write", "x/../../../../../../../../**"),
        ("Edit", "/U*/**"),
        ("Bash", "b*"),
        ("Bash", "bash:*"),
        ("WebFetch", "https://*.co.uk/**"),
    ];
    for (tool, content) in broad {
        let refused = policy.grant(grant(tool, content, root)).await;
        assert!(
            matches!(refused, Err(GrantError::TooBroad { .. })),
            "{tool}({content}): {refused:?}"
        );
    }
    let bare = Grant::new("Bash", None, GrantScope::Turn).narrow_only_within(root.to_path_buf());
    assert!(matches!(
        policy.grant(bare).await,
        Err(GrantError::TooBroad { .. })
    ));
    assert!(policy.rules().is_empty(), "{:?}", policy.rules());

    let scoped = [
        ("Bash", "cargo test:*"),
        ("Write", "src/**"),
        ("WebFetch", "https://*.example.com/**"),
    ];
    for (tool, content) in scoped {
        policy.grant(grant(tool, content, root)).await.unwrap();
    }
    assert_eq!(policy.rules().len(), scoped.len());
}

#[tokio::test]
async fn a_grant_from_the_users_own_skill_may_be_blanket() {
    let policy = Policy::empty();
    policy
        .grant(Grant::new("Bash", None, GrantScope::Turn))
        .await
        .unwrap();
    assert_eq!(policy.rules().len(), 1);
}

/// A session's permission keeps a narrow-only grant only where its path
/// guard judges it narrow; with no guard, none.
#[test]
fn a_permission_without_a_path_guard_admits_no_narrow_only_grant() {
    use base::interface::permission::PermissionSet;
    let root = std::path::Path::new("/p");
    let scoped = grant("Bash", "cargo test:*", root);
    let unguarded = PermissionSet::of(Arc::new(Policy::empty()));
    assert!(matches!(
        unguarded.admits(&scoped),
        Err(GrantError::TooBroad { .. })
    ));
    assert!(unguarded
        .admits(&Grant::new(
            "Bash",
            Some("cargo test:*".into()),
            GrantScope::Turn
        ))
        .is_ok());
    let guarded = unguarded.with_paths(Arc::new(crate::path_guard::PathRules));
    guarded.admits(&scoped).unwrap();
    assert!(guarded.admits(&grant("Bash", "*", root)).is_err());
}

/// What an embedder that builds its own permission gets from
/// `session_set`: a narrow-only grant inside the project is kept, where a
/// set of the policy alone, with no path guard, refuses it.
#[test]
fn the_session_set_admits_a_narrow_grant_the_policy_alone_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let narrow = grant("Write", "src/**", dir.path());
    let whole = crate::session_set(Policy::empty());
    assert!(whole.paths.is_some() && whole.grants.is_some());
    whole.admits(&narrow).unwrap();

    let bare = base::interface::permission::PermissionSet::of(std::sync::Arc::new(Policy::empty()));
    assert!(matches!(
        bare.admits(&narrow),
        Err(GrantError::TooBroad { .. })
    ));
}
