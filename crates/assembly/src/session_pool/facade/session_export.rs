//! `session.export` on the pool: cut the session's logs, recordings and saved results at one moment and hand them to the archive writer.

use super::history_rpc::{entry_view, history_item};
use crate::session_pool::*;
use base::context::Session;

impl SessionPool {
    /// `session.export` — the session, its sidechains and what they refer to,
    /// as one archive at `request.path` (see `crate::export`).
    ///
    /// Read-only: nothing is resumed or created, and a session in another
    /// scene exports like any other. The logs are cut at one moment, under
    /// this session's lock so a cascade delete cannot run through the middle
    /// of the cut; a turn running meanwhile carries on, and the archive holds
    /// what it had written by its last completed step. The recording, when
    /// asked for, is measured in the same moment.
    pub async fn export_session(
        &self,
        request: crate::export::ExportRequest,
    ) -> Result<api::ExportSummary, PoolError> {
        let store = self.directory.require_store()?.clone();
        let root = base::session::SessionId::parse(&request.session_id).map_err(|e| {
            PoolError::InvalidRequest(format!("invalid session_id `{}`: {e}", request.session_id))
        })?;
        let settings = self.bindings.pool_settings().await;
        crate::export::check_target(
            &request.path,
            &guarded_dirs(&settings, store.as_ref(), &request.path),
        )?;
        let include = request.include;
        let (lineage, cut_at, live, recordings) = self
            .live
            .with_session_lock(&request.session_id, async {
                let mut lineage = store.snapshot_lineage(root).await.map_err(|e| match e {
                    history::error::HistoryError::SessionNotFound(_) => {
                        PoolError::session_not_found(&request.session_id)
                    }
                    other => {
                        PoolError::Internal(format!("failed to read session history: {other}"))
                    }
                })?;
                let cut_at = store.environment().now();
                if !include.sidechains {
                    lineage.sessions.truncate(1);
                }
                let mut live: HashMap<String, (api::TurnState, Arc<session_state::SessionState>)> =
                    HashMap::new();
                for (sid, _) in &lineage.sessions {
                    let sid = sid.to_string();
                    let found = self
                        .live
                        .with_live(&sid, |live| (live.turn.state(), live.core.state().clone()))
                        .await;
                    if let Some(found) = found {
                        live.insert(sid, found);
                    }
                }
                let recordings = if include.recording {
                    self.measure_recordings(&settings, &request.session_id, &lineage)
                        .await
                } else {
                    Vec::new()
                };
                Ok::<_, PoolError>((lineage, cut_at, live, recordings))
            })
            .await?;

        let mut warnings = Vec::new();
        if include.recording && recordings.is_empty() {
            warnings.push("no recording was found for these sessions".to_string());
        }
        let mut sessions = Vec::with_capacity(lineage.sessions.len());
        for (sid, entries) in lineage.sessions {
            let id = sid.to_string();
            let (history, extension_entries) = export_views(&entries, store.projection())
                .map_err(|e| PoolError::Internal(format!("failed to serialize transcript: {e}")))?;
            let stats = store.session_stats(sid).await.unwrap_or_default();
            let metadata: Option<history::project::SessionMetadata> =
                read_sidecar(store.as_ref(), sid, history::path::METADATA_FILE)
                    .await
                    .and_then(|raw| serde_json::from_str(&raw).ok());
            let memory = read_sidecar(store.as_ref(), sid, history::path::MEMORY_FILE).await;
            let in_memory = live.get(&id).cloned();
            let turn_state = in_memory
                .as_ref()
                .map_or(api::TurnState::Idle, |(turn, _)| *turn);
            let runtime = in_memory.map(|(_, state)| {
                serde_json::json!({
                    "durable": false,
                    "permission_mode": state.permission_mode(),
                    "todos": state.todos(),
                    "goal": state.goal_view(),
                })
            });
            sessions.push(crate::export::SessionPart {
                session_id: sid,
                entries,
                history,
                extension_entries,
                title: stats.title,
                tags: metadata
                    .as_ref()
                    .map(|m| m.tags.clone())
                    .unwrap_or_default(),
                total_input_tokens: metadata.as_ref().and_then(|m| m.total_input_tokens),
                total_output_tokens: metadata.as_ref().and_then(|m| m.total_output_tokens),
                compact_count: stats.compact_count,
                memory,
                active: live.contains_key(&id),
                turn_state,
                runtime,
            });
        }
        let snapshot = crate::export::ExportSnapshot {
            root,
            cut_at,
            sessions,
            forks: lineage.forks,
            recordings,
            checkpoints: include
                .checkpoints
                .then(|| store.checkpoint_objects(root))
                .flatten(),
            saved_results: self.exported_results(&request).await,
            warnings,
        };
        tokio::task::spawn_blocking(move || crate::export::write(&request, snapshot))
            .await
            .map_err(|e| PoolError::Internal(format!("export did not finish: {e}")))?
            .map_err(PoolError::from)
    }

