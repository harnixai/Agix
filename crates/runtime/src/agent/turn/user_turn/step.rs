//! 回合循环的一步：落盘、策略、压缩、调模型、记账、工具之间的收拾。

use super::end::StopReason;
use super::TurnLoopState;
use crate::agent::Agent;
use crate::turn::request::ModelRequest;
use crate::turn::round::count_structured_output_calls;
use crate::turn::tool_exec::execute_tool_with_telemetry;
use crate::turn::tool_exec::ToolExecCtx;
use crate::turn::tool_result::PendingToolImage;
use crate::turn::TurnError;
use base::context::Session;
use base::event::AgentEvent;
use base::interface::hooks::HookEvent;
use base::interface::model::MessageRole;
use base::interface::model::ModelContentBlock;
use base::interface::model::ModelMessage;
use std::ops::ControlFlow;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

struct ModelCall {
    step: u32,
    result: crate::streaming::StreamResult,
    prompt: crate::turn::call_input::SentPrompt,
    messages_before_step: usize,
    sent_message_count: usize,
    sent_tool_count: usize,
    started: std::time::Instant,
    images: Arc<std::sync::Mutex<Vec<PendingToolImage>>>,
    round_end: Arc<crate::turn::tool_exec::RoundEnd>,
}

impl Agent {
    pub(super) async fn step(
        &mut self,
        state: &mut TurnLoopState,
        cancel: &CancellationToken,
    ) -> Result<ControlFlow<StopReason>, TurnError> {
        self.checkpoint().await;
        if cancel.is_cancelled() {
            return Ok(ControlFlow::Break(StopReason::Cancelled));
        }
        if let base::interface::turn_policy::TurnStep::Stop { reason } = self
            .policies
            .turn_policy()
            .before_model_call(&state.progress(""))
        {
            return Ok(ControlFlow::Break(StopReason::Policy(reason)));
        }
        // Judged before compacting too: a compaction may call the model,
        // which a spent budget cannot pay for either.
        if let ControlFlow::Break(why) = self.budget_before_call(0) {
            return Ok(ControlFlow::Break(StopReason::BudgetExceeded(why)));
        }

        self.fit_context(cancel).await;
        if cancel.is_cancelled() {
            return Ok(ControlFlow::Continue(()));
        }

        if self.over_hard_cap() {
            return Ok(ControlFlow::Break(StopReason::ContextExceeded));
        }

        let mut request = self.step_request(state).await;
        if let Err(stop) = self.afford(&mut request) {
            return Ok(ControlFlow::Break(stop));
        }

        let call = match self.call_model(state, request, cancel).await? {
            ControlFlow::Continue(call) => call,
            ControlFlow::Break(stop) => return Ok(ControlFlow::Break(stop)),
        };
        self.account_call(state, &call).await;
        if call.result.cancelled {
            return Ok(ControlFlow::Continue(()));
        }
        self.after_reply(&call, cancel).await;

        // Safe to end here: `execute_stream` writes the reply together with
        // all its tool results, so no tool_use is left without a result.
        match call.round_end.ending() {
            Some(crate::turn::tool_exec::Ending::Discontinued) => {
                tracing::info!("PostToolUse hook discontinued the turn");
                return Ok(ControlFlow::Break(StopReason::ToolHookDiscontinued));
            }
            Some(crate::turn::tool_exec::Ending::EndedByTool(message)) => {
                return Ok(ControlFlow::Break(StopReason::EndedByTool(message)));
            }
            None => {}
        }

        if let Some(stop) = self.policy_after_call(state, &call) {
            return Ok(ControlFlow::Break(stop));
        }

        if let ControlFlow::Break(why) = self.charge_budget() {
            return Ok(ControlFlow::Break(StopReason::BudgetExceeded(why)));
        }

        if call.result.has_tool_uses {
            self.between_tool_steps(state, cancel).await;
            return Ok(ControlFlow::Continue(()));
        }

        Ok(self.reply_stopped(state, call.result, cancel).await)
    }

