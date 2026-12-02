//! What a user message passes before it enters the transcript:
//! `UserPromptSubmit`, then the prompt middlewares. A `/name` skill command
//! passes the hooks as it was typed, before its body is expanded.

use super::attachments::describe_attachments;
use super::process::hook_permission_mode;
use super::{TurnError, TurnOutcome};
use crate::agent::Agent;
use base::context::Session;
use base::interface::hooks::{HookEvent, HookInput};
use base::interface::prompt_middleware::{PromptDecision, PromptDelivery};
use tokio_util::sync::CancellationToken;

pub(super) enum PromptScreen {
    Pass {
        content: String,
        context: Vec<String>,
    },
    Blocked(Option<String>),
}

impl Agent {
    /// A `/name` skill command, screened by `UserPromptSubmit` as `typed`:
    /// the skill's body, and the commands in it, are expanded only once the
    /// hooks let the command through. A hook that rewrites it turns it into
    /// the message it rewrote it to.
    pub(super) async fn run_skill_command(
        &mut self,
        entry: &base::skill::SkillEntry,
        sc: &crate::commands::SlashCommand,
        typed: &str,
        attachments: Vec<crate::agent::Attachment>,
        cancel: &CancellationToken,
    ) -> Result<TurnOutcome, TurnError> {
        let screened = self
            .run_prompt_hooks(typed.to_string(), PromptDelivery::Turn, cancel)
            .await;
        let (text, origin) = match &screened {
            PromptScreen::Pass { content, .. } if content == typed => {
                let ctx =
                    self.context_outside_a_call(cancel, format!("slash-{}", self.current_turn_id));
                let expansion = self
                    .tooling
                    .commands()
                    .run_prompt_command(entry, sc, &ctx)
                    .await;
                self.gate.set_slash_grants(expansion.grants);
                (expansion.text, history::entry::MessageOrigin::Command)
            }
            PromptScreen::Pass { content, .. } => {
                (content.clone(), history::entry::MessageOrigin::User)
            }
            PromptScreen::Blocked(_) => (typed.to_string(), history::entry::MessageOrigin::Command),
        };
        self.run_user_turn(text, attachments, cancel.clone(), origin, Some(screened))
            .await
    }

    /// `UserPromptSubmit` and then the prompt middlewares for one user
    /// message: what to put in the transcript, or why not to.
    pub(super) async fn screen_user_prompt(
        &self,
        content: String,
        attachments: &[crate::agent::Attachment],
        delivery: PromptDelivery,
        stop: &CancellationToken,
    ) -> PromptScreen {
        let (content, context) = match self.run_prompt_hooks(content, delivery, stop).await {
            PromptScreen::Pass { content, context } => (content, context),
            blocked => return blocked,
        };
        self.run_prompt_middleware(content, context, attachments, delivery)
            .await
    }

    /// The prompt middlewares, after the hooks let `content` through with
    /// `context`.
    pub(super) async fn run_prompt_middleware(
        &self,
        mut content: String,
        context: Vec<String>,
        attachments: &[crate::agent::Attachment],
        delivery: PromptDelivery,
    ) -> PromptScreen {
        let attachments = if self.prompt.middleware().is_empty() {
            Vec::new()
        } else {
            describe_attachments(attachments).await
        };
        for middleware in self.prompt.middleware().iter() {
            let call = base::interface::prompt_middleware::PromptCall {
                session_id: &self.session.session_id,
                turn_id: &self.current_turn_id,
                content: &content,
                delivery,
                permission_mode: self.session_state.permission_mode(),
            };
            match middleware
                .inspect_with_attachments(&call, &attachments)
                .await
            {
                PromptDecision::Continue => {}
                PromptDecision::Rewrite(rewritten) => content = rewritten,
                PromptDecision::Block { message } => {
                    tracing::info!(
                        delivery = delivery.as_str(),
                        reason = message.as_deref().unwrap_or("no reason given"),
                        "a prompt middleware blocked this message"
                    );
                    return PromptScreen::Blocked(message);
                }
            }
        }
        PromptScreen::Pass { content, context }
    }

    async fn run_prompt_hooks(
        &self,
        content: String,
        delivery: PromptDelivery,
        stop: &CancellationToken,
    ) -> PromptScreen {
        if !self.gate.hooks().has_hooks_for(HookEvent::UserPromptSubmit) {
            return PromptScreen::Pass {
                content,
                context: Vec::new(),
            };
        }
        let prompt_input = HookInput {
            hook_event_name: "UserPromptSubmit".into(),
            session_id: self.session.session_id.clone(),
            cwd: self.session_config.working_dir().display().to_string(),
            permission_mode: hook_permission_mode(self.session_state.permission_mode()),
            depth: self.identity.agent_depth(),
            user_prompt: Some(content.clone()),
            delivery: Some(delivery.as_str().to_string()),
            spend: self.open_turn.side_call_node(),
            ..Default::default()
        };
        let hook_result = self
            .gate
            .hooks()
            .run(HookEvent::UserPromptSubmit, &prompt_input, stop)
            .await;
        if let Some(response) = hook_result.blocked {
            tracing::info!(
                delivery = delivery.as_str(),
                reason = response.message.as_deref().unwrap_or("no reason given"),
                "UserPromptSubmit hook blocked this message"
            );
            return PromptScreen::Blocked(response.message);
        }
        let context = hook_result.context;
        let content = match hook_result.updated_input.as_ref().and_then(|v| v.as_str()) {
            Some(rewritten) => rewritten.to_string(),
            None => content,
        };
        PromptScreen::Pass { content, context }
    }
}
