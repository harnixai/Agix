//! The policy of a build without the permission engine. There are no rules
//! or modes to weigh, but what reaches the policy as data still counts: a
//! credential path the call names, a `PreToolUse` hook's block, the tool's
//! own refusal, the host's own policy, a host tool its host declared to be
//! asked about, and the deny rules a delegation adds, which nothing here can
//! read and so refuse the call.

use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{
    Attendance, Basis, ExecProfile, HookAnswer, Obligations, PermissionOutcome, PermissionPolicy,
    PermissionRequest, Reach, Stage, Subject,
};
use crate::interface::tool::ToolOrigin;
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
        if let Some(word) = credential_named(req) {
            return PermissionOutcome::deny(
                Stage::Credentials,
                format!("'{word}' holds credentials; no tool reads or writes it"),
            );
        }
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
        if req.facts.origin == ToolOrigin::Host && !req.facts.host_permits {
            return asked_of_host_tool(req);
        }
        let profile = ExecProfile::for_permit(&Basis::NoPolicy, req.facts.runs, req.attendance);
        PermissionOutcome::Permit {
            basis: Basis::NoPolicy,
            profile,
            obligations: Obligations::after(req.facts.runs, profile),
        }
    }
}

/// A host tool declared `permit: "ask"`: put to the person attending, and
/// refused where nobody is, as the permission engine's default mode does.
fn asked_of_host_tool(req: &PermissionRequest<'_>) -> PermissionOutcome {
    let asked = format!(
        "`{}` is a host tool declared to be asked about (`permit: \"ask\"`)",
        req.tool_name
    );
    let why = match req.attendance {
        Attendance::Attended => return PermissionOutcome::prompt(Stage::ModeDefault, asked),
        Attendance::Unattended => "nobody is attending this session to approve it",
        Attendance::NoOneToAsk(why) => why,
    };
    PermissionOutcome::deny(
        Stage::Attendance,
        format!(
            "{asked} — {why}. This build has no permission rules to allow it by: declare it \
             `permit: \"allow\"`, or build with the `permissions` unit"
        ),
    )
}

/// The first word of the call that names a credential location, each taken
/// as a path from the session's cwd, as is the value of a `--flag=value`.
/// A command line is split on blanks and operators with its quotes dropped:
/// coarser than the permission engine's reading, and only ever refusing more.
fn credential_named(req: &PermissionRequest<'_>) -> Option<String> {
    let content = req.facts.subject.content()?;
    let words: Vec<String> = match &req.facts.subject {
        Subject::Shell(line) => line
            .split(|c: char| c.is_whitespace() || ";|&<>()`".contains(c))
            .map(|word| word.replace(['\'', '"'], ""))
            .collect(),
        _ => vec![content.to_string()],
    };
    let sensitive = &req.ctx.config.sandbox.paths;
    words.into_iter().find(|word| {
        std::iter::once(word.as_str())
            .chain(word.split_once('=').map(|(_, value)| value))
            .filter(|w| !w.is_empty())
            .any(|w| {
                spellings(w, &req.ctx.cwd)
                    .iter()
                    .any(|p| sensitive.is_credential(p))
            })
    })
}

fn spellings(word: &str, cwd: &Path) -> Vec<PathBuf> {
    let written = match word.strip_prefix("~/").zip(crate::paths::home_dir()) {
        Some((rest, home)) => home.join(rest),
        None => cwd.join(word),
    };
    let lexical = crate::path::normalize_lexically(&written);
    vec![
        crate::path::resolve_physically(&lexical),
        crate::path::resolve_physically(&written),
        lexical,
    ]
}
