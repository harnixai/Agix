//! 守护进程级的事件出口 `DaemonEvents`：`daemon.subscribeEvents` 的广播，加上池级
//! 遥测（`units::telemetry::pool_sink`）。克隆很便宜，要发事件的协作者各持一份。不持锁。

use crate::session_pool::api::DaemonEvent;
use base::telemetry::{StartupTimingPayload, TelemetryEvent, TelemetrySink};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

/// The broadcast and what a subscriber that arrives late is still owed.
#[derive(Clone)]
struct Channel {
    /// `send` returning `Err` only means nobody listens right now.
    tx: broadcast::Sender<DaemonEvent>,
    /// The one question the daemon asks at startup, before any client can
    /// have connected: kept for subscribers that arrive later, until it is
    /// answered.
    import_question: Arc<Mutex<Option<DaemonEvent>>>,
}

#[derive(Clone)]
pub(in crate::session_pool) struct DaemonEvents {
    channel: Channel,
    /// For what happens before any session's own handle exists — a resume
    /// refused, or answered by a session already live — which has nowhere
    /// else to record to. Every per-session event goes through that
    /// session's handle.
    telemetry: Arc<dyn TelemetrySink>,
}

impl DaemonEvents {
    pub(in crate::session_pool) fn new(settings: &settings::LoadedSettings) -> Self {
        let (tx, _) = broadcast::channel(1024);
        Self {
            channel: Channel {
                tx,
                import_question: Arc::new(Mutex::new(None)),
            },
            telemetry: crate::units::telemetry::pool_sink(settings),
        }
    }

    pub(in crate::session_pool) fn subscribe(&self) -> broadcast::Receiver<DaemonEvent> {
        self.channel.tx.subscribe()
    }

    pub(in crate::session_pool) fn emit(&self, event: DaemonEvent) {
        if let Some(recorded) = event.telemetry() {
            self.telemetry.record(recorded);
        }
        let _ = self.channel.tx.send(event);
    }

    pub(in crate::session_pool) fn ask_import(&self, event: DaemonEvent) {
        let mut question = self
            .channel
            .import_question
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        *question = Some(event.clone());
        self.emit(event);
    }

    /// A subscription and the question still waiting, taken together so the
    /// question reaches the subscriber exactly once: asked before, it is
    /// handed back here; asked after, it arrives on the subscription.
    pub(in crate::session_pool) fn subscribe_with_question(
        &self,
    ) -> (broadcast::Receiver<DaemonEvent>, Option<DaemonEvent>) {
        let question = self
            .channel
            .import_question
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (self.subscribe(), question.clone())
    }

    pub(in crate::session_pool) fn import_question(&self) -> Option<DaemonEvent> {
        self.channel
            .import_question
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    #[cfg(feature = "admin-rpc")]
    pub(in crate::session_pool) fn import_answered(&self) {
        self.channel
            .import_question
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }

    pub(in crate::session_pool) fn record(&self, event: TelemetryEvent) {
        self.telemetry.record(event);
    }

    pub(in crate::session_pool) fn record_startup(&self, timing: StartupTimingPayload) {
        self.record(TelemetryEvent::startup_timing("", 0, None, timing));
    }
}
