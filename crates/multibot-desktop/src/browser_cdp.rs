use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use multibot_core::browser_pane::parse_devtools_active_port;
use multibot_proto::{BrowserCommand, BrowserResponse, BrowserTarget, MAX_BROWSER_RESULT_BYTES};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::{net::TcpStream, sync::Mutex};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

#[derive(Clone)]
pub(crate) struct BrowserController {
    profile: PathBuf,
    active_target: Arc<Mutex<Option<String>>>,
    window_id: Arc<Mutex<Option<i64>>>,
    // Lets a later click find this pane's Chrome window again after a slow first bind.
    bind_nonce: Arc<Mutex<Option<String>>>,
}

impl BrowserController {
    pub(crate) fn new(profile: PathBuf) -> Self {
        Self {
            profile,
            active_target: Arc::new(Mutex::new(None)),
            window_id: Arc::new(Mutex::new(None)),
            bind_nonce: Arc::new(Mutex::new(None)),
        }
    }

    async fn connect(&self) -> Result<Cdp> {
        let contents = tokio::fs::read_to_string(self.profile.join("DevToolsActivePort"))
            .await
            .context("Browser CDP endpoint is not ready")?;
        let (port, path) =
            parse_devtools_active_port(&contents).context("Invalid DevToolsActivePort")?;
        let config = WebSocketConfig::default()
            .max_message_size(Some(4 * 1024 * 1024))
            .max_frame_size(Some(4 * 1024 * 1024));
        // The browser UUID pins this connection to the launched process, not just a reusable port.
        let (socket, _) =
            connect_async_with_config(format!("ws://127.0.0.1:{port}{path}"), Some(config), true)
                .await?;
        Ok(Cdp { socket, next_id: 0 })
    }

