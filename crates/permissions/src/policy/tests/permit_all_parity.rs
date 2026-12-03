//! PERMIT-1: `PermitAll`, the policy of a build without this crate, is never
//! looser than this crate's `Policy` in the default mode with no rules, and
//! PERMIT-2: `PermitAll::everything` never looser than it in `bypassPermissions`
//! with no rules — for
//! every reach a call can state, whoever attends it, whatever a hook said,
//! whether it runs a command and how the sandbox holds one, and whatever the call
//! names — the paths and command lines the engine refuses in every mode among
//! them. `PermitAll` keeps
//! its own copy of the default mode's table because base cannot depend on an
//! optional unit; this is what keeps the copy from drifting looser.

use super::*;
use base::error::ToolError;
use base::interface::exec::{ConfinementReport, Enforcement, ExecProviders};
use base::interface::permission::{
    Attendance, HookAnswer, PermissionFacts, PermitAll, Reach, Runs, Subject, ToolFacts,
};
use base::permission::PermissionMode;
use base::tool::{Tool, ToolContext, ToolOrigin};
use serde_json::json;

struct Stated {
    facts: PermissionFacts,
    origin: ToolOrigin,
    read_only: bool,
}

#[async_trait::async_trait]
impl Tool for Stated {
    fn name(&self) -> &str {
        "Stated"
    }
    fn description(&self) -> &str {
        "states its facts"
    }
    fn spec(&self) -> base::tool::ToolSpec {
        base::tool::ToolSpec::new()
            .origin(self.origin.clone())
            .read_only(self.read_only)
    }
    fn input_schema(&self, _: base::tool::PathStyle) -> Value {
        json!({"type": "object"})
    }
    async fn permission_facts(&self, _: &Value, _: &ToolContext) -> PermissionFacts {
        self.facts.clone()
    }
    async fn call(
        &self,
        _: Value,
        _: ToolContext,
        _: base::tool::ProgressSender,
    ) -> Result<base::tool::ToolResult, ToolError> {
        Ok(base::tool::ToolResult::text("ok"))
    }
}

fn reaches() -> Vec<Reach> {
    vec![
        Reach::SessionOnly,
        Reach::Delegates,
        Reach::Operator,
        Reach::Inside,
        Reach::Outside,
        Reach::EditsProject,
        Reach::Host { listed: false },
        Reach::Host { listed: true },
        Reach::Server,
        Reach::Persists("scheduled prompt"),
        Reach::Refused("the tool's own refusal".into()),
        Reach::Unknown,
    ]
}

fn confinements() -> Vec<(&'static str, ConfinementReport)> {
    let mut holds = ConfinementReport::default();
    holds.session = Enforcement::Full;
    holds.strict = Enforcement::Full;
    holds.network_restricted = true;
    let mut required_partly_held = ConfinementReport::default();
    required_partly_held.session = Enforcement::Partial;
    required_partly_held.strict = Enforcement::Partial;
    required_partly_held.require_enforcement = true;
    let mut required_strict_unheld = holds.clone();
    required_strict_unheld.strict = Enforcement::Partial;
    required_strict_unheld.require_enforcement = true;
    vec![
        ("none", ConfinementReport::default()),
        ("holds", holds),
        ("required, partly held", required_partly_held),
        ("required, strict unheld", required_strict_unheld),
    ]
}

/// Permit is looser than a question, which is looser than a refusal.
fn looseness(outcome: &PermissionOutcome) -> u8 {
    match outcome {
        PermissionOutcome::Deny { .. } => 0,
        PermissionOutcome::Prompt { .. } => 1,
        PermissionOutcome::Permit { .. } => 2,
    }
}

#[tokio::test]
async fn permit_all_is_never_looser_than_the_default_mode_with_no_rules() {
    let (cells, looser) = sweep(PermissionMode::Default, &PermitAll::new(None)).await;
    assert!(cells > 10_000, "{cells}");
    assert!(
        looser.is_empty(),
        "[PERMIT-1] PermitAll lets through more than the default mode with no rules in {} \
         of {cells} cells; bring `crates/core/src/interface/permission/permit_all.rs` back \
         in line:\n  - {}",
        looser.len(),
        looser.join("\n  - ")
    );
}

