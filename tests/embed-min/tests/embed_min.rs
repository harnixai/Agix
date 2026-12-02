//! The engine with every optional unit left out, embedded the way a host would:
//! `agix` with `default-features = false`, one JSON-RPC stream, a stub model on
//! a local port.
//!
//! This only means something when built alone (`cargo test -p embed-min`):
//! building it together with the rest of the workspace unifies features, and
//! the other members turn the units back on. In such a build the test ends
//! after `daemon.ping` unless `EMBED_MIN_ALONE` is set, which CI sets on the
//! alone run so that a unified build there fails instead of passing empty.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use agix::contracts::credentials::{CredentialSource, Secret};
use agix::embed::{EmbedConfig, Embedded, HostCredentials};
use agix::settings::ProviderConfig;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

const UNITS: &[&str] = &[
    "telemetry",
    "hooks",
    "memory",
    "permissions",
    "coding-tools",
    "schedule",
    "watch",
    "admin-rpc",
    "history-archive",
];
const METHOD_NOT_FOUND: i64 = -32601;
const ANSWER: &str = "EMBED-MIN-DONE";

struct AnyKey;

impl CredentialSource for AnyKey {
    fn api_key(&self, _provider_id: &str, _config: &ProviderConfig) -> Result<Secret, String> {
        Ok(Secret::new("stub-key"))
    }
}

fn event(payload: Value) -> String {
    format!(
        "event: {}\ndata: {payload}\n\n",
        payload["type"].as_str().unwrap()
    )
}

fn sse(blocks: Vec<Value>, stop_reason: &str) -> String {
    let mut out = String::from(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n",
    );
    out.push_str(&event(json!({
        "type": "message_start",
        "message": { "id": "msg_stub", "model": "claude-sonnet-4-6", "role": "assistant",
                     "usage": { "input_tokens": 1, "output_tokens": 0 } }
    })));
    for (index, block) in blocks.iter().enumerate() {
        let (start, delta) = if block["type"] == "tool_use" {
            (
                json!({ "type": "tool_use", "id": block["id"], "name": block["name"], "input": {} }),
                json!({ "type": "input_json_delta", "partial_json": block["input"].to_string() }),
            )
        } else {
            (
                json!({ "type": "text", "text": "" }),
                json!({ "type": "text_delta", "text": block["text"] }),
            )
        };
        out.push_str(&event(
            json!({ "type": "content_block_start", "index": index, "content_block": start }),
        ));
        out.push_str(&event(
            json!({ "type": "content_block_delta", "index": index, "delta": delta }),
        ));
        out.push_str(&event(
            json!({ "type": "content_block_stop", "index": index }),
        ));
    }
    out.push_str(&event(json!({
        "type": "message_delta",
        "delta": { "stop_reason": stop_reason },
        "usage": { "output_tokens": 1 }
    })));
    out.push_str(&event(json!({ "type": "message_stop" })));
    out
}

