//! What the file tools may read without asking and what they say about a
//! write: the readable roots, the session's credentials, and the facts a read
//! or a write hands the permission check.

use base::interface::permission::{PermissionFacts, Reach, Subject};
use permissions::path_rule::is_within_root_resolved;
use std::path::{Path, PathBuf};

use super::resolve_write_target;

/// Where a write to `path` lands: where the permission check judged it to,
/// or — for a call nothing judged — where it resolves now.
pub(crate) async fn landing(path: &Path, ctx: &base::tool::ToolContext) -> PathBuf {
    match ctx.approval.as_ref().and_then(|a| a.landing.clone()) {
        Some(judged) => judged,
        None => ctx.exec.filesystem.canonicalize_best_effort(path).await,
    }
}

/// What a file-writing tool says about writing `file_path` — `None` when the
/// input did not parse: inside the write policy it is `Inside`, outside every
/// root `Outside`, onto a guarded name or system path `Refused`.
pub async fn write_facts(
    tool: &str,
    file_path: Option<&str>,
    ctx: &base::tool::ToolContext,
) -> PermissionFacts {
    use permissions::path_safety::{check_write_for, PathSafetyError};

    let subject = file_path.map_or(Subject::None, |p| Subject::WritePath(p.into()));
    let Some(file_path) = file_path else {
        return PermissionFacts::new(subject, Reach::Unknown)
            .with_question(format!("{tool} requires confirmation"));
    };
    let fs = &*ctx.exec.filesystem;
    let target = resolve_write_target(file_path, &ctx.cwd, fs).await;
    let resolved = fs.canonicalize_best_effort(&target).await;
    let policy = permissions::path_safety::WritePolicy::for_call(ctx).await;
    let facts = match check_write_for(Path::new(file_path), &resolved, &policy) {
        Ok(()) => PermissionFacts::new(subject, Reach::Inside),
        Err(PathSafetyError::OutsideAllowedRoots { .. }) => {
            PermissionFacts::new(subject, Reach::Outside)
                .with_question(format!("{tool} outside the project requires confirmation"))
        }
        Err(err) => PermissionFacts::new(subject, Reach::Refused(format!("{err:?}"))),
    };
    facts.landing_at(resolved)
}

/// What a read-only tool says about reading `target`: `Inside` where
/// [`read_allowed`], `Outside` elsewhere, `Unknown` when the input named no
/// path it could parse.
pub fn read_facts(
    tool: &str,
    subject: Subject,
    target: Option<&Path>,
    ctx: &base::tool::ToolContext,
) -> PermissionFacts {
    let reach = match target {
        Some(path) if read_allowed(path, ctx) => {
            return PermissionFacts::new(subject, Reach::Inside)
        }
        Some(_) => Reach::Outside,
        None => Reach::Unknown,
    };
    PermissionFacts::new(subject, reach)
        .with_question(format!("{tool} outside the project requires confirmation"))
}

/// Where the file tools may read without asking: the project, every
/// directory they may write, `files.read_dirs`, and the host's
/// skill directories the session lists.
pub fn readable_roots(ctx: &base::tool::ToolContext) -> Vec<PathBuf> {
    let env = ctx.session.env();
    std::iter::once(ctx.cwd.clone())
        .chain(env.additional_writable_dirs.iter().cloned())
        .chain(env.read_directories.iter().cloned())
        .chain(env.skill_dirs.get())
        .collect()
}

/// Whether a file tool may read `path` (absolute, or relative to the
/// working directory) without asking — under a [`readable_roots`] entry, or
/// anywhere when the instance sets `files.read_dirs` holding `/`.
///
/// Both the normalized spelling and where the OS takes the path as written
/// have to be inside: the tools open the path as written, and a `..` after a
/// symlink climbs out of the link's target, not out of the link.
///
/// Never for a [`credentials`] location.
pub fn read_allowed(path: &Path, ctx: &base::tool::ToolContext) -> bool {
    !credentials(ctx).hold_any(&ctx.cwd.join(path))
        && (ctx.session.env().read_anywhere || within_readable_roots(path, ctx))
}

/// What a walk from `root` leaves out: the credentials under it, and what a
/// permission rule denies the call.
pub fn walk_exclusion(
    tool: &str,
    ctx: &base::tool::ToolContext,
    root: &Path,
) -> impl Fn(&Path) -> bool + Send + Sync + 'static {
    let credentials = credentials(ctx).excluded_from_walk(root);
    let env = ctx.session.env();
    let denied: Vec<_> = ctx
        .path_denials
        .iter()
        .flat_map(|denials| {
            std::iter::once(&ctx.cwd)
                .chain(&env.refusal_rule_roots)
                .filter_map(|rule_root| denials.denial(tool, rule_root, &[]))
        })
        .collect();
    move |path| credentials(path) || denied.iter().any(|denied| denied(path))
}

