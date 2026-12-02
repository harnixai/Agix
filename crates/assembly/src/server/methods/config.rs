//! `config.*`。

#[cfg(feature = "admin-rpc")]
use super::*;
use crate::rpc::methods::config::{
    ConfigExplainParams, ConfigGetParams, ConfigGetProviderParams, ConfigListModelsParams,
    ConfigSetParams, ConfigSetProviderParams,
};
use crate::rpc::methods::ConfigTarget;
use crate::session_pool::api::{
    ConfigTier, ModelList, ProviderConfigView, ProviderSaved, SettingsReloaded, SettingsWritten,
};
#[cfg(feature = "admin-rpc")]
use crate::session_pool::api::{ExplainTarget, ProviderPatch, SettingsChange};

rpc_methods! {
    #[cfg(feature = "admin-rpc")]
    "config.get" => get(ConfigGetParams) -> ConfigTier ["admin-rpc", cfg!(feature = "admin-rpc")];
    #[cfg(feature = "admin-rpc")]
    "config.explain" => explain(ConfigExplainParams) -> settings::explain::SettingExplanation ["admin-rpc", cfg!(feature = "admin-rpc")];
    #[cfg(feature = "admin-rpc")]
    "config.set" => set(ConfigSetParams) -> SettingsWritten ["admin-rpc", cfg!(feature = "admin-rpc")];
    #[cfg(feature = "admin-rpc")]
    "config.getProvider" => get_provider(ConfigGetProviderParams) -> ProviderConfigView ["admin-rpc", cfg!(feature = "admin-rpc")];
    #[cfg(feature = "admin-rpc")]
    "config.setProvider" => set_provider(ConfigSetProviderParams) -> ProviderSaved ["admin-rpc", cfg!(feature = "admin-rpc")];
    #[cfg(feature = "admin-rpc")]
    "config.listModels" => list_models(ConfigListModelsParams) -> ModelList ["admin-rpc", cfg!(feature = "admin-rpc")];
    #[cfg(feature = "admin-rpc")]
    "config.reload" => reload(ConfigTarget) -> SettingsReloaded ["admin-rpc", cfg!(feature = "admin-rpc")];
}

#[cfg(feature = "admin-rpc")]
async fn get(s: &DaemonServer, _: &Call, params: ConfigGetParams) -> Result<ConfigTier, PoolError> {
    s.pool
        .config_tier(
            &params.scene,
            params.project_root.as_deref(),
            params.tier,
            params.include_secrets,
        )
        .await
}

#[cfg(feature = "admin-rpc")]
async fn explain(
    s: &DaemonServer,
    _: &Call,
    params: ConfigExplainParams,
) -> Result<settings::explain::SettingExplanation, PoolError> {
    let target = match params.session_id {
        Some(_) if params.target.scene.is_some() || params.target.project_root.is_some() => {
            return Err(PoolError::InvalidRequest(
                "`session_id` names the project and scene; leave out `scene` and `project_root`"
                    .into(),
            ))
        }
        Some(session_id) => ExplainTarget::Session(session_id),
        None => {
            let (project_root, scene) = s.target_of(params.target);
            ExplainTarget::Pair {
                project_root: Some(project_root.unwrap_or_else(|| s.pool.cwd().to_path_buf())),
                scene,
            }
        }
    };
    s.pool
        .explain_setting(&params.key, target, params.include_secrets)
        .await
}

#[cfg(feature = "admin-rpc")]
async fn set(
    s: &DaemonServer,
    _: &Call,
    params: ConfigSetParams,
) -> Result<SettingsWritten, PoolError> {
    let (project_root, scene) = s.target_of(params.target);
    s.pool
        .set_settings(
            project_root.as_deref(),
            &scene,
            SettingsChange {
                tier: params.tier,
                changes: params.changes,
                dry_run: params.dry_run,
                if_revision: params.if_revision,
            },
        )
        .await
}

#[cfg(feature = "admin-rpc")]
async fn get_provider(
    s: &DaemonServer,
    _: &Call,
    params: ConfigGetProviderParams,
) -> Result<ProviderConfigView, PoolError> {
    let (project_root, scene) = s.target_of(params.target);
    s.pool
        .get_providers(
            project_root.as_deref(),
            &scene,
            params.provider_id.as_deref(),
            params.include_secrets,
        )
        .await
}

/// Abandoned when the connection that asked goes away, or the daemon stops.
#[cfg(feature = "admin-rpc")]
async fn list_models(
    s: &DaemonServer,
    cx: &Call,
    params: ConfigListModelsParams,
) -> Result<ModelList, PoolError> {
    let (project_root, scene) = s.target_of(params.target);
    let listing = s
        .pool
        .list_models(project_root.as_deref(), &scene, &params.provider);
    tokio::select! {
        listed = listing => listed,
        _ = cx.client.closed() => Err(PoolError::Internal("the connection closed".into())),
        _ = s.shutdown_token.cancelled() => Err(PoolError::Internal("the daemon is stopping".into())),
    }
}

#[cfg(feature = "admin-rpc")]
async fn set_provider(
    s: &DaemonServer,
    _: &Call,
    params: ConfigSetProviderParams,
) -> Result<ProviderSaved, PoolError> {
    let (project_root, scene) = s.target_of(params.target);
    s.pool
        .set_provider(
            project_root.as_deref(),
            &scene,
            ProviderPatch {
                tier: params.tier,
                dry_run: params.dry_run,
                provider_id: params.provider_id,
                delete: params.delete,
                config: params.config,
            },
        )
        .await
}

/// Re-reads all three settings.json tiers from disk as they are, for a
/// person (or another process) who edited a file by hand.
#[cfg(feature = "admin-rpc")]
async fn reload(
    s: &DaemonServer,
    _: &Call,
    target: ConfigTarget,
) -> Result<SettingsReloaded, PoolError> {
    let (project_root, scene) = s.target_of(target);
    Ok(s.pool
        .reload_settings(project_root.as_deref(), &scene)
        .await)
}