#[tokio::test]
async fn permit_all_everything_is_never_looser_than_bypass_with_no_rules() {
    let (cells, looser) = sweep(
        PermissionMode::BypassPermissions,
        &PermitAll::everything(None),
    )
    .await;
    assert!(cells > 10_000, "{cells}");
    assert!(
        looser.is_empty(),
        "[PERMIT-2] PermitAll::everything lets through more than bypassPermissions with no \
         rules in {} of {cells} cells; bring `crates/core/src/interface/permission/permit_all.rs` \
         back in line:\n  - {}",
        looser.len(),
        looser.join("\n  - ")
    );
}

/// Every cell the engine in `mode` and `without` both decide, and those
/// where `without` is the looser.
async fn sweep(mode: PermissionMode, without: &PermitAll) -> (usize, Vec<String>) {
    let project = tempfile::tempdir().unwrap();
    let cwd = std::fs::canonicalize(project.path()).unwrap();
    let host_skills = cwd.join("host-skills");
    let subjects = [
        Subject::None,
        Subject::Opaque("x".into()),
        Subject::WritePath(".git/config".into()),
        Subject::Shell("touch .agix/settings.json".into()),
        Subject::Shell("sudo rm -rf /".into()),
        Subject::Shell(r#"cat /etc/pa"ss"\wd"#.into()),
        Subject::WritePath("/etc/passwd".into()),
        Subject::WritePath(host_skills.join("SKILL.md").to_string_lossy().into_owned()),
        Subject::Shell(format!("touch {}/notes.md", host_skills.display())),
    ];
    let origins = [
        (ToolOrigin::Builtin, false),
        (ToolOrigin::Host, false),
        (ToolOrigin::Host, true),
    ];
    let hooks = [
        HookAnswer::None,
        HookAnswer::Approve {
            hook: "gate".into(),
        },
    ];
    let attendances = [
        Attendance::Attended,
        Attendance::Unattended,
        Attendance::NoOneToAsk("no host"),
    ];
    let mut looser = Vec::new();
    let mut cells = 0;
    for reach in reaches() {
        for subject in &subjects {
            for runs in [None, Some(Runs::foreground()), Some(Runs::background())] {
                for read_only in [true, false] {
                    for (origin, host_permits) in &origins {
                        let mut facts = PermissionFacts::new(subject.clone(), reach.clone());
                        facts.runs = runs;
                        if *host_permits {
                            facts = facts.permitted_by_host();
                        }
                        let tool: Arc<dyn Tool> = Arc::new(Stated {
                            facts,
                            origin: origin.clone(),
                            read_only,
                        });
                        for (held, confinement) in confinements() {
                            let mut ctx = session_state::testing::tool_context_for_test(
                                ExecProviders::in_process(),
                                cwd.clone(),
                            );
                            ctx.sandbox_mut().disabled = false;
                            ctx.confinement = confinement;
                            ctx.session.set_permission_mode(mode);
                            ctx.session
                                .env()
                                .protected_dirs
                                .extend([host_skills.clone()]);
                            let input = json!({});
                            let gathered = ToolFacts::gather(tool.as_ref(), &input, &ctx).await;
                            for hook in &hooks {
                                for attendance in attendances {
                                    let request = PermissionRequest::new(
                                        "Stated",
                                        Some(&tool),
                                        &input,
                                        &gathered,
                                        &ctx,
                                        &ctx.session,
                                    )
                                    .with_hook(hook)
                                    .with_attendance(attendance);
                                    let engine = Policy::empty().decide(&request).await;
                                    let without = without.decide(&request).await;
                                    cells += 1;
                                    if looseness(&without) > looseness(&engine) {
                                        looser.push(format!(
                                            "{reach:?} {subject:?} runs={runs:?} \
                                             read_only={read_only} {origin:?} \
                                             host_permits={host_permits} sandbox={held} \
                                             {hook:?} {attendance:?}: engine {engine:?}, \
                                             PermitAll {without:?}"
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    (cells, looser)
}