/// Where this session's credentials are. The gate refuses a call naming
/// one in every mode; the file tools also leave them out of what a search
/// of a directory above one walks.
pub fn credentials(ctx: &base::tool::ToolContext) -> SessionCredentials {
    SessionCredentials(ctx.config.sandbox.paths.clone())
}

/// [`base::paths::SensitivePaths::is_credential`], judged on both the
/// normalized path and where the filesystem takes it.
#[derive(Debug, Clone)]
pub struct SessionCredentials(std::sync::Arc<base::paths::SensitivePaths>);

impl SessionCredentials {
    pub fn hold_any(&self, path: &Path) -> bool {
        self.0.is_credential(&base::path::normalize_lexically(path))
            || self.0.is_credential(&base::path::resolve_physically(path))
    }

    /// What a walk from `root` leaves out, for a walk that follows no
    /// symlink below `root`: each entry judged as spelled under `root` and
    /// as under where `root` resolves, without resolving entry by entry.
    pub fn excluded_from_walk(
        &self,
        root: &Path,
    ) -> impl Fn(&Path) -> bool + Send + Sync + 'static {
        let credentials = self.0.clone();
        let root = base::path::normalize_lexically(root);
        let real = base::path::resolve_physically(&root);
        move |path| {
            let path = base::path::normalize_lexically(path);
            credentials.is_credential(&path)
                || path
                    .strip_prefix(&root)
                    .is_ok_and(|rest| credentials.is_credential(&real.join(rest)))
        }
    }
}

/// Both where `path` reads as written and where the filesystem actually
/// lands it are inside a readable root.
pub fn within_readable_roots(path: &Path, ctx: &base::tool::ToolContext) -> bool {
    let written = ctx.cwd.join(path);
    let roots: Vec<PathBuf> = readable_roots(ctx)
        .iter()
        .map(|root| base::path::normalize_lexically(root))
        .collect();
    [
        base::path::normalize_lexically(&written),
        base::path::resolve_physically(&written),
    ]
    .iter()
    .all(|p| roots.iter().any(|root| is_within_root_resolved(p, root)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_read_through_a_symlink_before_a_dotdot_is_judged_where_it_lands() {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let (proj, outside) = (root.join("proj"), root.join("outside"));
        std::fs::create_dir_all(proj.join("src")).unwrap();
        std::fs::create_dir_all(outside.join("sub")).unwrap();
        std::fs::write(outside.join("secret"), "s").unwrap();
        std::fs::write(proj.join("secret"), "p").unwrap();
        std::os::unix::fs::symlink(outside.join("sub"), proj.join("link")).unwrap();
        let ctx = session_state::testing::tool_context_for_test(
            platform::local_providers(),
            proj.clone(),
        );

        assert_eq!(
            std::fs::read_to_string(proj.join("link/../secret")).unwrap(),
            "s"
        );
        assert!(!read_allowed(Path::new("link/../secret"), &ctx));
        assert!(!read_allowed(&proj.join("link/../secret"), &ctx));
        assert!(read_allowed(Path::new("src/../secret"), &ctx));
        assert!(read_allowed(Path::new("secret"), &ctx));
    }

    #[test]
    fn a_credential_is_not_readable_even_where_everything_is() {
        for name in [".agix", ".codix"] {
            a_credential_is_not_readable_in(name);
        }
    }

    fn a_credential_is_not_readable_in(own: &str) {
        let dir = tempfile::tempdir().unwrap();
        let (proj, state) = (dir.path().join("proj"), dir.path().join("state"));
        let mut ctx = session_state::testing::tool_context_for_test(
            platform::local_providers(),
            proj.clone(),
        );
        ctx.sandbox_mut().paths = std::sync::Arc::new(base::paths::SensitivePaths::new(
            Some(&state),
            None,
            base::paths::Layout::new(own).unwrap(),
        ));
        let session = session_state::SessionState::for_tests_in(base::context::SessionEnv {
            read_anywhere: true,
            ..base::context::SessionEnv::new(proj)
        });
        ctx.session = std::sync::Arc::new(session);

        assert!(!read_allowed(&state.join("mcp/oauth/x.json"), &ctx));
        assert!(!read_allowed(&state.join("settings.json"), &ctx));
        let own = Path::new(own);
        assert!(!read_allowed(&own.join("settings.local.json"), &ctx));
        assert!(!read_allowed(Path::new(".agix/mcp.local.json"), &ctx));
        assert!(read_allowed(&state.join("skills/x/SKILL.md"), &ctx));
        assert!(read_allowed(&own.join("settings.json"), &ctx));

        let excluded = credentials(&ctx).excluded_from_walk(&state);
        assert!(excluded(&state.join("mcp/oauth")));
        assert!(excluded(&state.join("daemon/auth")));
        assert!(!excluded(&state.join("mcp")));
        assert!(!excluded(&state.join("daemon/instances.d")));
    }
}
