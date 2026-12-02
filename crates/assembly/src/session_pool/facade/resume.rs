//! 会话恢复与重建：恢复、场景校验、空闲会话的重建与 `resume_or_create`。

use crate::session_pool::parts::directory::{
    find_meta, recorded_project, sidechain_terminal_state,
};
use crate::session_pool::parts::live::Workplace;
use crate::session_pool::*;
use base::context::Session;
use base::telemetry::{ResumeActionPayload, ResumeOutcome, TelemetryEvent};

impl SessionPool {
    /// See [`SceneCheck`]. Safe to call unconditionally, including for a
    /// session id with no on-disk history at all (nothing recorded counts as a match).
    ///
    /// Matches against any *currently active* scene (`SceneCatalog::is_active`),
    /// not just this pool's default — a session legitimately created via
    /// `session.create {scene: "harnix"}` after `scene.activate {scene:
    /// "harnix"}` is exactly as resumable/closeable/forkable as one under the
    /// default scene; only a scene this daemon isn't currently serving at
    /// all counts as a mismatch.
    pub(in crate::session_pool) async fn check_scene(&self, session_id: &str) -> SceneCheck {
        match self.directory.facts_of(session_id).await.scene {
            None => SceneCheck::Matches,
            Some(s) if self.scenes.is_active(&s) => SceneCheck::Matches,
            Some(s) => SceneCheck::Mismatch(s),
        }
    }

    /// Refuse to act on `session_id` across a scene boundary: a session
    /// recorded under a scene this daemon does not serve is not reattached,
    /// closed, forked or written to here.
    pub(in crate::session_pool) async fn refuse_scene_mismatch(
        &self,
        session_id: &str,
    ) -> Result<(), PoolError> {
        match self.check_scene(session_id).await {
            SceneCheck::Matches => Ok(()),
            SceneCheck::Mismatch(recorded) => Err(PoolError::SceneMismatch {
                session_id: session_id.to_string(),
                recorded,
                requested: self.scene_id().to_string(),
            }),
        }
    }

    /// A sidechain (sub-agent/team-member) session that has a
    /// `LogEntry::SessionEnd` marker has run its one-shot task to
    /// conclusion and has no continuation semantics — `session.resume`
    /// must reject it with `SIDECHAIN_TERMINAL` instead of silently
    /// reattaching to a "finished" transcript. Primary sessions and
    /// sidechains with no marker (still running, or cut off externally)
    /// return `None` and proceed normally.
    pub async fn sidechain_terminal_state(
        &self,
        session_id: &str,
    ) -> Option<(Option<String>, history::entry::SessionEndState)> {
        self.directory.sidechain_terminal_state(session_id).await
    }

    /// `session.resume` — the explicit, inspectable form of what
    /// `session.run_turn` has always done implicitly when handed a known
    /// `session_id`.
    ///
    /// Reattaches (loading the transcript back into the engine's context via
    /// the same `resume_or_create` → `Agent::load_transcript` path
    /// `run_turn` uses) and reports what was reattached to, so a restarted
    /// client can tell "I'm continuing a 40-message conversation" from "this
    /// id was never used".
    ///
    /// `create_if_missing` is the one place this deliberately differs from
    /// `run_turn`: an id with no history is an error here by default
    /// (`SESSION_NOT_FOUND`), because an explicit "resume" that silently
    /// invents an empty session is how a client ends up rendering a blank
    /// window and calling it a restored one. `run_turn` keeps its
    /// create-on-miss behavior unchanged — sending a message to an unknown
    /// id is a different intent.
    ///
    /// An already-live session is reported as `already_active` and is *not*
    /// recreated: recreating swaps the `Agent` out from under any turn
    /// currently running on it (see `create()`'s same-sid replace path).
    /// This is also this method's fast path: an already-active id returns
    /// straight from the in-memory `sessions` map, never acquiring
    /// `with_session_lock` or reading `sidechain_terminal_state`'s full
    /// transcript off disk — both only matter for an id this pool isn't
    /// already actively serving.
    pub async fn resume_session(
        &self,
        session_id: &str,
        create_if_missing: bool,
        options: Option<&SessionOptions>,
    ) -> Result<api::ResumeReport, PoolError> {
        self.refuse_scene_mismatch(session_id).await?;
        self.resume_unchecked(session_id, create_if_missing, options)
            .await
    }

