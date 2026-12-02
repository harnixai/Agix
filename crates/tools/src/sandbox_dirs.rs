//! What a session's sandboxed commands may write besides their working
//! directory: what the shell-running tools confine a command to, and what a
//! directory a host adds is checked against, in a build with or without them.

use std::path::PathBuf;

/// What a session's sandboxed commands may write besides its working
/// directory and [`platform::sandbox::implicit_writable_roots`]: its writable
/// directories, its package caches, and `session_tmp`, its `TMPDIR`.
pub fn writable_dirs(env: &base::context::SessionEnv, session_tmp: PathBuf) -> Vec<PathBuf> {
    env.additional_writable_dirs
        .iter()
        .cloned()
        .chain(cache_directories(env))
        .chain([session_tmp])
        .collect()
}

pub(crate) fn cache_directories(env: &base::context::SessionEnv) -> Vec<PathBuf> {
    let home = base::paths::home_dir();
    env.cache_directories
        .iter()
        .filter_map(|dir| match dir.strip_prefix("~") {
            Ok(rest) => home.as_ref().map(|h| h.join(rest)),
            Err(_) => Some(dir.clone()),
        })
        .collect()
}
