//! Shared VPS Computer Chrome fallback for `multibotd browser` when no Desktop docked pane is
//! bound. Every session shares one persistent Chrome, so agent-opened tabs are leased per
//! session, capped, evicted oldest-first and reaped when idle. Tabs a person opened are never
//! leased and therefore never closed.
//!
//! The registry lives in a locked JSON file because each `multibotd browser` call is a short
//! process and no daemon may be running. Times are wall-clock milliseconds so they survive
//! across those processes.

#[cfg(test)]
pub(crate) mod fake;
mod ws;

use anyhow::{Context, Result, bail, ensure};
use multibot_proto::{BrowserCommand, BrowserResponse, BrowserTarget, MAX_BROWSER_RESULT_BYTES};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    time::Duration,
};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use ws::{WebSocket, connect_loopback, http_get_json};

pub(crate) const MAX_TABS_PER_SESSION: usize = 3;
pub(crate) const MAX_GLOBAL_AGENT_TABS: usize = 12;
pub(crate) const IDLE_REAP_AFTER: Duration = Duration::from_secs(30 * 60);
const PROBE_TIMEOUT: Duration = Duration::from_millis(250);
const COMMAND_TIMEOUT: Duration = Duration::from_secs(18);
const DEFAULT_CDP_PORT: u16 = 9222;
const NO_TAB: &str = "This session has no tab in VPS Computer Chrome yet; run `multibot-browser navigate <url>` or `multibot-browser new-tab` first";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TabLease {
    pub(crate) target_id: String,
    pub(crate) session_id: String,
    pub(crate) created_at: u64,
    pub(crate) last_used_at: u64,
}

/// Agent-leased tabs plus each session's active tab. An active tab may be a human tab the
/// session activated; it is never added to `leases`, so it is never evicted or reaped.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TabRegistry {
    #[serde(default)]
    leases: Vec<TabLease>,
    #[serde(default)]
    active: BTreeMap<String, String>,
}

impl TabRegistry {
    fn path(home: &Path) -> PathBuf {
        home.join(".multibot/computer-browser-tabs.json")
    }

    fn load(home: &Path) -> Self {
        std::fs::read(Self::path(home))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, home: &Path) -> Result<()> {
        let path = Self::path(home);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension(format!("json.{}", std::process::id()));
        std::fs::write(&temp, serde_json::to_vec(self)?)?;
        std::fs::rename(&temp, &path)?;
        Ok(())
    }

    pub(crate) fn owner(&self, target_id: &str) -> Option<&str> {
        self.leases
            .iter()
            .find(|lease| lease.target_id == target_id)
            .map(|lease| lease.session_id.as_str())
    }

    pub(crate) fn session_count(&self, session_id: &str) -> usize {
        self.leases
            .iter()
            .filter(|lease| lease.session_id == session_id)
            .count()
    }

    pub(crate) fn total(&self) -> usize {
        self.leases.len()
    }

    /// Drops leases and active pointers whose tabs Chrome no longer lists (closed by hand).
    pub(crate) fn reconcile(&mut self, live: &HashSet<String>) {
        self.leases.retain(|lease| live.contains(&lease.target_id));
        self.active.retain(|_, target_id| live.contains(target_id.as_str()));
    }

    /// Removes and returns leased tabs idle for at least [`IDLE_REAP_AFTER`].
    pub(crate) fn reap_idle(&mut self, now: u64) -> Vec<String> {
        let idle = IDLE_REAP_AFTER.as_millis() as u64;
        let reaped: Vec<String> = self
            .leases
            .iter()
            .filter(|lease| now.saturating_sub(lease.last_used_at) >= idle)
            .map(|lease| lease.target_id.clone())
            .collect();
        for target_id in &reaped {
            self.release(target_id);
        }
        reaped
    }

    fn oldest(&self, session_id: Option<&str>) -> Option<String> {
        self.leases
            .iter()
            .filter(|lease| session_id.is_none_or(|session| lease.session_id == session))
            .min_by_key(|lease| (lease.last_used_at, lease.created_at))
            .map(|lease| lease.target_id.clone())
    }

    /// Frees room for one more tab: the session's oldest past its cap, then the globally oldest.
    pub(crate) fn evict_for_new_tab(&mut self, session_id: &str) -> Vec<String> {
        let mut evicted = Vec::new();
        while self.session_count(session_id) >= MAX_TABS_PER_SESSION {
            let Some(target_id) = self.oldest(Some(session_id)) else {
                break;
            };
            self.release(&target_id);
            evicted.push(target_id);
        }
        while self.total() >= MAX_GLOBAL_AGENT_TABS {
            let Some(target_id) = self.oldest(None) else {
                break;
            };
            self.release(&target_id);
            evicted.push(target_id);
        }
        evicted
    }

