//! `PermitAll`, the policy of a build without the permission engine: the
//! engine's default mode with no rules. What reaches a policy as data still
//! refuses a call; a call that stays where the session works is let through,
//! and any other is asked about, and refused where nobody can be asked.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use async_trait::async_trait;
use base::context::Session;
use base::interface::exec::ExecProviders;
use base::interface::permission::{
    Attendance, Basis, Delegate, HookAnswer, PermissionFacts, PermissionOutcome, PermissionPolicy,
    PermissionRequest, PermitAll, Reach, Stage, Subject, ToolFacts,
};
use base::interface::tool::ToolOrigin;
use base::permission::{PermissionRule, RuleBehavior, RuleSource};
use base::tool::{PathStyle, Tool, ToolContext, ToolResult, ToolSpec};
use serde_json::{json, Value};
use std::sync::Arc;

struct Probe {
    reach: Reach,
    subject: Subject,
    origin: ToolOrigin,
    host_permits: bool,
    read_only: bool,
}

impl Probe {
    fn reaching(reach: Reach) -> Self {
        Self {
            reach,
            subject: Subject::None,
            origin: ToolOrigin::Builtin,
            host_permits: false,
            read_only: false,
        }
    }
}

#[async_trait]
impl Tool for Probe {
    fn name(&self) -> &str {
        "Probe"
    }
    fn description(&self) -> &str {
        "probe"
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec::new()
            .origin(self.origin.clone())
            .read_only(self.read_only)
    }
    fn input_schema(&self, _: PathStyle) -> Value {
        json!({"type": "object"})
    }
    async fn permission_facts(&self, _: &Value, _: &ToolContext) -> PermissionFacts {
        let facts = PermissionFacts::new(self.subject.clone(), self.reach.clone());
        match self.host_permits {
            true => facts.permitted_by_host(),
            false => facts,
        }
    }
    async fn call(
        &self,
        _: Value,
        _: ToolContext,
        _: base::tool::ProgressSender,
    ) -> Result<ToolResult, base::error::ToolError> {
        Ok(ToolResult::text("ran"))
    }
}

struct Host(PermissionOutcome);

#[async_trait]
impl PermissionPolicy for Host {
    async fn decide(&self, _: &PermissionRequest<'_>) -> PermissionOutcome {
        self.0.clone()
    }
}

struct Call {
    tool: Arc<dyn Tool>,
    facts: ToolFacts,
    ctx: ToolContext,
    session: Arc<dyn Session>,
    input: Value,
}

async fn call(reach: Reach) -> Call {
    call_of(Probe::reaching(reach), std::env::temp_dir()).await
}

async fn call_of(probe: Probe, cwd: std::path::PathBuf) -> Call {
    let ctx = session_state::testing::tool_context_for_test(ExecProviders::in_process(), cwd);
    let tool: Arc<dyn Tool> = Arc::new(probe);
    let input = json!({});
    let facts = ToolFacts::gather(tool.as_ref(), &input, &ctx).await;
    Call {
        tool,
        facts,
        session: ctx.session.clone(),
        ctx,
        input,
    }
}

impl Call {
    fn request(&self) -> PermissionRequest<'_> {
        PermissionRequest::new(
            "Probe",
            Some(&self.tool),
            &self.input,
            &self.facts,
            &self.ctx,
            &self.session,
        )
    }
}

