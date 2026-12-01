//! What keeps an unattended command from having another process act for it
//! outside the sandbox: the host's IPC namespace, the session bus and the
//! terminal multiplexers' sockets.

use super::super::{multiplexer_paths, SandboxPolicy};
use super::hide;
use std::path::{Path, PathBuf};

pub(super) fn isolate_ipc(args: &mut Vec<String>, policy: &SandboxPolicy) {
    if !policy.deny_ipc_escapes {
        return;
    }
    args.push("--unshare-ipc".into());
    let multiplexers: Vec<PathBuf> = multiplexer_paths()
        .into_iter()
        .filter(|p| !p.starts_with("/tmp") || bound_back_into_tmp(args, p))
        .collect();
    for p in session_bus_paths().into_iter().chain(multiplexers) {
        hide(args, &p);
    }
}

/// Whether a bind laid after `/tmp`'s tmpfs shows `path`, which the tmpfs
/// hides otherwise.
fn bound_back_into_tmp(args: &[String], path: &Path) -> bool {
    let Some(tmpfs) = args.windows(2).position(|w| w == ["--tmpfs", "/tmp"]) else {
        return true;
    };
    args[tmpfs..].windows(3).any(|w| {
        matches!(
            w[0].as_str(),
            "--bind" | "--bind-try" | "--ro-bind" | "--ro-bind-try"
        ) && path.starts_with(&w[2])
    })
}

/// Where this user's session D-Bus and systemd user manager listen. An
/// abstract socket (`unix:abstract=`) has no path to hide; only
/// `--unshare-net` reaches it.
fn session_bus_paths() -> Vec<PathBuf> {
    bus_paths(
        std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from),
        std::env::var("DBUS_SESSION_BUS_ADDRESS").ok().as_deref(),
    )
}

pub(in super::super) fn bus_paths(
    runtime_dir: Option<PathBuf>,
    bus_address: Option<&str>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(runtime) = runtime_dir {
        paths.push(runtime.join("bus"));
        paths.push(runtime.join("systemd"));
    }
    if let Some(address) = bus_address {
        paths.extend(
            address
                .split(';')
                .flat_map(|a| a.split(','))
                .filter_map(|kv| kv.strip_prefix("unix:path=").or(kv.strip_prefix("path=")))
                .map(PathBuf::from),
        );
    }
    paths.sort();
    paths.dedup();
    paths
}
