//! Tool security helpers: where a path a tool names resolves and lands, and
//! whether a URL's host is one the settings vouch for. What the file tools
//! may read and write is in `file_access`, there only with the `coding` tools.

#[cfg(feature = "coding")]
mod file_access;

#[cfg(feature = "coding")]
pub(crate) use file_access::landing;
#[cfg(feature = "coding")]
pub use file_access::{
    credentials, read_allowed, read_facts, readable_roots, walk_exclusion, within_readable_roots,
    write_facts, SessionCredentials,
};

use base::interface::exec::FileSystem;
use std::path::{Component, Path, PathBuf};

/// A relative path resolved against `cwd`; an absolute one is returned as is.
pub fn resolve_path(s: &str, cwd: &Path) -> PathBuf {
    let p = PathBuf::from(s);
    if p.is_absolute() {
        p
    } else {
        cwd.join(p)
    }
}

/// Detect path traversal attempts via `../` sequences.
pub fn contains_path_traversal(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

/// The file a write to `raw` lands on, for the permission check, the
/// read-before-write check and the write itself alike.
///
/// The normalized spelling when it means the same file, which keeps it the
/// key a `Read` of that spelling recorded. Otherwise — a `..` after a symlink,
/// which the OS resolves from the link's target, not from the link — the
/// path as the filesystem resolves it, so the write cannot land anywhere the
/// check did not look.
pub async fn resolve_write_target(raw: &str, cwd: &Path, fs: &dyn FileSystem) -> PathBuf {
    let joined = cwd.join(raw);
    let lexical = base::path::normalize_lexically(&joined);
    if !contains_path_traversal(&joined) {
        return lexical;
    }
    let physical = fs.canonicalize_best_effort(&joined).await;
    if fs.canonicalize_best_effort(&lexical).await == physical {
        lexical
    } else {
        physical
    }
}

/// Whether `web.allowed_domains` names the host `url` reaches. What the
/// url carries reaches that host, so `acceptEdits` sends a request without
/// asking only to a host the settings vouch for.
pub fn allowed_domains_name(url: &str, ctx: &base::tool::ToolContext) -> bool {
    base::url_rule::NormalizedUrl::parse(url).is_some_and(|url| {
        base::interface::exec::domains_name_host(&ctx.config.sandbox.allowed_domains, url.host())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_write_target_follows_the_os_through_a_symlink_before_a_dotdot() {
        let fs = platform::LocalFileSystem;
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (proj, outside) = (root.join("proj"), root.join("outside"));
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(outside.join("sub")).unwrap();
        std::os::unix::fs::symlink(outside.join("sub"), proj.join("link")).unwrap();

        assert_eq!(
            resolve_write_target("link/../x", &proj, &fs).await,
            outside.join("x")
        );
        assert_eq!(
            resolve_write_target("src/../a.txt", &proj, &fs).await,
            proj.join("a.txt")
        );
        assert_eq!(
            resolve_write_target("new/../b.txt", &proj, &fs).await,
            proj.join("b.txt")
        );
    }

    #[test]
    fn detects_traversal() {
        assert!(contains_path_traversal(Path::new("../etc/passwd")));
        assert!(!contains_path_traversal(Path::new("foo/bar.txt")));
    }
}