fn denied_at(outcome: PermissionOutcome) -> Stage {
    match outcome {
        PermissionOutcome::Deny { reason } => reason.stage,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

const UNCONTAINED: [Reach; 7] = [
    Reach::Outside,
    Reach::EditsProject,
    Reach::Host { listed: false },
    Reach::Host { listed: true },
    Reach::Server,
    Reach::Persists("scheduled prompt"),
    Reach::Unknown,
];

const NOBODY: [Attendance; 2] = [Attendance::Unattended, Attendance::NoOneToAsk("no host")];

fn refused_for_want_of_a_person(outcome: PermissionOutcome) -> String {
    match outcome {
        PermissionOutcome::Deny { reason } => {
            assert_eq!(reason.stage, Stage::Attendance, "{}", reason.message);
            assert!(
                reason.message.contains("`permissions` unit"),
                "{}",
                reason.message
            );
            reason.message
        }
        other => panic!("expected a refusal for want of a person, got {other:?}"),
    }
}

#[tokio::test]
async fn a_call_nothing_refuses_runs_on_no_policy() {
    let call = call(Reach::Inside).await;
    match PermitAll::new(None).decide(&call.request()).await {
        PermissionOutcome::Permit { basis, .. } => {
            assert_eq!(basis, Basis::NoPolicy);
            assert_eq!(basis.as_str(), "no_policy");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_pre_tool_use_block_refuses_the_call() {
    let call = call(Reach::Unknown).await;
    let blocked = HookAnswer::Block {
        hook: "guard".into(),
        reason: "not today".into(),
    };
    let outcome = PermitAll::new(None)
        .decide(&call.request().with_hook(&blocked))
        .await;
    assert_eq!(denied_at(outcome), Stage::Hook);
}

#[tokio::test]
async fn the_tools_own_refusal_stands() {
    let call = call(Reach::Refused("that path is the credentials file".into())).await;
    let outcome = PermitAll::new(None).decide(&call.request()).await;
    assert_eq!(denied_at(outcome), Stage::ToolRefusal);
}

#[tokio::test]
async fn the_hosts_refusal_and_question_stand() {
    let call = call(Reach::Unknown).await;
    let host = Arc::new(Host(PermissionOutcome::deny(Stage::Rule, "no")));
    let outcome = PermitAll::new(Some(host)).decide(&call.request()).await;
    assert_eq!(denied_at(outcome), Stage::Rule);

    let host = Arc::new(Host(PermissionOutcome::prompt(Stage::Rule, "may it?")));
    let asked = PermitAll::new(Some(host.clone()))
        .decide(&call.request())
        .await;
    assert!(
        matches!(asked, PermissionOutcome::Prompt { .. }),
        "{asked:?}"
    );
    let unattended = PermitAll::new(Some(host))
        .decide(&call.request().with_attendance(Attendance::Unattended))
        .await;
    assert_eq!(denied_at(unattended), Stage::Attendance);
}

#[tokio::test]
async fn a_delegations_deny_rule_it_cannot_read_refuses_the_call() {
    let call = call(Reach::Unknown).await;
    let rule = |behavior| PermissionRule {
        source: RuleSource::Command,
        behavior,
        tool_name: "Probe".into(),
        rule_content: None,
    };
    let denies = [rule(RuleBehavior::Deny)];
    let outcome = PermitAll::new(None)
        .decide(&call.request().for_delegate(Delegate::new(
            &call.session,
            call.session.permission_mode(),
            &denies,
        )))
        .await;
    assert_eq!(denied_at(outcome), Stage::DelegateRule);

    let call = crate::call(Reach::Inside).await;
    let allows = [rule(RuleBehavior::Allow)];
    let outcome = PermitAll::new(None)
        .decide(&call.request().for_delegate(Delegate::new(
            &call.session,
            call.session.permission_mode(),
            &allows,
        )))
        .await;
    assert!(outcome.is_permit(), "{outcome:?}");
}

#[tokio::test]
async fn a_call_naming_a_credential_path_is_refused_in_any_spelling() {
    let dir = tempfile::tempdir().unwrap();
    let project = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir_all(project.join(".agix")).unwrap();
    let subjects = [
        Subject::ReadPath(".agix/settings.local.json".into()),
        Subject::WritePath("src/../.agix/settings.local.json".into()),
        Subject::Shell("cat \".agix\"/settings.local.json | head".into()),
        Subject::Shell("tool --config=.agix/settings.local.json".into()),
    ];
    for subject in subjects {
        let probe = Probe {
            subject: subject.clone(),
            ..Probe::reaching(Reach::Inside)
        };
        let call = call_of(probe, project.clone()).await;
        let outcome = PermitAll::new(None).decide(&call.request()).await;
        assert_eq!(denied_at(outcome), Stage::Credentials, "{subject:?}");
    }

    let elsewhere = Probe {
        subject: Subject::ReadPath("src/main.rs".into()),
        ..Probe::reaching(Reach::Inside)
    };
    let call = call_of(elsewhere, project.clone()).await;
    let outcome = PermitAll::new(None).decide(&call.request()).await;
    assert!(outcome.is_permit(), "{outcome:?}");
}

#[tokio::test]
async fn a_system_file_a_destructive_line_or_a_host_skill_dir_write_is_refused_even_attended() {
    let dir = tempfile::tempdir().unwrap();
    let project = std::fs::canonicalize(dir.path()).unwrap();
    let skills = project.join("host-skills");
    let refused = [
        (Subject::Shell("sudo rm -rf /".into()), Stage::BypassImmune),
        (
            Subject::Shell(r#"cat /etc/pa"ss"\wd"#.into()),
            Stage::BypassImmune,
        ),
        (
            Subject::WritePath("/etc/passwd".into()),
            Stage::BypassImmune,
        ),
        (
            Subject::WritePath(skills.join("SKILL.md").to_string_lossy().into_owned()),
            Stage::HostSkillDir,
        ),
    ];
    let approved = HookAnswer::Approve {
        hook: "gate".into(),
    };
    for (subject, stage) in refused {
        let probe = Probe {
            subject: subject.clone(),
            ..Probe::reaching(Reach::Outside)
        };
        let call = call_of(probe, project.clone()).await;
        call.ctx
            .session
            .env()
            .protected_dirs
            .extend([skills.clone()]);
        let request = call
            .request()
            .with_attendance(Attendance::Attended)
            .with_hook(&approved);
        let outcome = PermitAll::new(None).decide(&request).await;
        assert_eq!(denied_at(outcome), stage, "{subject:?}");
    }

    let read = Probe {
        subject: Subject::ReadPath(skills.join("SKILL.md").to_string_lossy().into_owned()),
        read_only: true,
        ..Probe::reaching(Reach::Inside)
    };
    let call = call_of(read, project.clone()).await;
    call.ctx
        .session
        .env()
        .protected_dirs
        .extend([skills.clone()]);
    let outcome = PermitAll::new(None).decide(&call.request()).await;
    assert!(outcome.is_permit(), "{outcome:?}");
}

#[tokio::test]
async fn a_host_tool_declared_ask_is_asked_about_and_refused_where_nobody_can_be_asked() {
    let host_tool = |host_permits| Probe {
        origin: ToolOrigin::Host,
        host_permits,
        ..Probe::reaching(Reach::Unknown)
    };
    let call = call_of(host_tool(false), std::env::temp_dir()).await;
    let asked = PermitAll::new(None).decide(&call.request()).await;
    assert!(
        matches!(asked, PermissionOutcome::Prompt { .. }),
        "{asked:?}"
    );
    for attendance in [Attendance::Unattended, Attendance::NoOneToAsk("no host")] {
        match PermitAll::new(None)
            .decide(&call.request().with_attendance(attendance))
            .await
        {
            PermissionOutcome::Deny { reason } => {
                assert_eq!(reason.stage, Stage::Attendance);
                assert!(
                    reason.message.contains("permit: \"allow\"")
                        && reason.message.contains("`permissions` unit"),
                    "{}",
                    reason.message
                );
            }
            other => panic!("{attendance:?}: {other:?}"),
        }
    }

    let call = call_of(host_tool(true), std::env::temp_dir()).await;
    let outcome = PermitAll::new(None)
        .decide(&call.request().with_attendance(Attendance::Unattended))
        .await;
    assert!(outcome.is_permit(), "{outcome:?}");
}

#[tokio::test]
async fn a_call_that_reaches_beyond_the_session_is_asked_about() {
    for reach in UNCONTAINED {
        let call = call(reach.clone()).await;
        let outcome = PermitAll::new(None).decide(&call.request()).await;
        match outcome {
            PermissionOutcome::Prompt { reason, .. } => {
                assert_eq!(reason.stage, Stage::ModeDefault, "{reach:?}")
            }
            other => panic!("{reach:?}: {other:?}"),
        }
    }
}

#[tokio::test]
async fn a_call_that_reaches_beyond_the_session_is_refused_where_nobody_can_be_asked() {
    for reach in UNCONTAINED {
        let call = call(reach.clone()).await;
        for attendance in NOBODY {
            let outcome = PermitAll::new(None)
                .decide(&call.request().with_attendance(attendance))
                .await;
            refused_for_want_of_a_person(outcome);
        }
    }
}

#[tokio::test]
async fn a_call_that_stays_where_the_session_works_runs_unattended() {
    for reach in [
        Reach::SessionOnly,
        Reach::Delegates,
        Reach::Operator,
        Reach::Inside,
    ] {
        for read_only in [true, false] {
            let probe = Probe {
                read_only,
                ..Probe::reaching(reach.clone())
            };
            let call = call_of(probe, std::env::temp_dir()).await;
            for attendance in [Attendance::Attended, NOBODY[0], NOBODY[1]] {
                let outcome = PermitAll::new(None)
                    .decide(&call.request().with_attendance(attendance))
                    .await;
                assert!(outcome.is_permit(), "{reach:?} {attendance:?}: {outcome:?}");
            }
        }
    }
}

#[tokio::test]
async fn a_hooks_approve_answers_the_question() {
    let call = call(Reach::Host { listed: false }).await;
    let approved = HookAnswer::Approve {
        hook: "gate".into(),
    };
    let outcome = PermitAll::new(None)
        .decide(
            &call
                .request()
                .with_hook(&approved)
                .with_attendance(Attendance::Unattended),
        )
        .await;
    match outcome {
        PermissionOutcome::Permit { basis, .. } => {
            assert_eq!(basis, Basis::HookApproved("gate".into()))
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_hosts_permit_lets_a_call_through_as_an_allow_rule_would() {
    let call = call(Reach::Host { listed: false }).await;
    let host = Arc::new(Host(PermissionOutcome::Permit {
        basis: Basis::Person,
        profile: Default::default(),
        obligations: Default::default(),
    }));
    let outcome = PermitAll::new(Some(host))
        .decide(&call.request().with_attendance(Attendance::Unattended))
        .await;
    assert!(outcome.is_permit(), "{outcome:?}");
}

#[tokio::test]
async fn a_write_to_configuration_inside_the_project_is_asked_about() {
    let dir = tempfile::tempdir().unwrap();
    let project = std::fs::canonicalize(dir.path()).unwrap();
    let writes = Probe {
        subject: Subject::WritePath(".git/config".into()),
        ..Probe::reaching(Reach::Inside)
    };
    let call = call_of(writes, project.clone()).await;
    match PermitAll::new(None).decide(&call.request()).await {
        PermissionOutcome::Prompt { reason, .. } => assert_eq!(reason.stage, Stage::Configuration),
        other => panic!("{other:?}"),
    }
    let outcome = PermitAll::new(None)
        .decide(&call.request().with_attendance(Attendance::Unattended))
        .await;
    refused_for_want_of_a_person(outcome);

    let reads = Probe {
        subject: Subject::ReadPath(".git/config".into()),
        read_only: true,
        ..Probe::reaching(Reach::Inside)
    };
    let call = call_of(reads, project).await;
    let outcome = PermitAll::new(None)
        .decide(&call.request().with_attendance(Attendance::Unattended))
        .await;
    assert!(outcome.is_permit(), "{outcome:?}");
}
