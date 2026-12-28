use multibot_core::account::{AccountClient, AccountSession};
use multibot_core::sync_store::{SyncedSidebarState, merge_sidebar_state};
use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU16, Ordering},
    },
    thread,
};

pub const ICON: &[u8] =
    include_bytes!("../../../multibot-desktop/src/test_fixtures/favicon-red.png");

/// One recorded request: the request line plus its raw body.
type RecordedRequest = (String, Vec<u8>);

pub struct MockSync {
    pub origin: String,
    pub status: Arc<AtomicU16>,
    pub state: Arc<Mutex<SyncedSidebarState>>,
    pub blobs: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    pub requests: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

impl MockSync {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let status = Arc::new(AtomicU16::new(200));
        let state = Arc::new(Mutex::new(SyncedSidebarState::default()));
        let blobs = Arc::new(Mutex::new(BTreeMap::<String, Vec<u8>>::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let worker = {
            let (status, state, blobs, requests, stop) = (
                status.clone(),
                state.clone(),
                blobs.clone(),
                requests.clone(),
                stop.clone(),
            );
            thread::spawn(move || {
                loop {
                    let (mut stream, _) = listener.accept().unwrap();
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    stream
                        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                        .unwrap();
                    let mut headers = Vec::new();
                    while !headers.ends_with(b"\r\n\r\n") {
                        let mut byte = [0];
                        stream.read_exact(&mut byte).unwrap();
                        headers.push(byte[0]);
                        assert!(headers.len() < 16384);
                    }
                    let headers = String::from_utf8(headers).unwrap().to_ascii_lowercase();
                    assert!(headers.contains("authorization: bearer sync-test-token"));
                    let length: usize = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length: "))
                        .and_then(|length| length.parse().ok())
                        .unwrap_or(0);
                    let mut body = vec![0; length];
                    stream.read_exact(&mut body).unwrap();
                    let first = headers.lines().next().unwrap().to_owned();
                    let parts: Vec<_> = first.split_whitespace().collect();
                    let mut code = status.load(Ordering::SeqCst);
                    let mut response = Vec::new();
                    // 400 stands for an older Worker: it rejects the workspace clock it does not
                    // know and accepts everything else.
                    if code == 400
                        && !String::from_utf8_lossy(&body).contains("workspace_updated_at_ms")
                    {
                        code = 200;
                    }
                    if code == 200 {
                        if parts[1] == "/v1/multibot/sync" {
                            if parts[0] == "put" {
                                assert!(headers.contains("content-type: application/json"));
                                let json = String::from_utf8(body.clone()).unwrap();
                                for forbidden in [
                                    "identity_file",
                                    "PRIVATE KEY",
                                    "secret-passphrase",
                                    "transcript",
                                    "CHAT CONTENT",
                                    "session_titles",
                                    "reactions",
                                ] {
                                    assert!(!json.contains(forbidden), "sync leaked {forbidden}");
                                }
                                let incoming: SyncedSidebarState =
                                    serde_json::from_slice(&body).unwrap();
                                let mut state = state.lock().unwrap();
                                *state = merge_sidebar_state(&state, &incoming);
                            }
                            response = serde_json::to_vec(&*state.lock().unwrap()).unwrap();
                        } else if let Some(hash) = parts[1].strip_prefix("/v1/multibot/favicons/") {
                            if parts[0] == "put" {
                                assert!(headers.contains("content-type: image/png"));
                                multibot_core::favicons::validate_synced_favicon(hash, &body)
                                    .unwrap();
                                blobs.lock().unwrap().insert(hash.into(), body.clone());
                                code = 204;
                            } else if let Some(bytes) = blobs.lock().unwrap().get(hash) {
                                response = bytes.clone();
                            } else {
                                code = 404;
                            }
                        } else {
                            code = 404;
                        }
                    }
                    requests.lock().unwrap().push((first, body));
                    write!(
                        stream,
                        "HTTP/1.1 {code} Result\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        response.len()
                    )
                    .unwrap();
                    stream.write_all(&response).unwrap();
                }
            })
        };
        Self {
            origin,
            status,
            state,
            blobs,
            requests,
            stop,
            worker: Some(worker),
        }
    }

    pub fn client(&self, path: &Path) -> AccountClient {
        let mut client = AccountClient::signed_out(&self.origin, path.to_path_buf()).unwrap();
        client.session = Some(AccountSession {
            email: "sync@example.com".into(),
            access_token: "sync-test-token".into(),
            refresh_token: "sync-test-refresh".into(),
            expires_at_ms: u64::MAX,
        });
        client
    }
}

impl Drop for MockSync {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.origin.trim_start_matches("http://"));
        self.worker.take().unwrap().join().unwrap();
    }
}
