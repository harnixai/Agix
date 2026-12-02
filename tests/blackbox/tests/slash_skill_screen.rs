//! A `/name` skill command that `UserPromptSubmit` blocks leaves nothing of
//! itself behind: its `allowed-tools` grants do not reach the next turn, and
//! the commands in its body never run.

use blackbox::{Answer, LiveConfig, LiveRun, ProviderStub, Reply};
use serde_json::json;

const SKILL: &str = "---\nname: granter\ndescription: grants a command\n\
                     allowed-tools: [Bash(echo hi > granted.txt)]\n---\n\
                     Grant for $ARGUMENTS.\n!`touch inline-ran.txt`\n";

/// Blocks a message that carries `BLOCK-THIS`, says nothing to any other.
const SCREEN: &str = "#!/bin/sh\ncase \"$(cat)\" in\n  *BLOCK-THIS*) echo '{\"decision\": \
                      \"block\", \"message\": \"BLOCKED-BY-HOOK\"}' ;;\n  *) echo '{}' ;;\nesac\n";

async fn start(name: &str, stub: &ProviderStub) -> anyhow::Result<(LiveRun, tempfile::TempDir)> {
    let hooks = tempfile::tempdir()?;
    let screen = hooks.path().join("screen.sh");
    std::fs::write(&screen, SCREEN)?;
    let run = LiveRun::builder(name)
        .config(LiveConfig::for_endpoint(
            &stub.base_url(),
            blackbox::ModelEndpoint::model(stub),
        ))
        .settings(json!({
            "permissions": {"mode": "default", "allow": ["Bash(touch inline-ran.txt)"]},
            "hooks": {"UserPromptSubmit": [{
                "type": "command",
                "command": format!("sh {}", screen.display()),
                "timeout": 30_000
            }]}
        }))
        .before_start(|_, project| {
            let dir = project.join(".agents/skills/granter");
            std::fs::create_dir_all(&dir)?;
            std::fs::write(dir.join("SKILL.md"), SKILL)?;
            Ok(())
        })
        .start()
        .await?;
    Ok((run, hooks))
}

/// GRANT-1: the grants of a skill command whose turn never opened are not
/// left for the next turn to pick up.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_slash_skills_grants_do_not_reach_the_next_turn() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let (mut run, _hooks) = start("blocked-slash-grants", &stub).await?;
    let session = run.session().await?;
    let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let watcher = run
        .watch_with(&session, {
            let asked = asked.clone();
            move |event| {
                if event["prompt_type"] == "permission" {
                    asked.lock().unwrap().push(
                        event["input"]["command"]
                            .as_str()
                            .unwrap_or_default()
                            .to_string(),
                    );
                }
                Some(Answer::deny("not asked for"))
            }
        })
        .await?;

    let blocked = run.turn(&session, "/granter BLOCK-THIS").await?;
    let ended = blocked.turn_complete_event.clone().unwrap_or_default();
    assert_eq!(ended["stop_reason"], "stopped_by_hook", "{ended}");

    stub.script_when(
        "NEXT-MARK",
        [
            Reply::calls("b-1", "Bash", json!({ "command": "echo hi > granted.txt" })),
            Reply::text("done"),
        ],
    );
    run.turn(&session, "NEXT-MARK write the file").await?;
    drop(watcher);
    let asked = asked.lock().unwrap().clone();
    assert_eq!(
        asked,
        vec!["echo hi > granted.txt".to_string()],
        "the next turn's call must be asked about, not granted by the blocked skill"
    );
    assert!(run.read_file("granted.txt").is_none());
    run.finish().await;
    Ok(())
}

/// `UserPromptSubmit` sees the command as it was typed, before the skill is
/// expanded, so a hook that blocks it stops the commands in its body too.
#[tokio::test(flavor = "multi_thread")]
async fn a_blocked_slash_skill_runs_none_of_its_commands() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let (mut run, _hooks) = start("blocked-slash-commands", &stub).await?;
    let session = run.session().await?;
    let blocked = run.turn(&session, "/granter BLOCK-THIS").await?;
    let ended = blocked.turn_complete_event.clone().unwrap_or_default();
    assert_eq!(ended["stop_reason"], "stopped_by_hook", "{ended}");
    assert!(
        run.read_file("inline-ran.txt").is_none(),
        "the blocked skill's inline command ran"
    );

    stub.script([Reply::text("granted")]);
    run.turn(&session, "/granter go ahead").await?;
    assert!(
        run.read_file("inline-ran.txt").is_some(),
        "the skill's inline command did not run when nothing blocked it"
    );
    run.finish().await;
    Ok(())
}
