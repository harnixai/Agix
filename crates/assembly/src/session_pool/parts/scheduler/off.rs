//! The `Scheduler` of a build without `schedule`: an empty table that is never
//! read from or written to disk, and nothing that fires.

use super::TurnLauncher;
use crate::session_pool::api::{NewSchedule, PoolError};
use std::sync::{Arc, Weak};
use tools::cron::{CronJob, CronStore, NewCronJob};

pub(in crate::session_pool) struct Scheduler {
    store: Arc<CronStore>,
}

impl Scheduler {
    pub(in crate::session_pool) fn load(_path: std::path::PathBuf) -> Self {
        Self {
            store: Arc::new(CronStore::new()),
        }
    }

    pub(in crate::session_pool) fn store(&self) -> Arc<CronStore> {
        self.store.clone()
    }

    pub(in crate::session_pool) fn prepare(_new: NewSchedule) -> Result<NewCronJob, PoolError> {
        Err(PoolError::ModuleNotCompiled {
            method: "schedule.create".to_string(),
            module: "schedule",
        })
    }

    pub(in crate::session_pool) fn add(&self, job: NewCronJob) -> CronJob {
        self.store.add_job(job)
    }

    pub(in crate::session_pool) fn list(&self, session_id: Option<&str>) -> Vec<CronJob> {
        match session_id {
            Some(sid) => self.store.list_for(sid),
            None => self.store.list(),
        }
    }

    pub(in crate::session_pool) fn remove(&self, id: &str) -> bool {
        self.store.remove(id)
    }

    pub(in crate::session_pool) fn remove_for(&self, session_id: &str, id: &str) -> bool {
        self.store.remove_for(session_id, id)
    }

    pub(in crate::session_pool) fn remove_session(&self, session_id: &str) {
        self.store.remove_session(session_id);
    }

    pub(in crate::session_pool) async fn run_due(
        &self,
        _launcher: &dyn TurnLauncher,
        _now: time::OffsetDateTime,
    ) {
    }

    pub(in crate::session_pool) fn start(&self, _launcher: Weak<dyn TurnLauncher>) {}
}
