//! A host tool's answer that ends the turn (`result.end_turn`): the round's
//! other calls are answered, no model call follows, and the turn ends as
//! `ended_by_tool` with what the host said of it.

use std::time::Duration;

use blackbox::{Block, LiveConfig, LiveRun, LiveRunBuilder, ProviderStub, Purpose, Reply};
use serde_json::{json, Value};

fn stubbed(name: &str, stub: &ProviderStub) -> LiveRunBuilder {
    LiveRun::builder(name).config(LiveConfig::for_endpoint(
        &stub.base_url(),
        blackbox::ModelEndpoint::model(stub),
    ))
}

fn host_tool(name: &str) -> Value {
    json!({
        "name": name,
        "description": "Hands work to the host.",
        "input_schema": { "type": "object", "properties": {} },
        "read_only": true
    })
}

async fn session(run: &mut LiveRun) -> anyhow::Result<String> {
    run.session_with(json!({ "options": {
        "settings": { "permissions": { "allow": ["HostSubmit", "HostNote"] } },
        "host_tools": [host_tool("HostSubmit"), host_tool("HostNote")]
    }}))
    .await
}

fn turn_calls(stub: &ProviderStub) -> usize {
    stub.calls()
        .iter()
        .filter(|r| r.purpose() == Purpose::Turn)
        .count()
}

fn tokens(usage: &Value) -> (u64, u64) {
    (
        usage["input_tokens"].as_u64().unwrap_or_default(),
        usage["output_tokens"].as_u64().unwrap_or_default(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_answer_that_ends_the_turn_is_the_last_call_of_it() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let mut run = stubbed("host-end-turn", &stub)
        .settings(json!({ "permissions": { "mode": "default", "client_may_loosen": true } }))
        .start()
        .await?;
    let session = session(&mut run).await?;
    let host = run.watch(&session, false).await?;
    stub.script([Reply::spent(
        1200,
        30,
        Reply::ended(
            vec![
                Block::tool("h1", "HostSubmit", json!({})),
                Block::tool("h2", "HostNote", json!({})),
            ],
            "tool_use",
        ),
    )]);
    let turn = run.spawn_turn(&session, "hand it in", json!({})).await?;

    let mut answered = 0;
    let mut seen = std::collections::BTreeSet::new();
    while answered < 2 {
        let call = host
            .wait_for("a host tool call", Duration::from_secs(30), |e| {
                e["kind"] == "host_tool_call"
                    && !seen.contains(e["call_id"].as_str().unwrap_or_default())
            })
            .await?;
        let call_id = call["event"]["call_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        seen.insert(call_id.clone());
        let result = if call["event"]["name"] == "HostSubmit" {
            json!({ "content": "ok", "end_turn": true, "end_message": "submitted" })
        } else {
            json!({ "content": "noted" })
        };
        let reply = run
            .client
            .call(
                "session.respondToolCall",
                json!({ "session_id": session, "call_id": call_id, "result": result }),
            )
            .await?;
        anyhow::ensure!(reply.error.is_none(), "{reply:?}");
        answered += 1;
    }

    let events = tokio::time::timeout(Duration::from_secs(30), turn).await???;
    let complete = events.turn_complete_event.clone().expect("turn_complete");
    assert_eq!(complete["stop_reason"], "ended_by_tool", "{complete}");
    assert_eq!(complete["message"], "submitted", "{complete}");
    assert_eq!(complete["api_calls"], 1, "{complete}");
    assert_eq!(turn_calls(&stub), 1, "a model call followed the end");
    assert_eq!(events.tool_results.len(), 2, "{:?}", events.tool_results);
    let step_ends: Vec<&Value> = events
        .events
        .iter()
        .filter(|e| e["kind"] == "step_end")
        .collect();
    assert_eq!(step_ends.len(), 1, "{step_ends:?}");
    assert_eq!(tokens(&complete["usage"]), tokens(&step_ends[0]["usage"]));
    assert_eq!(tokens(&complete["usage"]), (1200, 30));

    stub.script([Reply::text("next")]);
    let next = run.turn(&session, "and now?").await?;
    let complete = next.turn_complete_event.expect("turn_complete");
    assert_eq!(complete["stop_reason"], "end_turn", "{complete}");
    assert_eq!(next.text, "next");

    run.finish().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_end_message_without_an_end_is_refused_and_can_be_given_again() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let mut run = stubbed("host-end-message", &stub)
        .settings(json!({ "permissions": { "mode": "default", "client_may_loosen": true } }))
        .start()
        .await?;
    let session = session(&mut run).await?;
    let host = run.watch(&session, false).await?;
    stub.script([
        Reply::calls("h1", "HostNote", json!({})),
        Reply::text("done"),
    ]);
    let turn = run.spawn_turn(&session, "note it", json!({})).await?;
    let call = host
        .wait_for("the host tool call", Duration::from_secs(30), |e| {
            e["kind"] == "host_tool_call"
        })
        .await?;
    let call_id = call["event"]["call_id"].clone();
    let answer =
        |result: Value| json!({ "session_id": session, "call_id": call_id, "result": result });

    let refused = run
        .client
        .call(
            "session.respondToolCall",
            answer(json!({ "content": "noted", "end_message": "why" })),
        )
        .await?;
    assert_eq!(refused.error.map(|e| e.code), Some(-32602));
    let answered = run
        .client
        .call(
            "session.respondToolCall",
            answer(json!({ "content": "noted" })),
        )
        .await?;
    assert!(answered.error.is_none(), "{answered:?}");

    let events = tokio::time::timeout(Duration::from_secs(30), turn).await???;
    let complete = events.turn_complete_event.expect("turn_complete");
    assert_eq!(complete["stop_reason"], "end_turn", "{complete}");
    assert_eq!(complete["api_calls"], 2, "{complete}");
    run.finish().await;
    Ok(())
}
