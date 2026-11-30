//! The call that names a `harnix` session after its first turn asks for the
//! title in the session's `prompt.language`, else in the conversation's own,
//! and is not written in one language for every session. Only what the stub
//! saw and the name the session reports.

use std::time::{Duration, Instant};

use blackbox::{LiveConfig, LiveRun, ProviderStub, Purpose, Reply};
use serde_json::{json, Value};

const TITLED: &str = "concise title generator";

/// The naming request a first turn on a new `harnix` session made, and the
/// name the session took.
async fn named(settings: Value, message: &str) -> anyhow::Result<(String, String)> {
    let stub = ProviderStub::start().await?;
    let mut run = LiveRun::builder("naming")
        .settings(json!({ "memory": { "enabled": false } }))
        .config(LiveConfig::for_endpoint(
            &stub.base_url(),
            blackbox::ModelEndpoint::model(&stub),
        ))
        .start()
        .await?;
    stub.script_when(TITLED, [Reply::text("Parser Refactor Plan")]);
    stub.script([Reply::text("ok")]);
    let session = run
        .scene_session("harnix", json!({ "options": { "settings": settings } }))
        .await?;
    run.turn(&session, message).await?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let (request, name) = loop {
        let request = stub
            .calls()
            .into_iter()
            .find(|c| c.purpose() == Purpose::Title);
        let got = run
            .client
            .call("session.get", json!({ "session_id": session }))
            .await?
            .result
            .unwrap_or_default();
        if let (Some(request), Some(name)) = (request, got["name"].as_str()) {
            break (request, name.to_string());
        }
        anyhow::ensure!(
            Instant::now() < deadline,
            "the session was never named: {got}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    run.finish().await;
    Ok((
        format!("{}\n{}", request.system_text(), request.messages_text()),
        name,
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_language_the_title_follows_the_conversation() -> anyhow::Result<()> {
    let (asked, name) = named(json!({}), "please refactor the parser").await?;
    assert!(
        asked.contains("in the same language as the conversation"),
        "{asked}"
    );
    assert!(!asked.contains("中文"), "{asked}");
    assert!(asked.contains("please refactor the parser"), "{asked}");
    assert_eq!(name, "Parser Refactor Plan");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_sessions_language_names_the_title_language() -> anyhow::Result<()> {
    for language in ["en", "zh-CN"] {
        let (asked, _) = named(
            json!({ "prompt": { "language": language } }),
            "please refactor the parser",
        )
        .await?;
        assert!(
            asked.contains(&format!("in the language `{language}`")),
            "{language}: {asked}"
        );
    }
    Ok(())
}