    /// What the turn policy says once a reply is in, the structured-output
    /// calls it made counted first.
    fn policy_after_call(&self, state: &mut TurnLoopState, call: &ModelCall) -> Option<StopReason> {
        state.structured_output_calls += self
            .session
            .messages()
            .get(call.messages_before_step..)
            .map_or(0, count_structured_output_calls);
        let base::interface::turn_policy::TurnStep::Stop { reason } = self
            .policies
            .turn_policy()
            .after_model_call(&state.progress(&call.result.stop_reason))
        else {
            return None;
        };
        tracing::warn!(
            structured_output_calls = state.structured_output_calls,
            %reason,
            "turn policy ended the turn"
        );
        Some(StopReason::Policy(reason))
    }

    async fn checkpoint(&mut self) {
        // A process that dies mid-turn loses at most the step in flight;
        // every tool_use here already has its tool_result.
        if let Err(e) = self.session.persist().await {
            tracing::warn!(error = %e, "failed to persist session");
        }
        let _ = self.record_goal_changes().await;
        let _ = self.record_session_spend().await;
    }

    fn over_hard_cap(&self) -> bool {
        // Compaction could not get under the cap, and the deployment said a
        // request above it must never be sent.
        if let Some(cap) = self.context_budget().hard_cap {
            let carried = self.context_tokens();
            if carried > cap {
                tracing::warn!(carried, cap, "context above the hard cap after compaction");
                return true;
            }
        }
        false
    }

    /// `request` asking for no more output than the budget leaves once its
    /// input is paid, or the turn's end when that is too little.
    fn afford(&mut self, request: &mut ModelRequest) -> Result<(), StopReason> {
        let input = crate::turn::call_input::counted_input(
            &**self.session.token_counter(),
            &request.messages,
            self.compaction.overhead(),
            self.llm.last_call.as_ref(),
        );
        match self.budget_before_call(input) {
            ControlFlow::Continue(left) => {
                let asked = request.params.max_tokens;
                request.params.max_tokens = left.map_or(asked, |left| asked.min(left));
                Ok(())
            }
            ControlFlow::Break(why) => Err(StopReason::BudgetExceeded(why)),
        }
    }

    async fn step_request(&mut self, state: &TurnLoopState) -> ModelRequest {
        let origin = Some(
            base::interface::model::CallOrigin::turn(
                self.session.session_id.clone(),
                self.session.turn_count,
                state.api_calls,
            )
            .with_lineage(
                self.session.parent_session_id().map(str::to_string),
                self.identity.agent_type().map(str::to_string),
            )
            .with_turn_id(self.current_turn_id.clone()),
        );
        self.prepare_request(&state.model, state.max_tokens, origin)
            .await
    }

    fn sent_prompt(&self, request: &ModelRequest) -> crate::turn::call_input::SentPrompt {
        crate::turn::call_input::SentPrompt::of(
            &**self.session.token_counter(),
            &request.messages,
            self.compaction.overhead(),
        )
    }

    fn start_step(&mut self, state: &mut TurnLoopState) -> u32 {
        let step = state.api_calls;
        state.api_calls += 1;
        self.turn.step_spent = Some(std::sync::Arc::new(
            base::interface::budget_policy::SpendNode::turn(None, None),
        ));
        self.emit(AgentEvent::StepStart {
            step,
            turn_id: self.current_turn_id.clone(),
        });
        step
    }