    pub(in crate::session_pool) async fn resume_unchecked(
        &self,
        session_id: &str,
        create_if_missing: bool,
        options: Option<&SessionOptions>,
    ) -> Result<api::ResumeReport, PoolError> {
        self.resume_watched(session_id, create_if_missing, options, None)
            .await
            .map(|(report, _)| report)
    }

    /// [`Self::resume_unchecked`], with `watcher` subscribed to the session
    /// once it is in memory and before its log is counted, so the report's
    /// `message_count` is the watermark of that subscription.
    pub(in crate::session_pool) async fn resume_watched(
        &self,
        session_id: &str,
        create_if_missing: bool,
        options: Option<&SessionOptions>,
        watcher: Option<Arc<dyn SessionWatcher>>,
    ) -> Result<(api::ResumeReport, Vec<api::PendingAsk>), PoolError> {
        let resume_start = Instant::now();
        let settings = self.bindings.pool_settings().await;
        let mode = effective_permission_mode(
            &settings,
            options.and_then(SessionOptions::requested_permission_mode),
        );

        // Already live: report state, touch nothing. The lock is released
        // before the (disk-reading) history lookup — `sessions` is the
        // pool's hottest mutex and every other holder keeps it CPU-only.
        if let Some(core) = self.live.core_of(session_id).await {
            core.hub().touch();
            let (report, pending) = self
                .watched_report(&core, api::ResumeStatus::AlreadyActive, mode, watcher)
                .await;
            self.events.record(TelemetryEvent::resume_action(
                session_id,
                0,
                None,
                ResumeActionPayload {
                    outcome: ResumeOutcome::Succeeded,
                    source: "already_active".into(),
                    entry_count: report.entry_count,
                    projected_message_count: report.message_count,
                    compact_boundary_count: 0,
                    sidechain_entry_count: 0,
                    warning_kind: None,
                    latency_ms: resume_start.elapsed().as_millis() as u64,
                },
            ));
            return Ok((report, pending));
        }

        // Not already active — serialize against a concurrent cascade
        // delete of this same id (see `with_session_lock`'s doc comment):
        // the terminal-state check and `resume_or_create` below must both
        // run as one atomic step relative to `delete_sidechain_list`/
        // `delete_session`, not race them.
        self.live
            .with_session_lock(session_id, async {
                // `docs/daemon_rpc_protocol.md` §3.3: a sidechain that already reached a terminal state has
                // no continuation semantics — reject before touching engine
                // state.
                self.live.wait_until_stopped(session_id).await?;
                let log = match self.directory.read_log(session_id).await {
                    Ok(log) => log,
                    Err(e) => {
                        self.record_refused_resume(session_id, "unreadable", resume_start);
                        return Err(e);
                    }
                };
                self.refuse_sidechain(session_id, &log, resume_start)?;

                let has_history = !log.is_empty();
                if !has_history && !create_if_missing {
                    self.record_refused_resume(session_id, "not_found", resume_start);
                    return Err(PoolError::session_gone(
                        session_id,
                        format!(
                            "session not found: {session_id} \
                         (pass create_if_missing: true to start a new session under this id)"
                        ),
                    ));
                }

                let (core, raced) = self.bring_back_locked(session_id, options, &log).await?;
                let status = match raced {
                    true => api::ResumeStatus::AlreadyActive,
                    false => api::ResumeStatus::loaded(has_history),
                };
                Ok(self.watched_report(&core, status, mode, watcher).await)
            })
            .await
    }

    /// A sidechain that ran to its end, or whose sub-agent still writes it,
    /// is not brought back.
    fn refuse_sidechain(
        &self,
        session_id: &str,
        log: &[history::entry::EnvelopedEntry],
        resume_start: Instant,
    ) -> Result<(), PoolError> {
        if let Some((parent_session_id, state)) = sidechain_terminal_state(log) {
            self.record_refused_resume(session_id, "sidechain_terminal", resume_start);
            return Err(PoolError::SidechainTerminal {
                session_id: session_id.to_string(),
                parent_session_id,
                final_state: state,
            });
        }
        if written_by_a_sub_agent(session_id, log) {
            self.record_refused_resume(session_id, "sub_agent_running", resume_start);
            return Err(PoolError::SessionBusy(api::Busy::sub_agent_running(
                session_id,
            )));
        }
        Ok(())
    }

