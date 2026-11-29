//! What a sandboxed command started after it left the command's process group.
//!
//! A command leads a group of its own, and stopping the group reaches what it
//! started — but not a descendant that made a session of its own (`setsid`),
//! which then belongs to neither the group nor, once its parent exits, the
//! command's process tree. On Linux the sandbox's PID namespace ends those with
//! the command. macOS has no such namespace; what follows a process there
//! wherever it is reparented, and what it cannot shed, is its sandbox. So the
//! macOS profile of each command denies the lookup of a mach service named for
//! that command alone — its tag, which no service answers to and no other
//! profile names — and [`members`] asks the kernel which processes that
//! profile holds.
//!
//! The question is `sandbox_check`, which `libsystem_sandbox` exports and no
//! SDK header declares. It is looked up at run time; where it is missing,
//! [`available`] says so, no tag is handed out, and nothing is found or
//! stopped by one. Everywhere but macOS the same: there are no tags.

const PREFIX: &str = "agix.process-tag.";

/// A fresh tag, or `None` where tags cannot be read back.
pub fn new_tag() -> Option<String> {
    available().then(|| format!("{PREFIX}{}", base::id::Id::new()))
}

/// Whether `name` is one `new_tag` could have handed out, for a tag read
/// back from somewhere this process does not own.
pub fn is_tag(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|id| base::id::Id::parse(id).is_ok())
}

/// Whether this machine can tell which processes carry a tag.
pub fn available() -> bool {
    imp::available()
}

/// The processes that carry `tag`, as of now, zombies left out.
pub fn members(tag: &str) -> Vec<i32> {
    imp::members(tag)
}

/// Whether `pid` carries `tag`.
pub fn carries(pid: i32, tag: &str) -> bool {
    imp::carries(pid, tag)
}

/// The tags of `tags` that some process still carries.
pub fn living<'a>(tags: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let tags: Vec<&str> = tags.into_iter().collect();
    if tags.is_empty() {
        return tags;
    }
    let pids = imp::candidates();
    tags.into_iter()
        .filter(|tag| pids.iter().any(|&pid| imp::live_carrier(pid, tag)))
        .collect()
}

/// `signal` to every process that carries `tag`.
#[cfg(unix)]
pub fn signal(tag: &str, signal: libc::c_int) {
    for pid in members(tag) {
        // SAFETY: plain integers; a pid that has exited since is `ESRCH`.
        unsafe { libc::kill(pid, signal) };
    }
}

