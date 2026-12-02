//! How the streaming executor stops waiting for a call: a sibling's error
//! abandons it, or its turn is cancelled and the grace given to it passes.

use std::future::Future;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// The error a concurrent call stands on when a sibling's error abandons it.
pub(crate) const ABANDONED_BY_SIBLING: &str = "cancelled by sibling error";

/// The error a call stands on when its turn was cancelled before it finished.
pub(crate) const CANCELLED_WITH_THE_TURN: &str =
    "cancelled: the turn was stopped before the call finished";

/// The turn's token, and how long a call still running when it fires is
/// given to end on its own before it is dropped.
#[derive(Clone)]
pub(super) struct Stop {
    pub(super) token: CancellationToken,
    pub(super) grace: std::time::Duration,
}

impl Stop {
    async fn past_grace(&self) {
        self.token.cancelled().await;
        tokio::time::sleep(self.grace).await;
    }

    /// `call`'s outcome, unless `abort` fires or the turn's grace passes
    /// first: then a call whose tool has not returned is dropped and answered
    /// as abandoned, so a tool that ignores its token cannot hold a cancelled
    /// turn open. One whose tool has returned is waited for — the work is
    /// done, and only its answer is still on its way back.
    pub(super) async fn settle<Fut>(
        &self,
        call: Fut,
        reach: &CallReach,
        abort: Option<&CancellationToken>,
    ) -> base::interface::tool_middleware::ToolOutcome
    where
        Fut: Future<Output = base::interface::tool_middleware::ToolOutcome>,
    {
        tokio::pin!(call);
        let aborted = async {
            match abort {
                Some(abort) => abort.cancelled().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            outcome = &mut call => return outcome,
            _ = aborted => {}
            _ = self.past_grace() => {}
        }
        if reach.tool_returned() {
            return call.await;
        }
        Err(self.abandoned())
    }

    pub(super) fn abandoned(&self) -> String {
        if self.token.is_cancelled() {
            CANCELLED_WITH_THE_TURN
        } else {
            ABANDONED_BY_SIBLING
        }
        .to_string()
    }
}

/// How far one call got: whether its tool was started, and whether the
/// start it is on has returned. Dispatch marks it; the executor reads it to
/// tell a call the engine never let run from one whose tool did.
#[derive(Clone, Default)]
pub struct CallReach(Arc<AtomicU8>);

const NOT_STARTED: u8 = 0;
const RUNNING: u8 = 1;
const RETURNED: u8 = 2;

impl CallReach {
    pub fn running(&self) {
        self.0.store(RUNNING, Ordering::Release);
    }

    pub fn returned(&self) {
        self.0.store(RETURNED, Ordering::Release);
    }

    pub(super) fn tool_started(&self) -> bool {
        self.0.load(Ordering::Acquire) != NOT_STARTED
    }

    fn tool_returned(&self) -> bool {
        self.0.load(Ordering::Acquire) == RETURNED
    }
}
