//! A background sub-agent tells the agent that started it when it is done,
//! and a host can reach it through the daemon while it runs. A foreground one
//! stays listed under its parent once its turn is over, and its questions
//! reach the host inside the parent's turn, its task waiting until answered.
//! A background one that leaves work in its worktree keeps it, and says so.
//! An agent type in a `.agix/agents/` created after the daemon started is
//! offered to the next session and runs.

use blackbox::{Block, Daemon, DaemonOptions, ProviderStub, Reply, Watcher, World};
use serde_json::json;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_background_agent_reaches_its_parents_next_call() -> anyhow::Result<()> {
    let world = World::new()?;
    let project = world.project("bg")?;
    world.write_project_settings(
        "bg",
        &json!({
            "memory": { "enabled": false },
            "permissions": {"allow": ["Agent"]}
        }),
    )?;
    let provider = ProviderStub::start().await?;
    // Only the parent's conversation carries the mark; the sub-agent draws
    // from the unconditional queue.
    provider.script_when(
        "PARENT-MARK",
        [
            Reply::Blocks(vec![Block::tool(
                "call-1",
                "Agent",
                json!({
                    "prompt": "count the files",
                    "description": "file count",
                    "background": true
                }),
            )]),
            Reply::text("started it"),
        ],
    );
    provider.script([Reply::text("SUB-RESULT-42")]);

    let daemon = Daemon::start(&world, &provider, DaemonOptions::new(project.clone())).await?;
    let mut client = daemon.connect().await?;
    let session = client
        .session_create(json!({ "project_root": project.to_string_lossy() }))
        .await?;
    client
        .session_run_turn(&session, "PARENT-MARK start a count", "t1", None)
        .await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let task_id = loop {
        let tasks = client
            .call("session.tasks", json!({ "session_id": session }))
            .await?
            .result
            .unwrap_or_default();
        let done = tasks["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["kind"] == "agent" && t["status"] == "done");
        if let Some(t) = done {
            break t["task_id"].as_str().unwrap_or_default().to_string();
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the background agent never finished: {tasks}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    let late = client
        .call(
            "session.messageTask",
            json!({ "session_id": session, "task_id": task_id, "message": "too late" }),
        )
        .await?
        .result
        .unwrap_or_default();
    assert_eq!(late["delivered"], json!(false), "{late}");

    provider.script_when("PARENT-MARK", [Reply::text("noted")]);
    client
        .session_run_turn(&session, "anything new?", "t2", None)
        .await?;
    let last = provider.calls().last().cloned().expect("a call");
    let body = last.body.to_string();
    assert!(body.contains("task-notification"), "{body}");
    assert!(body.contains(&task_id), "{body}");
    assert!(body.contains("SUB-RESULT-42"), "{body}");
    assert_eq!(
        body.matches("<task-notification>").count(),
        1,
        "told once: {body}"
    );
    daemon.stop().await;
    Ok(())
}

/// A background sub-agent that leaves work in its worktree leaves the
/// worktree and its branch too; its task and the notice name them.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_agents_kept_worktree_is_in_its_task_and_its_notice() -> anyhow::Result<()> {
    let world = World::new()?;
    let project = world.git_project("bgwt")?;
    world.trust_project(&project)?;
    world.write_project_settings(
        "bgwt",
        &json!({
            "memory": { "enabled": false },
            "permissions": {"allow": ["Agent", "Bash"]}
        }),
    )?;
    let provider = ProviderStub::start().await?;
    provider.script_when(
        "PARENT-MARK",
        [
            Reply::Blocks(vec![Block::tool(
                "call-1",
                "Agent",
                json!({
                    "prompt": "make a file",
                    "description": "file maker",
                    "background": true,
                    "worktree": "bg"
                }),
            )]),
            Reply::text("started it"),
        ],
    );
    provider.script([
        Reply::calls("b1", "Bash", json!({ "command": "echo made > made.txt" })),
        Reply::text("SUB-MADE-IT"),
    ]);

    let daemon = Daemon::start(&world, &provider, DaemonOptions::new(project.clone())).await?;
    let mut client = daemon.connect().await?;
    let session = client
        .session_create(json!({ "project_root": project.to_string_lossy() }))
        .await?;
    client
        .session_run_turn(&session, "PARENT-MARK make it", "t1", None)
        .await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let task = loop {
        let tasks = client
            .call("session.tasks", json!({ "session_id": session }))
            .await?
            .result
            .unwrap_or_default();
        let done = tasks["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["kind"] == "agent" && t["status"] == "done")
            .cloned();
        if let Some(t) = done {
            break t;
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the background agent never finished: {tasks}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let worktree = project.canonicalize()?.join(".wkts/bg");
    assert!(worktree.join("made.txt").is_file(), "{task}");
    let kept = &task["detail"]["worktree"];
    assert_eq!(kept["path"], worktree.display().to_string(), "{task}");
    assert_eq!(kept["branch"], "agix/worktree-bg", "{task}");
    assert_eq!(kept["holds"], json!(["uncommitted changes"]), "{task}");

    provider.script_when("PARENT-MARK", [Reply::text("noted")]);
    client
        .session_run_turn(&session, "anything new?", "t2", None)
        .await?;
    let last = provider.calls().last().cloned().expect("a call");
    let body = last.body.to_string();
    assert!(body.contains("SUB-MADE-IT"), "{body}");
    assert!(
        body.contains(&format!("<path>{}</path>", worktree.display()))
            && body.contains("<branch>agix/worktree-bg</branch>"),
        "{body}"
    );
    daemon.stop().await;
    Ok(())
}

/// Background sub-agents stopped mid-run come back, on `session.resume`,
/// under their project and where they worked: one given a worktree in that
/// worktree, one without in the project. Once the worktree is gone, its
/// sidechain is refused rather than brought back in the main checkout.
#[tokio::test(flavor = "multi_thread")]
async fn stopped_sub_agents_resume_under_their_project_and_in_their_worktree() -> anyhow::Result<()>
{
    let world = World::new()?;
    let project = world.git_project("bgcut")?;
    world.trust_project(&project)?;
    world.write_project_settings(
        "bgcut",
        &json!({
            "memory": { "enabled": false },
            "permissions": {"allow": ["Agent", "Bash"]}
        }),
    )?;
    let provider = ProviderStub::start().await?;
    let agent = |id: &str, mark: &str, worktree: Option<&str>| {
        let mut input = json!({
            "prompt": format!("{mark} start on it"),
            "description": mark,
            "background": true
        });
        if let Some(name) = worktree {
            input["worktree"] = json!(name);
        }
        Block::tool(id, "Agent", input)
    };
    provider.script_when(
        "PARENT-MARK",
        [
            Reply::Blocks(vec![
                agent("call-1", "WT-MARK", Some("cut")),
                agent("call-2", "PLAIN-MARK", None),
            ]),
            Reply::text("started them"),
        ],
    );
    let slow = || Reply::Delay(Duration::from_secs(30), Box::new(Reply::text("too late")));
    provider.script_when(
        "WT-MARK",
        [
            Reply::calls("w1", "Bash", json!({ "command": "echo wt > wip.txt" })),
            slow(),
        ],
    );
    provider.script_when(
        "PLAIN-MARK",
        [
            Reply::calls("p1", "Bash", json!({ "command": "echo plain > plain.txt" })),
            slow(),
        ],
    );

    let daemon = Daemon::start(&world, &provider, DaemonOptions::new(project.clone())).await?;
    let mut client = daemon.connect().await?;
    let session = client
        .session_create(json!({ "project_root": project.to_string_lossy() }))
        .await?;
    client
        .session_run_turn(&session, "PARENT-MARK start them", "t1", None)
        .await?;

    let root = project.canonicalize()?;
    let worktree = root.join(".wkts/cut");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let running = loop {
        let listed = tasks_of(&mut client, &session).await?;
        let running: Vec<serde_json::Value> = listed["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["kind"] == "agent" && t["status"] == "running")
            .cloned()
            .collect();
        let back_at_the_model = |bash_call: &str| {
            let answered = format!("\"tool_use_id\":\"{bash_call}\"");
            provider
                .calls()
                .iter()
                .any(|call| call.body.to_string().contains(&answered))
        };
        if running.len() == 2 && back_at_the_model("w1") && back_at_the_model("p1") {
            break running;
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the sub-agents never got to work: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let sidechain_of = |mark: &str| {
        running
            .iter()
            .find(|t| t["detail"]["description"] == mark)
            .and_then(|t| t["detail"]["agent_session_id"].as_str())
            .unwrap_or_default()
            .to_string()
    };
    let (in_worktree, plain) = (sidechain_of("WT-MARK"), sidechain_of("PLAIN-MARK"));
    for task in &running {
        client
            .call(
                "session.stopTask",
                json!({ "session_id": session, "task_id": task["task_id"] }),
            )
            .await?;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let listed = tasks_of(&mut client, &session).await?;
        let kept = listed["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|t| t["detail"]["worktree"]["path"] == worktree.display().to_string());
        if kept {
            break;
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the stopped sub-agent's worktree was never recorded: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    for (sidechain, mark, dir, file) in [
        (&in_worktree, "RESUME-WT", &worktree, "wip.txt"),
        (&plain, "RESUME-PLAIN", &root, "plain.txt"),
    ] {
        let resumed = client
            .call("session.resume", json!({ "session_id": sidechain }))
            .await?;
        let report = resumed.result.clone().unwrap_or_default();
        assert_eq!(report["project_trust"], "trusted", "{mark}: {resumed:?}");
        let id = format!("{mark}-pwd");
        provider.script_when(
            mark,
            [
                Reply::calls(
                    &id,
                    "Bash",
                    json!({ "command": format!("pwd -P && cat {file}") }),
                ),
                Reply::text("carried on"),
            ],
        );
        client
            .session_run_turn(sidechain, &format!("{mark} where are you"), mark, None)
            .await?;
        let last = provider.calls().last().cloned().expect("a call");
        let result = last.body["messages"]
            .as_array()
            .and_then(|messages| messages.last())
            .map(|message| message["content"].to_string())
            .unwrap_or_default();
        assert!(
            result.contains(&id) && result.contains(&format!("{}\\n", dir.display())),
            "{mark}: the resumed sub-agent did not work in {}: {result}",
            dir.display()
        );
    }

    client
        .call("session.close", json!({ "session_id": in_worktree }))
        .await?;
    let removed = std::process::Command::new("git")
        .args(["worktree", "remove", "--force"])
        .arg(&worktree)
        .current_dir(&root)
        .output()?;
    assert!(removed.status.success(), "{removed:?}");
    let refused = client
        .call("session.resume", json!({ "session_id": in_worktree }))
        .await?;
    let message = refused
        .error
        .as_ref()
        .map(|e| e.message.clone())
        .unwrap_or_default();
    assert!(
        message.contains("worktree") && message.contains("is gone"),
        "{refused:?}"
    );
    daemon.stop().await;
    Ok(())
}

async fn tasks_of(
    client: &mut rpc_client::DaemonRpcClient,
    session: &str,
) -> anyhow::Result<serde_json::Value> {
    Ok(client
        .call("session.tasks", json!({ "session_id": session }))
        .await?
        .result
        .unwrap_or_default())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_finished_foreground_agent_stays_listed_under_its_parent() -> anyhow::Result<()> {
    let world = World::new()?;
    let project = world.project("fg")?;
    world.write_project_settings(
        "fg",
        &json!({
            "memory": { "enabled": false },
            "permissions": {"allow": ["Agent"]}
        }),
    )?;
    let provider = ProviderStub::start().await?;
    provider.script_when(
        "PARENT-MARK",
        [
            Reply::Blocks(vec![Block::tool(
                "call-1",
                "Agent",
                json!({
                    "prompt": "count the files",
                    "description": "file count",
                    "model": "claude-haiku-4-5"
                }),
            )]),
            Reply::text("it said 42"),
        ],
    );
    provider.script([Reply::text("SUB-RESULT-42")]);

    let daemon = Daemon::start(&world, &provider, DaemonOptions::new(project.clone())).await?;
    let mut client = daemon.connect().await?;
    let session = client
        .session_create(json!({ "project_root": project.to_string_lossy() }))
        .await?;
    client
        .session_run_turn(&session, "PARENT-MARK count", "t1", None)
        .await?;

    let tasks = client
        .call("session.tasks", json!({ "session_id": session }))
        .await?
        .result
        .unwrap_or_default();
    assert_eq!(tasks["active"], json!(true), "{tasks}");
    let agents: Vec<_> = tasks["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["kind"] == "agent")
        .collect();
    assert_eq!(agents.len(), 1, "{tasks}");
    assert_eq!(agents[0]["status"], "done", "{tasks}");
    assert_eq!(agents[0]["detail"]["background"], json!(false), "{tasks}");
    let sub_calls: Vec<_> = provider
        .calls()
        .into_iter()
        .filter(|c| c.model() == "claude-haiku-4-5")
        .collect();
    assert_eq!(sub_calls.len(), 1, "the call's `model` is the sub-agent's");
    assert_eq!(
        agents[0]["usage"]["input_tokens"],
        blackbox::provider::INPUT_TOKENS,
        "{tasks}"
    );

    let children = client
        .call("session.list", json!({ "parent_session_id": session }))
        .await?
        .result
        .unwrap_or_default();
    let children = children["sessions"].as_array().cloned().unwrap_or_default();
    assert_eq!(children.len(), 1, "{children:?}");
    assert_eq!(children[0]["session_kind"], "sidechain", "{children:?}");
    assert_eq!(
        children[0]["session_id"], agents[0]["detail"]["agent_session_id"],
        "the task names its sidechain"
    );
    daemon.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreground_agents_question_comes_through_its_parents_turn() -> anyhow::Result<()> {
    let world = World::new()?;
    let project = world.project("ask-fg")?;
    world.write_project_settings(
        "ask-fg",
        &json!({
            "memory": { "enabled": false },
            "permissions": {"allow": ["Agent"]}
        }),
    )?;
    let provider = ProviderStub::start().await?;
    provider.script_when(
        "PARENT-MARK",
        [
            Reply::Blocks(vec![Block::tool(
                "call-1",
                "Agent",
                json!({ "prompt": "stamp the project", "description": "stamp" }),
            )]),
            Reply::text("the sub-agent stamped it"),
        ],
    );
    provider.script([
        Reply::calls(
            "b-1",
            "Bash",
            json!({ "command": "echo stamped > stamped.txt" }),
        ),
        Reply::text("stamped"),
    ]);

    let daemon = Daemon::start(&world, &provider, DaemonOptions::new(project.clone())).await?;
    let mut client = daemon.connect().await?;
    let session = client
        .session_create(json!({ "project_root": project.to_string_lossy() }))
        .await?;
    let watcher = Watcher::start(&daemon, &session, true).await?;
    client
        .session_run_turn(&session, "PARENT-MARK stamp it", "t1", None)
        .await?;

    let asked: Vec<_> = watcher
        .asked()
        .into_iter()
        .filter(|a| {
            a.prompt["event"]["message"]
                .as_str()
                .is_some_and(|m| m.starts_with("[sub-agent "))
        })
        .collect();
    assert_eq!(asked.len(), 1, "{asked:?}");
    let question = &asked[0];
    assert_eq!(
        question.prompt["turn_id"], "t1",
        "asked inside the parent's turn, so it carries that turn"
    );
    let agent = question
        .tasks
        .iter()
        .find(|t| t["kind"] == "agent")
        .cloned()
        .unwrap_or_default();
    assert_eq!(agent["detail"]["background"], false, "{agent}");
    assert_eq!(agent["status"], "waiting", "{agent}");
    assert_eq!(
        agent["waiting_for"],
        json!([question.prompt["event"]["prompt_id"]])
    );
    let sidechain = agent["detail"]["agent_session_id"]
        .as_str()
        .unwrap_or_default();
    assert!(question.prompt["event"]["message"]
        .as_str()
        .is_some_and(|m| m.starts_with(&format!("[sub-agent {sidechain}]"))));
    assert_eq!(
        std::fs::read_to_string(project.join("stamped.txt"))?,
        "stamped\n",
        "the answered question let the command run"
    );

    let task_id = agent["task_id"].clone();
    watcher
        .wait_for("the agent to finish", Duration::from_secs(10), |e| {
            e["kind"] == "task_finished" && e["task"]["task_id"] == task_id
        })
        .await?;
    let updates: Vec<_> = watcher
        .events("task_updated")
        .into_iter()
        .filter(|f| f["event"]["task"]["task_id"] == task_id)
        .collect();
    let states: Vec<&str> = updates
        .iter()
        .filter_map(|f| f["event"]["task"]["status"].as_str())
        .collect();
    let waited = states.iter().position(|s| *s == "waiting");
    assert!(
        waited.is_some_and(|at| states[at + 1..].contains(&"running")),
        "waiting while asked, running once answered: {states:?}"
    );
    assert!(watcher
        .events("subagent_progress")
        .iter()
        .all(|f| f["event"]["task_id"] == task_id));
    daemon.stop().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agents_directory_created_after_startup_is_used() -> anyhow::Result<()> {
    let world = World::new()?;
    let project = world.project("late-agents")?;
    world.write_project_settings(
        "late-agents",
        &json!({
            "memory": { "enabled": false },
            "permissions": {"allow": ["Agent"]}
        }),
    )?;
    assert!(!project.join(".agix/agents").exists());
    let provider = ProviderStub::start().await?;
    let daemon = Daemon::start(&world, &provider, DaemonOptions::new(project.clone())).await?;
    let mut client = daemon.connect().await?;
    let params = json!({ "project_root": project.to_string_lossy() });
    client.session_create(params.clone()).await?;

    std::fs::create_dir_all(project.join(".agix/agents"))?;
    std::fs::write(
        project.join(".agix/agents/late-reviewer.md"),
        "---\ndescription: reviews what it is shown\n---\nYou are the LATE-REVIEWER-MARK.\n",
    )?;
    provider.script_when("LATE-REVIEWER-MARK", [Reply::text("REVIEW-DONE-7")]);
    provider.script([
        Reply::Blocks(vec![Block::tool(
            "c1",
            "Agent",
            json!({
                "description": "review",
                "prompt": "review the project",
                "subagent_type": "late-reviewer",
            }),
        )]),
        Reply::text("relayed"),
    ]);

    let session = client.session_create(params).await?;
    let events = client
        .session_run_turn(&session, "get a review", "t1", None)
        .await?;
    let agent = events
        .tool_results
        .iter()
        .find(|(name, _, _)| name == "Agent")
        .expect("an Agent result");
    assert!(!agent.2 && agent.1.contains("REVIEW-DONE-7"), "{agent:?}");
    daemon.stop().await;
    Ok(())
}

/// A sub-agent still running owns its sidechain's log: `session.resume` on it
/// is refused, so no second engine in the daemon appends to the same file.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_sub_agents_sidechain_is_not_resumed_beside_it() -> anyhow::Result<()> {
    let world = World::new()?;
    let project = world.project("bglive")?;
    world.write_project_settings(
        "bglive",
        &json!({
            "memory": { "enabled": false },
            "permissions": {"allow": ["Agent"]}
        }),
    )?;
    let provider = ProviderStub::start().await?;
    provider.script_when(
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
    provider.script_when(
        "LIVE-MARK",
        [Reply::Delay(
            Duration::from_secs(30),
            Box::new(Reply::text("too late")),
        )],
    );
    let daemon = Daemon::start(&world, &provider, DaemonOptions::new(project.clone())).await?;
    let mut client = daemon.connect().await?;
    let session = client
        .session_create(json!({ "project_root": project.to_string_lossy() }))
        .await?;
    client
        .session_run_turn(&session, "PARENT-MARK start it", "t1", None)
        .await?;

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let sidechain = loop {
        let listed = tasks_of(&mut client, &session).await?;
        let running = listed["tasks"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|t| t["kind"] == "agent" && t["status"] == "running")
            .and_then(|t| t["detail"]["agent_session_id"].as_str())
            .map(str::to_string);
        let asked = provider
            .calls()
            .iter()
            .any(|c| c.messages_contain("LIVE-MARK"));
        if let (Some(sidechain), true) = (running, asked) {
            break sidechain;
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the sub-agent never started: {listed}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };

    let resumed = client
        .call("session.resume", json!({ "session_id": sidechain }))
        .await?;
    assert!(
        resumed.error.is_some(),
        "a running sub-agent's sidechain was resumed beside it: {resumed:?}"
    );
    daemon.stop().await;
    Ok(())
}