/// `SIGKILL` to every process that carries `tag`, again for those started
/// while it ran, until a pass finds none it had not already sent one. Each is
/// stopped before it is killed, so that one forking as fast as it can is
/// caught between passes.
#[cfg(unix)]
pub fn kill(tag: &str) {
    const PASSES: usize = 64;
    let mut killed = std::collections::BTreeSet::new();
    for _ in 0..PASSES {
        let found: Vec<i32> = members(tag)
            .into_iter()
            .filter(|pid| !killed.contains(pid))
            .collect();
        if found.is_empty() {
            return;
        }
        for &pid in &found {
            // SAFETY: as in `signal`.
            unsafe { libc::kill(pid, libc::SIGSTOP) };
        }
        for &pid in &found {
            // SAFETY: as in `signal`.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
        killed.extend(found);
    }
}

/// The rule a sandbox profile carries `tag` by.
pub fn profile_rule(tag: &str) -> String {
    format!("(deny mach-lookup (global-name \"{tag}\"))\n")
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod imp {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::sync::OnceLock;

    type SandboxCheck = unsafe extern "C" fn(libc::pid_t, *const c_char, c_int, ...) -> c_int;

    /// `SANDBOX_FILTER_GLOBAL_NAME` of the private header.
    const FILTER_GLOBAL_NAME: c_int = 2;
    /// `SANDBOX_CHECK_NO_REPORT`: without it every denied answer is logged as
    /// a violation by the process asked about.
    const CHECK_NO_REPORT: c_int = 0x4000_0000;
    /// `PROC_UID_ONLY` and `PROC_RUID_ONLY` of `<libproc.h>`.
    const PROC_UID_ONLY: u32 = 4;
    const PROC_RUID_ONLY: u32 = 5;
    const RTLD_DEFAULT: *mut c_void = -2isize as *mut c_void;

    fn sandbox_check() -> Option<SandboxCheck> {
        static CHECK: OnceLock<Option<usize>> = OnceLock::new();
        let address = CHECK.get_or_init(|| {
            // SAFETY: a lookup by a NUL-terminated name in the images loaded.
            let found = unsafe { libc::dlsym(RTLD_DEFAULT, c"sandbox_check".as_ptr()) };
            (!found.is_null()).then_some(found as usize)
        });
        let address = (*address)?;
        // SAFETY: `sandbox_check` has had this signature since it appeared.
        Some(unsafe { std::mem::transmute::<usize, SandboxCheck>(address) })
    }

    pub(super) fn available() -> bool {
        sandbox_check().is_some()
    }

    fn denies_lookup(check: SandboxCheck, pid: i32, name: &CString) -> bool {
        // SAFETY: `name` is NUL-terminated and outlives the call, which reads
        // it as the one variadic argument this filter type takes.
        unsafe {
            check(
                pid,
                c"mach-lookup".as_ptr(),
                FILTER_GLOBAL_NAME | CHECK_NO_REPORT,
                name.as_ptr(),
            ) == 1
        }
    }

    pub(super) fn carries(pid: i32, tag: &str) -> bool {
        let Some(check) = sandbox_check() else {
            return false;
        };
        let (Ok(tag_name), Ok(other)) = (CString::new(tag), CString::new(format!("{tag}.not")))
        else {
            return false;
        };
        // An app's own sandbox denies every lookup it does not list, the tag
        // among them; only a profile that names the tag denies it and not a
        // name beside it.
        denies_lookup(check, pid, &tag_name) && !denies_lookup(check, pid, &other)
    }

    pub(super) fn live_carrier(pid: i32, tag: &str) -> bool {
        carries(pid, tag) && !zombie(pid)
    }

    pub(super) fn members(tag: &str) -> Vec<i32> {
        if !available() {
            return Vec::new();
        }
        candidates()
            .into_iter()
            .filter(|&pid| live_carrier(pid, tag))
            .collect()
    }

    /// The processes running as this user, or started by this user as
    /// another (a setuid program, which this process may still signal), but
    /// this one.
    pub(super) fn candidates() -> Vec<i32> {
        // SAFETY: plain integer.
        let uid = unsafe { libc::geteuid() };
        let mut pids = listed(PROC_UID_ONLY, uid);
        pids.extend(listed(PROC_RUID_ONLY, uid));
        pids.sort_unstable();
        pids.dedup();
        let me = std::process::id() as i32;
        pids.retain(|&pid| pid > 0 && pid != me);
        pids
    }

    fn listed(kind: u32, uid: libc::uid_t) -> Vec<libc::pid_t> {
        // SAFETY: a null buffer asks for the size the list needs.
        let needed = unsafe { libc::proc_listpids(kind, uid, std::ptr::null_mut(), 0) };
        if needed <= 0 {
            return Vec::new();
        }
        let slots = needed as usize / std::mem::size_of::<libc::pid_t>() + 64;
        let mut pids: Vec<libc::pid_t> = vec![0; slots];
        let bytes = (slots * std::mem::size_of::<libc::pid_t>()) as c_int;
        // SAFETY: `pids` holds `bytes` bytes, which is what the call may write.
        let written = unsafe { libc::proc_listpids(kind, uid, pids.as_mut_ptr().cast(), bytes) };
        if written <= 0 {
            return Vec::new();
        }
        pids.truncate(written as usize / std::mem::size_of::<libc::pid_t>());
        pids
    }

    fn zombie(pid: i32) -> bool {
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as c_int;
        // SAFETY: `info` is `size` bytes, which is what the call may write.
        let written = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if written != size {
            return true;
        }
        // SAFETY: the call filled all `size` bytes.
        unsafe { info.assume_init() }.pbi_status == libc::SZOMB
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    pub(super) fn available() -> bool {
        false
    }

    pub(super) fn carries(_pid: i32, _tag: &str) -> bool {
        false
    }

    pub(super) fn live_carrier(_pid: i32, _tag: &str) -> bool {
        false
    }

    pub(super) fn members(_tag: &str) -> Vec<i32> {
        Vec::new()
    }

    pub(super) fn candidates() -> Vec<i32> {
        Vec::new()
    }
}

#[cfg(test)]
#[cfg(target_os = "macos")]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// Starts `perl` under a profile carrying `tag`; it leaves its session,
    /// forks again so that its parent is launchd, and prints the pid of the
    /// `sleep` that is left.
    fn detached_sleep(tag: &str) -> i32 {
        let profile = format!("(version 1)(allow default){}", profile_rule(tag));
        let out = Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &profile, "/usr/bin/perl", "-e"])
            .arg(
                "use POSIX; $|=1; fork and exit; POSIX::setsid(); \
                 if (my $p = fork) { print $p; exit } \
                 open STDOUT, '>', '/dev/null'; exec 'sleep', 300",
            )
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    }

    fn gone_within(pid: i32, limit: std::time::Duration) -> bool {
        let deadline = std::time::Instant::now() + limit;
        while std::time::Instant::now() < deadline {
            if !alive(pid) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    }

    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only asks whether it exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    struct Reaped(i32);

    impl Drop for Reaped {
        fn drop(&mut self) {
            // SAFETY: cleanup of a pid this test started.
            unsafe { libc::kill(self.0, libc::SIGKILL) };
        }
    }

    #[test]
    fn a_detached_descendant_is_found_by_its_tag_and_by_no_other() {
        if !available() {
            return;
        }
        let (mine, theirs) = (new_tag().unwrap(), new_tag().unwrap());
        let pid = detached_sleep(&mine);
        let _reaped = Reaped(pid);
        let other = detached_sleep(&theirs);
        let _other = Reaped(other);

        assert_eq!(members(&mine), vec![pid]);
        assert_eq!(members(&theirs), vec![other]);
        assert!(carries(pid, &mine) && !carries(pid, &theirs));
        assert_eq!(
            living([mine.as_str(), "agix.process-tag.none"]),
            vec![mine.as_str()]
        );
    }

    #[test]
    fn a_process_outside_any_profile_carries_no_tag() {
        if !available() {
            return;
        }
        let tag = new_tag().unwrap();
        let mut plain = Command::new("sleep").arg("300").spawn().unwrap();
        assert!(!carries(plain.id() as i32, &tag));
        assert!(members(&tag).is_empty());
        let _ = plain.kill();
        let _ = plain.wait();
    }

    #[test]
    fn kill_stops_every_carrier() {
        if !available() {
            return;
        }
        let tag = new_tag().unwrap();
        let first = detached_sleep(&tag);
        let _first = Reaped(first);
        let second = detached_sleep(&tag);
        let _second = Reaped(second);

        kill(&tag);

        let limit = std::time::Duration::from_secs(5);
        assert!(gone_within(first, limit) && gone_within(second, limit));
        assert!(members(&tag).is_empty());
    }
}
