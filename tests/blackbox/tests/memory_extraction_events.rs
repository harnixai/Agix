//! The memory extraction after a turn: a session can do without it and keep
//! recall (`memory.extract: false`), and one that has it hears how it ended
//! and what it spent (`memory_extracted`), which no turn's usage holds.

use std::time::Duration;

use blackbox::{LiveConfig, LiveRun, LiveRunBuilder, ProviderStub, Purpose, Reply};
use serde_json::{json, Value};

const EXTRACTION: &str = "Return only a JSON array of memories";

fn stubbed(name: &str, stub: &ProviderStub) -> LiveRunBuilder {
    LiveRun::builder(name)
        .config(LiveConfig::for_endpoint(
            &stub.base_url(),
            blackbox::ModelEndpoint::model(stub),
        ))
        .settings(json!({ "memory": { "enabled": true } }))
        .before_start(|world, _| {
            let global = world.global_memory_dir();
            std::fs::create_dir_all(&global)?;
            std::fs::write(
                global.join("MEMORY.md"),
                "- [Tea](tea.md) — MEMORY-INDEX-LINE\n",
            )?;
            std::fs::write(
                global.join("tea.md"),
                "---\nname: tea\ndescription: likes tea\ntype: user\n---\n\nTea.\n",
            )?;
            Ok(())
        })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_without_extraction_asks_no_model_after_its_turns_and_still_recalls(
) -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let mut run = stubbed("memory-no-extract", &stub).start().await?;
    let session = run
        .session_with(json!({ "options": { "settings": { "memory": { "extract": false } } } }))
        .await?;
    stub.script([Reply::text("ok")]);
    run.turn(&session, "hello").await?;
    let closed = run.client.session_close(&session).await?;
    anyhow::ensure!(closed.error.is_none(), "{closed:?}");

    let calls = stub.calls();
    assert!(
        calls.iter().all(|c| c.purpose() != Purpose::MemoryExtract),
        "{:?}",
        calls.iter().map(|c| c.purpose()).collect::<Vec<_>>()
    );
    let turn = calls
        .iter()
        .find(|c| c.purpose() == Purpose::Turn)
        .expect("the turn's call");
    assert!(
        turn.system_contains("MEMORY-INDEX-LINE"),
        "memory itself is still on"
    );
    let written: Vec<_> = std::fs::read_dir(run.world.memory_dir(&run.project))
        .map(|d| d.flatten().map(|e| e.file_name()).collect())
        .unwrap_or_default();
    assert!(written.is_empty(), "{written:?}");
    run.finish().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_extraction_reports_how_it_ended_and_what_it_spent() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let mut run = stubbed("memory-extracted", &stub).start().await?;
    let session = run.session().await?;
    let watcher = run.watch(&session, false).await?;
    stub.script_when(EXTRACTION, [Reply::spent(321, 4, Reply::text("[]"))]);
    stub.script([Reply::text("ok")]);
    let turn = run.turn(&session, "hello").await?;
    assert!(
        turn.events.iter().all(|e| e["kind"] != "memory_extracted"),
        "the extraction's frame came inside the turn it follows: {:?}",
        turn.events
    );

    let turn_id = watcher
        .wait_for("the turn's end", Duration::from_secs(30), |e| {
            e["kind"] == "turn_complete"
        })
        .await?["turn_id"]
        .clone();
    let extracted = watcher
        .wait_for("the extraction's end", Duration::from_secs(30), |e| {
            e["kind"] == "memory_extracted"
        })
        .await?;
    let event = &extracted["event"];
    assert_eq!(event["turn_id"], turn_id, "{extracted}");
    let kinds: Vec<Value> = watcher
        .frames()
        .iter()
        .map(|f| f["event"]["kind"].clone())
        .collect();
    let at = |kind: &str| kinds.iter().position(|k| k == kind);
    assert!(
        at("turn_complete") < at("memory_extracted"),
        "turn_complete is the turn's last frame: {kinds:?}"
    );
    assert!(extracted["turn_id"].is_null(), "{extracted}");
    assert_eq!(event["outcome"], "empty", "{extracted}");
    assert_eq!(event["saved"], 0, "{extracted}");
    assert_eq!(event["usage"]["input_tokens"], 321, "{extracted}");
    assert_eq!(event["usage"]["output_tokens"], 4, "{extracted}");
    assert!(
        stub.calls()
            .iter()
            .any(|c| c.purpose() == Purpose::MemoryExtract),
        "the extraction's call reached the model"
    );
    drop(watcher);
    run.finish().await;
    Ok(())
}
