//! 把会话带进内存的两条编排：冷建（新建或从日志恢复：建 `SessionCore`、造引擎、
//! 挂上、读日志、插表、起转发器）和原地重建（给同一个 `SessionCore` 换下一代引擎：
//! 先造好，再停旧的，旧的停下之后才挂新的）。

use crate::session_pool::parts::factory::{session_settings, Restore, SessionSeed};
use crate::session_pool::parts::live::{EngineSlot, Naming, SessionCore, Workplace};
use crate::session_pool::*;
use base::context::Session;

/// Where `session.create` puts a new session.
pub(in crate::session_pool) struct NewPlace {
    pub(in crate::session_pool) scene: Arc<SceneSpec>,
    pub(in crate::session_pool) binding: Arc<ProjectBinding>,
    pub(in crate::session_pool) project: Option<PathBuf>,
}

/// `session.create`'s answer for `core`, a primary session in `scene` on
/// `project`, created with `options`.
pub(in crate::session_pool) fn created_answer(
    core: &SessionCore,
    scene: &str,
    project: Option<&Path>,
    binding: &ProjectBinding,
    plugins: &crate::plugins::PluginSubsystem,
    options: Option<&SessionOptions>,
    existing: bool,
) -> api::SessionCreated {
    let requested = options.and_then(SessionOptions::requested_permission_mode);
    let layer = options.and_then(|o| o.settings.as_ref());
    let (_, mut clamped_options) = session_settings(&binding.settings, layer, requested);
    clamped_options.extend(plugins.session_plugins(layer).1);
    api::SessionCreated {
        session_id: core.id().to_string(),
        scene: scene.to_string(),
        session_kind: api::SessionKindName::Primary,
        project_root: project.map(|p| p.display().to_string()),
        project_trust: binding.settings.trust().into(),
        trust_source: binding.settings.trust_source(),
        created_at: format_time(core.created_at()),
        existing,
        clamped_options,
    }
}

/// When the session `log` holds was created: its `Meta` line's time. Now,
/// for a new session or a log with no `Meta`.
fn created_on(log: Option<&[history::entry::EnvelopedEntry]>) -> time::OffsetDateTime {
    log.unwrap_or_default()
        .iter()
        .find(|env| matches!(env.entry, history::entry::LogEntry::Meta { .. }))
        .map_or_else(time::OffsetDateTime::now_utc, |env| env.ts)
}

/// A caller's `session_id`, in the one spelling the engine gives its own.
fn given_session_id(id: &str) -> Result<base::session::SessionId, PoolError> {
    match base::session::SessionId::parse(id) {
        Ok(sid) if sid.to_string() == id => Ok(sid),
        Ok(_) => Err(PoolError::InvalidRequest(format!(
            "invalid session_id `{id}`: not in the engine's spelling"
        ))),
        Err(e) => Err(PoolError::InvalidRequest(format!(
            "invalid session_id `{id}`: {e}"
        ))),
    }
}

impl SessionPool {
    /// `session.create` — the explicit multi-project entry point, with an
    /// optional `scene` (resolved against the active scenes — see
    /// `SceneCatalog::resolve`; omitted means the pool's default scene). Builds and
    /// starts a new primary session bound to `project_root`, or this pool's
    /// default project for `ProjectSelector::Default`. Unlike the implicit
    /// `run_turn(session_id: None)` path, this is the one place a caller
    /// can ask for a session bound to a project or scene other than the
    /// pool's own.
    pub async fn create_session(
        &self,
        scene_id: Option<&str>,
        project_root: ProjectSelector,
        options: Option<&SessionOptions>,
    ) -> Result<api::SessionCreated, PoolError> {
        self.create_session_as(scene_id, project_root, options, None)
            .await
    }

