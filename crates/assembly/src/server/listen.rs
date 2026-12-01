//! Listeners: the TCP accept loop, the backoff every accept loop shares,
//! and serving one connection over a byte stream. The unix socket is in
//! `unix_socket`.

use super::*;
use std::time::Duration;
use tracing::error;

const ACCEPT_BACKOFF_FIRST: Duration = Duration::from_millis(10);
const ACCEPT_BACKOFF_CAP: Duration = Duration::from_secs(1);
const ACCEPT_FAILURES_BEFORE_ERROR: u32 = 10;

fn backoff_delay(failures: u32) -> Duration {
    let doublings = failures.saturating_sub(1).min(16);
    (ACCEPT_BACKOFF_FIRST * 2u32.pow(doublings)).min(ACCEPT_BACKOFF_CAP)
}

/// The next accepted connection, or `None` once `shutdown` fires. A failing
/// `accept` (file descriptors exhausted, say, fails every call at once) is
/// retried after a delay that doubles up to a second, not in a tight loop.
pub(super) async fn accept_backing_off<S, E, Fut>(
    shutdown: &CancellationToken,
    mut accept: impl FnMut() -> Fut,
) -> Option<S>
where
    E: std::fmt::Display,
    Fut: std::future::Future<Output = Result<S, E>>,
{
    let mut failures = 0u32;
    loop {
        let result = tokio::select! {
            _ = shutdown.cancelled() => return None,
            result = accept() => result,
        };
        match result {
            Ok(accepted) => return Some(accepted),
            Err(e) => {
                failures = failures.saturating_add(1);
                if failures == ACCEPT_FAILURES_BEFORE_ERROR {
                    error!(error=%e, failures, "accept keeps failing; the listener is backing off");
                } else {
                    warn!(error=%e);
                }
                tokio::select! {
                    _ = shutdown.cancelled() => return None,
                    _ = tokio::time::sleep(backoff_delay(failures)) => {}
                }
            }
        }
    }
}

impl DaemonServer {
    /// Accept loop over an already-bound TCP listener — the caller binds
    /// the listener, so tests can use an ephemeral port (`127.0.0.1:0`).
    ///
    /// Fails without a configured token: forgetting `set_tcp_token` would
    /// otherwise not fail loudly — every connection would just be rejected
    /// by `authenticate_tcp` forever.
    pub async fn serve_tcp_listener(self: Arc<Self>, listener: TcpListener) -> anyhow::Result<()> {
        if self.tcp_token.read().await.is_none() {
            anyhow::bail!("TCP requires token");
        }
        let _fence = listener
            .local_addr()
            .ok()
            .map(platform::sandbox::fence_port);
        while let Some((stream, peer)) =
            accept_backing_off(&self.shutdown_token, || listener.accept()).await
        {
            debug!(peer=%peer);
            let (r, w) = stream.into_split();
            tokio::spawn(self.clone().serve_byte_stream(
                Box::new(r),
                Box::new(w),
                Peer::Accepted { needs_auth: true },
            ));
        }
        Ok(())
    }

    /// Serve one connection over a byte stream: newline-delimited frames, the
    /// frame cap, the in-flight bound and the outbound queue, the same on
    /// every transport that is a stream of bytes.
    pub(crate) async fn serve_byte_stream(
        self: Arc<Self>,
        reader: Reader,
        writer: Box<dyn AsyncWrite + Send + Unpin + 'static>,
        peer: Peer,
    ) {
        let writer: ByteWriter = Arc::new(AsyncMutex::new(writer));
        let sink: Sink = Arc::new(LineSink(writer));
        if let Err(e) = self.handle_connection(reader, sink, peer).await {
            warn!(error=%e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_failing_accept_backs_off_instead_of_spinning() {
        let attempts = std::sync::atomic::AtomicUsize::new(0);
        let shutdown = tokio_util::sync::CancellationToken::new();
        let stopper = shutdown.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            stopper.cancel();
        });
        let accepted: Option<()> = accept_backing_off(&shutdown, || {
            attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { Err::<(), _>(std::io::Error::other("too many open files")) }
        })
        .await;
        assert!(accepted.is_none());
        let n = attempts.load(std::sync::atomic::Ordering::SeqCst);
        assert!((2..=8).contains(&n), "{n} attempts in 300ms");
    }

    #[test]
    fn the_backoff_doubles_up_to_a_second() {
        let ms = |n| backoff_delay(n).as_millis();
        assert_eq!((ms(1), ms(2), ms(3)), (10, 20, 40));
        assert_eq!((ms(8), ms(30), ms(u32::MAX)), (1000, 1000, 1000));
    }
}
