//! `agixd`'s library half: the assembly re-exported under the paths the
//! daemon's tests and embedders have always used (`daemon::config`,
//! `daemon::SessionPool`, `daemon::DaemonServer`, …), and `daemon::embed`,
//! the stable entry the binary, `main.rs`, is built on.

#[cfg(feature = "otel")]
pub use assembly::telemetry_otel;
#[cfg(feature = "ws")]
pub use assembly::ws;
pub use assembly::{
    agixd, assemble, config, discovery, doctor, embed, logging, model_router, plugins, rpc, server,
    session_pool, settings_sections, watch_hub,
};

pub use assembly::{
    write_lock_file, Assembly, DaemonServer, SessionCtx, SessionCustomizer, SessionPool,
    Transcripts, UnixBinding,
};