    /// [`Self::create_session`] under the caller's `session_id` when one is
    /// given: a session already there under it is answered rather than a
    /// second one made — see [`Self::create_or_find`].
    pub async fn create_session_as(
        &self,
        scene_id: Option<&str>,
        project_root: ProjectSelector,
        options: Option<&SessionOptions>,
        session_id: Option<&str>,
    ) -> Result<api::SessionCreated, PoolError> {
        let given = session_id.map(given_session_id).transpose()?;
        let place = self.place_new_session(scene_id, project_root).await?;
        place
            .binding
            .check_model_choice(
                options.and_then(|o| o.provider.as_deref()),
                options.and_then(|o| o.model.as_deref()),
            )
            .map_err(PoolError::InvalidRequest)?;
        match given {
            None => {
                self.start_new_session(Id::new().to_string(), &place, options)
                    .await
            }
            Some(sid) => self.create_or_find(sid, place, options).await,
        }
    }

    /// The scene, binding and project a new session would be created with.
    ///
    /// A scene that requires a project is refused here, not later: with no
    /// project root there is nothing for its tools to read or write, and the
    /// failure is far more legible at creation than at the first turn.
    /// Settings are resolved against *this session's* scene, not the
    /// daemon's, so a non-startup scene on the default project still picks
    /// up its own tier.
    async fn place_new_session(
        &self,
        scene_id: Option<&str>,
        project_root: ProjectSelector,
    ) -> Result<NewPlace, PoolError> {
        let Some(scene) = self.scenes.resolve(scene_id) else {
            return Err(PoolError::SceneNotActive {
                scene: scene_id.unwrap_or("").to_string(),
            });
        };
        if scene.requires_project && matches!(project_root, ProjectSelector::NoProject) {
            return Err(PoolError::ProjectRequired {
                scene: scene.id.clone(),
            });
        }
        let (binding, project) = match project_root {
            ProjectSelector::Default => (
                self.binding_for(Some(self.cwd()), &scene.id).await,
                Some(self.cwd().to_path_buf()),
            ),
            ProjectSelector::NoProject => (self.binding_for(None, &scene.id).await, None),
            ProjectSelector::Path(p) => {
                if !p.is_dir() {
                    return Err(PoolError::ProjectNotFound { path: p });
                }
                (self.binding_for(Some(&p), &scene.id).await, Some(p))
            }
        };
        Ok(NewPlace {
            scene,
            binding,
            project,
        })
    }

    pub(in crate::session_pool) async fn start_new_session(
        &self,
        sid: String,
        place: &NewPlace,
        options: Option<&SessionOptions>,
    ) -> Result<api::SessionCreated, PoolError> {
        let core = self
            .create(
                sid,
                place.scene.clone(),
                place.binding.clone(),
                place.project.clone().into(),
                options,
                None,
            )
            .await?;
        Ok(created_answer(
            &core,
            &place.scene.id,
            place.project.as_deref(),
            &place.binding,
            &self.plugins,
            options,
            false,
        ))
    }

