//! `schedule.*`。

#[cfg(feature = "schedule")]
use super::*;
use crate::rpc::methods::schedule::{
    ScheduleCreateParams, ScheduleCreated, ScheduleDeleteParams, ScheduleDeleted, ScheduleList,
    ScheduleListParams,
};
#[cfg(feature = "schedule")]
use crate::session_pool::api::NewSchedule;

rpc_methods! {
    #[cfg(feature = "schedule")]
    "schedule.create" => create(ScheduleCreateParams) -> ScheduleCreated ["schedule", cfg!(feature = "schedule")];
    #[cfg(feature = "schedule")]
    "schedule.list" => list(ScheduleListParams) -> ScheduleList ["schedule", cfg!(feature = "schedule")];
    #[cfg(feature = "schedule")]
    "schedule.delete" => delete(ScheduleDeleteParams) -> ScheduleDeleted ["schedule", cfg!(feature = "schedule")];
}

#[cfg(feature = "schedule")]
async fn create(
    s: &DaemonServer,
    _: &Call,
    params: ScheduleCreateParams,
) -> Result<ScheduleCreated, PoolError> {
    let job = s
        .pool
        .schedule_add(NewSchedule {
            session_id: params.session_id,
            cron: params.cron,
            prompt: params.prompt,
            recurring: params.recurring,
            durable: params.durable,
        })
        .await?;
    Ok(ScheduleCreated { job })
}

#[cfg(feature = "schedule")]
async fn list(
    s: &DaemonServer,
    _: &Call,
    params: ScheduleListParams,
) -> Result<ScheduleList, PoolError> {
    Ok(ScheduleList {
        jobs: s.pool.schedule_list(params.session_id.as_deref()),
    })
}

#[cfg(feature = "schedule")]
async fn delete(
    s: &DaemonServer,
    _: &Call,
    params: ScheduleDeleteParams,
) -> Result<ScheduleDeleted, PoolError> {
    Ok(ScheduleDeleted {
        deleted: s.pool.schedule_remove(&params.id),
    })
}