    pub(crate) fn record(&mut self, session_id: &str, target_id: &str, now: u64) {
        self.leases.push(TabLease {
            target_id: target_id.to_owned(),
            session_id: session_id.to_owned(),
            created_at: now,
            last_used_at: now,
        });
        self.active
            .insert(session_id.to_owned(), target_id.to_owned());
    }

    /// Makes `target_id` the session's active tab and refreshes its lease if it owns one.
    pub(crate) fn select(&mut self, session_id: &str, target_id: &str, now: u64) {
        for lease in &mut self.leases {
            if lease.target_id == target_id && lease.session_id == session_id {
                lease.last_used_at = now;
            }
        }
        self.active
            .insert(session_id.to_owned(), target_id.to_owned());
    }

    pub(crate) fn release(&mut self, target_id: &str) {
        self.leases.retain(|lease| lease.target_id != target_id);
        self.active.retain(|_, active| active.as_str() != target_id);
    }

    pub(crate) fn release_session(&mut self, session_id: &str) -> Vec<String> {
        let released: Vec<String> = self
            .leases
            .iter()
            .filter(|lease| lease.session_id == session_id)
            .map(|lease| lease.target_id.clone())
            .collect();
        self.leases.retain(|lease| lease.session_id != session_id);
        self.active.remove(session_id);
        released
    }

    fn most_recent(&self, session_id: &str) -> Option<String> {
        self.leases
            .iter()
            .filter(|lease| lease.session_id == session_id)
            .max_by_key(|lease| (lease.last_used_at, lease.created_at))
            .map(|lease| lease.target_id.clone())
    }

    /// The leased tab `navigate` reuses; `None` means a new tab must be opened. A human tab the
    /// session activated is never navigated away.
    pub(crate) fn navigate_target(&self, session_id: &str) -> Option<String> {
        self.active
            .get(session_id)
            .filter(|target_id| self.owner(target_id) == Some(session_id))
            .cloned()
            .or_else(|| self.most_recent(session_id))
    }

    /// The tab page commands (eval, text, click, ...) run on.
    pub(crate) fn command_target(&self, session_id: &str) -> Option<String> {
        self.active
            .get(session_id)
            .filter(|target_id| {
                self.owner(target_id)
                    .is_none_or(|owner| owner == session_id)
            })
            .cloned()
            .or_else(|| self.most_recent(session_id))
    }

    pub(crate) fn authorize_close(&self, session_id: &str, target_id: &str) -> Result<()> {
        match self.owner(target_id) {
            Some(owner) if owner == session_id => Ok(()),
            Some(_) => bail!("Tab {target_id} belongs to another session; close only your own tabs"),
            None => bail!(
                "Tab {target_id} was not opened by this session; human-opened tabs are never closed"
            ),
        }
    }
}

/// Accepts only `http://127.0.0.1:<port>` or `http://[::1]:<port>` (optional trailing `/`).
pub(crate) fn parse_loopback_cdp_url(url: &str) -> Result<SocketAddr> {
    let invalid = || {
        format!("MULTIBOT_COMPUTER_CDP_URL must be http://127.0.0.1:<port> or http://[::1]:<port>, got {url:?}")
    };
    let authority = url
        .trim()
        .strip_prefix("http://")
        .with_context(invalid)?;
    let authority = authority.strip_suffix('/').unwrap_or(authority);
    let addr = authority.parse::<SocketAddr>().ok().with_context(invalid)?;
    let loopback = match addr.ip() {
        IpAddr::V4(ip) => ip == Ipv4Addr::LOCALHOST,
        IpAddr::V6(ip) => ip == Ipv6Addr::LOCALHOST,
    };
    ensure!(loopback && addr.port() != 0, invalid());
    Ok(addr)
}

fn validate_ws_path(path: &str) -> Result<()> {
    ensure!(
        path.starts_with("/devtools/browser/")
            && path.bytes().all(|byte| byte.is_ascii_graphic()),
        "Invalid DevTools browser WebSocket path"
    );
    Ok(())
}