    /// Bring `session_id` into memory as a new session, or — given its `log`
    /// — as the session that log holds, and start its first engine.
    /// `options` only take effect on a session that has no spec yet.
    ///
    /// `binding`/`place` are the already-resolved binding for whichever
    /// project this session belongs to and where it works; `place.project` is
    /// the value to stamp on `Meta.project_root` (`None` = no-project session).
    pub(in crate::session_pool) async fn create(
        &self,
        session_id: String,
        scene: Arc<SceneSpec>,
        binding: Arc<ProjectBinding>,
        place: Workplace,
        options: Option<&SessionOptions>,
        log: Option<&[history::entry::EnvelopedEntry]>,
    ) -> Result<Arc<SessionCore>, CreateError> {
        let resume = log.is_some();
        self.live.refuse_while_shutting_down()?;
        self.live.wait_until_stopped(&session_id).await?;
        let claim = self.claim_log(&session_id).await?;
        let spec = self.spec_for(&session_id, log, options, &binding).await?;
        self.directory.note_served(place.project.as_deref());
        let core = SessionCore::new(
            &session_id,
            scene.clone(),
            place,
            Naming {
                is_first_turn: true,
                ..Naming::default()
            },
            created_on(log),
        );
        self.take_up_recorded_skill_dirs(&core, &spec, &binding, resume)?;
        let restore = if resume {
            Restore::FromLog
        } else {
            Restore::New
        };
        self.live.refuse_while_shutting_down()?;
        let generation = self.live.next_generation();
        let mut built = self
            .build_engine(&core, scene, &binding, &spec, restore, generation)
            .await?;
        self.live.refuse_while_shutting_down()?;

        // First `Meta` line for a genuinely new primary session — resumed
        // sessions already have one from when they were first created, and
        // must not get a second (that would break the "Meta is always
        // entries[0]" assumption `Transcript::resume`/`session.resume`
        // rely on). Best-effort: a failed `Meta` write doesn't fail session
        // creation — the session still works, it's just not identifiable by
        // scene/project on a later resume (falls back to inference, same as
        // any other pre-v2 file).
        if !resume {
            self.write_meta(&core, &built.session_config).await;
            self.record_new_spec(&session_id, &spec).await?;
        }

        built.agent.starts_as(if resume {
            StartSource::Resume
        } else {
            StartSource::New
        });
        built.agent.attach_session();
        // A log that does not load back is the caller's error: going on with
        // an empty context would carry the conversation on with none of what
        // came before, appended to the very log that holds it.
        if let Some(has_user_turn) = self
            .load_log(
                &mut built.agent,
                &session_id,
                restore,
                log.unwrap_or_default(),
            )
            .await?
        {
            let stored_name = self.directory.stats_of(&session_id).await.title;
            *core.naming() = Naming {
                named_by_user: stored_name.is_some(),
                name: stored_name,
                is_first_turn: !has_user_turn,
            };
        }

        core.hub().serve_hosts(self.factory.hosts().clone());
        let (engine, event_rx) = run_engine(built, generation, &binding, claim, core.hub());
        let (event_rx, arrived) = relay_events(event_rx);
        let turn = TurnSlot::new(event_rx);
        Self::forward_events_between_turns(
            &session_id,
            core.hub(),
            &turn.rx,
            &arrived,
            &turn.idle,
            &engine.cancel,
        );
        let cancel = engine.cancel.clone();
        let live = LiveSession {
            core: core.clone(),
            engine,
            turn,
        };
        let served =
            |scene: &str| scene == self.scenes.default_id() || self.scenes.is_active(scene);
        let displaced = match self.live.insert_evicting(&session_id, live, served).await {
            Ok(displaced) => displaced,
            Err(e) => {
                cancel.cancel();
                return Err(e);
            }
        };
        if let Some((evicted, live)) = displaced.evicted {
            self.evict(&evicted, &live);
            info!(sid = %evicted, "session evicted (LRU, pool full)");
            self.emit_event(api::DaemonEvent::SessionEvicted {
                session_id: evicted.to_string(),
                reason: api::EvictReason::Capacity,
            });
        }
        if let Some(replaced) = displaced.replaced {
            self.live
                .stop_removed(&session_id, &replaced, EndReason::Rebuild);
            replaced.turn.idle.notify_waiters();
        }
        self.forward_state_events(&core);

        let goal = core.state().goal_view();
        if resume && goal.is_some() {
            core.hub().publish(&frame_between_turns(
                &session_id,
                SessionEvent::GoalChanged(goal),
            ));
        }
        self.emit_event(api::DaemonEvent::session_loaded(
            resume,
            session_id.clone(),
            core.scene().id.to_string(),
            core.project().map(Path::to_path_buf),
        ));
        info!(%session_id, "session created");
        Ok(core)
    }

    /// A new session with settings of its own is created only once its log
    /// records them: resumed without them it would run on the pool's, which
    /// may let it draw on packages its own leave out.
    async fn record_new_spec(&self, sid: &str, spec: &SessionSpec) -> Result<(), CreateError> {
        if spec.options.is_none() {
            return Ok(());
        }
        if spec.settings_layer().is_none_or(|layer| layer.is_empty()) {
            self.specs.persist(sid, spec).await;
            return Ok(());
        }
        self.specs.try_persist(sid, spec).await.map_err(|e| {
            CreateError::PersistFailed(format!(
                "session `{sid}` was not created: recording its own settings failed ({e})"
            ))
        })
    }

