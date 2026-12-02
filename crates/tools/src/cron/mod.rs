//! In-memory cron scheduler — replaces the OS-crontab-based `ScheduleCronTool`.
//!
//! Three tools (feature `cron`): `CronCreate`, `CronDelete`, `CronList`, each acting on the
//! calling session's own jobs. The `CronStore` holds jobs in memory (durable
//! ones also in `~/.agix/scenes/<scope>/scheduled_tasks.json`) and provides
//! `pop_due()` to whatever fires them: the session pool's scheduler, or an
//! engine's own input loop when it runs without a pool.

#[cfg(feature = "cron")]
pub mod create;
#[cfg(feature = "cron")]
pub mod delete;
#[cfg(feature = "cron")]
pub mod list;
pub mod parser;
pub mod store;

#[cfg(feature = "cron")]
pub use create::{CronCreateInput, CronCreateTool};
#[cfg(feature = "cron")]
pub use delete::{CronDeleteInput, CronDeleteTool};
#[cfg(feature = "cron")]
pub use list::CronListTool;
pub use parser::{cron_expression_valid, shortest_gap_minutes};
pub use store::{CronJob, CronStore, NewCronJob, MODEL_JOB_LIFETIME_MS};
