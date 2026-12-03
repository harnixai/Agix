//! `Agent`'s lifecycle: the `run` loop, warmup, session management, goal rounds and the read-only accessors.

use super::*;
use base::context::Session;

/// A message on its way to the turn loop, with the token its turn runs under.
type Forwarded = (InputMessage, CancellationToken);

/// Hand `msg` to the turn loop under a fresh child of the session token. A
/// `User` message's token is what `CancelTurn` cancels from the moment it is
/// queued, not from when its turn starts: the loop may still be finishing the
/// turn before or re-running rewake hooks, and an interrupt the host sent for
/// this turn must not land on the finished one, whose background tasks still
/// hang off its token.
fn hand_to_turn_loop(
    fwd_tx: &mpsc::UnboundedSender<Forwarded>,
    current_turn_cancel: &std::sync::Mutex<TurnCancel>,
    session_cancel: &CancellationToken,
    msg: InputMessage,
) -> bool {
    let turn_cancel = session_cancel.child_token();
    if let InputMessage::User { turn_id, .. } = &msg {
        lock_turn_cancel(current_turn_cancel).queued(turn_id, turn_cancel.clone());
    }
    fwd_tx.send((msg, turn_cancel)).is_ok()
}

struct InputDemux {
    raw_rx: InputReceiver,
    fwd_tx: mpsc::UnboundedSender<Forwarded>,
    pending: PendingPermissions,
    questions: crate::elicitation::PendingQuestions,
    mcp: crate::elicitation::PendingMcpAnswers,
    host_calls: crate::host_tools::PendingHostCalls,
    host_progress: crate::host_tools::PendingHostProgress,
    denials: Arc<std::sync::atomic::AtomicU32>,
    turn_cancel: Arc<std::sync::Mutex<TurnCancel>>,
    session_cancel: CancellationToken,
    steering: crate::steering::SharedSteerQueue,
}

impl InputDemux {
    async fn run(mut self) {
        while let Some(msg) = self.raw_rx.recv().await {
            match msg {
                InputMessage::Steer {
                    content,
                    message_id,
                } => {
                    let offered = crate::steering::lock(&self.steering).offer(
                        base::event::QueuedUserMessage {
                            message_id,
                            content,
                        },
                    );
                    if let Err(m) = offered {
                        let turn = InputMessage::User {
                            content: m.content,
                            attachments: vec![],
                            turn_id: m.message_id,
                        };
                        if !hand_to_turn_loop(
                            &self.fwd_tx,
                            &self.turn_cancel,
                            &self.session_cancel,
                            turn,
                        ) {
                            break;
                        }
                    }
                }
                InputMessage::PermissionResponse {
                    prompt_id,
                    decision,
                } => {
                    crate::turn::resolve_permission_response(
                        &self.pending,
                        &self.denials,
                        prompt_id,
                        decision,
                    );
                }
                InputMessage::QuestionResponse { prompt_id, answer } => {
                    crate::elicitation::resolve_question_response(
                        &self.questions,
                        &prompt_id,
                        answer,
                    );
                }
                InputMessage::McpElicitationResponse { prompt_id, answer } => {
                    crate::elicitation::resolve_mcp_answer(&self.mcp, &prompt_id, answer);
                }
                InputMessage::HostToolResponse { call_id, end } => {
                    crate::host_tools::resolve_host_call(&self.host_calls, &call_id, end);
                }
                InputMessage::HostToolProgress { call_id, update } => {
                    crate::host_tools::report_host_progress(&self.host_progress, &call_id, update);
                }
                InputMessage::System {
                    kind: EngineCommand::CancelTurn { turn_id },
                    ..
                } => {
                    tracing::info!(?turn_id, "Cancelling in-flight turn");
                    lock_turn_cancel(&self.turn_cancel).cancel(turn_id.as_deref());
                }
                // Receiver gone means the engine loop has exited;
                // nothing left to forward to.
                other => {
                    if !hand_to_turn_loop(
                        &self.fwd_tx,
                        &self.turn_cancel,
                        &self.session_cancel,
                        other,
                    ) {
                        break;
                    }
                }
            }
        }
    }
}

impl Agent {
    /// Why this engine starts, for its `SessionStart` hooks' `source`. Set it
    /// before spawning [`Agent::run`]; unset, `source` is left out.
    pub fn starts_as(&mut self, source: StartSource) {
        self.identity.start_source = Some(source);
    }