    async fn call_model(
        &mut self,
        state: &mut TurnLoopState,
        mut request: ModelRequest,
        cancel: &CancellationToken,
    ) -> Result<ControlFlow<StopReason, ModelCall>, TurnError> {
        let step = self.start_step(state);
        // Taken before the request is handed on: accounting needs the size
        // of what went out.
        let sent_message_count = request.messages.len();
        let sent_tool_count = request.tool_defs.len();

        // A call that fails before anything of it was kept goes to the
        // recovery policy; the doing stays here, because only the loop can
        // sequence compacting, rebuilding a request and sending it.
        let call_started = std::time::Instant::now();
        state.turn_no = self.session.turn_count;
        let round_end = Arc::<crate::turn::tool_exec::RoundEnd>::default();
        let tool_images: Arc<std::sync::Mutex<Vec<PendingToolImage>>> =
            Arc::new(std::sync::Mutex::new(Vec::new()));
        let template = self.tool_exec_ctx(cancel, &round_end, &tool_images);
        let mut recovering = crate::turn::request::RecoveringCall::after(state.had_tool_uses);
        let (result, messages_before_step, prompt) = loop {
            let messages_before_step = self.session.messages().len();
            let prompt = self.sent_prompt(&request);
            let sent = request.clone();
            let attempt = self.stream_once(request, &template, cancel).await;
            let (failure, after_first_byte) = match attempt {
                Ok(result) => break (result, messages_before_step, prompt),
                Err(failure) => failure,
            };
            self.record_api_error(&state.model, &failure.error, call_started);
            if cancel.is_cancelled() {
                break (
                    crate::streaming::StreamResult::cancelled(),
                    messages_before_step,
                    prompt,
                );
            }
            request = match self
                .recover_call(
                    &failure,
                    after_first_byte,
                    sent,
                    &mut recovering,
                    &state.model,
                    step,
                    cancel,
                )
                .await?
            {
                Some(next) => next,
                None => {
                    break (
                        crate::streaming::StreamResult::cancelled(),
                        messages_before_step,
                        prompt,
                    )
                }
            };
            if let Err(stop) = self.ready_to_resend(&mut request, step) {
                return Ok(ControlFlow::Break(stop));
            }
        };

        Ok(ControlFlow::Continue(ModelCall {
            step,
            result,
            prompt,
            messages_before_step,
            sent_message_count,
            sent_tool_count,
            started: call_started,
            images: tool_images,
            round_end,
        }))
    }

    /// The broken attempt has spent what the provider counted of it, so the
    /// resend is judged again rather than on what the first attempt was given.
    fn ready_to_resend(&mut self, request: &mut ModelRequest, step: u32) -> Result<(), StopReason> {
        self.afford(request)?;
        self.emit(AgentEvent::StepStart {
            step,
            turn_id: self.current_turn_id.clone(),
        });
        Ok(())
    }

    /// The error carries whether the stream had opened.
    async fn stream_once(
        &mut self,
        request: ModelRequest,
        template: &ToolExecCtx,
        cancel: &CancellationToken,
    ) -> Result<crate::streaming::StreamResult, (crate::streaming::StreamFailure, bool)> {
        let stream = match self.send(request, cancel.clone()).await {
            Ok(stream) => stream,
            Err(error) => return Err((crate::streaming::StreamFailure::refused(error), false)),
        };
        let tools_for_safety = Arc::clone(&template.tools);
        let cancel_grace = template.config.tool_cancel_grace;
        let slots = Arc::new(tokio::sync::Semaphore::new(
            template.config.max_parallelism.max(1),
        ));
        let template = template.clone();
        let execute_tool = move |tool_use_id: String,
                                 name: String,
                                 input: serde_json::Value,
                                 reach: crate::streaming::CallReach| {
            let mut exec_ctx = template.clone();
            exec_ctx.tool_use_id = tool_use_id;
            exec_ctx.reach = reach;
            let slots = Arc::clone(&slots);
            async move {
                let cancel = exec_ctx.cancel.clone();
                // Boxed: a call can run a whole sub-agent turn, and inline
                // the nesting overflows a worker's stack in a debug build.
                in_a_slot(slots, &cancel, || {
                    Box::pin(execute_tool_with_telemetry(&exec_ctx, &name, input))
                })
                .await
            }
        };
        let is_concurrency_safe = move |name: &str, input: &serde_json::Value| {
            tools_for_safety
                .get(name)
                .map(|t| t.call_traits(input).concurrency_safe)
                .unwrap_or(false)
        };
        crate::streaming::execute_stream(
            stream,
            &mut self.session,
            &self.channels.event_tx,
            self.current_turn_id.clone(),
            execute_tool,
            is_concurrency_safe,
            cancel.clone(),
            cancel_grace,
            self.llm.interceptors(),
            self.llm.model().provenance().as_deref(),
        )
        .await
        .map_err(|failure| (failure, true))
    }

