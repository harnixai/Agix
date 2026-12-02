//! Where a session's telemetry goes.

use base::telemetry::{TelemetryEvent, TelemetrySink};
use std::sync::Arc;

pub(crate) struct Telemetry {
    sink: Arc<dyn TelemetrySink>,
}

impl Telemetry {
    pub(crate) fn new(sink: Arc<dyn TelemetrySink>) -> Self {
        Self { sink }
    }

    pub(crate) fn record(&self, event: TelemetryEvent) {
        self.sink.record(event);
    }

    pub(crate) fn sink(&self) -> &Arc<dyn TelemetrySink> {
        &self.sink
    }
}

/// Tells the session's host and its telemetry where its model calls moved.
pub(crate) struct SwitchReporter {
    pub(crate) events: crate::agent::messages::EventSender,
    pub(crate) telemetry: Arc<dyn TelemetrySink>,
    pub(crate) session_id: String,
}

impl base::provider::RouteObserver for SwitchReporter {
    fn switched(&self, switch: &base::provider::ProviderSwitch) {
        self.telemetry.record(TelemetryEvent::provider_switched(
            &self.session_id,
            0,
            None,
            base::telemetry::ProviderSwitchedPayload {
                from: switch.from.clone(),
                to: switch.to.clone(),
                reason: switch.reason.clone(),
                task: switch.task.clone(),
            },
        ));
        let _ = self
            .events
            .send(base::event::AgentEvent::ProviderSwitched(switch.clone()));
    }
}

#[cfg(test)]
pub(crate) mod test_sink {
    use base::telemetry::{TelemetryEvent, TelemetrySink};
    use std::sync::Arc;

    struct ChannelSink(tokio::sync::mpsc::Sender<TelemetryEvent>);

    impl TelemetrySink for ChannelSink {
        fn record(&self, event: TelemetryEvent) {
            let _ = self.0.try_send(event);
        }
    }

    pub(crate) fn channel(tx: tokio::sync::mpsc::Sender<TelemetryEvent>) -> Arc<dyn TelemetrySink> {
        Arc::new(ChannelSink(tx))
    }
}