    pub(crate) async fn bind_beacon_and_navigate(
        &self,
        nonce: &str,
        target_url: &str,
    ) -> Result<()> {
        ensure!(!nonce.is_empty(), "Missing browser beacon");
        let url = if target_url.trim().is_empty() {
            "about:blank"
        } else {
            target_url
        };
        validate_url(url)?;
        let mut active = self.active_target.lock().await;
        *self.bind_nonce.lock().await = Some(nonce.to_owned());
        // Windows cold starts spend several seconds writing DevToolsActivePort and drawing
        // the beacon, so a click can arrive long after this bind began.
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                if let Ok(mut cdp) = self.connect().await
                    && let Ok(targets) = cdp.call("Target.getTargets", json!({}), None).await
                    && let Some(target) = targets["targetInfos"]
                        .as_array()
                        .and_then(|pages| beacon_target(pages, nonce))
                {
                    let id = target["targetId"]
                        .as_str()
                        .context("Missing beacon target ID")?;
                    let attached = cdp
                        .call(
                            "Target.attachToTarget",
                            json!({"targetId": id, "flatten": true}),
                            None,
                        )
                        .await?;
                    let session = attached["sessionId"]
                        .as_str()
                        .context("Missing CDP session")?;
                    let result = cdp
                        .call("Page.navigate", json!({"url": url}), Some(session))
                        .await?;
                    if let Some(error) = result["errorText"].as_str() {
                        bail!("Navigation failed: {error}");
                    }
                    let window = cdp
                        .call("Browser.getWindowForTarget", json!({"targetId": id}), None)
                        .await?;
                    *self.window_id.lock().await = Some(
                        window["windowId"]
                            .as_i64()
                            .context("Missing browser window ID")?,
                    );
                    *active = Some(id.to_owned());
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        })
        .await
        .context("Could not find this pane's Chrome tab")?
    }

    pub(crate) async fn open_url(&self, url: &str) -> Result<()> {
        validate_url(url)?;
        ensure!(
            crate::external_url::is_http_url(url),
            "Only HTTP and HTTPS links can be opened"
        );
        // Holding this lock is also what makes a click during the initial bind wait for it.
        let mut active = self.active_target.lock().await;
        let mut cdp = self.connect().await?;
        let (window_id, window_pages) = self.ensure_bound_window(&mut cdp).await?;
        let mut visible_id = None;
        if window_pages.len() > 1 {
            for page in &window_pages {
                if let Some(id) = page["targetId"].as_str()
                    && self.page_visible(id).await
                {
                    visible_id = Some(id.to_owned());
                    break;
                }
            }
        }
        let resolved_id = visible_id
            .or_else(|| {
                active.as_ref().filter(|id| {
                    window_pages
                        .iter()
                        .any(|page| page["targetId"].as_str() == Some(id.as_str()))
                })
                .cloned()
            })
            .or_else(|| {
                window_pages
                    .first()?
                    .get("targetId")?
                    .as_str()
                    .map(str::to_owned)
            });
        let current_url = resolved_id
            .as_ref()
            .and_then(|id| {
                window_pages
                    .iter()
                    .find(|page| page["targetId"].as_str() == Some(id.as_str()))
            })
            .and_then(|page| page["url"].as_str())
            .unwrap_or_default();
        if matches!(
            current_url,
            "" | "about:blank" | "chrome://newtab/" | "edge://newtab/"
        ) && let Some(target_id) = resolved_id.clone()
        {
            navigate(&mut cdp, &target_id, url).await?;
            *active = Some(target_id);
            return Ok(());
        }
        if let Some(target_id) = resolved_id.as_ref() {
            // `Target.createTarget` has no window parameter: Windows puts the new tab in the
            // profile's last active window, so make this pane's window that window first.
            let _ = cdp
                .call("Target.activateTarget", json!({"targetId": target_id}), None)
                .await;
        }
        if let Ok(created) = cdp.call("Target.createTarget", json!({"url": url}), None).await
            && let Some(new_id) = created["targetId"].as_str()
        {
            if window_of(&mut cdp, new_id).await == Some(window_id) {
                cdp.call("Target.activateTarget", json!({"targetId": new_id}), None)
                    .await?;
                *active = Some(new_id.to_owned());
                return Ok(());
            }
            // A tab in another window would be invisible to this pane: close it and reuse ours.
            let _ = cdp
                .call("Target.closeTarget", json!({"targetId": new_id}), None)
                .await;
        }
        let target_id = resolved_id.context("No page in this session's browser")?;
        navigate(&mut cdp, &target_id, url).await?;
        *active = Some(target_id);
        Ok(())
    }

    /// Returns this pane's window and its live pages, re-binding when the first bind timed out
    /// or its tab no longer exists. A stale `window_id` or `active_target` must never fail a click.
    async fn ensure_bound_window(&self, cdp: &mut Cdp) -> Result<(i64, Vec<Value>)> {
        let pages = page_targets(cdp).await?;
        if let Some(window_id) = *self.window_id.lock().await {
            let window_pages = pages_in_window(cdp, &pages, window_id).await;
            if !window_pages.is_empty() {
                return Ok((window_id, window_pages));
            }
        }
        let nonce = self.bind_nonce.lock().await.clone().unwrap_or_default();
        if let Some(id) = beacon_target(&pages, &nonce).and_then(|page| page["targetId"].as_str())
            && let Some(window_id) = window_of(cdp, id).await
        {
            *self.window_id.lock().await = Some(window_id);
            return Ok((window_id, pages_in_window(cdp, &pages, window_id).await));
        }
        let mut owners = Vec::with_capacity(pages.len());
        for page in &pages {
            if let Some(id) = page["targetId"].as_str()
                && let Some(owner) = window_of(cdp, id).await
            {
                owners.push(owner);
            }
        }
        // This profile belongs to this pane alone, so a single browser window is this window.
        if let Some(window_id) = owners
            .first()
            .filter(|owner| owners.iter().all(|other| other == *owner))
            .copied()
        {
            *self.window_id.lock().await = Some(window_id);
            return Ok((window_id, pages_in_window(cdp, &pages, window_id).await));
        }
        bail!("This pane's browser tab is not bound yet")
    }

    pub(crate) async fn execute(&self, command: BrowserCommand) -> BrowserResponse {
        let result = tokio::time::timeout(Duration::from_secs(15), self.run(command)).await;
        match result {
            Ok(Ok(response)) => match serde_json::to_vec(&response) {
                Ok(bytes) if bytes.len() <= MAX_BROWSER_RESULT_BYTES => response,
                _ => BrowserResponse::Error {
                    message: "Browser result exceeds 2 MiB; narrow the query or screenshot clip"
                        .into(),
                },
            },
            Ok(Err(error)) => BrowserResponse::Error {
                message: error.to_string(),
            },
            Err(_) => BrowserResponse::Error {
                message: "Browser command timed out".into(),
            },
        }
    }

    async fn page_visible(&self, target_id: &str) -> bool {
        // A separate connection lets a stalled or closed tab time out without poisoning the command.
        tokio::time::timeout(Duration::from_millis(500), async {
            let mut cdp = self.connect().await?;
            let attached = cdp
                .call(
                    "Target.attachToTarget",
                    json!({"targetId": target_id, "flatten": true}),
                    None,
                )
                .await?;
            let session = attached["sessionId"]
                .as_str()
                .context("Missing CDP session")?;
            let visible = cdp
                .evaluate("document.visibilityState === 'visible'", session)
                .await;
            let _ = cdp
                .call(
                    "Target.detachFromTarget",
                    json!({"sessionId": session}),
                    None,
                )
                .await;
            visible
        })
        .await
        .is_ok_and(|result| result.is_ok_and(|value| value == true))
    }

    async fn run(&self, command: BrowserCommand) -> Result<BrowserResponse> {
        // Serializing requests also makes tab activation deterministic for this pane only.
        let mut active = self.active_target.lock().await;
        let mut cdp = self.connect().await?;
        let (window_id, window_pages) = self.ensure_bound_window(&mut cdp).await?;
        let mut resolved_active_id = None;
        if window_pages.len() > 1 {
            for page in &window_pages {
                if let Some(id) = page["targetId"].as_str()
                    && self.page_visible(id).await
                {
                    resolved_active_id = Some(id.to_owned());
                    break;
                }
            }
        }
        let resolved_active_id = resolved_active_id
            .or_else(|| {
                active
                    .as_ref()
                    .filter(|id| {
                        window_pages
                            .iter()
                            .any(|page| page["targetId"].as_str() == Some(id.as_str()))
                    })
                    .cloned()
            })
            .or_else(|| {
                window_pages
                    .first()?
                    .get("targetId")?
                    .as_str()
                    .map(str::to_owned)
            });
        let tabs: Vec<BrowserTarget> = window_pages
            .iter()
            .filter_map(|p| {
                Some(BrowserTarget {
                    target_id: p["targetId"].as_str()?.into(),
                    url: p["url"].as_str().unwrap_or_default().into(),
                    title: p["title"].as_str().unwrap_or_default().into(),
                    active: p["targetId"].as_str() == resolved_active_id.as_deref(),
                    human: false,
                })
            })
            .collect();
        if matches!(command, BrowserCommand::Tabs) {
            return Ok(BrowserResponse::Tabs { tabs });
        }
        if let BrowserCommand::ActivateTab { target_id } = &command {
            ensure!(
                tabs.iter().any(|tab| tab.target_id == *target_id),
                "Target does not belong to this session's browser"
            );
            cdp.call(
                "Target.activateTarget",
                json!({"targetId": target_id}),
                None,
            )
            .await?;
            *active = Some(target_id.clone());
            return Ok(BrowserResponse::Value {
                value: json!({"target_id": target_id}),
            });
        }
        if let BrowserCommand::NewTab { url } = &command {
            let url = url.as_deref().unwrap_or("about:blank");
            validate_url(url)?;
            if let Some(target_id) = resolved_active_id.as_ref() {
                // `Target.createTarget` opens in the last active window, so focus this pane's first.
                let _ = cdp
                    .call("Target.activateTarget", json!({"targetId": target_id}), None)
                    .await;
            }
            let created = cdp
                .call("Target.createTarget", json!({"url": url}), None)
                .await?;
            let new_id = created["targetId"]
                .as_str()
                .context("Missing new tab ID")?
                .to_owned();
            if window_of(&mut cdp, &new_id).await != Some(window_id) {
                let _ = cdp
                    .call("Target.closeTarget", json!({"targetId": new_id}), None)
                    .await;
                bail!("The new tab opened outside this session's browser window");
            }
            cdp.call("Target.activateTarget", json!({"targetId": new_id}), None)
                .await?;
            *active = Some(new_id.clone());
            return Ok(BrowserResponse::Value {
                value: json!({"target_id": new_id}),
            });
        }
        if let BrowserCommand::CloseTab { target_id } = &command {
            ensure!(
                tabs.iter().any(|tab| tab.target_id == *target_id),
                "Target does not belong to this session's browser"
            );
            // Closing the last tab would close the docked pane's whole window.
            ensure!(
                tabs.len() > 1,
                "Cannot close the last tab of the docked browser pane"
            );
            cdp.call("Target.closeTarget", json!({"targetId": target_id}), None)
                .await?;
            if active.as_deref() == Some(target_id.as_str()) {
                *active = None;
            }
            return Ok(BrowserResponse::Value {
                value: json!({"closed": target_id}),
            });
        }
        let target_id = resolved_active_id.context("No page in this session's browser")?;
        *active = Some(target_id.clone());
        let attached = cdp
            .call(
                "Target.attachToTarget",
                json!({"targetId": target_id, "flatten": true}),
                None,
            )
            .await?;
        let session = attached["sessionId"]
            .as_str()
            .context("Missing CDP session")?;
        let value = match command {
            BrowserCommand::Navigate { url } => {
                validate_url(&url)?;
                let result = cdp
                    .call("Page.navigate", json!({"url": url}), Some(session))
                    .await?;
                if let Some(error) = result["errorText"].as_str() {
                    bail!("Navigation failed: {error}");
                }
                result
            }
            BrowserCommand::Eval { expression } => cdp.evaluate(&expression, session).await?,
            BrowserCommand::ReadText => {
                cdp.evaluate("document.body?.innerText ?? ''", session)
                    .await?
            }
            BrowserCommand::Click { selector } => {
                let selector = serde_json::to_string(&selector)?;
                cdp.evaluate(&format!("(() => {{ const e = document.querySelector({selector}); if (!e) throw new Error('Element not found'); e.click(); return true; }})()"), session).await?
            }
            BrowserCommand::Type { selector, text } => {
                let selector = serde_json::to_string(&selector)?;
                let text = serde_json::to_string(&text)?;
                cdp.evaluate(&format!("(() => {{ const e = document.querySelector({selector}); if (!e) throw new Error('Element not found'); e.focus(); if (e.isContentEditable) e.textContent = {text}; else {{ const p = e instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype; const set = Object.getOwnPropertyDescriptor(p, 'value').set; set.call(e, {text}); }} e.dispatchEvent(new InputEvent('input', {{bubbles:true, inputType:'insertText', data:{text}}})); e.dispatchEvent(new Event('change', {{bubbles:true}})); return true; }})()"), session).await?
            }
            BrowserCommand::Screenshot => {
                let response = BrowserResponse::Value {
                    value: cdp
                        .call(
                            "Page.captureScreenshot",
                            json!({"format":"png", "captureBeyondViewport":false}),
                            Some(session),
                        )
                        .await?,
                };
                if serde_json::to_vec(&response)?.len() <= MAX_BROWSER_RESULT_BYTES {
                    return Ok(response);
                }
                cdp.call(
                    "Page.captureScreenshot",
                    json!({"format":"jpeg", "quality":80, "captureBeyondViewport":false}),
                    Some(session),
                )
                .await?
            }
            BrowserCommand::RawCdp { method, params } => {
                validate_raw(&method, &params)?;
                cdp.call(&method, params, Some(session)).await?
            }
            BrowserCommand::Tabs
            | BrowserCommand::ActivateTab { .. }
            | BrowserCommand::NewTab { .. }
            | BrowserCommand::CloseTab { .. } => unreachable!(),
        };
        Ok(BrowserResponse::Value { value })
    }
}