    async fn account_call(&mut self, state: &mut TurnLoopState, call: &ModelCall) {
        // Tool images ride out-of-band and go after every `tool_result`
        // block of the message `execute_stream` just pushed, as the API requires.
        let pending_images =
            std::mem::take(&mut *call.images.lock().unwrap_or_else(|e| e.into_inner()));
        if !pending_images.is_empty() {
            self.session.attach_to_tool_results(
                pending_images
                    .into_iter()
                    .map(|image| base::interface::model::ModelContentBlock::Image {
                        media_type: image.media_type,
                        data: image.data,
                    })
                    .collect(),
            );
        }

        let stream_result = &call.result;
        state.had_tool_uses = state.had_tool_uses || stream_result.has_tool_uses;
        state.tool_calls += stream_result.tool_calls;
        let stop_reason = &stream_result.stop_reason;
        let usage = match (&self.turn.step_spent, stream_result.cancelled) {
            (Some(billed), true) => billed.read().as_usage(),
            _ => stream_result.usage,
        };
        if usage.input_tokens > 0
            || usage.cache_read_input_tokens > 0
            || usage.cache_creation_input_tokens > 0
        {
            self.llm.last_call = Some(call.prompt.answered(usage));
        }
        state.last_call = usage;
        self.turn.last_call_usage = Some(usage);
        self.turn.truncated |= stream_result.truncated;
        if let Err(e) = self.session.persist().await {
            tracing::warn!(error = %e, "failed to persist session");
        }
        self.emit(AgentEvent::StepEnd {
            step: call.step,
            stop_reason: stop_reason.clone(),
            usage,
            tool_calls: stream_result.tool_calls,
            turn_id: self.current_turn_id.clone(),
            seq: self.session.messages().len() as u64,
            served: stream_result.served.clone(),
        });

        // The only per-call figure: a cost can be computed from it, and it
        // says which model the spending went to when a turn switched models.
        self.telemetry
            .record(base::telemetry::TelemetryEvent::api_request(
                &self.session.session_id,
                self.session.turn_count,
                Some(self.current_turn_id.clone()),
                base::telemetry::ApiRequestPayload {
                    model: state.model.clone(),
                    input_tokens: usage.input_tokens as u64,
                    output_tokens: usage.output_tokens as u64,
                    cache_creation_tokens: usage.cache_creation_input_tokens as u64,
                    cache_read_tokens: usage.cache_read_input_tokens as u64,
                    latency_ms: call.started.elapsed().as_millis() as u64,
                    stop_reason: stop_reason.clone(),
                    input_message_count: call.sent_message_count,
                    tool_count: call.sent_tool_count,
                    default_model: state.model == self.session_config.model_name(),
                    // Auxiliary calls are labelled by `TelemetryModel`.
                    purpose: None,
                    truncated: stream_result.truncated,
                },
            ));
        state.spent = state.spent.plus(usage);
    }

    async fn after_reply(&mut self, call: &ModelCall, cancel: &CancellationToken) {
        let has_tool_uses = call.result.has_tool_uses;
        // Observational only: there is no recovery path for a veto here.
        {
            let sr = call.result.stop_reason.clone();
            let out_tokens = call.result.usage.output_tokens;
            self.fire_turn_hook(HookEvent::PostSampling, cancel, |i| {
                i.with_reason(format!(
                    "model response complete (stop_reason={sr}, output_tokens={out_tokens})"
                ))
            })
            .await;
        }

        // A git-mutating Bash call makes the frozen git snapshot stale.
        if has_tool_uses
            && self.settings().paths.project_root().is_some()
            && Self::included_git_mutating_bash_call(self.this_step())
        {
            if let Some(frozen) = self.prompt.frozen_mut() {
                frozen.refresh_git(&self.engine_git).await;
            }
        }
        if has_tool_uses {
            self.notice_repeated_calls();
        }
    }

