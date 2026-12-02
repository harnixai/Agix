//! `hooks` 单元编进来时：每个会话自己的 hook runner 由 `hooks::Factory` 建（只通知的
//! hook 都跑在池里同一份 `BackgroundHooks` 上，关停时 `drain`），宿主连接登记的 hook
//! 从 `HostConnections` 现读；`daemon.setHooks` / `session.respondHook` 照常服务；
//! doctor 读设置里 hooks 段的解析结果与失败放行的拦截 hook。签名与 `off.rs` 一致。

use crate::session_pool::api::{HostHookOnError, PoolError};
use crate::session_pool::parts::hosts::{HookEntry, HostConnections};
use crate::units::UnitMissing;
use base::interface::hooks::{HookEvent, HooksFactory};
use base::interface::host_call::HostId;
use hooks::{HookConfig, HostHook, OnError};
use settings::LoadedSettings;
use std::sync::Arc;

/// The events a host connection may hook.
pub(crate) const HOSTED_EVENTS: &[HookEvent] = hooks::HOSTED_EVENTS;

/// The events whose hooks can stop what is about to happen.
const INTERCEPTING_EVENTS: [HookEvent; 3] = [
    HookEvent::PreToolUse,
    HookEvent::UserPromptSubmit,
    HookEvent::Stop,
];

pub(crate) struct HooksUnit {
    background: hooks::BackgroundHooks,
    factory: Arc<dyn HooksFactory>,
}

impl HooksUnit {
    pub(crate) fn new(hosts: &HostConnections) -> Self {
        let background = hooks::BackgroundHooks::new();
        let factory = hooks::Factory::new(background.clone()).with_hosts(Arc::new(hosts.clone()));
        Self {
            background,
            factory: Arc::new(factory),
        }
    }

    pub(crate) fn factory(&self) -> Option<Arc<dyn HooksFactory>> {
        Some(self.factory.clone())
    }

    /// Wait for every session's notify-only hooks until `deadline`, then stop
    /// those still running.
    pub(crate) async fn drain(&self, deadline: tokio::time::Instant) {
        self.background.drain(deadline).await;
    }
}

/// One connection's registered hooks, each with the events it fires on.
#[derive(Default)]
pub(crate) struct HostHooks(Vec<(Vec<HookEvent>, HostHook)>);

impl HostHooks {
    pub(crate) fn new(
        host: HostId,
        entries: Vec<HookEntry>,
        slots: &Arc<tokio::sync::Semaphore>,
    ) -> Self {
        Self(
            entries
                .into_iter()
                .map(|h| {
                    let hook = HostHook {
                        host,
                        index: h.index,
                        tools: h.tools,
                        timeout: h.timeout,
                        on_error: match h.on_error {
                            HostHookOnError::Allow => OnError::Allow,
                            HostHookOnError::Block => OnError::Block,
                        },
                        slots: slots.clone(),
                    };
                    (h.events, hook)
                })
                .collect(),
        )
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn on(&self, event: HookEvent) -> impl Iterator<Item = &HostHook> {
        self.0
            .iter()
            .filter(move |(events, _)| events.contains(&event))
            .map(|(_, hook)| hook)
    }
}

impl HostConnections {
    fn with_hooks<R>(&self, read: impl FnOnce(&mut dyn Iterator<Item = &HostHooks>) -> R) -> R {
        let all = self.lock();
        read(&mut all.values().map(|p| &p.hooks))
    }
}

impl hooks::HostHookSource for HostConnections {
    fn has_hooks_for(&self, event: HookEvent) -> bool {
        self.with_hooks(|all| {
            for hooks in all {
                if hooks.on(event).next().is_some() {
                    return true;
                }
            }
            false
        })
    }

    fn hooks_for(&self, event: HookEvent) -> Vec<HostHook> {
        self.with_hooks(|all| {
            let mut found = Vec::new();
            for hooks in all {
                found.extend(hooks.on(event).cloned());
            }
            found
        })
    }
}

/// `Ok` for a method of this unit: the build serves it.
pub(crate) fn serves(_method: &'static str) -> Result<(), PoolError> {
    Ok(())
}

pub(crate) fn ignored_settings(_: &LoadedSettings) -> Result<Vec<&'static str>, UnitMissing> {
    Ok(Vec::new())
}

pub(crate) fn check_write(_key: &str, _value: &serde_json::Value) -> Result<(), UnitMissing> {
    Ok(())
}

/// What a tolerant parse of `config` skipped, said in one line; `None` when
/// every entry loads.
pub(crate) fn config_problems(config: &serde_json::Value) -> Option<String> {
    let (_, report) = hooks::parse_hooks_settings(config);
    if report.is_clean() {
        return None;
    }
    let mut parts = Vec::new();
    if !report.unknown_events.is_empty() {
        parts.push(format!("unknown events: {:?}", report.unknown_events));
    }
    for (event, err) in &report.invalid_configs {
        parts.push(format!("{event}: {err}"));
    }
    Some(parts.join("; "))
}

/// The intercepting events with hooks that let the action through when they
/// fail, each with how many, sorted.
pub(crate) fn fail_open(config: &serde_json::Value) -> Vec<String> {
    let (parsed, _) = hooks::parse_hooks_settings(config);
    let mut open: Vec<String> = INTERCEPTING_EVENTS
        .iter()
        .filter_map(|event| {
            let count = parsed
                .get(event)?
                .iter()
                .filter(|h| on_error_of(h) == OnError::Allow)
                .count();
            (count > 0).then(|| format!("{event:?} ({count})"))
        })
        .collect();
    open.sort();
    open
}

fn on_error_of(config: &HookConfig) -> OnError {
    match config {
        HookConfig::Command { on_error, .. }
        | HookConfig::Prompt { on_error, .. }
        | HookConfig::Http { on_error, .. }
        | HookConfig::Agent { on_error, .. } => *on_error,
    }
}