/// CDP `Target.getTargets` reduced to real pages, never workers or browser internals.
async fn page_targets(cdp: &mut Cdp) -> Result<Vec<Value>> {
    let targets = cdp.call("Target.getTargets", json!({}), None).await?;
    let pages = targets["targetInfos"]
        .as_array()
        .context("Missing CDP targets")?;
    Ok(pages
        .iter()
        .filter(|page| page["type"] == "page")
        .cloned()
        .collect())
}

async fn window_of(cdp: &mut Cdp, target_id: &str) -> Option<i64> {
    cdp.call(
        "Browser.getWindowForTarget",
        json!({"targetId": target_id}),
        None,
    )
    .await
    .ok()
    .and_then(|window| window["windowId"].as_i64())
}

async fn pages_in_window(cdp: &mut Cdp, pages: &[Value], window_id: i64) -> Vec<Value> {
    let mut window_pages = Vec::new();
    for page in pages {
        let Some(id) = page["targetId"].as_str() else {
            continue;
        };
        if window_of(cdp, id).await == Some(window_id) {
            window_pages.push(page.clone());
        }
    }
    window_pages
}

async fn navigate(cdp: &mut Cdp, target_id: &str, url: &str) -> Result<()> {
    let attached = cdp
        .call(
            "Target.attachToTarget",
            json!({"targetId": target_id, "flatten": true}),
            None,
        )
        .await?;
    let session = attached["sessionId"]
        .as_str()
        .context("Missing CDP session")?;
    let result = cdp
        .call("Page.navigate", json!({"url": url}), Some(session))
        .await?;
    if let Some(error) = result["errorText"].as_str() {
        bail!("Navigation failed: {error}");
    }
    Ok(())
}