async fn read_request(sock: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let head_end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let mut chunk = [0u8; 4096];
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_ascii_lowercase();
    let len: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + len {
        let mut chunk = [0u8; 4096];
        let n = sock.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    Some(buf)
}

/// Answers each request with the next reply of the script; returns the port
/// and the request bodies seen.
async fn stub_model(replies: Vec<String>) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let queue = Arc::new(Mutex::new(replies.into_iter()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let (queue, log) = (queue.clone(), log.clone());
            tokio::spawn(async move {
                let Some(request) = read_request(&mut sock).await else {
                    return;
                };
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&request).into_owned());
                let reply = queue.lock().unwrap().next();
                let reply = reply.unwrap_or_else(|| {
                    "HTTP/1.1 500 X\r\ncontent-length: 11\r\nconnection: close\r\n\r\nout of script"
                        .to_string()
                });
                let _ = sock.write_all(reply.as_bytes()).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    (port, seen)
}

struct Wire {
    reader: BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    next_id: u64,
}

impl Wire {
    async fn send(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let frame = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.writer
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
        self.writer.flush().await.unwrap();
        id
    }

    async fn frame(&mut self) -> Value {
        let mut line = String::new();
        let read = tokio::time::timeout(Duration::from_secs(60), self.reader.read_line(&mut line))
            .await
            .expect("no frame in 60s")
            .unwrap();
        assert!(read > 0, "the connection closed");
        serde_json::from_str(line.trim()).unwrap()
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.send(method, params).await;
        loop {
            let frame = self.frame().await;
            if frame.get("id") == Some(&json!(id)) {
                return frame;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_with_a_host_tool_runs_with_every_unit_left_out() {
    let (port, requests) = stub_model(vec![
        sse(
            vec![json!({ "type": "tool_use", "id": "t1", "name": "HostEcho", "input": {} })],
            "tool_use",
        ),
        sse(vec![json!({ "type": "text", "text": ANSWER })], "end_turn"),
    ])
    .await;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let (data, project) = (root.join("data"), root.join("project"));
    std::fs::create_dir_all(&data).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(
        data.join("settings.json"),
        json!({ "providers": [{
            "id": "stub",
            "api": "anthropic",
            "base_url": format!("http://127.0.0.1:{port}/"),
            "tiers": { "strong": "claude-sonnet-4-6" },
            "models": ["claude-sonnet-4-6"]
        }]})
        .to_string(),
    )
    .unwrap();

    let mut config = EmbedConfig::new(&data);
    config.credentials = Some(HostCredentials(Arc::new(AnyKey)));
    config.cwd = Some(project);
    let embedded = Embedded::start(config).await.unwrap();

    let (ours, theirs) = tokio::io::duplex(1 << 20);
    embedded.serve_stream(theirs);
    let (read, write) = tokio::io::split(ours);
    let mut wire = Wire {
        reader: BufReader::new(read),
        writer: write,
        next_id: 1,
    };

    let pong = wire.call("daemon.ping", json!({})).await;
    let modules: Vec<&str> = pong["result"]["modules"]
        .as_array()
        .unwrap_or_else(|| panic!("no modules in {pong}"))
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let present: Vec<&&str> = UNITS.iter().filter(|u| modules.contains(*u)).collect();
    if !present.is_empty() && std::env::var_os("EMBED_MIN_ALONE").is_none() {
        eprintln!(
            "features unified with the workspace ({present:?}); run `cargo test -p embed-min`"
        );
        embedded.shutdown().await;
        return;
    }
    assert!(
        present.is_empty(),
        "units in a minimal build: {present:?} of {modules:?}"
    );

    let created = wire
        .call(
            "session.create",
            json!({ "options": {
                "auto_name": false,
                "host_tools": [{
                    "name": "HostEcho",
                    "description": "Echoes.",
                    "input_schema": { "type": "object", "properties": {} },
                    "read_only": true,
                    "permit": "allow"
                }]
            }}),
        )
        .await;
    let session = created["result"]["session_id"]
        .as_str()
        .unwrap_or_else(|| panic!("no session id: {created}"))
        .to_string();

    let turn = wire
        .send(
            "session.run_turn",
            json!({ "session_id": session, "message": "echo it", "turn_id": "t1" }),
        )
        .await;
    let mut text = String::new();
    let mut answered = false;
    let done = loop {
        let frame = wire.frame().await;
        if frame.get("id") == Some(&json!(turn)) {
            break frame;
        }
        let event = &frame["params"]["event"];
        match event["kind"].as_str() {
            Some("host_tool_call") if !answered => {
                answered = true;
                let reply = wire
                    .call(
                        "session.respondToolCall",
                        json!({
                            "session_id": session,
                            "call_id": event["call_id"],
                            "result": { "content": "echoed" }
                        }),
                    )
                    .await;
                assert!(reply.get("error").is_none(), "{reply}");
            }
            Some("text_delta") | Some("text") => {
                if let Some(t) = event["text"].as_str() {
                    text.push_str(t);
                }
            }
            _ => {}
        }
    };
    assert!(done.get("error").is_none(), "{done}");
    assert!(answered, "the model's tool call never reached the host");
    let finished = done.to_string();
    assert!(
        finished.contains(ANSWER) || text.contains(ANSWER),
        "turn did not end with the scripted text: {done} / {text:?}"
    );
    assert_eq!(requests.lock().unwrap().len(), 2, "one call per round");

    let reply = wire.call("config.get", json!({ "key": "providers" })).await;
    assert_eq!(reply["error"]["code"], METHOD_NOT_FOUND, "{reply}");
    assert_eq!(reply["error"]["data"]["module"], "admin-rpc", "{reply}");

    embedded.shutdown().await;
}
