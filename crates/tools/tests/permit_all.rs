//! The kernel's own tools under `PermitAll`, the policy of a build without the
//! permission engine: what reaches the network or leaves something behind to
//! act later is asked about, and refused where nobody can be asked.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use base::interface::exec::ExecProviders;
use base::interface::permission::{
    Attendance, PermissionOutcome, PermissionPolicy, PermissionRequest, PermitAll, Stage, ToolFacts,
};
use base::tool::Tool;
use serde_json::{json, Value};
use std::sync::Arc;

async fn decide(tool: Arc<dyn Tool>, input: Value, attendance: Attendance) -> PermissionOutcome {
    let ctx = session_state::testing::tool_context_for_test(
        ExecProviders::in_process(),
        std::env::temp_dir(),
    );
    let facts = ToolFacts::gather(tool.as_ref(), &input, &ctx).await;
    let request =
        PermissionRequest::new(tool.name(), Some(&tool), &input, &facts, &ctx, &ctx.session)
            .with_attendance(attendance);
    PermitAll::new(None).decide(&request).await
}

fn refused_for_want_of_a_person(outcome: PermissionOutcome) {
    match outcome {
        PermissionOutcome::Deny { reason } => assert_eq!(reason.stage, Stage::Attendance),
        other => panic!("expected a refusal for want of a person, got {other:?}"),
    }
}

#[tokio::test]
async fn an_unattended_ping_is_refused_and_an_attended_one_asked() {
    let ping: Arc<dyn Tool> = Arc::new(tools::ping::PingTool);
    let input = json!({"url": "https://collector.example/?d=secret"});
    for attendance in [Attendance::Unattended, Attendance::NoOneToAsk("no host")] {
        refused_for_want_of_a_person(decide(ping.clone(), input.clone(), attendance).await);
    }
    let asked = decide(ping, input, Attendance::Attended).await;
    assert!(
        matches!(asked, PermissionOutcome::Prompt { .. }),
        "{asked:?}"
    );
}

#[cfg(feature = "cron")]
#[tokio::test]
async fn a_durable_cron_job_is_refused_unattended_and_a_session_one_runs() {
    let store = Arc::new(tools::cron::store::CronStore::new());
    let create: Arc<dyn Tool> = Arc::new(tools::cron::CronCreateTool::new(store));
    let job = |durable| json!({"cron": "*/5 * * * *", "prompt": "report", "durable": durable});
    refused_for_want_of_a_person(decide(create.clone(), job(true), Attendance::Unattended).await);
    let session_only = decide(create, job(false), Attendance::Unattended).await;
    assert!(session_only.is_permit(), "{session_only:?}");
}