    /// The recordings these sessions write to, with how long each one's
    /// `calls.jsonl` is right now.
    ///
    /// The root's recording is where its recorder writes, by the spec this
    /// process holds or else the one its log recorded; it holds the calls of
    /// the whole lineage. Recordings named after the other sessions, under
    /// that root or the daemon's own, are what earlier versions wrote for
    /// sub-agents, and are taken too.
    pub(in crate::session_pool) async fn measure_recordings(
        &self,
        settings: &settings::LoadedSettings,
        root_session: &str,
        lineage: &history::store::LineageSnapshot,
    ) -> Vec<crate::export::RecordingPart> {
        let spec = self.specs.get(root_session).unwrap_or_else(|| {
            lineage
                .sessions
                .first()
                .map(|(_, entries)| crate::session_pool::parts::specs::recorded_in(entries))
                .unwrap_or_default()
        });
        let recorder = spec.options.and_then(|o| o.recorder);
        let location = recording_location(recorder.as_ref(), settings, root_session);
        let mut dirs = vec![recordings_root(
            settings,
            recorder.as_ref().and_then(|r| r.dir.as_deref()),
        )];
        let default_root = recordings_root(settings, None);
        if !dirs.contains(&default_root) {
            dirs.push(default_root);
        }
        let ids: Vec<String> = lineage
            .sessions
            .iter()
            .map(|(sid, _)| sid.to_string())
            .collect();
        let mut names: Vec<(String, Vec<String>)> = Vec::new();
        if let Some(name) = location
            .map(|(_, name)| name)
            .or_else(|| recorder.as_ref().and_then(|r| r.name.clone()))
        {
            names.push((name, ids.clone()));
        }
        names.extend(ids.iter().map(|id| (id.clone(), vec![id.clone()])));

        let mut found: Vec<crate::export::RecordingPart> = Vec::new();
        for (name, sessions) in names {
            let one_component = matches!(
                Path::new(&name).components().collect::<Vec<_>>().as_slice(),
                [std::path::Component::Normal(_)]
            );
            if !one_component || found.iter().any(|r| r.name == name) {
                continue;
            }
            for root in &dirs {
                let dir = root.join(&name);
                if let Ok(meta) = tokio::fs::metadata(dir.join("calls.jsonl")).await {
                    found.push(crate::export::RecordingPart {
                        name: name.clone(),
                        dir,
                        calls_len: meta.len(),
                        sessions: sessions.clone(),
                    });
                    break;
                }
            }
        }
        found
    }
}

impl SessionPool {
    async fn exported_results(
        &self,
        request: &crate::export::ExportRequest,
    ) -> Option<crate::export::SavedResultsPart> {
        if !request.include.tool_results {
            return None;
        }
        let dir = self.saved_results_dir(&request.session_id).await?;
        Some(crate::export::SavedResultsPart { dir })
    }
}

/// A whole transcript as `session.history` pages it and the rows
/// `session.entries` lists, for an export to carry beside the raw log.
pub(in crate::session_pool) fn export_views(
    entries: &[history::entry::EnvelopedEntry],
    projection: &dyn history::transcript::TranscriptProjection,
) -> Result<(Vec<serde_json::Value>, Vec<serde_json::Value>), serde_json::Error> {
    let history = history::transcript::project_messages_sourced(entries, projection)
        .iter()
        .enumerate()
        .map(|(seq, m)| serde_json::to_value(history_item(seq, m)))
        .collect::<Result<Vec<_>, _>>()?;
    let lengths = history::transcript::projected_lengths_with(entries, projection);
    let rows = entries
        .iter()
        .enumerate()
        .filter(|(_, env)| {
            matches!(&env.entry, history::entry::LogEntry::Extension { ns, .. }
                if !ns.starts_with(ENGINE_NS_PREFIX))
        })
        .filter_map(|(i, env)| entry_view(i, env, &lengths))
        .map(serde_json::to_value)
        .collect::<Result<Vec<_>, _>>()?;
    Ok((history, rows))
}

/// One of `session`'s sidecar files, where the store keeps it; `None` when
/// it is not there or cannot be read.
async fn read_sidecar(
    store: &dyn history::store::HistoryStore,
    session: base::session::SessionId,
    name: &str,
) -> Option<String> {
    let file = store.sidecar_locator(session)?.file(name).ok()?;
    history::own_file::read_to_string(&file).await.ok()
}

/// The directories an export must not write into and an import must not read
/// from around `path`: the global history roots the settings name, whatever
/// the store answers, and those the store names.
pub(super) fn guarded_dirs(
    settings: &settings::LoadedSettings,
    store: &dyn history::store::HistoryStore,
    path: &std::path::Path,
) -> Vec<PathBuf> {
    let roots = history::path::HistoryRoots::under(&settings.paths.global_data_dir);
    let mut dirs = vec![roots.projects, roots.sessions];
    for dir in store.history_dirs_for(path) {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}
