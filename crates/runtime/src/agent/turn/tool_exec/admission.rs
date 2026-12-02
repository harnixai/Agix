//! What a call passes before its tool runs — the tool exists, the input is
//! valid, permission is given, the checkpoint is taken — and how a call that
//! does not pass ends.

use super::{
    checkpoint_before, fire_ctx_hook_until, post_reminders, record_execution, with_schema,
    EndsForTheHooks, ToolExecCtx,
};
use crate::agent::turn::tool_env::tool_context_for;
use crate::agent::turn::tool_permission::{authorize, pre_tool_use};
use base::interface::hooks::HookEvent;
use std::sync::Arc;

/// A call the engine did not let its tool run: the reason the model is
/// answered with, and how telemetry counts it.
pub(super) struct Refusal {
    reason: String,
    outcome: base::telemetry::ToolOutcome,
}

impl Refusal {
    fn failed(reason: String) -> Self {
        Self {
            reason,
            outcome: base::telemetry::ToolOutcome::Failed,
        }
    }

    fn denied(reason: String) -> Self {
        Self {
            reason,
            outcome: base::telemetry::ToolOutcome::Denied,
        }
    }
}

fn callee(
    ctx: &ToolExecCtx,
    name: &str,
    given: Option<&Arc<dyn base::tool::Tool>>,
) -> Result<Arc<dyn base::tool::Tool>, Refusal> {
    match given {
        Some(tool) => Ok(Arc::clone(tool)),
        None => ctx
            .tools
            .get(name)
            .ok_or_else(|| Refusal::failed(format!("Tool not found: {name}"))),
    }
}

/// A call past every check, ready for its tool to run.
pub(super) struct Admitted {
    pub(super) tool: Arc<dyn base::tool::Tool>,
    pub(super) tool_ctx: base::tool::ToolContext,
    pub(super) facts: base::interface::permission::ToolFacts,
    pub(super) by_person: bool,
    /// The context to scan for nested repositories with once the call is
    /// done, when the permit asked for it.
    pub(super) owed: Option<base::tool::ToolContext>,
    pub(super) checkpoint: Option<crate::checkpoint::PendingWrite>,
    pub(super) deferred: bool,
    pub(super) ends: EndsForTheHooks,
}

/// Every check a call passes before its tool runs. `input` is left as the
/// `PreToolUse` hook rewrote it.
pub(super) async fn admit(
    ctx: &ToolExecCtx,
    name: &str,
    given: Option<&Arc<dyn base::tool::Tool>>,
    input: &mut serde_json::Value,
) -> Result<Admitted, Refusal> {
    let tool = callee(ctx, name, given)?;
    let deferred = ctx.config.deferred_tools.contains(name);

    // The hook may rewrite the input, and permission judges what will run.
    let (rewritten, hook, reminders) = pre_tool_use(ctx, name, std::mem::take(input)).await;
    *input = rewritten;
    let ends = EndsForTheHooks::arm(ctx, name, input);
    let mut tool_ctx = tool_context_for(ctx, Some(&tool.spec()));
    if let base::tool::ValidationResult::Err(message, _) =
        tool.validate_input(input, &tool_ctx).await
    {
        ends.disarm();
        return Err(Refusal::failed(if deferred {
            with_schema(tool.as_ref(), &ctx.config, &message)
        } else {
            message
        }));
    }
    let authorized = match authorize(ctx, name, &tool, input, &tool_ctx, &hook).await {
        Ok(authorized) => authorized,
        Err(refused) => {
            ends.disarm();
            return Err(Refusal::denied(refused));
        }
    };
    post_reminders(ctx, reminders);
    tool_ctx.approval = Some(authorized.approval);
    let owed = authorized
        .obligations
        .scan_nested_repos
        .then(|| tool_ctx.clone());
    tools::nested_repos::take_baseline(&tool_ctx).await;
    match checkpoint_before(ctx, name, &authorized.facts.subject, &tool_ctx).await {
        Ok(checkpoint) => Ok(Admitted {
            tool,
            tool_ctx,
            facts: authorized.facts,
            by_person: authorized.by_person,
            owed,
            checkpoint,
            deferred,
            ends,
        }),
        Err(refused) => {
            ends.disarm();
            Err(Refusal::failed(refused))
        }
    }
}

/// The single exit of a call the engine did not run: it is recorded and its
/// failure hooks hear of it like any call's, and its batch is left running.
pub(super) async fn refuse(
    ctx: &ToolExecCtx,
    name: &str,
    input: &serde_json::Value,
    refusal: Refusal,
) -> base::interface::tool_middleware::ToolOutcome {
    let input_json_size = serde_json::to_string(input)
        .map(|s| s.len() as u64)
        .unwrap_or(0);
    let outcome = Err(refusal.reason);
    record_execution(
        ctx,
        name,
        &outcome,
        (0, input_json_size, false),
        refusal.outcome,
    );
    if let Err(reason) = &outcome {
        let (event, stop) = (HookEvent::PostToolUseFailure, Default::default());
        fire_ctx_hook_until(ctx, event, &stop, |i| {
            i.with_tool(name, input.clone()).with_reason(reason.clone())
        })
        .await;
    }
    outcome
}
