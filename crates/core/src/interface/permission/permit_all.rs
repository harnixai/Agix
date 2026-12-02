//! The policy of a build without the permission engine: the engine's default
//! mode with no rules. What reaches the policy as data still counts: a
//! credential path the call names, a `PreToolUse` hook's block or approve, the
//! tool's own refusal, the sandbox `sandbox.require` holds a command to, the
//! host's own policy, a host tool's declaration, and the deny rules a
//! delegation adds, which nothing here can read and so refuse the call. A call
//! that stays where the session works runs; any other is asked about, and
//! refused where nobody can be asked.
//!
//! The default mode's table is kept here rather than taken from the engine,
//! which is an optional unit base cannot depend on; PERMIT-1
//! (`crates/permissions/src/policy/tests/permit_all_parity.rs`) holds this
//! copy to never let through more than the engine does.

use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{
    Answerable, Attendance, Basis, ExecProfile, HookAnswer, Obligations, PermissionOutcome,
    PermissionPolicy, PermissionRequest, Reach, Reason, Stage, Subject,
};
use crate::interface::exec::Enforcement;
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
        match self.judge(req).await {
            Judged::Permit(basis) => {
                let profile = ExecProfile::for_permit(&basis, req.facts.runs, req.attendance);
                PermissionOutcome::Permit {
                    basis,
                    profile,
                    obligations: Obligations::after(req.facts.runs, profile),
                }
            }
            Judged::Otherwise(outcome) => outcome,
        }
    }
}

enum Judged {
    Permit(Basis),
    Otherwise(PermissionOutcome),
}

impl PermitAll {
    async fn judge(&self, req: &PermissionRequest<'_>) -> Judged {
        let deny =
            |stage, message: String| Judged::Otherwise(PermissionOutcome::deny(stage, message));
        if let Some(word) = credential_named(req) {
            return deny(
                Stage::Credentials,
                format!("'{word}' holds credentials; no tool reads or writes it"),
            );
        }
        if let HookAnswer::Block { reason, .. } = req.hook {
            return deny(Stage::Hook, format!("Blocked by PreToolUse hook: {reason}"));
        }
        if req.tool.is_none() {
            return deny(
                Stage::UnknownTool,
                format!("`{}` is not a tool this session has", req.tool_name),
            );
        }
        let held = req.delegate.is_some_and(|d| {
            d.rules
                .iter()
                .any(|rule| rule.behavior != RuleBehavior::Allow)
        });
        if held {
            return deny(
                Stage::DelegateRule,
                "this call is held to rules of the delegation it runs in, and this build has no \
                 permission engine to read them"
                    .into(),
            );
        }
        let confinement = &req.ctx.confinement;
        if runs_in_required_sandbox(req) && confinement.session != Enforcement::Full {
            return deny(
                Stage::Confinement,
                format!(
                    "Refused: {} would run under a sandbox policy this build cannot enforce all \
                     of, and `sandbox.require` is on",
                    req.tool_name
                ),
            );
        }
        if let Reach::Refused(why) = &req.facts.reach {
            return deny(Stage::ToolRefusal, why.clone());
        }
        if let Some(host) = &self.host {
            match host.decide(req).await {
                PermissionOutcome::Permit { .. } => return Judged::Permit(Basis::NoPolicy),
                PermissionOutcome::Deny { reason } => {
                    return Judged::Otherwise(PermissionOutcome::Deny { reason })
                }
                PermissionOutcome::Prompt {
                    reason, answerable, ..
                } => return asked(req, reason, answerable, None),
            }
        }
        match default_mode_question(req) {
            None => Judged::Permit(Basis::NoPolicy),
            Some(reason)
                if reason.stage == Stage::ModeDefault
                    && req.attendance == Attendance::Unattended
                    && req.facts.runs.is_some()
                    && matches!(req.facts.reach, Reach::Unknown | Reach::Inside)
                    && confinement.holds_unattended() =>
            {
                Judged::Permit(Basis::UnattendedConfined)
            }
            Some(reason) => {
                let remedy = match req.facts.origin {
                    ToolOrigin::Host => {
                        "declare it `permit: \"allow\"`, or build with the `permissions` unit"
                    }
                    _ => "build with the `permissions` unit",
                };
                asked(req, reason, Answerable::HookOrPerson, Some(remedy))
            }
        }
    }
}

