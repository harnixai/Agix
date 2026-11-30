//! `scene.list` and `commands.list` give each built-in scene, command and
//! skill its description in English and Chinese (`descriptions`), so a host
//! shows the one its interface is in; what a project wrote has none.

use blackbox::{LiveConfig, LiveRun, ProviderStub};
use serde_json::{json, Value};

fn entry<'a>(list: &'a Value, key: &str, field: &str, name: &str) -> &'a Value {
    list[key]
        .as_array()
        .and_then(|a| a.iter().find(|e| e[field] == name))
        .unwrap_or_else(|| panic!("no {name} in {list}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn built_in_entries_carry_both_descriptions_and_a_projects_skill_none() -> anyhow::Result<()>
{
    let stub = ProviderStub::start().await?;
    let mut run = LiveRun::builder("descriptions")
        .config(LiveConfig::for_endpoint(
            &stub.base_url(),
            blackbox::ModelEndpoint::model(&stub),
        ))
        .before_start(|world, project| {
            let name = project.file_name().unwrap().to_string_lossy().into_owned();
            world.write_project_skill(&name, "own-skill", "the project's own skill")?;
            Ok(())
        })
        .start()
        .await?;

    let scenes = run
        .client
        .call("scene.list", json!({}))
        .await?
        .result
        .unwrap();
    let harnix = entry(&scenes, "scenes", "scene", "harnix");
    assert!(
        harnix["descriptions"]["en"]
            .as_str()
            .is_some_and(|d| d.starts_with("Harnix host session")),
        "{harnix}"
    );
    assert_eq!(harnix["descriptions"]["zh-CN"], harnix["description"]);

    let session = run.session().await?;
    let commands = run
        .client
        .call("commands.list", json!({ "session_id": session }))
        .await?
        .result
        .unwrap();
    for (name, zh) in [
        ("help", "列出所有可用的斜杠命令"),
        ("compact", "立即压缩上下文"),
        (
            "simplify",
            "检视改动代码的复用、质量与效率，并修掉发现的问题。",
        ),
    ] {
        let command = entry(&commands, "commands", "name", name);
        assert_eq!(command["descriptions"]["zh-CN"], zh, "{command}");
        assert_eq!(
            command["descriptions"]["en"], command["description"],
            "{command}"
        );
    }
    let own = entry(&commands, "commands", "name", "own-skill");
    assert!(own.get("descriptions").is_none(), "{own}");
    run.finish().await;
    Ok(())
}
