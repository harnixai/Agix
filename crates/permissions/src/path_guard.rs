//! The engine's own judgments of how far a scope reaches (`base::interface::permission::PathGuard`)
//! made with this crate's path safety, write scopes and grant breadth: what a rewind may
//! restore, where a plugin command or a host-started delegate may write, and
//! whether a narrow-only grant stays narrow.

use crate::path_safety::{check_write_for, PathSafetyError, WritePolicy};
use crate::write_scope::WriteScope;
use async_trait::async_trait;
use base::interface::permission::{Grant, GrantError, PathGuard};
use base::permission::PermissionRule;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Default, Clone, Copy)]
pub struct PathRules;

#[async_trait]
impl PathGuard for PathRules {
    async fn restore_check(
        &self,
        ctx: &base::tool::ToolContext,
        target: &Path,
    ) -> Result<bool, String> {
        restore_verdict(target, &WritePolicy::for_call(ctx).await)
    }

    fn command_writes(
        &self,
        globs: &[String],
        root: &Path,
    ) -> (
        Arc<dyn base::interface::permission::WriteScope>,
        Vec<String>,
    ) {
        let (scope, dropped) = WriteScope::new(globs, root);
        (Arc::new(scope), dropped)
    }

    fn host_writes(
        &self,
        globs: &[String],
        cwd: &Path,
    ) -> Arc<dyn base::interface::permission::WriteScope> {
        Arc::new(WriteScope::of_host(globs, cwd))
    }

    fn reaches_configuration(
        &self,
        path: &str,
        cwd: &Path,
        paths: &base::paths::SensitivePaths,
    ) -> bool {
        WriteScope::reaches_configuration(path, cwd, paths)
    }

    fn admits(&self, grant: &Grant) -> Result<(), GrantError> {
        narrow_enough(grant)
    }
}

/// `Err(TooBroad)` for a narrow-only grant that reaches as far as the bare
/// tool or out of its directory (`dangerous::is_unscoped_grant_in`).
pub fn narrow_enough(grant: &Grant) -> Result<(), GrantError> {
    let too_broad = grant.narrow_only.as_deref().is_some_and(|root| {
        crate::dangerous::is_unscoped_grant_in(&grant.tool_name, grant.content.as_deref(), root)
    });
    match too_broad {
        true => Err(GrantError::too_broad(grant)),
        false => Ok(()),
    }
}

/// `Ok(true)` outside the writable roots, `Err` for a path never written.
/// The NFC check is about how a model spelled a path; a rewind's comes from
/// the log, and the checks after it must still run.
pub(crate) fn restore_verdict(target: &Path, policy: &WritePolicy) -> Result<bool, String> {
    let checked = match check_write_for(target, target, policy) {
        Err(PathSafetyError::UnicodeNormalizationAttack { normalized, .. }) => {
            check_write_for(&normalized, target, policy)
        }
        other => other,
    };
    match checked {
        Ok(()) => Ok(false),
        Err(PathSafetyError::OutsideAllowedRoots { .. }) => Ok(true),
        Err(e) => Err(e.to_string()),
    }
}

impl base::interface::permission::WriteScope for WriteScope {
    fn covers(&self, path: &str, cwd: &Path) -> bool {
        WriteScope::covers(self, path, cwd)
    }
    fn grants(&self) -> Vec<PermissionRule> {
        WriteScope::grants(self)
    }
    fn fixed_prefixes_within(&self, root: &Path) -> Vec<PathBuf> {
        WriteScope::fixed_prefixes_within(self, root)
    }
}

#[cfg(test)]
mod tests;