fn beacon_target<'a>(pages: &'a [Value], nonce: &str) -> Option<&'a Value> {
    if nonce.is_empty() {
        return None;
    }
    pages.iter().find(|page| {
        page["type"] == "page"
            && page["targetId"].is_string()
            && ["title", "url"].iter().any(|key| {
                page[*key]
                    .as_str()
                    .is_some_and(|value| value.contains(nonce))
            })
    })
}

fn validate_url(url: &str) -> Result<()> {
    ensure!(
        url == "about:blank"
            || url::Url::parse(url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")),
        "Only HTTP, HTTPS and about:blank navigation is allowed"
    );
    Ok(())
}

fn validate_raw(method: &str, params: &Value) -> Result<()> {
    // Browser/Target/IO commands can escape the attached page. Never forward them.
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

struct Cdp {
    socket: WebSocketStream<MaybeTlsStream<TcpStream>>,
    next_id: u64,
}

impl Cdp {
    async fn call(&mut self, method: &str, params: Value, session: Option<&str>) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        let mut request = json!({"id":id, "method":method, "params":params});
        if let Some(session) = session {
            request["sessionId"] = session.into();
        }
        self.socket
            .send(Message::Text(request.to_string().into()))
            .await?;
        while let Some(message) = self.socket.next().await {
            match message? {
                Message::Text(text) => {
                    let response: Value = serde_json::from_str(&text)?;
                    if response["id"].as_u64() != Some(id) {
                        continue;
                    }
                    if let Some(error) = response.get("error") {
                        bail!("CDP error: {error}");
                    }
                    return response
                        .get("result")
                        .cloned()
                        .context("Missing CDP result");
                }
                Message::Ping(data) => self.socket.send(Message::Pong(data)).await?,
                Message::Close(_) => break,
                _ => {}
            }
        }
        bail!("Browser CDP connection closed")
    }

    async fn evaluate(&mut self, expression: &str, session: &str) -> Result<Value> {
        let result = self
            .call(
                "Runtime.evaluate",
                json!({"expression":expression, "returnByValue":true, "awaitPromise":true}),
                Some(session),
            )
            .await?;
        if let Some(error) = result.get("exceptionDetails") {
            bail!("JavaScript exception: {error}");
        }
        Ok(result["result"]["value"].clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn beacon_matches_only_its_page_target() {
        let pages = vec![
            json!({"targetId":"worker", "type":"service_worker", "title":"MBPANE-a"}),
            json!({"targetId":"other", "type":"page", "title":"MBPANE-b"}),
            json!({"targetId":"ours", "type":"page", "title":"MBPANE-a - Chrome"}),
        ];
        assert_eq!(
            beacon_target(&pages, "MBPANE-a").unwrap()["targetId"],
            "ours"
        );
        assert!(beacon_target(&pages, "").is_none());
        assert!(beacon_target(&pages, "MBPANE-c").is_none());
        assert!(beacon_target(&[json!({"targetId":"url", "type":"page", "url":"data:text/html,<title>MBPANE-a</title>"})], "MBPANE-a").is_some());
    }

    #[tokio::test]
    async fn loopback_cdp_commands_and_target_isolation() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = std::env::temp_dir().join(format!("multibot-cdp-{}-{port}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("DevToolsActivePort"),
            format!("{port}\n/devtools/browser/test-a\n"),
        )
        .unwrap();
        let server = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        let req: Value = serde_json::from_str(&text).unwrap();
                        let method = req["method"].as_str().unwrap();
                        let result = match method {
                            "Target.getTargets" => {
                                json!({"targetInfos":[{"targetId":"page-b","type":"page","url":"about:blank","title":"Other chat"},{"targetId":"page-a","type":"page","url":"about:blank","title":"MBPANE-test"}]})
                            }
                            "Browser.getWindowForTarget" => {
                                json!({"windowId": if req["params"]["targetId"] == "page-a" { 1 } else { 2 }})
                            }
                            "Target.attachToTarget" => {
                                assert_eq!(req["params"]["targetId"], "page-a");
                                json!({"sessionId":"attached-a"})
                            }
                            "Page.navigate" => {
                                assert_eq!(req["sessionId"], "attached-a");
                                assert_eq!(req["params"]["url"], "https://example.com");
                                json!({"frameId":"frame-a"})
                            }
                            "Runtime.evaluate" => {
                                assert_ne!(
                                    req["params"]["expression"],
                                    "document.visibilityState === 'visible'"
                                );
                                assert_eq!(req["sessionId"], "attached-a");
                                let value = if req["params"]["expression"] == "1 + 1" {
                                    json!(2)
                                } else {
                                    json!("Hello from page A")
                                };
                                json!({"result":{"value":value}})
                            }
                            "Page.captureScreenshot" => {
                                assert_eq!(req["sessionId"], "attached-a");
                                json!({"data":"iVBORw0KGgo="})
                            }
                            _ => panic!("Unexpected method {method}"),
                        };
                        // Unsolicited events must not be confused with responses.
                        ws.send(Message::Text(
                            json!({"method":"Page.loadEventFired","params":{}})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                        ws.send(Message::Text(
                            json!({"id":req["id"],"result":result}).to_string().into(),
                        ))
                        .await
                        .unwrap();
                    }
                });
            }
        });
        let controller = BrowserController::new(dir.clone());
        controller
            .bind_beacon_and_navigate("MBPANE-test", "https://example.com")
            .await
            .unwrap();
        assert_eq!(
            controller.execute(BrowserCommand::Tabs).await,
            BrowserResponse::Tabs {
                tabs: vec![BrowserTarget {
                    target_id: "page-a".into(),
                    url: "about:blank".into(),
                    title: "MBPANE-test".into(),
                    active: true,
                    human: false,
                }]
            }
        );
        assert_eq!(
            controller
                .execute(BrowserCommand::Navigate {
                    url: "https://example.com".into()
                })
                .await,
            BrowserResponse::Value {
                value: json!({"frameId":"frame-a"})
            }
        );
        assert_eq!(
            controller
                .execute(BrowserCommand::Eval {
                    expression: "1 + 1".into()
                })
                .await,
            BrowserResponse::Value { value: json!(2) }
        );
        assert_eq!(
            controller.execute(BrowserCommand::ReadText).await,
            BrowserResponse::Value {
                value: json!("Hello from page A")
            }
        );
        assert_eq!(
            controller.execute(BrowserCommand::Screenshot).await,
            BrowserResponse::Value {
                value: json!({"data":"iVBORw0KGgo="})
            }
        );
        assert!(matches!(
            controller
                .execute(BrowserCommand::ActivateTab {
                    target_id: "page-b".into()
                })
                .await,
            BrowserResponse::Error { .. }
        ));
        assert!(matches!(
            controller
                .execute(BrowserCommand::RawCdp {
                    method: "Target.activateTarget".into(),
                    params: json!({"targetId":"page-b"})
                })
                .await,
            BrowserResponse::Error { .. }
        ));
        // Another window's tab and the pane's last tab are both off limits for close-tab.
        for target_id in ["page-b", "page-a"] {
            assert!(matches!(
                controller
                    .execute(BrowserCommand::CloseTab {
                        target_id: target_id.into()
                    })
                    .await,
                BrowserResponse::Error { .. }
            ));
        }
        server.abort();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn visible_tabs_override_cached_targets_and_oversized_png_retries_as_jpeg() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("DevToolsActivePort"),
            format!("{port}\n/devtools/browser/visible\n"),
        )
        .unwrap();
        let visible = Arc::new(Mutex::new("page-b".to_owned()));
        let oversized_png = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server_visible = visible.clone();
        let server_oversized = oversized_png.clone();
        let server = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let visible = server_visible.clone();
                let oversized_png = server_oversized.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        let req: Value = serde_json::from_str(&text).unwrap();
                        let method = req["method"].as_str().unwrap();
                        let mut response = match method {
                            "Target.getTargets" => json!({"result":{"targetInfos":[
                                {"targetId":"page-a","type":"page"},
                                {"targetId":"page-error","type":"page"},
                                {"targetId":"page-slow","type":"page"},
                                {"targetId":"page-b","type":"page"},
                                {"targetId":"outside","type":"page"}
                            ]}}),
                            "Browser.getWindowForTarget" => {
                                json!({"result":{"windowId":if req["params"]["targetId"] == "outside" { 2 } else { 1 }}})
                            }
                            "Target.attachToTarget" => {
                                assert_ne!(req["params"]["targetId"], "outside");
                                assert_eq!(req["params"]["flatten"], true);
                                json!({"result":{"sessionId":req["params"]["targetId"]}})
                            }
                            "Target.detachFromTarget" => json!({"result":{}}),
                            "Runtime.evaluate"
                                if req["params"]["expression"]
                                    == "document.visibilityState === 'visible'" =>
                            {
                                match req["sessionId"].as_str().unwrap() {
                                    "page-error" => json!({"error":{"message":"tab closed"}}),
                                    "page-slow" => continue,
                                    id => {
                                        json!({"result":{"result":{"value":id == *visible.lock().await}}})
                                    }
                                }
                            }
                            "Runtime.evaluate" => {
                                let expected = visible.lock().await;
                                let expected = if expected.is_empty() {
                                    "page-a"
                                } else {
                                    &expected
                                };
                                assert_eq!(req["sessionId"], expected);
                                json!({"result":{"result":{"value":expected}}})
                            }
                            "Page.captureScreenshot" => {
                                let expected = visible.lock().await;
                                assert_eq!(req["sessionId"], expected.as_str());
                                assert_eq!(req["params"]["captureBeyondViewport"], false);
                                match req["params"]["format"].as_str().unwrap() {
                                    "png" => {
                                        json!({"result":{"data":if oversized_png.load(std::sync::atomic::Ordering::Relaxed) { "A".repeat(MAX_BROWSER_RESULT_BYTES) } else { "png".into() }}})
                                    }
                                    "jpeg" => {
                                        assert!(
                                            oversized_png
                                                .load(std::sync::atomic::Ordering::Relaxed)
                                        );
                                        assert_eq!(req["params"]["quality"], 80);
                                        json!({"result":{"data":"jpeg"}})
                                    }
                                    format => panic!("Unexpected screenshot format {format}"),
                                }
                            }
                            _ => panic!("Unexpected CDP method {method}"),
                        };
                        response["id"] = req["id"].clone();
                        ws.send(Message::Text(response.to_string().into()))
                            .await
                            .unwrap();
                    }
                });
            }
        });
        let controller = BrowserController::new(dir.path().to_owned());
        *controller.window_id.lock().await = Some(1);
        // Changing visibility simulates clicking Chrome's own tabs, without ActivateTab.
        for id in ["page-b", "page-a"] {
            *visible.lock().await = id.into();
            for command in [
                BrowserCommand::Tabs,
                BrowserCommand::ReadText,
                BrowserCommand::Eval {
                    expression: "location.href".into(),
                },
                BrowserCommand::Screenshot,
            ] {
                *controller.active_target.lock().await =
                    Some(if id == "page-b" { "page-a" } else { "page-b" }.into());
                let response = controller.execute(command.clone()).await;
                match command {
                    BrowserCommand::Tabs => {
                        let BrowserResponse::Tabs { tabs } = response else {
                            panic!("{response:?}")
                        };
                        assert_eq!(tabs.len(), 4);
                        let active: Vec<_> = tabs
                            .iter()
                            .filter(|tab| tab.active)
                            .map(|tab| tab.target_id.as_str())
                            .collect();
                        assert_eq!(active, [id]);
                    }
                    BrowserCommand::Screenshot => assert_eq!(
                        response,
                        BrowserResponse::Value {
                            value: json!({"data":"png"})
                        }
                    ),
                    _ => assert_eq!(response, BrowserResponse::Value { value: json!(id) }),
                }
            }
        }
        oversized_png.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            controller.execute(BrowserCommand::Screenshot).await,
            BrowserResponse::Value {
                value: json!({"data":"jpeg"})
            }
        );
        *visible.lock().await = String::new();
        *controller.active_target.lock().await = Some("page-a".into());
        assert_eq!(
            controller.execute(BrowserCommand::ReadText).await,
            BrowserResponse::Value {
                value: json!("page-a")
            }
        );
        *controller.active_target.lock().await = Some("closed-tab".into());
        assert_eq!(
            controller.execute(BrowserCommand::ReadText).await,
            BrowserResponse::Value {
                value: json!("page-a")
            }
        );
        assert_eq!(
            controller.active_target.lock().await.as_deref(),
            Some("page-a")
        );
        server.abort();
    }

    #[tokio::test]
    async fn open_url_rejects_non_web_urls_before_connecting() {
        let dir = tempfile::tempdir().unwrap();
        let controller = BrowserController::new(dir.path().to_owned());
        for url in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "chrome://settings",
            "data:text/html,hello",
            "about:blank",
            "https:example.com",
        ] {
            let error = controller.open_url(url).await.unwrap_err();
            assert!(error.to_string().starts_with("Only HTTP"), "{url}: {error}");
        }
    }

    /// Scripted CDP endpoint: answers each request from the script in order and records what the
    /// pane asked for. A pane opens extra connections for visibility probes, so it keeps
    /// accepting connections.
    struct ScriptedPane {
        _dir: tempfile::TempDir,
        controller: BrowserController,
        received: Arc<Mutex<Vec<Value>>>,
    }

    async fn scripted_pane(responses: Vec<Value>) -> ScriptedPane {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("DevToolsActivePort"),
            format!("{port}\n/devtools/browser/test-open\n"),
        )
        .unwrap();
        let controller = BrowserController::new(dir.path().to_owned());
        let responses = Arc::new(Mutex::new(responses));
        let received = Arc::new(Mutex::new(Vec::new()));
        let server_received = received.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let responses = responses.clone();
                let received = server_received.clone();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                    while let Some(Ok(Message::Text(text))) = ws.next().await {
                        let mut request: Value = serde_json::from_str(&text).unwrap();
                        let id = request.as_object_mut().unwrap().remove("id").unwrap();
                        received.lock().await.push(request);
                        let mut response = {
                            let mut queue = responses.lock().await;
                            if queue.is_empty() {
                                json!({"error":{"message":"unscripted CDP call"}})
                            } else {
                                queue.remove(0)
                            }
                        };
                        response["id"] = id;
                        ws.send(Message::Text(response.to_string().into()))
                            .await
                            .unwrap();
                    }
                });
            }
        });
        ScriptedPane {
            _dir: dir,
            controller,
            received,
        }
    }

    fn get_targets(urls: Value) -> Value {
        json!({"result":{"targetInfos":urls}})
    }

    fn window_of(window_id: i64) -> Value {
        json!({"result":{"windowId":window_id}})
    }

    #[tokio::test]
    async fn open_url_reuses_blank_tabs_preserves_pages_and_falls_back() {
        let url = "https://example.com/clicked?x=1&y=2";
        for (current_url, create_fails) in [
            ("about:blank", false),
            ("", false),
            ("chrome://newtab/", false),
            ("edge://newtab/", false),
            ("https://existing.example", false),
            ("https://existing.example", true),
        ] {
            let blank = matches!(
                current_url,
                "" | "about:blank" | "chrome://newtab/" | "edge://newtab/"
            );
            let mut responses = vec![
                get_targets(json!([{"targetId":"page-a","type":"page","url":current_url}])),
                window_of(7),
            ];
            let mut expected = vec![
                json!({"method":"Target.getTargets","params":{}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"page-a"}}),
            ];
            if blank {
                responses.extend([
                    json!({"result":{"sessionId":"attached-a"}}),
                    json!({"result":{"frameId":"frame-a"}}),
                ]);
                expected.extend([
                    json!({"method":"Target.attachToTarget","params":{"targetId":"page-a","flatten":true}}),
                    json!({"method":"Page.navigate","params":{"url":url},"sessionId":"attached-a"}),
                ]);
            } else {
                expected.push(json!({"method":"Target.activateTarget","params":{"targetId":"page-a"}}));
                responses.push(json!({"result":{}}));
                expected.push(json!({"method":"Target.createTarget","params":{"url":url}}));
                if create_fails {
                    responses.push(json!({"error":{"message":"no tab available"}}));
                    responses.extend([
                        json!({"result":{"sessionId":"attached-a"}}),
                        json!({"result":{"frameId":"frame-a"}}),
                    ]);
                    expected.extend([
                        json!({"method":"Target.attachToTarget","params":{"targetId":"page-a","flatten":true}}),
                        json!({"method":"Page.navigate","params":{"url":url},"sessionId":"attached-a"}),
                    ]);
                } else {
                    responses.extend([
                        json!({"result":{"targetId":"page-new"}}),
                        window_of(7),
                        json!({"result":{}}),
                    ]);
                    expected.extend([
                        json!({"method":"Browser.getWindowForTarget","params":{"targetId":"page-new"}}),
                        json!({"method":"Target.activateTarget","params":{"targetId":"page-new"}}),
                    ]);
                }
            }
            let pane = scripted_pane(responses).await;
            *pane.controller.active_target.lock().await = Some("page-a".into());
            *pane.controller.window_id.lock().await = Some(7);
            tokio::time::timeout(Duration::from_secs(2), pane.controller.open_url(url))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(*pane.received.lock().await, expected, "{current_url}");
            assert_eq!(
                pane.controller.active_target.lock().await.as_deref(),
                Some(if blank || create_fails {
                    "page-a"
                } else {
                    "page-new"
                }),
                "{current_url}"
            );
        }
    }

    #[tokio::test]
    async fn open_url_recovers_from_a_closed_active_tab() {
        let url = "https://example.com/clicked";
        let pane = scripted_pane(vec![
            get_targets(json!([
                {"targetId":"tab-2","type":"page","url":"https://existing.example"},
                {"targetId":"outside","type":"page","url":"https://outside.example"}
            ])),
            window_of(4),
            window_of(9),
            json!({"result":{}}),
            json!({"result":{"targetId":"tab-3"}}),
            window_of(4),
            json!({"result":{}}),
        ])
        .await;
        *pane.controller.active_target.lock().await = Some("closed-tab".into());
        *pane.controller.window_id.lock().await = Some(4);
        tokio::time::timeout(Duration::from_secs(2), pane.controller.open_url(url))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            *pane.received.lock().await,
            [
                json!({"method":"Target.getTargets","params":{}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"tab-2"}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"outside"}}),
                json!({"method":"Target.activateTarget","params":{"targetId":"tab-2"}}),
                json!({"method":"Target.createTarget","params":{"url":url}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"tab-3"}}),
                json!({"method":"Target.activateTarget","params":{"targetId":"tab-3"}}),
            ]
        );
        assert_eq!(
            pane.controller.active_target.lock().await.as_deref(),
            Some("tab-3")
        );
    }

    #[tokio::test]
    async fn open_url_closes_a_tab_that_lands_in_another_window() {
        let url = "https://example.com/clicked";
        let pane = scripted_pane(vec![
            get_targets(json!([
                {"targetId":"tab-2","type":"page","url":"https://existing.example"}
            ])),
            window_of(5),
            json!({"result":{}}),
            json!({"result":{"targetId":"stray"}}),
            window_of(6),
            json!({"result":{}}),
            json!({"result":{"sessionId":"attached-2"}}),
            json!({"result":{"frameId":"frame-2"}}),
        ])
        .await;
        *pane.controller.active_target.lock().await = Some("tab-2".into());
        *pane.controller.window_id.lock().await = Some(5);
        tokio::time::timeout(Duration::from_secs(2), pane.controller.open_url(url))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            *pane.received.lock().await,
            [
                json!({"method":"Target.getTargets","params":{}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"tab-2"}}),
                json!({"method":"Target.activateTarget","params":{"targetId":"tab-2"}}),
                json!({"method":"Target.createTarget","params":{"url":url}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"stray"}}),
                json!({"method":"Target.closeTarget","params":{"targetId":"stray"}}),
                json!({"method":"Target.attachToTarget","params":{"targetId":"tab-2","flatten":true}}),
                json!({"method":"Page.navigate","params":{"url":url},"sessionId":"attached-2"}),
            ]
        );
        assert_eq!(
            pane.controller.active_target.lock().await.as_deref(),
            Some("tab-2")
        );
    }

    #[tokio::test]
    async fn open_url_binds_the_only_window_when_the_initial_bind_timed_out() {
        let url = "https://example.com/clicked";
        let pane = scripted_pane(vec![
            get_targets(json!([
                {"targetId":"worker","type":"service_worker","url":"https://worker.example"},
                {"targetId":"tab-1","type":"page","url":"https://existing.example"}
            ])),
            window_of(3),
            window_of(3),
            json!({"result":{}}),
            json!({"result":{"targetId":"tab-2"}}),
            window_of(3),
            json!({"result":{}}),
        ])
        .await;
        tokio::time::timeout(Duration::from_secs(2), pane.controller.open_url(url))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*pane.controller.window_id.lock().await, Some(3));
        assert_eq!(
            pane.controller.active_target.lock().await.as_deref(),
            Some("tab-2")
        );
        assert_eq!(
            *pane.received.lock().await,
            [
                json!({"method":"Target.getTargets","params":{}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"tab-1"}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"tab-1"}}),
                json!({"method":"Target.activateTarget","params":{"targetId":"tab-1"}}),
                json!({"method":"Target.createTarget","params":{"url":url}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"tab-2"}}),
                json!({"method":"Target.activateTarget","params":{"targetId":"tab-2"}}),
            ]
        );
    }

    #[tokio::test]
    async fn open_url_finds_the_beacon_tab_after_a_slow_bind() {
        let url = "https://example.com/clicked";
        let pane = scripted_pane(vec![
            get_targets(json!([
                {"targetId":"beacon","type":"page","url":"https://beacon.example/MBPANE-x"},
                {"targetId":"other","type":"page","url":"https://other.example"}
            ])),
            window_of(8),
            window_of(8),
            window_of(9),
            json!({"result":{}}),
            json!({"result":{"targetId":"tab-2"}}),
            window_of(8),
            json!({"result":{}}),
        ])
        .await;
        *pane.controller.bind_nonce.lock().await = Some("MBPANE-x".into());
        tokio::time::timeout(Duration::from_secs(2), pane.controller.open_url(url))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*pane.controller.window_id.lock().await, Some(8));
        assert_eq!(
            pane.controller.active_target.lock().await.as_deref(),
            Some("tab-2")
        );
        assert_eq!(
            *pane.received.lock().await,
            [
                json!({"method":"Target.getTargets","params":{}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"beacon"}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"beacon"}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"other"}}),
                json!({"method":"Target.activateTarget","params":{"targetId":"beacon"}}),
                json!({"method":"Target.createTarget","params":{"url":url}}),
                json!({"method":"Browser.getWindowForTarget","params":{"targetId":"tab-2"}}),
                json!({"method":"Target.activateTarget","params":{"targetId":"tab-2"}}),
            ]
        );
    }

    #[test]
    fn raw_commands_cannot_override_routing_or_use_browser_methods() {
        for method in [
            "Target.getTargets",
            "Browser.close",
            "Target.attachToTarget",
            "Target.sendMessageToTarget",
            "IO.read",
        ] {
            assert!(validate_raw(method, &json!({})).is_err());
        }
        assert!(validate_raw("Runtime.evaluate", &json!({"sessionId":"other"})).is_err());
        assert!(validate_raw("Page.navigate", &json!({"url":"file:///private"})).is_err());
        assert!(validate_raw("Runtime.evaluate", &json!({"expression":"1"})).is_ok());
    }
}
