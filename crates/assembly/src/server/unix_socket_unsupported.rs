//! Where the platform has no unix sockets: the same entry points, each
//! failing with [`std::io::ErrorKind::Unsupported`]. The engine is still
//! served over [`Embedded::serve_stream`](crate::embed::Embedded::serve_stream)
//! and the TCP and WebSocket listeners.

use super::*;

/// Never constructed: no unix socket is ever bound here.
pub enum UnixBinding {}

fn unsupported() -> anyhow::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "this platform has no unix sockets; serve the engine over a byte stream \
         (Embedded::serve_stream) or a TCP or WebSocket listener",
    )
    .into()
}

impl DaemonServer {
    pub async fn serve_unix(self: Arc<Self>, _socket_path: &Path) -> anyhow::Result<()> {
        Err(unsupported())
    }

    pub fn bind_unix(_socket_path: &Path) -> anyhow::Result<UnixBinding> {
        Err(unsupported())
    }

    pub async fn serve_unix_listener(self: Arc<Self>, bound: UnixBinding) -> anyhow::Result<()> {
        match bound {}
    }
}