    /// Whether the engine's ceilings leave enough for another call, without
    /// saying so anywhere.
    pub(super) fn room_for_a_call(&self) -> bool {
        self.turn
            .scope
            .spend()
            .remaining()
            .is_none_or(|(_, left)| left.tokens >= base::interface::budget_policy::MIN_CALL_TOKENS)
    }

    /// How much output the next call may ask for under the tightest of the
    /// engine's ceilings and the policy's once `input` of it is paid, or the
    /// turn's end, saying whose, when what remains cannot pay for the call.
    pub(super) fn budget_before_call(&mut self, input: u64) -> ControlFlow<String, Option<u32>> {
        use base::interface::budget_policy::Scope;
        let node = self.turn.scope.spend().clone();
        let spend = node.whole_turn();
        let policy = self
            .policies
            .budget_policy()
            .remaining(&spend)
            .map(|left| (Scope::Turn, left));
        let tightest = node
            .remaining()
            .into_iter()
            .chain(policy)
            .min_by_key(|(_, left)| left.tokens);
        match crate::turn::call_input::headroom(tightest, input) {
            Ok(headroom) => ControlFlow::Continue(headroom),
            Err(refused) => {
                let used = refused.left.limit.saturating_sub(refused.left.tokens);
                tracing::warn!(
                    scope = ?refused.scope,
                    used,
                    budget = refused.left.limit,
                    left = refused.left.tokens,
                    input,
                    "token budget too low for another call"
                );
                self.record_budget_enforced(
                    base::telemetry::BudgetEnforcedAction::TurnStopped,
                    used,
                    refused.left.limit,
                );
                if refused.scope == Scope::Goal {
                    self.session_state.goal_block_unaffordable(input);
                }
                ControlFlow::Break(refused.message())
            }
        }
    }

    fn charge_budget(&mut self) -> ControlFlow<String> {
        use base::interface::budget_policy::{Scope, Spending};
        let node = self.turn.scope.spend().clone();
        let spend = node.whole_turn();
        let engine = node.judge();
        let judged = match engine {
            (_, Spending::Exhausted { .. }) => engine,
            _ => match self.policies.budget_policy().on_usage(&spend) {
                Spending::WithinBudget => engine,
                policy => (Scope::Turn, policy),
            },
        };
        let used = spend.counted_tokens();
        match judged {
            (_, Spending::WithinBudget) => {}
            (scope, Spending::Warn { reminder, limit }) => {
                tracing::warn!(
                    ?scope,
                    used,
                    budget = limit,
                    "approaching token budget limit; injecting continue reminder"
                );
                self.record_budget_enforced(
                    base::telemetry::BudgetEnforcedAction::WarningInjected,
                    used,
                    limit,
                );
                self.session.push_message(ModelMessage {
                    role: MessageRole::User,
                    content: vec![ModelContentBlock::Text { text: reminder }],
                });
            }
            (scope, Spending::Exhausted { limit }) => {
                tracing::warn!(?scope, used, budget = limit, "token budget exceeded");
                self.record_budget_enforced(
                    base::telemetry::BudgetEnforcedAction::TurnStopped,
                    used,
                    limit,
                );
                return ControlFlow::Break(base::interface::budget_policy::exhausted_message(
                    scope, limit,
                ));
            }
        }
        ControlFlow::Continue(())
    }