    /// The spec of a session being brought up, from `options` as a spec
    /// keeps them ([`options_to_keep`]).
    async fn spec_for(
        &self,
        session_id: &str,
        log: Option<&[history::entry::EnvelopedEntry]>,
        options: Option<&SessionOptions>,
        binding: &ProjectBinding,
    ) -> Result<SessionSpec, CreateError> {
        let options = options_to_keep(options, &binding.settings)?;
        Ok(self.specs.spec_for(session_id, log, options.as_ref()).await)
    }

    /// Put the next engine under live `sid`, whose slot `held` keeps turns
    /// off it. The engine is built first, and a session whose build fails
    /// goes on on the engine it has; the one it has is stopped before the
    /// new one takes over the session's state, so the two never run it side
    /// by side. The session's state, watchers and open questions are the
    /// same before and after; the transcript is read back from the log.
    pub(in crate::session_pool) async fn rebuild_engine(
        &self,
        sid: &str,
        held: &HeldSlot,
        options: Option<&SessionOptions>,
    ) -> Result<(), CreateError> {
        let core = self
            .live
            .core_of(sid)
            .await
            .ok_or_else(|| format!("session `{sid}` left memory before it was rebuilt"))?;
        self.catch_up_log(&core, held).await?;
        let claim = self.claim_log(sid).await?;
        let recorded = self.directory.read_log(sid).await?;
        let has_history = !recorded.is_empty();
        let scene_id = core.scene().id.clone();
        let Some(scene) = self.scenes.resolve(Some(&scene_id)) else {
            return Err(format!(
                "session `{sid}` was recorded under scene `{scene_id}`, which is not active on this daemon"
            )
            .into());
        };
        let binding = self.binding_for(core.project(), &scene_id).await;
        let spec = self
            .spec_for(sid, has_history.then_some(&recorded[..]), options, &binding)
            .await?;
        let restore = if has_history {
            Restore::Kept
        } else {
            Restore::New
        };
        let generation = self.live.next_generation();
        let mut built = self
            .build_engine(&core, scene, &binding, &spec, restore, generation)
            .await?;

        self.live.refuse_while_shutting_down()?;
        self.stop_live_agent(sid).await?;
        built.agent.starts_as(StartSource::Rebuild);
        built.agent.attach_session();
        // Read again: the old engine may have written to the log until it
        // stopped just now.
        let loaded = match self.directory.read_log(sid).await {
            Ok(log) => self.load_log(&mut built.agent, sid, restore, &log).await,
            Err(e) => Err(e.into()),
        };
        if let Err(e) = loaded {
            self.drop_unrunnable(sid, &core, held).await;
            return Err(e);
        }

        core.hub().serve_hosts(self.factory.hosts().clone());
        let (engine, event_rx) = run_engine(built, generation, &binding, claim, core.hub());
        let (event_rx, arrived) = relay_events(event_rx);
        let cancel = engine.cancel.clone();
        let swapped = self
            .live
            .with_live_mut(sid, |live| {
                if !live.runs(&core, held.generation) {
                    return None;
                }
                live.replace_engine(engine, event_rx)?;
                Some((live.turn.rx.clone(), live.turn.idle.clone()))
            })
            .await
            .flatten();
        let Some((rx, idle)) = swapped else {
            cancel.cancel();
            return Err(format!("session `{sid}` left memory while it was rebuilt").into());
        };
        Self::forward_events_between_turns(sid, core.hub(), &rx, &arrived, &idle, &cancel);
        let goal = core.state().goal_view();
        if goal.is_some() {
            core.hub()
                .publish(&frame_between_turns(sid, SessionEvent::GoalChanged(goal)));
        }
        info!(%sid, generation = generation.get(), "session rebuilt");
        Ok(())
    }

