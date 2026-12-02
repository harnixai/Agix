//! The policy of a build without the permission engine. There are no rules
//! or modes to weigh, but what reaches the policy as data still counts: a
//! `PreToolUse` hook's block, the tool's own refusal, the host's own policy,
//! and the deny rules a delegation adds, which nothing here can read and so
//! refuse the call.

use async_trait::async_trait;
use std::sync::Arc;

use super::{
    Attendance, Basis, ExecProfile, HookAnswer, Obligations, PermissionOutcome, PermissionPolicy,
    PermissionRequest, Reach, Stage,
};
use crate::permission::RuleBehavior;

pub struct PermitAll {
    host: Option<Arc<dyn PermissionPolicy>>,
}

impl PermitAll {
    pub fn new(host: Option<Arc<dyn PermissionPolicy>>) -> Self {
        Self { host }
    }
}

#[async_trait]
impl PermissionPolicy for PermitAll {
    async fn decide(&self, req: &PermissionRequest<'_>) -> PermissionOutcome {
        if let HookAnswer::Block { reason, .. } = req.hook {
            return PermissionOutcome::deny(
                Stage::Hook,
                format!("Blocked by PreToolUse hook: {reason}"),
            );
        }
        if req.tool.is_none() {
            return PermissionOutcome::deny(
                Stage::UnknownTool,
                format!("`{}` is not a tool this session has", req.tool_name),
            );
        }
        if let Reach::Refused(why) = &req.facts.reach {
            return PermissionOutcome::deny(Stage::ToolRefusal, why.clone());
        }
        let held = req.delegate.is_some_and(|d| {
            d.rules
                .iter()
                .any(|rule| rule.behavior != RuleBehavior::Allow)
        });
        if held {
            return PermissionOutcome::deny(
                Stage::DelegateRule,
                "this call is held to rules of the delegation it runs in, and this build has no \
                 permission engine to read them",
            );
        }
        if let Some(host) = &self.host {
            match host.decide(req).await {
                PermissionOutcome::Prompt { reason, .. }
                    if req.attendance != Attendance::Attended =>
                {
                    let why = match req.attendance {
                        Attendance::NoOneToAsk(why) => why,
                        _ => "nobody is attending this session to approve it",
                    };
                    return PermissionOutcome::deny(
                        Stage::Attendance,
                        format!("{} — {why}", reason.message),
                    );
                }
                said if !said.is_permit() => return said,
                _ => {}
            }
        }
        let profile = ExecProfile::for_permit(&Basis::NoPolicy, req.facts.runs, req.attendance);
        PermissionOutcome::Permit {
            basis: Basis::NoPolicy,
            profile,
            obligations: Obligations::after(req.facts.runs, profile),
        }
    }
}
