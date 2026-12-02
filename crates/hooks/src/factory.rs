//! What a session holds of this crate: [`Shared`] puts a [`HookRunner`] behind
//! `base::interface::hooks::Hooks`, and [`Factory`] builds a session's runner
//! from its settings' `hooks`, for a host that compiles hooks in to hand to the
//! engine's `Builder::hooks_factory`.

use crate::config::{is_wired, parse_hooks_settings, HookEvent, HooksSettings};
use crate::runner::{BackgroundHooks, HookExec, HookRunReport, HookRunner, HostHookSource};
use async_trait::async_trait;
use base::interface::hooks::{
    HookAmbient, HookInput, HookSession, HookVerdict, Hooks, HooksFactory,
};
use base::interface::host_call::HostCalls;
use base::telemetry::{HookRunPayload, TelemetryEvent, TelemetrySink};
use std::path::PathBuf;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

/// How long the `FileChanged` watcher waits for a burst of changes to settle.
const WATCH_DEBOUNCE_MS: u64 = 300;

/// A runner as the session's hooks; clones of the `Arc` share every state.
pub struct Shared(pub Arc<HookRunner>);

#[async_trait]
impl Hooks for Shared {
    fn has_hooks_for(&self, event: HookEvent) -> bool {
        self.0.has_hooks_for(event)
    }

    async fn run(
        &self,
        event: HookEvent,
        input: &HookInput,
        stop: &CancellationToken,
    ) -> HookVerdict {
        self.0.run(event, input, stop).await.verdict(event)
    }

    fn start_watching(&self, paths: &[PathBuf], ambient: HookAmbient) -> Result<(), String> {
        self.0
            .enable_file_watching(paths, WATCH_DEBOUNCE_MS, ambient)
    }

    fn watch_files(&self, paths: &[PathBuf]) -> Result<(), String> {
        self.0.watch_files(paths)
    }

    async fn check_rewakes(&self, stop: &CancellationToken, ambient: HookInput) {
        self.0.check_rewakes(stop, ambient).await;
    }

    fn route_host_calls(&self, session_id: &str, calls: &Arc<dyn HostCalls>) {
        self.0.route_host_calls(session_id, calls);
    }
}

/// Builds each session's own runner. Every runner it builds runs its
/// notify-only hooks in the one [`BackgroundHooks`], which the host drains
/// on its way out, and asks the host connections' hooks when given some.
#[derive(Clone, Default)]
pub struct Factory {
    background: BackgroundHooks,
    hosts: Option<Arc<dyn HostHookSource>>,
}

impl Factory {
    pub fn new(background: BackgroundHooks) -> Self {
        Self {
            background,
            hosts: None,
        }
    }

    pub fn with_hosts(mut self, hosts: Arc<dyn HostHookSource>) -> Self {
        self.hosts = Some(hosts);
        self
    }
}

impl HooksFactory for Factory {
    fn build(&self, session: HookSession) -> Arc<dyn Hooks> {
        let settings = parsed(&session.session_id, session.config.as_ref());
        let exec = HookExec {
            process: session.process,
            network: session.network,
        };
        let mut runner = HookRunner::new(settings, exec)
            .with_hooks_search_dirs(session.search_dirs)
            .with_project_untrusted(session.project_untrusted)
            .with_prompt_executor(session.prompts)
            .with_agent_executor(session.agents)
            .with_background(self.background.clone())
            .with_observer(hook_run_recorder(session.telemetry));
        if let Some(hosts) = &self.hosts {
            runner = runner.with_hosts(hosts.clone());
        }
        if let Some(wake) = session.wake {
            runner = runner.with_wake_receiver(wake);
        }
        Arc::new(Shared(Arc::new(runner)))
    }
}

/// `config` key by key, each entry that does not parse said out loud and
/// left out, and each hook on an event nothing fires warned of.
fn parsed(session_id: &str, config: Option<&serde_json::Value>) -> HooksSettings {
    let Some(config) = config else {
        return HooksSettings::default();
    };
    let (parsed, report) = parse_hooks_settings(config);
    for name in &report.unknown_events {
        tracing::warn!(
            session_id,
            event = %name,
            "settings.json `hooks` names an event this engine does not have; \
             that entry is ignored, the rest are unaffected"
        );
    }
    for (event, err) in &report.invalid_configs {
        tracing::warn!(
            session_id,
            event = %event,
            error = %err,
            "settings.json `hooks` entry failed to parse; that entry is ignored, \
             the rest are unaffected"
        );
    }
    for (event, configs) in &parsed {
        if !is_wired(*event) {
            tracing::warn!(
                session_id,
                event = ?event,
                hooks = configs.len(),
                "hook configured for an event this engine never fires — it will not run; \
                 see `hooks::UNWIRED_EVENTS` for why"
            );
        }
    }
    parsed
}

fn hook_run_recorder(
    telemetry: Arc<dyn TelemetrySink>,
) -> Arc<dyn Fn(HookRunReport) + Send + Sync> {
    Arc::new(move |run| {
        telemetry.record(TelemetryEvent::hook_run(
            &run.session_id,
            0,
            run.turn_id,
            HookRunPayload {
                event: format!("{:?}", run.event),
                hook_count: run.hooks,
                duration_ms: run.duration.as_millis() as u64,
                blocked: run.blocked,
                errors: run.errors,
                tool_use_id: run.tool_use_id,
            },
        ));
    })
}
