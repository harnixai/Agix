//! The JSON Schema subset (`docs/json_schema.md`) at `session.create`: an
//! `output_schema` or host tool `input_schema` that uses a validating keyword
//! outside it is refused by field and keyword, before any session exists;
//! one inside it validates the model's calls.

use blackbox::{LiveConfig, LiveRun, LiveRunBuilder, ProviderStub, Reply};
use serde_json::{json, Value};

fn stubbed(name: &str, stub: &ProviderStub) -> LiveRunBuilder {
    LiveRun::builder(name).config(LiveConfig::for_endpoint(
        &stub.base_url(),
        blackbox::ModelEndpoint::model(stub),
    ))
}

async fn refused(run: &mut LiveRun, options: Value) -> anyhow::Result<(String, String)> {
    let before = run.client.session_list().await?.result.unwrap_or_default()["sessions"]
        .as_array()
        .map_or(0, Vec::len);
    let reply = run
        .client
        .call(
            "session.create",
            json!({ "project_root": run.project.to_string_lossy(), "options": options }),
        )
        .await?;
    let error = reply.error.expect("the schema is outside the subset");
    assert_eq!(error.code, -32602, "{error:?}");
    let invalid = error
        .data
        .as_ref()
        .map(|d| d["invalid_options"][0].clone())
        .unwrap_or_default();
    let after = run.client.session_list().await?.result.unwrap_or_default()["sessions"]
        .as_array()
        .map_or(0, Vec::len);
    assert_eq!(before, after, "no session was created");
    Ok((
        invalid["field"].as_str().unwrap_or_default().to_string(),
        invalid["error"].as_str().unwrap_or_default().to_string(),
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schema_outside_the_subset_is_refused_at_session_create() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let mut run = stubbed("schema-subset-refused", &stub).start().await?;

    let (field, error) = refused(
        &mut run,
        json!({ "output_schema": {
            "type": "object",
            "properties": { "answer": { "type": "string" } },
            "unevaluatedProperties": false
        } }),
    )
    .await?;
    assert_eq!(field, "output_schema");
    assert!(error.contains("unevaluatedProperties"), "{error}");

    let (field, error) = refused(
        &mut run,
        json!({ "host_tools": [{
            "name": "HostLookup",
            "description": "Looks a key up.",
            "input_schema": { "type": "object",
                              "properties": { "key": { "type": "string", "pattern": "^(?!tmp)" } } }
        }] }),
    )
    .await?;
    assert!(field.starts_with("host_tools"), "{field}");
    assert!(
        error.contains("pattern") && error.contains("lookaround"),
        "{error}"
    );
    run.finish().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_schema_inside_the_subset_checks_the_models_calls() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let mut run = stubbed("schema-subset-checked", &stub)
        .settings(json!({ "permissions": { "mode": "default", "allow": ["HostLookup"] } }))
        .start()
        .await?;
    let session = run
        .session_with(json!({ "options": { "host_tools": [{
            "name": "HostLookup",
            "description": "Looks a key up.",
            "input_schema": {
                "type": "object",
                "properties": { "key": { "type": "string" }, "region": { "type": "string" } },
                "dependentRequired": { "region": ["key"] },
                "additionalProperties": false
            }
        }] } }))
        .await?;
    stub.script([
        Reply::calls("bad", "HostLookup", json!({ "region": "eu" })),
        Reply::text("could not look it up"),
    ]);
    run.turn(&session, "look it up").await?;
    let sent = serde_json::to_string(&stub.calls().last().map(|c| c.body.clone()))?;
    assert!(
        sent.contains("\\\"key\\\" is a required property when \\\"region\\\" is present"),
        "{sent}"
    );
    run.finish().await;
    Ok(())
}
