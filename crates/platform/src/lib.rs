//! This machine: `base`'s four execution contracts answered with the local
//! process table, filesystem, network and OS sandbox, plus the daemon's crash
//! hook and the identity a discovery file records for a running process.
//!
//! `base` defines the contracts and never names this crate; whatever runs
//! tools on a real machine depends on both.

mod bounded;
pub mod crash;
pub mod env;
pub mod filesystem;
mod held;
pub mod lineage;
#[cfg(feature = "http")]
pub mod network;
pub mod orphans;
pub mod process;
pub mod process_identity;
mod providers;
pub mod sandbox;
pub mod tag;
#[cfg(all(unix, feature = "testing"))]
pub mod testing;

pub use bounded::{capture_bounded, drain_bounded, BoundedCapture};
pub use env::apply_subprocess_env;
pub use filesystem::LocalFileSystem;
#[cfg(feature = "http")]
pub use network::{
    configure_system_proxy, install_tls_provider, proxy_variables_set, use_system_proxy_now,
    LocalNetwork,
};
pub use process::{GroupLedger, LocalProcess};
pub use providers::{local_providers, local_providers_with, local_providers_with_ledger};
pub use sandbox::PlatformSandbox;
