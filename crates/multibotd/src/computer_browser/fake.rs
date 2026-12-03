//! A loopback fake of Chrome's DevTools HTTP + WebSocket endpoints for tests.

use super::ws::{OP_TEXT, accept_key, decode_frame, encode_frame, header, read_head};
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[derive(Default)]
pub(crate) struct FakeState {
    /// `(target_id, url)` in Chrome's tab order.
    pub(crate) pages: Vec<(String, String)>,
    created: usize,
}

pub(crate) struct FakeChrome {
    pub(crate) addr: SocketAddr,
    pub(crate) state: Arc<Mutex<FakeState>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeChrome {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeChrome {
    pub(crate) async fn start(human_tabs: &[&str]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(FakeState {
            pages: human_tabs
                .iter()
                .map(|id| (id.to_string(), "https://human.example/".to_owned()))
                .collect(),
            created: 0,
        }));
        let shared = state.clone();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let state = shared.clone();
                tokio::spawn(async move {
                    let _ = serve(stream, addr, state).await;
                });
            }
        });
        Self { addr, state, task }
    }

    pub(crate) fn page_ids(&self) -> Vec<String> {
        let state = self.state.lock().unwrap();
        state.pages.iter().map(|(id, _)| id.clone()).collect()
    }
}

async fn serve(
    mut stream: TcpStream,
    addr: SocketAddr,
    state: Arc<Mutex<FakeState>>,
) -> anyhow::Result<()> {
    let (head, mut buffer) = read_head(&mut stream).await?;
    if head.starts_with("GET /json/version ") {
        let body = json!({"webSocketDebuggerUrl": format!("ws://{addr}/devtools/browser/fake")})
            .to_string();
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await?;
        return Ok(());
    }
    assert!(head.starts_with("GET /devtools/browser/"));
    assert!(header(&head, "origin").is_none());
    let key = header(&head, "sec-websocket-key").unwrap().to_owned();
    let response = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        accept_key(&key)
    );
    stream.write_all(response.as_bytes()).await?;
    let mut chunk = [0u8; 4096];
    loop {
        while let Some((frame, used)) = decode_frame(&buffer)? {
            buffer.drain(..used);
            let request: Value = serde_json::from_slice(&frame.payload)?;
            let result = respond(&mut state.lock().unwrap(), &request);
            // Unsolicited events must not be confused with responses.
            let event = json!({"method": "Page.loadEventFired", "params": {}}).to_string();
            stream
                .write_all(&encode_frame(OP_TEXT, event.as_bytes(), None))
                .await?;
            let reply = json!({"id": request["id"], "result": result}).to_string();
            stream
                .write_all(&encode_frame(OP_TEXT, reply.as_bytes(), None))
                .await?;
        }
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

fn respond(state: &mut FakeState, request: &Value) -> Value {
    let params = &request["params"];
    let target = params["targetId"].as_str().unwrap_or_default();
    let session = request["sessionId"].as_str().unwrap_or_default();
    match request["method"].as_str().unwrap_or_default() {
        "Target.getTargets" => json!({"targetInfos": state.pages.iter().map(|(id, url)| {
            json!({"targetId": id, "type": "page", "url": url, "title": id})
        }).collect::<Vec<_>>()}),
        "Target.createTarget" => {
            state.created += 1;
            let id = format!("agent-{}", state.created);
            let url = params["url"].as_str().unwrap_or_default().to_owned();
            state.pages.push((id.clone(), url));
            json!({"targetId": id})
        }
        "Target.closeTarget" => {
            state.pages.retain(|(id, _)| id.as_str() != target);
            json!({"success": true})
        }
        "Target.attachToTarget" => json!({"sessionId": target}),
        "Target.activateTarget" => json!({}),
        "Page.navigate" => {
            for (id, url) in &mut state.pages {
                if id.as_str() == session {
                    *url = params["url"].as_str().unwrap_or_default().to_owned();
                }
            }
            json!({"frameId": session})
        }
        "Runtime.evaluate" => json!({"result": {"value": format!(
            "{} on {session}",
            params["expression"].as_str().unwrap_or_default()
        )}}),
        method => panic!("Unexpected CDP method {method}"),
    }
}