    /// Take over the state handed to [`Builder::session_state`]: from here
    /// on it carries this engine's env, tools and providers. Call it once the
    /// engine that ran the state before has stopped. An engine that built its
    /// own state is attached already.
    pub fn attach_session(&self) {
        self.session_state
            .attach(self.session_end.attachment.clone());
    }

    /// Take the host's answers to this engine's open asks — prompts,
    /// questions, host and hook calls — without running [`Agent::run`]: for
    /// an engine that only serves [`Agent::host_tool_runner`] calls. Call it
    /// once, in place of `run`; anything else sent to the engine's input is
    /// dropped. It stops once every sender of that input is gone.
    pub fn serve_host_answers(&mut self) {
        let (mut unrun, _) = self.spawn_input_demux(&CancellationToken::new());
        spawn::task(async move { while unrun.recv().await.is_some() {} });
    }

    /// Start the agent event loop. Runs until cancelled (caller calls `.cancel()` on the token)
    /// or the input channel closes. Does NOT consume self — the agent can be reused after stop.
    pub async fn run(&mut self, cancel: CancellationToken) {
        self.run_here(cancel).await
    }

    fn run_here(&mut self, cancel: CancellationToken) -> spawn::Boxed<'_, ()> {
        Box::pin(async move {
            let run_started = std::time::Instant::now();
            self.session_end.stopping = cancel.clone();
            self.session_start().await;
            let (mut fwd_rx, own_input) = self.spawn_input_demux(&cancel);
            let exit_reason = self.run_loop(&cancel, &mut fwd_rx, &own_input).await;
            self.session_end(run_started, exit_reason).await;
        })
    }

    async fn session_start(&mut self) {
        tracing::info!(scene = %self.scene.id, "Engine started");

        let tools: Vec<_> = self
            .tooling
            .tools()
            .list()
            .iter()
            .map(|t| base::event::ToolInfo {
                name: t.name().to_string(),
                description: t.description().to_string(),
            })
            .collect();
        self.emit(AgentEvent::SystemInit {
            scene: self.scene.id.clone(),
            tools,
            mcp_servers: vec![],
        });

        // Fired here, not in the sync `Builder::build()`: a builder that is
        // never run is not a session. `Setup` comes first so a hook can
        // refuse to start while there is still nothing to undo.
        {
            let scope = self.settings().paths.scope.clone();
            let model = self.session_config.model_name().to_string();
            self.fire_lifecycle_hook(HookEvent::Setup, |i| {
                i.with_reason(format!("scene={scope} model={model}"))
            })
            .await;
        }
        let source = self.identity.start_source;
        self.fire_lifecycle_hook(HookEvent::SessionStart, |i| match source {
            Some(source) => i.with_source(source.as_str()),
            None => i,
        })
        .await;

        // Nothing relocates a live session's cwd, so one event at startup
        // reports where work will happen.
        {
            let cwd = self.session_config.working_dir().display().to_string();
            self.fire_lifecycle_hook(HookEvent::CwdChanged, |i| {
                i.with_reason(format!("session working directory: {cwd}"))
            })
            .await;
        }

        if !self.identity.skip_warmup {
            self.warmup().await;
        }
    }

    fn spawn_input_demux(
        &mut self,
        cancel: &CancellationToken,
    ) -> (
        mpsc::UnboundedReceiver<Forwarded>,
        mpsc::WeakUnboundedSender<Forwarded>,
    ) {
        // The loop below `await`s `process_turn` inline, so while a turn is
        // running it is not reading input. Some messages only mean something
        // *during* a turn and would deadlock or arrive too late there: a
        // `PermissionResponse` or `QuestionResponse` the running turn is
        // blocked on, `CancelTurn`, and a `Steer` meant for the turn's next
        // step. This task owns the real receiver and handles those through
        // `Arc`-shared state; everything else is forwarded to the loop
        // untouched.
        let (fwd_tx, fwd_rx) = mpsc::unbounded_channel();
        // Weak, so a goal round can be queued without keeping the loop alive
        // after the real input channel closes.
        let own_input = fwd_tx.downgrade();
        {
            // `self.input_rx` is moved into the task; the field is left
            // holding a receiver whose sender is dropped immediately, so any
            // stray read of it yields `None` rather than blocking forever.
            let (_closed_tx, closed_rx) = mpsc::unbounded_channel();
            let raw_rx = std::mem::replace(&mut self.channels.input_rx, closed_rx);
            let crate::turn::DemuxHandles {
                pending,
                questions,
                mcp,
                denials,
            } = self.gate.demux_handles();
            let turn_cancel = self.channels.current_turn_cancel.clone();
            let session_cancel = cancel.clone();
            let steering = self.channels.steering.clone();
            let host_calls = self.channels.pending_host_calls.clone();
            let host_progress = self.channels.pending_host_progress.clone();
            spawn::task(
                InputDemux {
                    raw_rx,
                    fwd_tx,
                    pending,
                    questions,
                    mcp,
                    host_calls,
                    host_progress,
                    denials,
                    turn_cancel,
                    session_cancel,
                    steering,
                }
                .run(),
            );
        }
        (fwd_rx, own_input)
    }

    async fn run_loop(
        &mut self,
        cancel: &CancellationToken,
        fwd_rx: &mut mpsc::UnboundedReceiver<Forwarded>,
        own_input: &mpsc::WeakUnboundedSender<Forwarded>,
    ) -> &'static str {
        let exit_reason: &'static str;
        loop {
            self.gate
                .hooks()
                .check_rewakes(self.session_ended(), self.lifecycle_input(String::new()))
                .await;

            tokio::select! {
                _ = cancel.cancelled() => {
                    tracing::info!("Engine cancelled");
                    exit_reason = "cancelled";
                    break;
                }
                msg = fwd_rx.recv() => {
                    match msg {
                        Some((input, _)) if self.identity.drive_goals && !self.claims_goal_round(&input) => {
                            if let InputMessage::User { turn_id, .. } = &input {
                                lock_turn_cancel(&self.channels.current_turn_cancel).dropped(turn_id);
                            }
                            tracing::debug!("dropped a goal round that is no longer wanted");
                        }
                        Some((input, turn_cancel)) => {
                            let user_turn = match &input {
                                InputMessage::User { turn_id, .. } => Some(turn_id.clone()),
                                _ => None,
                            };
                            if let Some(turn_id) = &user_turn {
                                lock_turn_cancel(&self.channels.current_turn_cancel).started(turn_id);
                            }
                            let processed = self.process_turn(input, turn_cancel).await;
                            if let Some(turn_id) = &user_turn {
                                lock_turn_cancel(&self.channels.current_turn_cancel).ended(turn_id);
                            }
                            match processed {
                                Ok(outcome) => {
                                    self.queue_goal_round(&outcome.stop_reason, cancel, own_input)
                                        .await;
                                }
                                Err(crate::turn::TurnError::Shutdown) => {
                                    exit_reason = "shutdown_command";
                                    break;
                                }
                                // A user turn's failure was announced as it
                                // ended, with what its log took.
                                Err(_) if user_turn.is_some() => {}
                                Err(e) => {
                                    self.emit(AgentEvent::Error {
                                        failure: e.failure(),
                                        turn_id: self.current_turn_id.clone(),
                                        persisted: true,
                                    });
                                }
                            }
                        }
                        None => {
                            tracing::info!("Input channel closed");
                            exit_reason = "input_channel_closed";
                            break;
                        }
                    }
                }
            }
        }
        exit_reason
    }

    async fn queue_goal_round(
        &mut self,
        stop_reason: &str,
        cancel: &CancellationToken,
        own_input: &mpsc::WeakUnboundedSender<Forwarded>,
    ) {
        if !self.identity.drive_goals {
            return;
        }
        let Some(round) = self.goal_round_after(stop_reason).await else {
            return;
        };
        if let Some(tx) = own_input.upgrade() {
            hand_to_turn_loop(
                &tx,
                &self.channels.current_turn_cancel,
                cancel,
                InputMessage::User {
                    content: round.message,
                    attachments: vec![],
                    turn_id: round.turn_id,
                },
            );
        }
    }

    async fn session_end(&mut self, run_started: std::time::Instant, exit_reason: &'static str) {
        // What a failed write left for the next step, and goal changes made
        // since the last one, would otherwise never reach the log.
        let _ = self.flush_log().await;
        self.memory
            .finish(crate::turn::MEMORY_EXTRACTION_GRACE)
            .await;
        // One exit point for shutdown, a closed channel and cancellation.
        let reason = self.session_end.reason.get();
        self.fire_lifecycle_hook(HookEvent::SessionEnd, |i| match reason {
            Some(reason) => i.with_reason(reason.as_str()),
            None => i,
        })
        .await;

        let duration_ms = run_started.elapsed().as_millis() as i64;
        let (spent, calls) = {
            let ledger = self.session_state.ledger();
            (ledger.spent.read(), ledger.calls)
        };
        self.telemetry
            .record(base::telemetry::TelemetryEvent::session_end(
                &self.session.session_id,
                0,
                None,
                base::telemetry::SessionEndPayload {
                    duration_ms,
                    total_turns: self.session.turn_count,
                    total_api_calls: calls.api_calls,
                    total_tool_calls: calls.tool_calls,
                    total_permission_denials: self.gate.denials(),
                    total_input_tokens: spent.input_tokens,
                    total_output_tokens: spent.output_tokens,
                    total_cache_creation: spent.cache_creation_tokens,
                    total_cache_read: spent.cache_read_tokens,
                    stop_reason: exit_reason.to_string(),
                },
            ));
        tracing::info!("Engine stopped");
    }

    /// Warm up the agent by pre-computing the frozen environment snapshot and
    /// creating the session-memory sidecar, in parallel.
    async fn warmup(&mut self) {
        let session_memory = self.session.session_memory.clone();
        let engine_git = Arc::clone(&self.engine_git);
        let memory_index = self.memory.index_for_prompt();

        let (frozen, _) = tokio::join!(
            async {
                crate::turn::collect_frozen(
                    &self.session_config,
                    &*self.policies.environment,
                    &engine_git,
                    memory_index.await,
                )
                .await
            },
            async move {
                if let Some(sm) = session_memory {
                    if let Err(e) = sm.init_session_memory().await {
                        tracing::warn!(error = %e, "failed to init session_memory.md sidecar");
                    }
                }
            },
        );
        // Skills directories are deliberately not rescanned here: the watcher
        // `Builder::build()` attaches to `self.skills` is already live, and
        // `build()` scanned the same directories moments ago.
        self.prompt.set_frozen(frozen);
        tracing::debug!("Startup warmup complete");
    }

    /// The engine's git follows the session's id: its temporary directory is
    /// the session's.
    pub(crate) fn refresh_engine_git(&mut self) {
        self.engine_git = Arc::new(crate::exec::engine_git_for(
            &self.config,
            &self.exec,
            &self.session.session_id,
        ));
    }

    /// Load a persisted session's messages from `entries`, its log as read
    /// from the `HistoryStore`, into this agent's in-memory conversation
    /// state. Call before `run()` starts processing turns — it's a plain
    /// field replacement, not safe to race against an active turn.
    pub fn load_transcript(
        &mut self,
        id: &str,
        entries: &[history::entry::EnvelopedEntry],
    ) -> Result<(), session::transcript::SessionError> {
        self.session.resume_from(id, entries)?;
        self.refresh_engine_git();
        self.prompt
            .set_context_injected(crate::turn::holds_session_context(self.session.messages()));
        Ok(())
    }

    /// Put back into the session's state what `entries`, the loaded
    /// transcript's log, recorded of it: the goal, plan mode and todos, and
    /// what it has spent. Only for a state no engine has run the session on
    /// since it was created; a state kept across engines already holds all
    /// of it.
    pub fn restore_state_from_log(&self, entries: &[history::entry::EnvelopedEntry]) {
        let spent = crate::turn::recorded_spend(entries);
        let goal = session::transcript::latest_extension(
            entries,
            base::context::goal::GOAL_NS,
            base::context::goal::GOAL_EVENT,
        )
        .and_then(|payload| serde_json::from_value(payload["goal"].clone()).ok());
        let durable = session::transcript::latest_extension(
            entries,
            base::context::SESSION_STATE_NS,
            base::context::SESSION_STATE_EVENT,
        )
        .and_then(|payload| serde_json::from_value(payload).ok());
        self.session_state.restore_from_log(goal, durable, spent);
    }

    /// The goal round to start now that a turn ended with `stop_reason`, if
    /// any. Only a turn that ended normally continues a goal; any other end
    /// disarms it, leaving the decision to a person. What this changes is
    /// recorded before it returns.
    pub async fn goal_round_after(
        &mut self,
        stop_reason: &str,
    ) -> Option<base::context::goal::GoalRound> {
        let round = if crate::turn::CONTINUES_A_GOAL.contains(&stop_reason) {
            self.session_state.goal_next_round()
        } else {
            None
        };
        self.record_goal_changes_here().await;
        round
    }

    fn record_goal_changes_here(&mut self) -> spawn::Boxed<'_, ()> {
        Box::pin(async move {
            let _ = self.record_goal_changes().await;
        })
    }

    /// Whether `input` may run: anything but a goal round does, and a goal
    /// round only when it is still the one outstanding.
    fn claims_goal_round(&self, input: &InputMessage) -> bool {
        let InputMessage::User { turn_id, .. } = input else {
            return true;
        };
        match base::context::goal::TurnOrigin::from_turn_id(turn_id) {
            base::context::goal::TurnOrigin::GoalRound { .. } => {
                self.session_state.goal_claim_round(turn_id)
            }
            _ => true,
        }
    }

    /// Compact the conversation now, whatever the budget says — the same
    /// path automatic compaction takes, with an LLM summary whenever a
    /// summarizer is configured. Without one, the compactor's cascade aims at
    /// half of the history's current size. `None` when there was nothing to
    /// compact, a `PreCompact` hook declined, or `cancel` fired while the
    /// summary was being written.
    pub async fn compact_now(
        &mut self,
        cancel: &CancellationToken,
    ) -> Option<crate::turn::CompactSummary> {
        self.compact_here(cancel).await
    }

    fn compact_here<'a>(
        &'a mut self,
        cancel: &'a CancellationToken,
    ) -> spawn::Boxed<'a, Option<crate::turn::CompactSummary>> {
        Box::pin(async move { self.compact_with(&Default::default(), cancel).await.ok() })
    }

    /// [`Self::compact_now`] with the host's summary instructions and cut
    /// point; says why when it did nothing.
    pub(crate) async fn compact_with(
        &mut self,
        args: &crate::turn::CompactArgs,
        cancel: &CancellationToken,
    ) -> Result<crate::turn::CompactSummary, String> {
        let through = match &args.at {
            Some(at) => Some(self.messages_through(at).await?),
            None => None,
        };
        let shape = compaction::llm_summary::SummaryShape {
            instructions: args.instructions.clone(),
            through,
        };
        let target = (self.session.token_count() / 2).max(1);
        // Asked for, so it must compact something: a keep floor of every
        // round there is would leave the summary nothing to cover, and the
        // cascade would then drop those rounds unsummarized.
        let rounds = compaction::grouping::group_by_api_round(
            self.session.messages(),
            self.session.token_counter().as_ref(),
        )
        .len();
        let keep = self
            .policies
            .budget_policy
            .context_budget(&self.scene.token_budget)
            .compact_keep_recent
            .min(rounds.saturating_sub(1))
            .max(1);
        self.run_compaction_shaped(
            target,
            keep,
            crate::turn::CompactTrigger::Manual,
            &shape,
            cancel,
        )
        .await
        .map_err(|e| e.to_string())
    }

    pub async fn run_turn(
        &mut self,
        content: String,
        turn_id: String,
        cancel: CancellationToken,
    ) -> Result<crate::turn::TurnOutcome, crate::turn::TurnError> {
        self.run_turn_charged_to(content, turn_id, cancel, None)
            .await
    }

    /// [`Self::run_turn`] as a delegate of the turn `spend` belongs to: its
    /// calls spend into it, and its budget is judged by what it reads.
    /// `None` is [`Self::run_turn`].
    pub async fn run_turn_charged_to(
        &mut self,
        content: String,
        turn_id: String,
        cancel: CancellationToken,
        spend: Option<Arc<base::interface::budget_policy::SpendNode>>,
    ) -> Result<crate::turn::TurnOutcome, crate::turn::TurnError> {
        self.user_turn_here(content, turn_id, cancel, spend).await
    }

    fn user_turn_here(
        &mut self,
        content: String,
        turn_id: String,
        cancel: CancellationToken,
        spend: Option<Arc<base::interface::budget_policy::SpendNode>>,
    ) -> spawn::Boxed<'_, Result<crate::turn::TurnOutcome, crate::turn::TurnError>> {
        Box::pin(async move {
            self.charged_to = spend;
            let outcome = self
                .process_turn(
                    InputMessage::User {
                        content,
                        attachments: vec![],
                        turn_id,
                    },
                    cancel,
                )
                .await;
            self.charged_to = None;
            outcome
        })
    }
}
