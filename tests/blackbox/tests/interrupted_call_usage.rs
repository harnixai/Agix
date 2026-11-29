//! A model call the turn was interrupted in: its `step_end` says so
//! (`stop_reason: "cancelled"`) and carries what the provider billed for it,
//! and that usage is the turn's own, not its side calls'.

use std::time::Duration;

use blackbox::{Block, LiveConfig, LiveRun, LiveRunBuilder, ProviderStub, Reply};
use serde_json::{json, Value};

fn stubbed(name: &str, stub: &ProviderStub) -> LiveRunBuilder {
    LiveRun::builder(name).config(LiveConfig::for_endpoint(
        &stub.base_url(),
        blackbox::ModelEndpoint::model(stub),
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn an_interrupted_call_has_a_step_end_and_counts_as_the_turns_own() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let mut run = stubbed("interrupted-usage", &stub)
        .settings(json!({ "memory": { "enabled": false } }))
        .start()
        .await?;
    let session = run.session().await?;
    let watcher = run.watch(&session, false).await?;
    stub.script([Reply::stalled(
        1,
        Duration::from_secs(60),
        Reply::spent_cached(
            209,
            90_240,
            0,
            Reply::Blocks(vec![
                Block::text("first part"),
                Block::text("never reached"),
            ]),
        ),
    )]);
    let handle = run.spawn_turn(&session, "go", json!({})).await?;
    watcher
        .wait_for("the reply has started", Duration::from_secs(30), |e| {
            e["kind"] == "text_delta"
        })
        .await?;
    let interrupted = run
        .client
        .call("session.interrupt", json!({ "session_id": session }))
        .await?;
    anyhow::ensure!(interrupted.error.is_none(), "{interrupted:?}");
    let events = tokio::time::timeout(Duration::from_secs(30), handle).await???;

    let complete = events.turn_complete_event.clone().expect("turn_complete");
    assert_eq!(complete["stop_reason"], "cancelled", "{complete}");
    let steps: Vec<&Value> = events
        .events
        .iter()
        .filter(|e| e["kind"] == "step_end")
        .collect();
    assert_eq!(steps.len(), 1, "{:#?}", events.events);
    let step = steps[0];
    assert_eq!(step["stop_reason"], "cancelled", "{step}");
    assert_eq!(step["usage"]["input_tokens"], 209, "{step}");
    assert_eq!(step["usage"]["cache_read_input_tokens"], 90_240, "{step}");
    assert!(
        step["served"].is_object(),
        "the call names where it went: {step}"
    );
    let breakdown = &complete["usage_breakdown"];
    assert_eq!(breakdown["own"]["input_tokens"], 209, "{complete}");
    assert_eq!(
        breakdown["own"]["cache_read_input_tokens"], 90_240,
        "{complete}"
    );
    assert_eq!(breakdown["side"]["input_tokens"], 0, "{complete}");
    assert_eq!(
        breakdown["side"]["cache_read_input_tokens"], 0,
        "{complete}"
    );
    drop(watcher);
    run.finish().await;
    Ok(())
}