    /// The old engine is already stopped; an entry left in the map would take
    /// turns it can no longer run.
    async fn drop_unrunnable(&self, sid: &str, core: &Arc<SessionCore>, held: &HeldSlot) {
        let Some(live) = self
            .live
            .remove_if(sid, |live| live.runs(core, held.generation))
            .await
        else {
            return;
        };
        self.evict(sid, &live);
        live.turn.idle.notify_waiters();
        self.emit_event(api::DaemonEvent::SessionEvicted {
            session_id: sid.to_string(),
            reason: api::EvictReason::Rebuild,
        });
    }

    /// Have the engine `held` keeps turns off write what `core`'s log lacks,
    /// when the last turn left it behind: the next engine reads the session
    /// back from that log. An engine that has gone already made its last try
    /// on the way out, and there is nothing left to ask.
    async fn catch_up_log(&self, core: &SessionCore, held: &HeldSlot) -> Result<(), CreateError> {
        if !core.log().is_behind() {
            return Ok(());
        }
        let sid = core.id();
        let Some(input_tx) = self
            .live
            .with_live(sid, |live| {
                (live.engine.generation == held.generation).then(|| live.engine.input_tx.clone())
            })
            .await
            .flatten()
        else {
            return Ok(());
        };
        let (reply, written) = tokio::sync::oneshot::channel();
        if input_tx.send(InputMessage::Flush { reply }).is_err() {
            return Ok(());
        }
        match tokio::time::timeout(LOG_CATCH_UP_WAIT, written).await {
            Ok(Ok(Ok(()))) => {
                core.log().set_behind(false);
                Ok(())
            }
            Ok(Err(_)) => Ok(()),
            Ok(Ok(Err(e))) => Err(CreateError::PersistFailed(format!(
                "session `{sid}` was not rebuilt: its log lacks part of what it holds, and \
                 writing it failed ({e}); it goes on as it was"
            ))),
            Err(_) => Err(CreateError::PersistFailed(format!(
                "session `{sid}` was not rebuilt: its log lacks part of what it holds, and \
                 its engine did not write it within {}s; it goes on as it was",
                LOG_CATCH_UP_WAIT.as_secs()
            ))),
        }
    }

    /// Give `core` the host skill directories of `spec`. A new session's
    /// must all pass; of a resumed one's, those that no longer do are left
    /// out.
    fn take_up_recorded_skill_dirs(
        &self,
        core: &SessionCore,
        spec: &SessionSpec,
        binding: &ProjectBinding,
        resume: bool,
    ) -> Result<(), CreateError> {
        let (accepted, refused) = HostDirTable::sort(&spec.skill_dirs(), &binding.settings);
        if !refused.is_empty() && !resume {
            self.specs.forget(core.id());
            return Err(CreateError::InvalidOptions(refused));
        }
        self.take_up_skill_dirs(core, spec, accepted, refused, binding);
        Ok(())
    }

    /// Give `core` the host skill directories of `spec` that passed; those
    /// that did not are a recorded session's, left out with a warning.
    pub(in crate::session_pool) fn take_up_skill_dirs(
        &self,
        core: &SessionCore,
        spec: &SessionSpec,
        accepted: Vec<crate::session_pool::parts::bindings::AcceptedDir>,
        refused: Vec<api::InvalidOption>,
        binding: &ProjectBinding,
    ) {
        let recorded = spec.skill_dirs();
        let refused_paths = refused
            .iter()
            .filter_map(|left_out| {
                warn!(
                    session_id = %core.id(),
                    field = %left_out.field,
                    error = %left_out.error,
                    "a recorded skill directory is left out"
                );
                let index = left_out
                    .field
                    .strip_prefix("skill_dirs[")?
                    .split(']')
                    .next()?
                    .parse::<usize>()
                    .ok()?;
                recorded.get(index).map(|d| d.path.clone())
            })
            .collect();
        let (table, hub) = self.bindings.host_dirs();
        table.apply(
            core.skill_dirs(),
            &accepted,
            refused_paths,
            &binding.settings,
            hub,
        );
    }

