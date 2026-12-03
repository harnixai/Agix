//! `permissions` 单元编进来时：会话的权限是 `permissions::policy::Policy`（各层规则、
//! 模式、managed 层，宿主的策略作为一层规则），引擎自己的写路径判断交给 `PathRules`；
//! `EnterPlanMode` / `ExitPlanMode` 随它注册，`session.setPermissionMode` 与 `exec.*`
//! 照常服务。签名与 `off.rs` 一致。

use crate::session_pool::api::PoolError;
use crate::units::UnitMissing;
use base::interface::permission::{PermissionPolicy, PermissionSet};
use settings::LoadedSettings;
use std::sync::Arc;

/// The managed layer as the last read of it left it.
pub(crate) type ManagedNow = Arc<std::sync::RwLock<Option<base::permission::ManagedSettings>>>;

/// A new session's permission: a `Policy` over every tier's rules — its
/// `options.settings` among them — and the host's policy, keeping its own
/// grants. With `managed`, a managed layer read after the session was built
/// refuses what it refuses for it too: a session kept busy is not rebuilt on
/// the new layer, and a deny the deployment adds must not wait for it.
pub(crate) fn session_permission(
    host: Option<&Arc<dyn PermissionPolicy>>,
    settings: &LoadedSettings,
    managed: Option<&ManagedNow>,
) -> PermissionSet {
    let judged = settings.permission_settings();
    let built_with = judged.managed.clone();
    let set = permissions::session_set(
        permissions::policy::Policy::from_settings(&judged, Vec::new()).with_host(host.cloned()),
    );
    let Some(managed) = managed else {
        return set;
    };
    let later = Arc::new(LaterManaged {
        inner: set.policy.clone(),
        now: managed.clone(),
        built_with,
        layout: judged.layout,
        judge: std::sync::Mutex::new(None),
    });
    let denials = set.path_denials.clone();
    set.wrapping(later, denials)
}

/// The session's policy, behind what a managed layer read since it was built
/// refuses.
struct LaterManaged {
    inner: Arc<dyn PermissionPolicy>,
    now: ManagedNow,
    built_with: Option<base::permission::ManagedSettings>,
    layout: base::paths::Layout,
    judge: std::sync::Mutex<Option<(Option<base::permission::ManagedSettings>, Arc<Policy>)>>,
}

type Policy = permissions::policy::Policy;

impl LaterManaged {
    /// A policy of the managed layer alone, when it is not the one the
    /// session was built with.
    fn later_layer(&self) -> Option<Arc<Policy>> {
        let now = self
            .now
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if now == self.built_with {
            return None;
        }
        let mut judge = self
            .judge
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((held, policy)) = judge.as_ref() {
            if *held == now {
                return Some(policy.clone());
            }
        }
        let alone = base::permission::PermissionSettings {
            rules: Vec::new(),
            managed: now.clone(),
            project_rules: None,
            layout: self.layout.clone(),
        };
        let policy = Arc::new(Policy::from_settings(&alone, Vec::new()));
        *judge = Some((now, policy.clone()));
        Some(policy)
    }
}

#[async_trait::async_trait]
impl PermissionPolicy for LaterManaged {
    async fn decide(
        &self,
        req: &base::interface::permission::PermissionRequest<'_>,
    ) -> base::interface::permission::PermissionOutcome {
        use base::interface::permission::{PermissionOutcome, Stage};
        if let Some(later) = self.later_layer() {
            let outcome = later.decide(req).await;
            if let PermissionOutcome::Deny { reason } = &outcome {
                if matches!(reason.stage, Stage::ManagedRule | Stage::ManagedUnreadable) {
                    return outcome;
                }
            }
        }
        self.inner.decide(req).await
    }
}

pub(crate) fn register_plan_mode_tools(reg: &base::tool::InMemoryToolRegistry) {
    tools::register_plan_mode_tools(reg);
}

/// Why the managed layer cannot be honoured, when it cannot.
pub(crate) fn managed_unreadable(
    managed: &Option<base::permission::ManagedSettings>,
) -> Option<String> {
    permissions::policy::ManagedLayer::from(managed)
        .unreadable()
        .map(str::to_string)
}

pub(crate) fn refuse_session(
    _settings: &LoadedSettings,
    _mode: base::permission::PermissionMode,
) -> Result<(), UnitMissing> {
    Ok(())
}

pub(crate) fn serves(_method: &'static str) -> Result<(), PoolError> {
    Ok(())
}

/// `PermitAll::everything` stands in for the engine only where there is none.
pub(crate) fn serves_permit_everything() -> Result<(), String> {
    Err(
        "`permit_everything` is for a build without the `permissions` unit; this build has \
         the permission engine: run sessions in permission mode `bypassPermissions` instead"
            .into(),
    )
}

/// `Ok` when the embedder may turn on `exec.*`.
pub(crate) fn serves_host_exec() -> Result<(), UnitMissing> {
    Ok(())
}

pub(crate) fn ignored_settings(_: &LoadedSettings) -> Result<Vec<&'static str>, UnitMissing> {
    Ok(Vec::new())
}

pub(crate) fn check_write(_key: &str, _value: &serde_json::Value) -> Result<(), UnitMissing> {
    Ok(())
}

pub(crate) fn settings_problems(
    _layer: &serde_json::Map<String, serde_json::Value>,
) -> Vec<(String, String)> {
    Vec::new()
}
