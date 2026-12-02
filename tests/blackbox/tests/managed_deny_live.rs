//! A deny rule the managed layer gains holds for a session already running,
//! even one whose engine cannot be rebuilt because a background sub-agent
//! is still at work under it.

use std::time::Duration;

use blackbox::{Block, LiveConfig, LiveRun, ProviderStub, Reply};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn a_new_managed_deny_holds_for_a_session_kept_busy_by_a_sub_agent() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let managed = tempfile::tempdir()?;
    let managed_file = managed.path().join("managed-settings.json");
    std::fs::write(&managed_file, json!({}).to_string())?;
    let managed_arg = managed_file.to_string_lossy().to_string();
    let mut run = LiveRun::builder("managed-deny-live")
        .config(LiveConfig::for_endpoint(
            &stub.base_url(),
            blackbox::ModelEndpoint::model(&stub),
        ))
        .settings(json!({
            "permissions": {"mode": "default", "allow": ["Agent", "Bash"]}
        }))
        .mode(blackbox::Mode::Spawned)
        .options(move |o| o.arg("--managed-settings").arg(managed_arg.clone()))
        .start()
        .await?;
    let session = run.session().await?;
    stub.script_when(
        "PARENT-MARK",
        [
            Reply::Blocks(vec![Block::tool(
                "call-1",
                "Agent",
                json!({
                    "prompt": "LIVE-MARK keep at it",
                    "description": "live",
                    "background": true
                }),
            )]),
            Reply::text("started it"),
        ],
    );
    stub.script_when(
        "LIVE-MARK",
        [Reply::Delay(
            Duration::from_secs(8),
            Box::new(Reply::text("too late")),
        )],
    );
    run.turn(&session, "PARENT-MARK start it").await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while !run
        .tasks(&session)
        .await?
        .iter()
        .any(|t| t["kind"] == "agent" && t["status"] == "running")
    {
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "no sub-agent ran");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    std::fs::write(
        &managed_file,
        json!({"permissions": {"deny": ["Bash(echo denied > denied.txt)"]}}).to_string(),
    )?;
    let reloaded = run.client.call("config.reload", json!({})).await?;
    anyhow::ensure!(reloaded.error.is_none(), "{reloaded:?}");

    stub.script_when(
        "NEXT-MARK",
        [
            Reply::calls(
                "b-1",
                "Bash",
                json!({ "command": "echo denied > denied.txt" }),
            ),
            Reply::text("done"),
        ],
    );
    run.turn(&session, "NEXT-MARK write it").await?;
    assert!(
        run.read_file("denied.txt").is_none(),
        "a call the managed layer now denies ran on the session's old configuration"
    );
    run.finish_allowing_refusals().await;
    Ok(())
}
