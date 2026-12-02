//! `WatchHub` — one process-level file watcher shared by every `(scene,
//! project)` binding, instead of one `notify` thread per session or per
//! binding.
//!
//! The hard invariant this module exists to hold: watched **directories** are
//! `1 + M + P` (global + one per scene + one per project), never
//! `O(会话数)` and never `O(M×P)` — subscriptions to the same path are
//! deduplicated and refcounted so N subscribers of one directory still cost
//! exactly one `notify` registration.

use std::path::PathBuf;

/// Which config-layer tier a watched directory belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Tier {
    Global,
    Scene(String),
    Project(PathBuf),
    /// A skill directory a host listed for some sessions, by where it
    /// resolves; no binding is merged from it.
    Host(PathBuf),
}

/// What kind of resource under that tier's directory changed — carried back
/// in the notification so the subscriber knows what to rebuild without
/// re-deriving it from the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchTarget {
    Settings,
    Skills,
    Agents,
    Plugins,
    RulesHooks,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WatchKey {
    pub tier: Tier,
    pub target: WatchTarget,
}

#[cfg(feature = "watch")]
mod live;
#[cfg(feature = "watch")]
pub use live::{WatchHub, WatchToken};
#[cfg(not(feature = "watch"))]
mod off;
#[cfg(not(feature = "watch"))]
pub use off::{WatchHub, WatchToken};