/// `DevToolsActivePort`: port on line 1, browser WebSocket path on line 2. The host is always
/// 127.0.0.1, so a tampered file cannot point the fallback off this machine.
pub(crate) fn parse_devtools_active_port(contents: &str) -> Result<CdpEndpoint> {
    let mut lines = contents.lines();
    let port: u16 = lines
        .next()
        .context("Missing DevTools port")?
        .trim()
        .parse()
        .context("Invalid DevTools port")?;
    ensure!(port != 0, "Invalid DevTools port");
    let path = lines.next().context("Missing DevTools path")?.trim();
    validate_ws_path(path)?;
    Ok(CdpEndpoint {
        addr: SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
        ws_path: Some(path.to_owned()),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CdpEndpoint {
    pub(crate) addr: SocketAddr,
    /// `None` asks `/json/version` for the browser WebSocket path.
    pub(crate) ws_path: Option<String>,
}

/// Where to look for the VPS Computer Chrome, in priority order. A set env URL is
/// authoritative: it never falls through to the profile file or the default port.
pub(crate) struct CdpDiscovery {
    pub(crate) env_url: Option<String>,
    pub(crate) port_file: Option<PathBuf>,
    pub(crate) default_addr: Option<SocketAddr>,
}

impl CdpDiscovery {
    pub(crate) fn from_env(home: &Path) -> Self {
        Self {
            env_url: std::env::var("MULTIBOT_COMPUTER_CDP_URL")
                .ok()
                .filter(|url| !url.trim().is_empty()),
            port_file: Some(home.join(".multibot/computer-browser-profile/DevToolsActivePort")),
            default_addr: Some(SocketAddr::from((Ipv4Addr::LOCALHOST, DEFAULT_CDP_PORT))),
        }
    }

    /// Returns the first reachable endpoint, or `None` when no Computer Chrome answers.
    pub(crate) async fn discover(&self) -> Result<Option<CdpEndpoint>> {
        if let Some(url) = &self.env_url {
            let addr = parse_loopback_cdp_url(url)?;
            return Ok(reachable(addr).await.then_some(CdpEndpoint {
                addr,
                ws_path: None,
            }));
        }
        if let Some(file) = &self.port_file
            && let Ok(contents) = std::fs::read_to_string(file)
            && let Ok(endpoint) = parse_devtools_active_port(&contents)
            && reachable(endpoint.addr).await
        {
            return Ok(Some(endpoint));
        }
        if let Some(addr) = self.default_addr
            && reachable(addr).await
        {
            return Ok(Some(CdpEndpoint {
                addr,
                ws_path: None,
            }));
        }
        Ok(None)
    }
}

async fn reachable(addr: SocketAddr) -> bool {
    connect_loopback(addr, PROBE_TIMEOUT).await.is_ok()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Serializes registry read-modify-write across concurrent `multibotd browser` processes.
struct RegistryLock(#[allow(dead_code)] std::fs::File);

impl RegistryLock {
    async fn acquire(home: &Path) -> Result<Self> {
        let directory = home.join(".multibot");
        std::fs::create_dir_all(&directory)?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(directory.join("computer-browser-tabs.lock"))?;
        #[cfg(unix)]
        {
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            // The lock is released when the file closes, including on panic or timeout.
            while unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                ensure!(
                    std::time::Instant::now() < deadline,
                    "VPS Computer Chrome is busy; retry shortly"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        Ok(Self(file))
    }
}

fn validate_url(url: &str) -> Result<()> {
    let lower = url.to_ascii_lowercase();
    let scheme_ok = url == "about:blank"
        || ["http://", "https://"]
            .iter()
            .any(|scheme| lower.starts_with(scheme) && url.len() > scheme.len());
    ensure!(
        scheme_ok && !url.chars().any(|c| c.is_whitespace() || c.is_control()),
        "Only HTTP, HTTPS and about:blank navigation is allowed"
    );
    Ok(())
}

/// Same page-scoped allowlist as the Desktop pane: Target/Browser/IO methods could close or
/// open tabs behind the lease registry's back.
fn validate_raw(method: &str, params: &Value) -> Result<()> {
    ensure!(
        matches!(
            method,
            "Page.navigate"
                | "Page.reload"
                | "Page.captureScreenshot"
                | "Page.getLayoutMetrics"
                | "Runtime.evaluate"
                | "Runtime.callFunctionOn"
                | "Runtime.getProperties"
                | "DOM.getDocument"
                | "DOM.querySelector"
                | "DOM.querySelectorAll"
                | "DOM.getOuterHTML"
                | "DOM.getBoxModel"
                | "DOM.focus"
                | "Input.dispatchMouseEvent"
                | "Input.dispatchKeyEvent"
                | "Input.insertText"
        ),
        "Raw CDP method is not page-scoped or supported"
    );
    ensure!(params.is_object(), "CDP params must be an object");
    ensure!(
        params.get("sessionId").is_none() && params.get("targetId").is_none(),
        "Explicit CDP routing is forbidden"
    );
    if method == "Page.navigate" {
        validate_url(params["url"].as_str().context("Missing navigation URL")?)?;
    }
    Ok(())
}

struct Page {
    target_id: String,
    url: String,
    title: String,
}

struct Cdp {
    socket: WebSocket,
    next_id: u64,
}

impl Cdp {
    async fn connect(endpoint: &CdpEndpoint) -> Result<Self> {
        let path = match &endpoint.ws_path {
            Some(path) => path.clone(),
            None => {
                let version = http_get_json(endpoint.addr, "/json/version").await?;
                let url = version["webSocketDebuggerUrl"]
                    .as_str()
                    .context("Missing DevTools webSocketDebuggerUrl")?;
                // Keep only the path: the host we connect to is the validated loopback address.
                let path = url
                    .find("/devtools/browser/")
                    .map(|start| &url[start..])
                    .context("Unexpected DevTools WebSocket URL")?;
                validate_ws_path(path)?;
                path.to_owned()
            }
        };
        Ok(Self {
            socket: WebSocket::connect(endpoint.addr, &path).await?,
            next_id: 0,
        })
    }

    async fn call(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut request = json!({"id": id, "method": method, "params": params});
        if let Some(session) = session {
            request["sessionId"] = session.into();
        }
        self.socket.send_text(&request.to_string()).await?;
        loop {
            let response: Value = serde_json::from_str(&self.socket.recv_text().await?)?;
            if response["id"].as_u64() != Some(id) {
                continue;
            }
            if let Some(error) = response.get("error") {
                bail!("CDP error: {error}");
            }
            return response.get("result").cloned().context("Missing CDP result");
        }
    }

    async fn attach(&mut self, target_id: &str) -> Result<String> {
        let attached = self
            .call(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
                None,
            )
            .await?;
        Ok(attached["sessionId"]
            .as_str()
            .context("Missing CDP session")?
            .to_owned())
    }

    async fn evaluate(&mut self, expression: &str, session: &str) -> Result<Value> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true, "awaitPromise": true}),
                Some(session),
            )
            .await?;
        if let Some(error) = result.get("exceptionDetails") {
            bail!("JavaScript exception: {error}");
        }
        Ok(result["result"]["value"].clone())
    }

    async fn pages(&mut self) -> Result<Vec<Page>> {
        let targets = self.call("Target.getTargets", json!({}), None).await?;
        Ok(targets["targetInfos"]
            .as_array()
            .context("Missing CDP targets")?
            .iter()
            .filter(|target| target["type"] == "page")
            .filter_map(|target| {
                Some(Page {
                    target_id: target["targetId"].as_str()?.to_owned(),
                    url: target["url"].as_str().unwrap_or_default().to_owned(),
                    title: target["title"].as_str().unwrap_or_default().to_owned(),
                })
            })
            .collect())
    }

    /// Best effort: a tab the user already closed is simply gone.
    async fn close_all(&mut self, target_ids: &[String]) {
        for target_id in target_ids {
            let _ = self
                .call("Target.closeTarget", json!({"targetId": target_id}), None)
                .await;
        }
    }
}

pub(crate) struct ComputerBrowser {
    home: PathBuf,
    endpoint: CdpEndpoint,
}

impl ComputerBrowser {
    pub(crate) fn new(home: &Path, endpoint: CdpEndpoint) -> Self {
        Self {
            home: home.to_owned(),
            endpoint,
        }
    }

    pub(crate) async fn execute(&self, session_id: &str, command: BrowserCommand) -> BrowserResponse {
        let result = tokio::time::timeout(COMMAND_TIMEOUT, self.run(session_id, command)).await;
        let message = match result {
            Ok(Ok(response)) => match serde_json::to_vec(&response) {
                Ok(bytes) if bytes.len() <= MAX_BROWSER_RESULT_BYTES => return response,
                _ => "Browser result exceeds 2 MiB; narrow the query or screenshot clip".to_owned(),
            },
            Ok(Err(error)) => format!("{error:#}"),
            Err(_) => "VPS Computer Chrome command timed out".to_owned(),
        };
        BrowserResponse::Error { message }
    }

    /// How many tabs this session holds, after the same reconcile and reap as any command.
    pub(crate) async fn status(&self, session_id: &str) -> Result<usize> {
        match self.execute(session_id, BrowserCommand::Tabs).await {
            BrowserResponse::Tabs { tabs } => Ok(tabs.iter().filter(|tab| !tab.human).count()),
            BrowserResponse::Error { message } => bail!("{message}"),
            BrowserResponse::Value { .. } => bail!("Unexpected tabs response"),
        }
    }

    /// Closes every tab leased to `session_id`, for archive and stop.
    pub(crate) async fn close_session_tabs(&self, session_id: &str) -> Result<usize> {
        let _lock = RegistryLock::acquire(&self.home).await?;
        let mut registry = TabRegistry::load(&self.home);
        let released = registry.release_session(session_id);
        if released.is_empty() {
            return Ok(0);
        }
        Cdp::connect(&self.endpoint)
            .await?
            .close_all(&released)
            .await;
        registry.save(&self.home)?;
        Ok(released.len())
    }

    async fn run(&self, session_id: &str, command: BrowserCommand) -> Result<BrowserResponse> {
        // One lock across reconcile, reap, evict, create and save keeps caps exact under races.
        let _lock = RegistryLock::acquire(&self.home).await?;
        let mut registry = TabRegistry::load(&self.home);
        let mut cdp = Cdp::connect(&self.endpoint).await?;
        let mut pages = cdp.pages().await?;
        registry.reconcile(&pages.iter().map(|page| page.target_id.clone()).collect());
        let now = now_ms();
        let reaped = registry.reap_idle(now);
        cdp.close_all(&reaped).await;
        pages.retain(|page| !reaped.contains(&page.target_id));
        let result = dispatch(&mut cdp, &mut registry, &pages, session_id, command, now).await;
        registry.save(&self.home)?;
        result
    }
}

/// Archive hook for the daemon: cheap no-op unless this session leased tabs.
pub(crate) async fn close_archived_session_tabs(home: PathBuf, session_id: String) {
    if TabRegistry::load(&home).session_count(&session_id) == 0 {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        if let Ok(Some(endpoint)) = CdpDiscovery::from_env(&home).discover().await {
            let _ = ComputerBrowser::new(&home, endpoint)
                .close_session_tabs(&session_id)
                .await;
        }
    })
    .await;
}

async fn open_tab(
    cdp: &mut Cdp,
    registry: &mut TabRegistry,
    session_id: &str,
    url: &str,
    now: u64,
) -> Result<String> {
    let evicted = registry.evict_for_new_tab(session_id);
    cdp.close_all(&evicted).await;
    let created = cdp
        .call("Target.createTarget", json!({"url": url}), None)
        .await?;
    let target_id = created["targetId"]
        .as_str()
        .context("Missing new tab ID")?
        .to_owned();
    registry.record(session_id, &target_id, now);
    Ok(target_id)
}

/// The session's own tabs plus unleased human tabs (marked `human`); other sessions' tabs
/// stay hidden so agents do not stomp on each other.
fn visible_tabs(registry: &TabRegistry, pages: &[Page], session_id: &str) -> Vec<BrowserTarget> {
    let active = registry.active.get(session_id);
    pages
        .iter()
        .filter_map(|page| {
            let human = match registry.owner(&page.target_id) {
                Some(owner) if owner == session_id => false,
                Some(_) => return None,
                None => true,
            };
            Some(BrowserTarget {
                target_id: page.target_id.clone(),
                url: page.url.clone(),
                title: page.title.clone(),
                active: active == Some(&page.target_id),
                human,
            })
        })
        .collect()
}

async fn attach_command_target(
    cdp: &mut Cdp,
    registry: &mut TabRegistry,
    session_id: &str,
    now: u64,
) -> Result<String> {
    let target_id = registry.command_target(session_id).context(NO_TAB)?;
    registry.select(session_id, &target_id, now);
    cdp.attach(&target_id).await
}

async fn dispatch(
    cdp: &mut Cdp,
    registry: &mut TabRegistry,
    pages: &[Page],
    session_id: &str,
    command: BrowserCommand,
    now: u64,
) -> Result<BrowserResponse> {
    let value = match command {
        BrowserCommand::Tabs => {
            return Ok(BrowserResponse::Tabs {
                tabs: visible_tabs(registry, pages, session_id),
            });
        }
        BrowserCommand::ActivateTab { target_id } => {
            ensure!(
                pages.iter().any(|page| page.target_id == target_id),
                "Tab {target_id} is not open in VPS Computer Chrome"
            );
            if registry
                .owner(&target_id)
                .is_some_and(|owner| owner != session_id)
            {
                bail!("Tab {target_id} belongs to another session");
            }
            registry.select(session_id, &target_id, now);
            let _ = cdp
                .call("Target.activateTarget", json!({"targetId": target_id}), None)
                .await;
            json!({"target_id": target_id})
        }
        BrowserCommand::NewTab { url } => {
            let url = url.unwrap_or_else(|| "about:blank".to_owned());
            validate_url(&url)?;
            let target_id = open_tab(cdp, registry, session_id, &url, now).await?;
            json!({"target_id": target_id, "url": url})
        }
        BrowserCommand::CloseTab { target_id } => {
            registry.authorize_close(session_id, &target_id)?;
            cdp.call("Target.closeTarget", json!({"targetId": target_id}), None)
                .await?;
            registry.release(&target_id);
            json!({"closed": target_id})
        }
        BrowserCommand::Navigate { url } => {
            validate_url(&url)?;
            let target_id = match registry.navigate_target(session_id) {
                Some(target_id) => {
                    let session = cdp.attach(&target_id).await?;
                    let result = cdp
                        .call("Page.navigate", json!({"url": url}), Some(&session))
                        .await?;
                    if let Some(error) = result["errorText"].as_str() {
                        bail!("Navigation failed: {error}");
                    }
                    registry.select(session_id, &target_id, now);
                    target_id
                }
                None => open_tab(cdp, registry, session_id, &url, now).await?,
            };
            json!({"target_id": target_id, "url": url})
        }
        BrowserCommand::Eval { expression } => {
            let session = attach_command_target(cdp, registry, session_id, now).await?;
            cdp.evaluate(&expression, &session).await?
        }
        BrowserCommand::ReadText => {
            let session = attach_command_target(cdp, registry, session_id, now).await?;
            cdp.evaluate("document.body?.innerText ?? ''", &session)
                .await?
        }
        BrowserCommand::Click { selector } => {
            let session = attach_command_target(cdp, registry, session_id, now).await?;
            let selector = serde_json::to_string(&selector)?;
            cdp.evaluate(&format!("(() => {{ const e = document.querySelector({selector}); if (!e) throw new Error('Element not found'); e.click(); return true; }})()"), &session).await?
        }
        BrowserCommand::Type { selector, text } => {
            let session = attach_command_target(cdp, registry, session_id, now).await?;
            let selector = serde_json::to_string(&selector)?;
            let text = serde_json::to_string(&text)?;
            cdp.evaluate(&format!("(() => {{ const e = document.querySelector({selector}); if (!e) throw new Error('Element not found'); e.focus(); if (e.isContentEditable) e.textContent = {text}; else {{ const p = e instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype; const set = Object.getOwnPropertyDescriptor(p, 'value').set; set.call(e, {text}); }} e.dispatchEvent(new InputEvent('input', {{bubbles:true, inputType:'insertText', data:{text}}})); e.dispatchEvent(new Event('change', {{bubbles:true}})); return true; }})()"), &session).await?
        }
        BrowserCommand::Screenshot => {
            let session = attach_command_target(cdp, registry, session_id, now).await?;
            let png = BrowserResponse::Value {
                value: cdp
                    .call(
                        "Page.captureScreenshot",
                        json!({"format": "png", "captureBeyondViewport": false}),
                        Some(&session),
                    )
                    .await?,
            };
            if serde_json::to_vec(&png)?.len() <= MAX_BROWSER_RESULT_BYTES {
                return Ok(png);
            }
            cdp.call(
                "Page.captureScreenshot",
                json!({"format": "jpeg", "quality": 80, "captureBeyondViewport": false}),
                Some(&session),
            )
            .await?
        }
        BrowserCommand::RawCdp { method, params } => {
            validate_raw(&method, &params)?;
            let session = attach_command_target(cdp, registry, session_id, now).await?;
            cdp.call(&method, params, Some(&session)).await?
        }
    };
    Ok(BrowserResponse::Value { value })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry_with(tabs: &[(&str, &str, u64)]) -> TabRegistry {
        let mut registry = TabRegistry::default();
        for (session, target, at) in tabs {
            registry.record(session, target, *at);
        }
        registry
    }

    #[test]
    fn opening_a_fourth_tab_evicts_only_the_sessions_oldest() {
        let mut registry = registry_with(&[
            ("a", "a1", 1),
            ("a", "a2", 2),
            ("a", "a3", 3),
            ("b", "b1", 0),
        ]);
        registry.select("a", "a1", 10);
        assert_eq!(registry.evict_for_new_tab("a"), vec!["a2".to_owned()]);
        registry.record("a", "a4", 11);
        assert_eq!(registry.session_count("a"), MAX_TABS_PER_SESSION);
        assert_eq!(registry.owner("a2"), None);
        assert_eq!(registry.owner("b1"), Some("b"));
        assert_eq!(registry.navigate_target("a"), Some("a4".to_owned()));
    }

    #[test]
    fn opening_a_thirteenth_agent_tab_evicts_the_globally_oldest() {
        let mut registry = TabRegistry::default();
        let mut at = 0;
        for (session, count) in [("s0", 3), ("s1", 3), ("s2", 3), ("s3", 2), ("s4", 1)] {
            for index in 0..count {
                at += 1;
                registry.record(session, &format!("{session}-{index}"), at);
            }
        }
        assert_eq!(registry.total(), MAX_GLOBAL_AGENT_TABS);
        assert_eq!(registry.evict_for_new_tab("s4"), vec!["s0-0".to_owned()]);
        registry.record("s4", "s4-1", at + 1);
        assert_eq!(registry.total(), MAX_GLOBAL_AGENT_TABS);
        assert_eq!(registry.session_count("s0"), 2);
        assert_eq!(registry.session_count("s4"), 2);
    }

    #[test]
    fn idle_reaper_closes_only_idle_leased_tabs_never_human_tabs() {
        let idle = IDLE_REAP_AFTER.as_millis() as u64;
        let now = idle + 5_000;
        let mut registry = registry_with(&[("a", "stale", 5_000), ("a", "fresh", now - 1)]);
        registry.record("b", "edge", now - idle);
        registry.select("c", "human", now - idle - 1);
        assert_eq!(registry.owner("human"), None);
        let mut reaped = registry.reap_idle(now);
        reaped.sort();
        assert_eq!(reaped, vec!["edge".to_owned(), "stale".to_owned()]);
        assert_eq!(registry.owner("fresh"), Some("a"));
        assert_eq!(registry.command_target("c"), Some("human".to_owned()));
        // Even with caps forcing eviction, the human tab is never a candidate.
        let mut evicted = Vec::new();
        for index in 0..MAX_GLOBAL_AGENT_TABS * 2 {
            let session = format!("s{}", index % 7);
            evicted.extend(registry.evict_for_new_tab(&session));
            registry.record(&session, &format!("t{index}"), now + index as u64);
            evicted.extend(registry.reap_idle(now + index as u64));
        }
        assert!(!evicted.iter().any(|id| id == "human"));
        assert!(registry.total() <= MAX_GLOBAL_AGENT_TABS);
        let live: HashSet<String> = ["human", "t20"].map(str::to_owned).into();
        registry.reconcile(&live);
        assert_eq!(registry.total(), 1);
        assert_eq!(registry.command_target("c"), Some("human".to_owned()));
    }

    #[test]
    fn navigate_reuses_the_active_leased_tab_but_never_a_human_tab() {
        let mut registry = TabRegistry::default();
        assert_eq!(registry.navigate_target("a"), None);
        registry.record("a", "a1", 1);
        assert_eq!(registry.navigate_target("a"), Some("a1".to_owned()));
        registry.record("a", "a2", 2);
        registry.select("a", "a1", 3);
        assert_eq!(registry.navigate_target("a"), Some("a1".to_owned()));
        registry.select("a", "human", 4);
        assert_eq!(registry.command_target("a"), Some("human".to_owned()));
        assert_eq!(registry.navigate_target("a"), Some("a1".to_owned()));
        assert_eq!(registry.navigate_target("b"), None);
        assert_eq!(registry.command_target("b"), None);
    }

    #[test]
    fn close_tab_refuses_other_sessions_and_human_tabs() {
        let registry = registry_with(&[("a", "a1", 1), ("b", "b1", 1)]);
        assert!(registry.authorize_close("a", "a1").is_ok());
        assert!(registry.authorize_close("a", "b1").is_err());
        assert!(registry.authorize_close("a", "human").is_err());
    }

    #[test]
    fn registry_survives_a_save_and_load_roundtrip() {
        let home = std::env::temp_dir().join(format!("mb-tabs-{}", std::process::id()));
        let mut registry = registry_with(&[("a", "a1", 1)]);
        registry.select("b", "human", 2);
        registry.save(&home).unwrap();
        assert_eq!(TabRegistry::load(&home), registry);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn cdp_url_and_port_file_accept_only_loopback() {
        for url in [
            "http://example.com:9222",
            "http://10.0.0.5:9222",
            "http://127.0.0.2:9222",
            "http://localhost:9222",
            "https://127.0.0.1:9222",
            "http://user@127.0.0.1:9222",
            "http://127.0.0.1:0",
            "http://127.0.0.1:9222/json",
            "ws://[::1]:9222",
        ] {
            assert!(parse_loopback_cdp_url(url).is_err(), "{url}");
        }
        assert_eq!(
            parse_loopback_cdp_url("http://127.0.0.1:9222/").unwrap(),
            SocketAddr::from((Ipv4Addr::LOCALHOST, 9222))
        );
        assert_eq!(
            parse_loopback_cdp_url("http://[::1]:9333").unwrap(),
            SocketAddr::from((Ipv6Addr::LOCALHOST, 9333))
        );
        let endpoint = parse_devtools_active_port("9333\n/devtools/browser/abc\n").unwrap();
        assert_eq!(endpoint.addr, SocketAddr::from((Ipv4Addr::LOCALHOST, 9333)));
        for contents in ["", "x\n/devtools/browser/a", "9333\n/json\r\nHost: evil"] {
            assert!(parse_devtools_active_port(contents).is_err());
        }
        assert!(validate_url("file:///etc/passwd").is_err());
        assert!(validate_url("javascript:alert(1)").is_err());
        assert!(validate_url("https://").is_err());
        assert!(validate_url("https://example.com").is_ok());
        assert!(validate_url("about:blank").is_ok());
        assert!(validate_raw("Target.closeTarget", &json!({"targetId": "human"})).is_err());
        assert!(validate_raw("Runtime.evaluate", &json!({"expression": "1"})).is_ok());
    }

    #[tokio::test]
    async fn computer_chrome_reuses_caps_and_isolates_tabs_end_to_end() {
        let chrome = fake::FakeChrome::start(&["human-1"]).await;
        let home = std::env::temp_dir().join(format!("mb-computer-{}", std::process::id()));
        let discovery = CdpDiscovery {
            env_url: Some(format!("http://{}", chrome.addr)),
            port_file: None,
            default_addr: None,
        };
        let endpoint = discovery.discover().await.unwrap().unwrap();
        let browser = ComputerBrowser::new(&home, endpoint);
        let navigate = |url: &str| BrowserCommand::Navigate { url: url.into() };
        let value = |response: BrowserResponse| match response {
            BrowserResponse::Value { value } => value,
            other => panic!("{other:?}"),
        };
        let first = value(browser.execute("a", navigate("https://one.example")).await);
        assert_eq!(first["target_id"], "agent-1");
        let second = value(browser.execute("a", navigate("https://two.example")).await);
        assert_eq!(second["target_id"], "agent-1");
        assert_eq!(chrome.page_ids(), ["human-1", "agent-1"]);
        assert_eq!(
            value(
                browser
                    .execute(
                        "a",
                        BrowserCommand::Eval {
                            expression: "1".into()
                        }
                    )
                    .await
            ),
            "1 on agent-1"
        );
        for _ in 0..MAX_TABS_PER_SESSION {
            tokio::time::sleep(Duration::from_millis(2)).await;
            let opened = browser.execute("a", BrowserCommand::NewTab { url: None }).await;
            assert!(matches!(opened, BrowserResponse::Value { .. }), "{opened:?}");
        }
        assert_eq!(
            chrome.page_ids(),
            ["human-1", "agent-2", "agent-3", "agent-4"]
        );
        for (session, target_id) in [("a", "human-1"), ("b", "agent-2")] {
            let refused = browser
                .execute(session, BrowserCommand::CloseTab { target_id: target_id.into() })
                .await;
            assert!(matches!(refused, BrowserResponse::Error { .. }));
        }
        let activate = |target_id: &str| BrowserCommand::ActivateTab {
            target_id: target_id.into(),
        };
        assert!(matches!(
            browser.execute("b", activate("agent-2")).await,
            BrowserResponse::Error { .. }
        ));
        assert!(matches!(
            browser.execute("b", BrowserCommand::ReadText).await,
            BrowserResponse::Error { message } if message.contains("navigate")
        ));
        value(browser.execute("b", activate("human-1")).await);
        assert_eq!(
            value(
                browser
                    .execute(
                        "b",
                        BrowserCommand::Eval {
                            expression: "2".into()
                        }
                    )
                    .await
            ),
            "2 on human-1"
        );
        let BrowserResponse::Tabs { tabs } = browser.execute("b", BrowserCommand::Tabs).await else {
            panic!()
        };
        assert_eq!(tabs.len(), 1);
        assert!(tabs[0].human && tabs[0].active);
        assert_eq!(browser.status("a").await.unwrap(), MAX_TABS_PER_SESSION);
        assert_eq!(browser.status("b").await.unwrap(), 0);
        assert!(matches!(
            browser
                .execute(
                    "a",
                    BrowserCommand::RawCdp {
                        method: "Target.closeTarget".into(),
                        params: json!({"targetId": "human-1"})
                    }
                )
                .await,
            BrowserResponse::Error { .. }
        ));
        assert_eq!(browser.close_session_tabs("a").await.unwrap(), 3);
        assert_eq!(chrome.page_ids(), ["human-1"]);
        std::fs::remove_dir_all(home).unwrap();
    }
}