    fn record_budget_enforced(
        &self,
        action: base::telemetry::BudgetEnforcedAction,
        total_tokens_used: u64,
        budget: u64,
    ) {
        self.telemetry
            .record(base::telemetry::TelemetryEvent::budget_enforced(
                &self.session.session_id,
                self.session.turn_count,
                Some(self.current_turn_id.clone()),
                base::telemetry::BudgetEnforcedPayload {
                    action,
                    total_tokens_used,
                    budget,
                },
            ));
    }

    async fn between_tool_steps(&mut self, state: &mut TurnLoopState, cancel: &CancellationToken) {
        if let Some(handle) = state.skill_discovery.take() {
            // Not done in time: skipped this turn, it runs next turn.
            if let Ok(Ok((_discovered, new_names))) =
                tokio::time::timeout(std::time::Duration::from_millis(500), handle).await
            {
                if !new_names.is_empty() {
                    let skills_text = format!(
                        "<system-reminder>\nSkills discovered in workspace: {}. Use /<skill-name> to invoke.\n</system-reminder>",
                        new_names.join(", ")
                    );
                    self.session.push_message(ModelMessage {
                        role: MessageRole::User,
                        content: vec![ModelContentBlock::Text { text: skills_text }],
                    });
                    self.session_state
                        .ledger()
                        .note_skills(new_names.iter().map(String::as_str));
                }
            }
        }

        {
            let file_paths = Self::extract_tool_file_paths(self.messages_this_turn());
            if !file_paths.is_empty() {
                let activated = self.tooling.skills().activate_for_paths(&file_paths);
                if !activated.is_empty() {
                    let names: Vec<&str> = activated.iter().map(|s| s.name.as_str()).collect();
                    let skills_text = format!(
                        "<system-reminder>\nConditional skills activated for \
                         current context: {}. Use /<skill-name> to invoke.\n\
                         </system-reminder>",
                        names.join(", "),
                    );
                    self.session.push_message(ModelMessage {
                        role: MessageRole::User,
                        content: vec![ModelContentBlock::Text { text: skills_text }],
                    });
                    self.session_state
                        .ledger()
                        .note_skills(activated.iter().map(|s| s.name.as_str()));
                }
            }
        }

        self.tooling.refresh_mcp_if_changed().await;
        if !cancel.is_cancelled() {
            self.deliver_queued_user_messages(false, cancel).await;
        }
    }
}

/// `call` once one of the reply's `slots` (`turn.parallel_tools`) is
/// free, unless the turn was stopped while it waited.
async fn in_a_slot<F, Fut>(
    slots: Arc<tokio::sync::Semaphore>,
    cancel: &CancellationToken,
    call: F,
) -> base::interface::tool_middleware::ToolOutcome
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = base::interface::tool_middleware::ToolOutcome>,
{
    let _slot = slots.acquire_owned().await;
    if cancel.is_cancelled() {
        return Err(crate::streaming::CANCELLED_WITH_THE_TURN.to_string());
    }
    call().await
}

#[cfg(test)]
mod slot_tests {
    use super::*;

    #[tokio::test]
    async fn a_call_waiting_for_a_slot_when_its_turn_is_stopped_does_not_start() {
        let slots = Arc::new(tokio::sync::Semaphore::new(1));
        let held = slots.clone().acquire_owned().await.unwrap();
        let cancel = CancellationToken::new();
        let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let waiting = {
            let (slots, cancel, started) = (slots.clone(), cancel.clone(), started.clone());
            tokio::spawn(async move {
                in_a_slot(slots, &cancel, || async move {
                    started.store(true, std::sync::atomic::Ordering::SeqCst);
                    Ok(base::interface::tool_middleware::ToolAnswer::text("ran"))
                })
                .await
            })
        };
        tokio::task::yield_now().await;
        cancel.cancel();
        drop(held);
        let outcome = waiting.await.unwrap();
        assert!(outcome.is_err(), "{outcome:?}");
        assert!(!started.load(std::sync::atomic::Ordering::SeqCst));
    }
}
