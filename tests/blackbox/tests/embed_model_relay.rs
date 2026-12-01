//! An embedder that relays its model requests (`EmbedConfig.model_network`):
//! a provider written `"auth": "host"` is never asked of the credential
//! source, nor is the engine's own `"default"` provider that such settings
//! leave out of the routing, its requests reach the embedder's network with no credential on
//! them, the embedder adds one and streams the answer back, an interrupted
//! turn drops the embedder's stream, and without a network such a provider
//! does not start.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base::interface::exec::{ExecError, HttpRequest, HttpResponse, HttpStream, Network, Origin};
use blackbox::{Block, ProviderStub, Reply};
use daemon::embed::{EmbedConfig, Embedded, HostCredentials, HostNetwork};
use futures::StreamExt;
use rpc_client::DaemonRpcClient;
use serde_json::json;

/// Forwards to this machine's network with a key of its own added, and
/// keeps what it was handed.
#[derive(Default)]
struct Relay {
    seen: Mutex<Vec<HttpRequest>>,
    dropped: Arc<AtomicBool>,
}

struct OnDrop(Arc<AtomicBool>);

impl Drop for OnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Relay {
    fn keyed(&self, mut req: HttpRequest) -> HttpRequest {
        self.seen.lock().unwrap().push(req.clone());
        req.headers.insert("x-api-key".into(), "relayed-key".into());
        req
    }
}

#[async_trait::async_trait]
impl Network for Relay {
    async fn send(&self, req: HttpRequest, origin: Origin) -> Result<HttpResponse, ExecError> {
        platform::LocalNetwork::default()
            .send(self.keyed(req), origin)
            .await
    }

    async fn open(&self, req: HttpRequest, origin: Origin) -> Result<HttpStream, ExecError> {
        let opened = platform::LocalNetwork::default()
            .open(self.keyed(req), origin)
            .await?;
        let guard = OnDrop(self.dropped.clone());
        let body = opened.body.map(move |chunk| {
            let _held = &guard;
            chunk
        });
        Ok(HttpStream {
            status: opened.status,
            headers: opened.headers,
            body: Box::pin(body),
        })
    }

    fn permits(&self, _host: &str, _origin: Origin) -> bool {
        true
    }
}

/// Every provider id a key was asked for.
#[derive(Clone, Default)]
struct Asked(Arc<Mutex<Vec<String>>>);

impl base::interface::credentials::CredentialSource for Asked {
    fn api_key(
        &self,
        provider_id: &str,
        _config: &base::provider::ProviderConfig,
    ) -> Result<base::interface::credentials::Secret, String> {
        self.0.lock().unwrap().push(provider_id.to_string());
        Ok(base::interface::credentials::Secret::new("asked-key"))
    }
}

struct Root {
    _dir: tempfile::TempDir,
    data: PathBuf,
    project: PathBuf,
}

fn root(stub: &ProviderStub) -> anyhow::Result<Root> {
    let dir = tempfile::tempdir()?;
    let base = dir.path().canonicalize()?;
    let (data, project) = (base.join("data"), base.join("project"));
    for dir in [&data, &project] {
        std::fs::create_dir_all(dir)?;
    }
    let settings = json!({
        "providers": [{
            "id": "a",
            "api": "anthropic",
            "auth": "host",
            "base_url": stub.base_url().as_str(),
            "tiers": {"strong": "claude-sonnet-4-6"},
            "models": ["claude-sonnet-4-6"]
        }],
        "memory": {"enabled": false}
    });
    std::fs::write(data.join("settings.json"), serde_json::to_vec(&settings)?)?;
    Ok(Root {
        _dir: dir,
        data,
        project,
    })
}

fn config(root: &Root, asked: &Asked, relay: Option<Arc<Relay>>) -> EmbedConfig {
    let mut config = EmbedConfig::new(&root.data);
    config.credentials = Some(HostCredentials(Arc::new(asked.clone())));
    config.cwd = Some(root.project.clone());
    config.model_network = relay.map(|r| HostNetwork(r as Arc<dyn Network>));
    config
}

fn connect(embedded: &Embedded) -> DaemonRpcClient {
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    embedded.serve_stream(theirs);
    DaemonRpcClient::with_transport(Box::new(rpc_client::transport::stream(ours, "embed")))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_relayed_provider_streams_through_the_embedders_network_keyless(
) -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let root = root(&stub)?;
    let (asked, relay) = (Asked::default(), Arc::new(Relay::default()));
    let embedded = Embedded::start(config(&root, &asked, Some(relay.clone()))).await?;
    let mut client = connect(&embedded);
    stub.script_when("RELAYED-TURN", [Reply::text("RELAYED-ANSWER")]);
    let session = client
        .session_create(json!({"options": {"auto_name": false}}))
        .await?;
    let events = client
        .session_run_turn(&session, "RELAYED-TURN", "t1", None)
        .await?;
    assert!(events.turn_complete, "{events:?}");
    assert!(events.text.contains("RELAYED-ANSWER"), "{events:?}");

    assert!(
        !asked
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|id| id == "a" || id == "default"),
        "{:?}",
        asked.0.lock().unwrap()
    );
    let seen = relay.seen.lock().unwrap().clone();
    assert!(!seen.is_empty());
    for req in &seen {
        for name in req.headers.keys() {
            let name = name.to_ascii_lowercase();
            assert!(
                !["x-api-key", "authorization"].contains(&name.as_str()),
                "{name} reached the embedder"
            );
        }
    }
    assert!(stub
        .calls()
        .iter()
        .any(|c| c.header("x-api-key") == Some("relayed-key")));
    embedded.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupting_a_relayed_turn_drops_the_embedders_stream() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let root = root(&stub)?;
    let relay = Arc::new(Relay::default());
    let embedded = Embedded::start(config(&root, &Asked::default(), Some(relay.clone()))).await?;
    let mut client = connect(&embedded);
    stub.script_when(
        "RELAYED-STALL",
        [Reply::stalled(
            0,
            Duration::from_secs(60),
            Reply::Blocks(vec![Block::text("first"), Block::text("second")]),
        )],
    );
    let session = client
        .session_create(json!({"options": {"auto_name": false}}))
        .await?;
    client
        .send_request(
            "session.run_turn",
            json!({"session_id": session, "message": "RELAYED-STALL", "turn_id": "t1"}),
        )
        .await?;
    let deadline = Instant::now() + Duration::from_secs(20);
    while relay.seen.lock().unwrap().is_empty() {
        anyhow::ensure!(
            Instant::now() < deadline,
            "the turn never reached the relay"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let interrupted = client
        .call("session.interrupt", json!({"session_id": session}))
        .await?;
    assert!(interrupted.error.is_none(), "{interrupted:?}");
    while !relay.dropped.load(Ordering::SeqCst) {
        anyhow::ensure!(
            Instant::now() < deadline,
            "the embedder's stream outlived the turn"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    embedded.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_relayed_provider_without_a_network_fails_the_start() -> anyhow::Result<()> {
    let stub = ProviderStub::start().await?;
    let root = root(&stub)?;
    let asked = Asked::default();
    match Embedded::start(config(&root, &asked, None)).await {
        Err(e) => assert!(e.to_string().contains("auth: \"host\""), "{e}"),
        Ok(_) => panic!("started with a relayed provider and no network"),
    }
    assert!(asked.0.lock().unwrap().iter().all(|id| id != "a"));
    Ok(())
}
