//! `project.*`。

#[cfg(feature = "admin-rpc")]
use super::*;
use crate::rpc::methods::project::ProjectTrustParams;
use crate::rpc::methods::ConfigTarget;
use crate::session_pool::api::{ProjectStatus, ProjectTrustSet};

rpc_methods! {
    #[cfg(feature = "admin-rpc")]
    "project.status" => status(ConfigTarget) -> ProjectStatus ["admin-rpc", cfg!(feature = "admin-rpc")];
    #[cfg(feature = "admin-rpc")]
    "project.trust" => trust(ProjectTrustParams) -> ProjectTrustSet ["admin-rpc", cfg!(feature = "admin-rpc")];
}

#[cfg(feature = "admin-rpc")]
async fn status(
    s: &DaemonServer,
    _: &Call,
    target: ConfigTarget,
) -> Result<ProjectStatus, PoolError> {
    let (project_root, scene) = s.target_of(target);
    Ok(s.pool.project_status(project_root.as_deref(), &scene).await)
}

#[cfg(feature = "admin-rpc")]
async fn trust(
    s: &DaemonServer,
    _: &Call,
    params: ProjectTrustParams,
) -> Result<ProjectTrustSet, PoolError> {
    let (project_root, scene) = s.target_of(params.target);
    s.pool
        .set_project_trust(project_root.as_deref(), &scene, params.trusted)
        .await
}