    /// Bring `session_id`, whose `log` was just read, into memory; the
    /// caller holds its session lock. `true` with a session another caller
    /// brought back first.
    pub(in crate::session_pool) async fn bring_back_locked(
        &self,
        session_id: &str,
        options: Option<&SessionOptions>,
        log: &[history::entry::EnvelopedEntry],
    ) -> Result<(Arc<SessionCore>, bool), PoolError> {
        self.collect_saved_results(session_id, log).await;
        match self.live.core_of(session_id).await {
            Some(raced) => Ok((raced, true)),
            None => self
                .resume_or_create_from(session_id.to_string(), options, log)
                .await
                .map(|core| (core, false))
                .map_err(PoolError::from),
        }
    }

    /// Remove the saved results in the session's directory that no transcript of its
    /// lineage mentions: a write whose transcript line never landed, a deleted
    /// sidechain's, a fork's or import's leftovers. The sidechains' logs are read only
    /// when a file is named after a delegate. Runs under the session lock and the
    /// log's writer lock, before the engine can write, and never fails the resume.
    async fn collect_saved_results(
        &self,
        session_id: &str,
        log: &[history::entry::EnvelopedEntry],
    ) {
        if !is_primary(log) {
            return;
        }
        let Some(dir) = self.saved_results_dir(session_id).await else {
            return;
        };
        // What is in the directory is only settled while no other process
        // can be writing the session, and the log read before the claim may
        // be older than what that process left.
        let Ok(_claim) = self.claim_log(session_id).await else {
            return;
        };
        let Ok(log) = self.directory.read_log(session_id).await else {
            return;
        };
        let log = log.as_slice();
        let names = {
            let dir = dir.clone();
            tokio::task::spawn_blocking(move || runtime::saved_results::files_in(&dir))
                .await
                .unwrap_or_default()
        };
        if names.is_empty() {
            return;
        }
        let mut logs = vec![log.to_vec()];
        let written_by_a_delegate = names.iter().any(|name| {
            name.split_once('-')
                .is_some_and(|(owner, _)| owner != session_id)
        });
        if written_by_a_delegate {
            let lineage = match (
                self.directory.require_store(),
                base::session::SessionId::parse(session_id),
            ) {
                (Ok(store), Ok(root)) => store.snapshot_lineage(root).await,
                _ => return,
            };
            match lineage {
                Ok(lineage) => logs.extend(
                    lineage
                        .sessions
                        .into_iter()
                        .filter(|(id, _)| id.to_string() != session_id)
                        .map(|(_, entries)| entries),
                ),
                Err(e) => {
                    warn!(session = %session_id, error = %e, "saved result cleanup skipped: the sidechains could not be read");
                    return;
                }
            }
        }
        let removed = tokio::task::spawn_blocking(move || {
            let keep = runtime::saved_results::mentioned_in(
                logs.iter().flatten().map(|env| &env.entry),
                &dir,
            );
            runtime::saved_results::remove_all_but(&dir, &keep)
        })
        .await;
        match removed {
            Ok(0) => {}
            Ok(removed) => {
                info!(session = %session_id, removed, "saved results nobody refers to were removed")
            }
            Err(e) => warn!(session = %session_id, error = %e, "saved result cleanup failed"),
        }
    }

    /// `watcher` subscribed to the session in memory, then its log counted
    /// for the report. A session found already active reports its name.
    async fn watched_report(
        &self,
        core: &SessionCore,
        status: api::ResumeStatus,
        mode: base::permission::PermissionMode,
        watcher: Option<Arc<dyn SessionWatcher>>,
    ) -> (api::ResumeReport, Vec<api::PendingAsk>) {
        let pending = watcher.map(|w| core.hub().subscribe(w)).unwrap_or_default();
        let (name, created_at, last_active) = active_times(core);
        let name = name.filter(|_| status == api::ResumeStatus::AlreadyActive);
        let (message_count, entry_count) = self.directory.history_counts(core.id()).await;
        let report = self
            .resume_report(
                core.id(),
                status,
                message_count,
                entry_count,
                name,
                created_at,
                last_active,
                mode,
            )
            .await;
        (report, pending)
    }