    /// Engine `generation` of `core`, on `binding` and `spec`, not yet
    /// attached to the session's state.
    async fn build_engine(
        &self,
        core: &SessionCore,
        scene: Arc<SceneSpec>,
        binding: &ProjectBinding,
        spec: &SessionSpec,
        restore: Restore,
        generation: Generation,
    ) -> Result<BuiltEngine, CreateError> {
        let session_id = core.id();
        let scene_id = scene.id.clone();
        let plugins = Arc::new(self.session_plugins(spec));
        let (mcp_server_count, mcp_module) = self
            .mcp_session_module(core.project(), &scene.id, &plugins)
            .await;
        // A project's scripts belong to that project: the paths in its
        // settings resolve against it, and so does the question of whether a
        // file is inside it — which is what decides whether the script may
        // rewrite the prompt or only add to it. Binding a session against the
        // pool's own directory instead gets both wrong for every session
        // created with a `project_root` of its own: the paths miss, so the
        // whole set is dropped, and had they hit, the project's own code
        // would have been judged to come from outside it.
        let script_root = core
            .project()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| self.cwd().to_path_buf());
        let mut built = self.factory.build(BuildRequest {
            session_id,
            seed: SessionSeed {
                state: core.state().clone(),
                steer: core.steer().clone(),
                generation,
            },
            restore,
            scene,
            binding,
            project_root: core.project(),
            worktree: core.worktree(),
            script_root: &script_root,
            spec,
            scene_registry: self.scenes.registry(),
            cron_store: self.scheduler.store(),
            packages: self.plugins.for_session(&plugins),
            plugins: plugins.clone(),
            mcp_module,
            process_groups: Some(core.process_groups().clone()),
            skill_dirs: core.skill_dirs(),
            protected_dirs: self.bindings.host_dirs().0.protected().clone(),
            transient: false,
        })?;
        self.plugins
            .note_script_faults(std::mem::take(&mut built.script_faults));

