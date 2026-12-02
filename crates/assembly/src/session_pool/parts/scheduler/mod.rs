//! 定时任务的调度者 `Scheduler`。池照常调用它；没编进 `schedule` 时是 `off.rs` 里
//! 同签名的空实现：任务表永远是空的，也不读任务文件。

use tools::cron::CronJob;

/// Runs a due job as a turn of its session.
#[cfg_attr(not(feature = "schedule"), allow(dead_code))]
#[async_trait::async_trait]
pub(in crate::session_pool) trait TurnLauncher: Send + Sync {
    async fn launch_scheduled(&self, job: CronJob);
}

#[cfg(feature = "schedule")]
mod live;
#[cfg(feature = "schedule")]
pub(in crate::session_pool) use live::Scheduler;

#[cfg(not(feature = "schedule"))]
mod off;
#[cfg(not(feature = "schedule"))]
pub(in crate::session_pool) use off::Scheduler;