    fn record_refused_resume(&self, session_id: &str, why: &str, started: Instant) {
        self.events.record(TelemetryEvent::resume_action(
            session_id,
            0,
            None,
            ResumeActionPayload {
                outcome: ResumeOutcome::Failed,
                source: why.into(),
                entry_count: 0,
                projected_message_count: 0,
                compact_boundary_count: 0,
                sidechain_entry_count: 0,
                warning_kind: Some(why.into()),
                latency_ms: started.elapsed().as_millis() as u64,
            },
        ));
    }

    /// `mode` is what the session was created under; a live session reports
    /// the mode it is in now, which `EnterPlanMode` / `ExitPlanMode` move.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::session_pool) async fn resume_report(
        &self,
        session_id: &str,
        status: api::ResumeStatus,
        message_count: usize,
        entry_count: usize,
        name: Option<String>,
        created_at: String,
        last_active: String,
        mode: base::permission::PermissionMode,
    ) -> api::ResumeReport {
        let (mode, project) = match self.live.core_of(session_id).await {
            Some(core) => (
                core.state().permission_mode(),
                Some((
                    core.project().map(Path::to_path_buf),
                    core.scene().id.clone(),
                )),
            ),
            None => (mode, None),
        };
        let (project_trust, trust_source, settings) = match project {
            Some((project, scene)) => {
                let settings = self.settings_for_project(project.as_deref(), &scene).await;
                (settings.trust(), settings.trust_source(), settings)
            }
            None => (
                base::permission::ProjectTrust::NoProject,
                None,
                self.bindings.pool_settings().await,
            ),
        };
        let prompts_enabled = mode != base::permission::PermissionMode::BypassPermissions
            || settings
                .managed
                .as_ref()
                .is_some_and(|m| m.asks_under_bypass());
        api::ResumeReport {
            session_id: session_id.to_string(),
            status,
            active: true,
            message_count,
            entry_count,
            name,
            created_at,
            last_active,
            scene: self.scenes.default_id().to_string(),
            project_trust: project_trust.into(),
            trust_source,
            permission: api::PermissionReport {
                mode,
                prompts: prompts_enabled,
                prompt_timeout_secs: settings.values.permissions.prompt_timeout_secs,
            },
        }
    }

    /// Hold `session_id`'s log against other processes for as long as the
    /// returned claim lives — `Err` when another daemon has it open. An id
    /// that is not a session id has no log to hold.
    pub(in crate::session_pool) async fn claim_log(
        &self,
        session_id: &str,
    ) -> Result<Option<history::store::SessionClaim>, String> {
        let (Some(store), Ok(sid)) = (
            self.directory.store(),
            base::session::SessionId::parse(session_id),
        ) else {
            return Ok(None);
        };
        match store.claim(sid).await {
            Ok(claim) => Ok(Some(claim)),
            Err(e @ history::error::HistoryError::Locked(_)) => Err(e.to_string()),
            Err(e) => {
                warn!(%session_id, error = %e, "could not take the session log's writer lock");
                Ok(None)
            }
        }
    }

    /// Bring `sid` into memory under that id: resumed from its log when it
    /// has one, created empty otherwise. A failure is the caller's error —
    /// never a different session under a fresh id, which would carry the
    /// conversation on somewhere the host is not looking.
    pub(in crate::session_pool) async fn resume_or_create(
        &self,
        sid: String,
        options: Option<&SessionOptions>,
    ) -> Result<Arc<SessionCore>, CreateError> {
        self.live.wait_until_stopped(&sid).await?;
        let _claim = self.claim_log(&sid).await?;
        let log = self.directory.read_log(&sid).await?;
        self.resume_or_create_from(sid, options, &log).await
    }

    /// [`Self::resume_or_create`] from `log`, the session's log as the caller
    /// read it once no engine of this process was running the session.
    async fn resume_or_create_from(
        &self,
        sid: String,
        options: Option<&SessionOptions>,
        log: &[history::entry::EnvelopedEntry],
    ) -> Result<Arc<SessionCore>, CreateError> {
        if written_by_a_sub_agent(&sid, log) {
            return Err(api::Busy::sub_agent_running(&sid).message.into());
        }
        let _claim = self.claim_log(&sid).await?;

        let (binding, project_root_for_meta, scene_id) = self.binding_of_log(log).await;
        let layout = &binding.settings.paths.layout;
        let worktree = recorded_worktree(log, project_root_for_meta.as_deref(), layout)
            .await
            .map_err(|why| format!("session `{sid}` could not be brought back: {why}"))?;

        // The scene this session recorded, not this pool's default. Settings
        // were already resolved against the recorded scene above; handing the
        // default scene to `create()` anyway gave the rebuilt session that
        // scene's system prompt and tool surface while it read the other
        // one's settings — two halves of one session disagreeing about which
        // scene it is. Every caller is scene-guarded (`check_scene`) before
        // reaching here, so an inactive scene at this point is a race, and
        // refusing is the only answer that doesn't silently change what the
        // session is.
        let Some(scene) = self.scenes.resolve(Some(&scene_id)) else {
            return Err(format!(
                "session `{sid}` was recorded under scene `{scene_id}`, which is not active on this daemon"
            )
            .into());
        };

        self.create(
            sid.clone(),
            scene,
            binding,
            Workplace {
                project: project_root_for_meta,
                worktree,
            },
            options,
            (!log.is_empty()).then_some(log),
        )
        .await
        .map_err(|e| e.context(|e| format!("session `{sid}` could not be brought back: {e}")))
    }

    /// The binding a session whose log is `log` is built on, its project and
    /// its scene: *its own* recorded project, not always the pool default —
    /// otherwise a session created under `session.create {project_root: X}`
    /// would silently come back with project Y's settings the moment it
    /// needed reattaching (idle eviction, daemon restart, explicit
    /// `session.resume`).
    pub(in crate::session_pool) async fn binding_of_log(
        &self,
        log: &[history::entry::EnvelopedEntry],
    ) -> (Arc<ProjectBinding>, Option<PathBuf>, String) {
        let startup_scene = self.bindings.startup_scene().await;
        match recorded_project(log) {
            Some((schema_version, project_root, scene)) if schema_version >= 2 => {
                let scene = scene.unwrap_or_else(|| startup_scene.clone());
                match project_root {
                    Some(p) => {
                        let path = PathBuf::from(p);
                        (
                            self.binding_for(Some(&path), &scene).await,
                            Some(path),
                            scene,
                        )
                    }
                    None => (self.binding_for(None, &scene).await, None, scene),
                }
            }
            _ => (
                self.default_binding().await,
                Some(self.cwd().to_path_buf()),
                startup_scene,
            ),
        }
    }

    /// `sid` in memory: resumed from its log, or created, unless it already
    /// is. Serialized per id, so two callers racing on one cold session get
    /// one engine rather than the second replacing the first's.
    pub(in crate::session_pool) async fn ensure_live(
        &self,
        sid: &str,
        options: Option<&SessionOptions>,
    ) -> Result<String, CreateError> {
        self.with_live_ensured(sid, options, |_| ())
            .await
            .map(|_| sid.to_string())
    }

    /// [`Self::ensure_live`], then `f` on the entry, both under the session
    /// lock: eviction passes over a session whose lock is held, so `f` sees
    /// the entry just brought back.
    pub(in crate::session_pool) async fn with_live_ensured<T>(
        &self,
        sid: &str,
        options: Option<&SessionOptions>,
        f: impl FnOnce(&mut LiveSession) -> T,
    ) -> Result<Option<T>, CreateError> {
        self.live
            .with_session_lock(sid, async {
                if !self.live.contains(sid).await {
                    self.resume_or_create(sid.to_string(), options).await?;
                }
                Ok(self.live.with_live_mut(sid, f).await)
            })
            .await
    }

    /// Rebuild a live, idle session in place from its spec and log. Its
    /// turn slot is held from before the old engine stops until the new one
    /// is in the map, so no turn can start on, or be cut off by, the
    /// replacement; a session running a turn or background tasks is refused.
    pub(in crate::session_pool) async fn rebuild_idle(
        &self,
        sid: &str,
        options: Option<&SessionOptions>,
    ) -> Result<String, Rebuild> {
        self.live
            .with_session_lock(sid, async {
                let held = self.hold_for_rebuild(sid).await?;
                self.rebuild_holding(sid, held, options).await
            })
            .await
    }

    /// Move live, idle `sid` into `Rebuilding`, so no turn starts until the
    /// rebuild is aborted or the rebuilt entry replaces it. A session whose
    /// background tasks or host calls still run, or that has team members,
    /// idle or not, is not idle: they run under its engine and would be
    /// stopped with it.
    /// Callers hold `sid`'s session lock.
    pub(in crate::session_pool) async fn hold_for_rebuild(
        &self,
        sid: &str,
    ) -> Result<HeldSlot, Rebuild> {
        self.live
            .with_live_mut(sid, |live| {
                if let Some(busy) = live.busy(sid) {
                    return Err(Rebuild::Busy(busy));
                }
                live.turn
                    .begin_rebuild()
                    .map(|()| HeldSlot {
                        generation: live.engine.generation,
                    })
                    .map_err(|_| Rebuild::Busy(Busy::rebuilding(sid)))
            })
            .await
            .ok_or(Rebuild::NotLive)?
    }

    /// Rebuild `sid` on its spec as `change` leaves it, recording the spec in
    /// its log once the rebuild has taken it. A failed rebuild leaves the
    /// spec as it was, so the session, wherever it is now, is not left
    /// running on one spec while its log says another. Callers hold `sid`'s
    /// session lock, which every change to its spec takes.
    pub(in crate::session_pool) async fn rebuild_on_changed_spec(
        &self,
        sid: &str,
        held: HeldSlot,
        change: impl FnOnce(&mut SessionSpec),
    ) -> Result<SessionSpec, Rebuild> {
        let (previous, changed) = self.specs.update(sid, change).await;
        self.project_model_choice(sid).await;
        if let Err(e) = self.rebuild_holding(sid, held, None).await {
            self.specs.restore(sid, previous);
            self.project_model_choice(sid).await;
            if !self.live.contains(sid).await {
                self.specs.release(sid);
            }
            return Err(e);
        }
        self.specs.persist(sid, &changed).await;
        Ok(changed)
    }

    /// Rebuild `sid` while `held` keeps turns off it. A failed rebuild puts
    /// the session that is still there back to `Idle`.
    pub(in crate::session_pool) async fn rebuild_holding(
        &self,
        sid: &str,
        held: HeldSlot,
        options: Option<&SessionOptions>,
    ) -> Result<String, Rebuild> {
        let rebuilt = self.rebuild_engine(sid, &held, options).await;
        if rebuilt.is_err() {
            self.live
                .with_live_mut(sid, |live| {
                    if live.engine.generation == held.generation {
                        live.turn.abort_rebuild();
                    }
                })
                .await;
        }
        rebuilt.map(|()| sid.to_string()).map_err(Rebuild::Failed)
    }
}