        let settings = built.session_config.settings();
        let mode_name = serde_json::to_value(built.session_config.permission_mode())
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
            .unwrap_or_else(|| "default".to_string());
        built
            .agent
            .telemetry()
            .record(base::telemetry::TelemetryEvent::session_start(
                session_id,
                0,
                None,
                base::telemetry::SessionStartPayload {
                    scene: scene_id,
                    permission_mode: mode_name,
                    model: built.session_config.model_name().to_string(),
                    max_tokens: settings.values.model.max_tokens,
                    thinking_mode: !matches!(
                        settings.values.model.thinking_mode,
                        base::interface::model::ThinkingMode::Off
                    ),
                    sandbox_enabled: settings.values.sandbox.enabled,
                    resume_from: (restore != Restore::New).then(|| session_id.to_string()),
                    auth_modes: Vec::new(),
                    mcp_server_count,
                    plugin_count: plugins.packages().len(),
                    skill_count: binding.modules.skill_count(),
                    output_format: "jsonrpc".to_string(),
                    started_at_ms: (time::OffsetDateTime::now_utc().unix_timestamp_nanos()
                        / 1_000_000) as i64,
                },
            ));
        Ok(built)
    }

    async fn write_meta(&self, core: &SessionCore, session_config: &settings::SessionConfig) {
        let settings = session_config.settings();
        let session_id = core.id();
        let (Some(store), Ok(sid)) = (
            self.directory.store(),
            base::session::SessionId::parse(session_id),
        ) else {
            return;
        };
        let project_root = core.project().map(|p| p.display().to_string());
        let meta = history::entry::LogEntry::Meta {
            cwd: project_root
                .clone()
                .unwrap_or_else(|| settings.paths.global_data_dir.display().to_string()),
            started_at: store.environment().now(),
            model: session_config.model_name().to_string(),
            permission_mode: serde_json::to_value(session_config.permission_mode())
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "default".to_string()),
            engine_version: env!("CARGO_PKG_VERSION").to_string(),
            agix_version: env!("CARGO_PKG_VERSION").to_string(),
            parent_session_id: None,
            scene: Some(core.scene().id.clone()),
            project_root,
            session_kind: history::entry::SessionKind::Primary,
            schema_version: history::entry::CURRENT_META_SCHEMA_VERSION,
        };
        if let Err(e) = store.append(sid, meta).await {
            warn!(%session_id, error = %e, "failed to write session Meta entry");
        }
    }

    /// Read what `restore` says the engine starts from, out of `entries`
    /// (the session's log), into `agent`. For a log read back, whether it
    /// holds a turn of the person's.
    async fn load_log(
        &self,
        agent: &mut runtime::agent::Agent,
        session_id: &str,
        restore: Restore,
        entries: &[history::entry::EnvelopedEntry],
    ) -> Result<Option<bool>, CreateError> {
        if restore == Restore::New {
            return Ok(None);
        }
        let resume_start = std::time::Instant::now();
        let resume_result = agent.load_transcript(session_id, entries);
        let (projected_message_count, entry_count) = self.directory.counts_in(entries);
        let has_user_turn = entries
            .iter()
            .any(|e| !e.is_sidechain && matches!(e.entry, history::entry::LogEntry::User { .. }));
        agent
            .telemetry()
            .record(base::telemetry::TelemetryEvent::resume_action(
                session_id,
                0,
                None,
                base::telemetry::ResumeActionPayload {
                    outcome: match &resume_result {
                        Ok(()) => base::telemetry::ResumeOutcome::Succeeded,
                        Err(_) => base::telemetry::ResumeOutcome::Failed,
                    },
                    source: "jsonl".into(),
                    entry_count,
                    projected_message_count,
                    compact_boundary_count: entries
                        .iter()
                        .filter(|e| matches!(e.entry, history::entry::LogEntry::Compact { .. }))
                        .count(),
                    sidechain_entry_count: entries.iter().filter(|e| e.is_sidechain).count(),
                    warning_kind: resume_result
                        .as_ref()
                        .err()
                        .map(|_| "resume_session_failed".to_string()),
                    latency_ms: resume_start.elapsed().as_millis() as u64,
                },
            ));
        if let Err(e) = resume_result {
            return Err(format!("its transcript could not be loaded: {e}").into());
        }
        if restore == Restore::FromLog {
            agent.restore_state_from_log(entries);
        }
        Ok(Some(has_user_turn))
    }

    /// Longest name `session.rename` accepts.
    ///
    /// A name is a label in somebody's session list, not a description. The
    /// cap is here rather than at the wire layer because it is the engine's
    /// answer, and a host that embeds the engine gets the same one.
    pub(in crate::session_pool) const MAX_SESSION_NAME: usize = 200;
}

/// Start `built`'s run loop as engine `generation`, holding the session's
/// log for as long as it runs; `hub` ends its unanswerable host calls.
fn run_engine(
    built: BuiltEngine,
    generation: Generation,
    binding: &ProjectBinding,
    claim: Option<history::store::SessionClaim>,
    hub: &SessionHub,
) -> (EngineSlot, EventReceiver) {
    let BuiltEngine {
        agent,
        event_rx,
        input_tx,
        namer,
        scripts,
        plugins,
        ..
    } = built;
    hub.answer_host_calls_with(input_tx.clone());
    let delegator = agent.delegator();
    let host_tool_runner = agent.host_tool_runner();
    let health = agent.health();
    let commands = agent.commands();
    let end_reason = agent.end_reason();
    let cancel = CancellationToken::new();
    let exited = CancellationToken::new();
    let exited_on_drop = exited.clone().drop_guard();
    let run_cancel = cancel.clone();
    tokio::spawn(async move {
        let _exited_on_drop = exited_on_drop;
        let _claim = claim;
        let mut agent = agent;
        let _ = agent.run(run_cancel).await;
    });
    (
        EngineSlot {
            generation,
            input_tx,
            cancel,
            end_reason,
            exited,
            namer,
            binding: binding.stamp.clone(),
            delegator: Some(delegator),
            host_tool_runner: Some(host_tool_runner),
            scripts,
            health,
            commands,
            plugins,
        },
        event_rx,
    )
}