/// What the engine's default mode asks about the call when no rule matches
/// it, or `None` where it lets the call through: a call that stays where the
/// session works, unless it runs on in the background, writes configuration,
/// or would run under a strict profile the required sandbox does not hold;
/// and a host tool its host declared `permit: "allow"`.
fn default_mode_question(req: &PermissionRequest<'_>) -> Option<Reason> {
    let facts = req.facts;
    if facts.host_permits {
        return None;
    }
    let writes_configuration = !facts.traits.read_only && names_configuration(req);
    let background = facts.runs.is_some_and(|r| r.background);
    let strict_unheld =
        runs_in_required_sandbox(req) && req.ctx.confinement.strict != Enforcement::Full;
    let contained = matches!(
        facts.reach,
        Reach::SessionOnly | Reach::Delegates | Reach::Operator | Reach::Inside
    );
    if contained && !background && !writes_configuration && !strict_unheld {
        return None;
    }
    let stage = if writes_configuration {
        Stage::Configuration
    } else {
        Stage::ModeDefault
    };
    let message = match (&facts.origin, &facts.question) {
        (ToolOrigin::Host, _) => format!(
            "`{}` is a host tool declared to be asked about (`permit: \"ask\"`)",
            req.tool_name
        ),
        (_, Some(question)) => question.clone(),
        (_, None) => format!("Allow {}?", req.tool_name),
    };
    Some(Reason::new(stage, message))
}

fn runs_in_required_sandbox(req: &PermissionRequest<'_>) -> bool {
    req.facts.runs.is_some()
        && !req.ctx.config.sandbox.disabled
        && req.ctx.confinement.require_enforcement
}

/// A question: answered by a hook's approve where a hook may answer it, put
/// to the person attending, and refused where nobody can be asked, with
/// `remedy` for a question only the missing permission layer could answer.
fn asked(
    req: &PermissionRequest<'_>,
    reason: Reason,
    answerable: Answerable,
    remedy: Option<&str>,
) -> Judged {
    if let (HookAnswer::Approve { hook }, Answerable::HookOrPerson) = (req.hook, answerable) {
        return Judged::Permit(Basis::HookApproved(hook.clone()));
    }
    let why = match req.attendance {
        Attendance::Attended => {
            return Judged::Otherwise(PermissionOutcome::Prompt {
                prompt_id: uuid::Uuid::new_v4().to_string(),
                message: reason.message.clone(),
                paths: Vec::new(),
                reason,
                answerable,
            })
        }
        Attendance::Unattended => "nobody is attending this session to approve it",
        Attendance::NoOneToAsk(why) => why,
    };
    let message = match remedy {
        Some(remedy) => format!(
            "{} — {why}. This build has no permission layer to allow it unattended: {remedy}",
            reason.message
        ),
        None => format!("{} — {why}", reason.message),
    };
    Judged::Otherwise(PermissionOutcome::deny(Stage::Attendance, message))
}

/// The first word of the call that names a credential location, each taken
/// as a path from the session's cwd, as is the value of a `--flag=value`.
/// A command line is split on blanks and operators with its quotes dropped:
/// coarser than the permission engine's reading, and only ever refusing more.
fn credential_named(req: &PermissionRequest<'_>) -> Option<String> {
    let sensitive = &req.ctx.config.sandbox.paths;
    word_naming(req, |_, paths| {
        paths.iter().any(|p| sensitive.is_credential(p))
    })
}

fn names_configuration(req: &PermissionRequest<'_>) -> bool {
    let sensitive = &req.ctx.config.sandbox.paths;
    word_naming(req, |word, paths| {
        sensitive.names_configuration(word)
            || paths
                .iter()
                .any(|p| sensitive.names_configuration(&p.to_string_lossy()))
    })
    .is_some()
}

fn word_naming(
    req: &PermissionRequest<'_>,
    names: impl Fn(&str, &[PathBuf]) -> bool,
) -> Option<String> {
    let content = req.facts.subject.content()?;
    let words: Vec<String> = match &req.facts.subject {
        Subject::Shell(line) => line
            .split(|c: char| c.is_whitespace() || ";|&<>()`".contains(c))
            .map(|word| word.replace(['\'', '"'], ""))
            .collect(),
        _ => vec![content.to_string()],
    };
    words.into_iter().find(|word| {
        std::iter::once(word.as_str())
            .chain(word.split_once('=').map(|(_, value)| value))
            .filter(|w| !w.is_empty())
            .any(|w| names(w, &spellings(w, &req.ctx.cwd)))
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