/// A live session's name, and when it was created and last active, as
/// `session.resume` reports them.
fn active_times(core: &SessionCore) -> (Option<String>, String, String) {
    (
        core.naming().name.clone(),
        format_time(core.created_at()),
        format_instant(core.hub().last_active()),
    )
}

/// The worktree of `project` a sub-agent's sidechain worked in, as its
/// `Meta` recorded it: a `cwd` that is not the project. It is brought back
/// only while it is still there and still linked to the repository; a
/// sidechain whose worktree is not is not brought back at all, rather than
/// in the main checkout.
async fn recorded_worktree(
    log: &[history::entry::EnvelopedEntry],
    project: Option<&Path>,
    layout: &base::paths::Layout,
) -> Result<Option<base::paths::LinkedWorktree>, String> {
    let (
        Some(history::entry::LogEntry::Meta {
            cwd,
            session_kind: history::entry::SessionKind::Sidechain,
            ..
        }),
        Some(project),
    ) = (find_meta(log), project)
    else {
        return Ok(None);
    };
    let cwd = Path::new(cwd);
    let same = |a: &Path, b: &Path| {
        a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
    };
    if same(cwd, project) {
        return Ok(None);
    }
    tools::worktree::reopen_worktree(&platform::LocalFileSystem, project, cwd, layout)
        .await
        .map(Some)
}

/// A sidechain whose sub-agent, an engine of this process, still writes it:
/// bringing it back would be a second writer of the same log.
fn written_by_a_sub_agent(session_id: &str, log: &[history::entry::EnvelopedEntry]) -> bool {
    let sidechain = log.iter().any(|env| {
        matches!(
            &env.entry,
            history::entry::LogEntry::Meta {
                session_kind: history::entry::SessionKind::Sidechain,
                ..
            }
        )
    });
    sidechain && history::writing::is_written(session_id)
}

fn is_primary(log: &[history::entry::EnvelopedEntry]) -> bool {
    log.iter().find_map(|env| match &env.entry {
        history::entry::LogEntry::Meta { session_kind, .. } => Some(*session_kind),
        _ => None,
    }) == Some(history::entry::SessionKind::Primary)
}
