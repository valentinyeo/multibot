//! Slice 5 — lazy-loaded Computer View pane (MBRU-7).
//!
//! A right-hand split pane beside the chat that shows a remote desktop (noVNC or a
//! local preview) in a real WebView2 surface on Windows, and in a clean dark preview
//! surface everywhere else (Linux dev builds, headless GPUI tests).
//!
//! Hard Invariant #4 is why this module exists as its own file: a closed pane owns no
//! backend, no thread, no child process and no layout node. [`ComputerViewState::Closed`]
//! is the only state the app holds until the user opens the pane, and closing returns
//! to exactly that state — the WebView2 controller, its environment and its
//! `msedgewebview2.exe` children all go away with the drop.
//!
//! Hard Invariant #1 and #2 shape the Windows backend: the WebView2 environment uses an
//! explicit user-data-dir under `%APPDATA%\Multibot\webview2`
//! (`MULTIBOT_DATA_DIR\webview2` when that override is set for isolated test profiles),
//! never under `%APPDATA%\ZigShell`, and Chromium's GPU stack is disabled inside the
//! pane so it can never wake the NVIDIA adapter the app deliberately avoids.
//!
//! Hard Invariant #3: no new chord. `Ctrl+K → "Toggle Computer View"` is the entry
//! point, with the same row in the chat `...` menu.

use crate::icons::{self, lucide_icon};
#[cfg(test)]
use std::path::Path;
#[cfg(any(test, target_os = "windows"))]
use std::path::PathBuf;

use gpui_kit::{
    AppContext, Context, Entity, FocusHandle, Focusable as _, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, ParentElement, Role, StatefulInteractiveElement, Styled,
    Subscription, TestSupportExt, Window,
    component::{
        Sizable,
        button::Button,
        h_flex,
        input::{self, Input, InputEvent, InputState},
        v_flex,
    },
    div, px,
};

use multibot_core::SshHostConfig;

use crate::theme::{self, RADIUS_CHIP};

/// The SSH forward the pane opens for itself. Kept in its own file so the child-process
/// lifecycle (spawn, probe, kill) stays out of the pane's UI code.
#[path = "computer_tunnel.rs"]
mod computer_tunnel;

/// Folder under the Multibot data dir that holds the Computer View's WebView2 profile.
/// Always a child folder, so the legacy `%APPDATA%\ZigShell` install is never touched.
#[cfg(any(test, target_os = "windows"))]
pub(crate) const WEBVIEW2_DIR_NAME: &str = "webview2";

/// Default URL offered in the connect prompt: the noVNC web server a desktop preview
/// normally binds to.
pub(crate) const DEFAULT_COMPUTER_URL: &str = "http://localhost:6080";

/// Refuse absurdly long URLs before they reach a webview or a log line.
pub(crate) const MAX_URL_LEN: usize = 2048;

/// Clipboard bridge injected into the pane's noVNC page.
///
/// noVNC never reads `navigator.clipboard`. It only sends text when
/// `#noVNC_clipboard_text` fires `change`, and it only writes remote text into that same
/// textarea. WebView2 is a hosted Chromium, so `Ctrl+V` and `Ctrl+C` do nothing at all
/// against the remote desktop. This script closes both directions:
///
/// * host to remote: `Ctrl+V` (and every click on the remote screen) copies the Windows
///   clipboard into the textarea and fires `change`, which is exactly what noVNC's own
///   `UI.clipboardSend` listens for. The raw chord is held back, then replayed on the
///   canvas once `ClientCutText` has had time to reach `x11vnc`.
/// * remote to host: writing the textarea's value is what noVNC's `UI.clipboardReceive`
///   does on a remote copy, so a setter hook trims that write into
///   `navigator.clipboard.writeText`.
///
/// Scoped to loopback `vnc.html` pages so it can never touch an unrelated address the
/// user typed into the pane. Only the Windows backend injects it, and the tests assert on
/// it everywhere, so a Linux build carries no unused copy.
#[cfg(any(test, target_os = "windows"))]
pub(crate) const NOVNC_CLIPBOARD_BRIDGE_JS: &str = r#"
(function () {
  'use strict';
  if (location.hostname !== '127.0.0.1' && location.hostname !== 'localhost') return;
  if (!location.pathname.endsWith('/vnc.html')) return;

  var lastSentFromHost = null;
  var replayingPaste = false;
  var remoteHookInstalled = false;
  var screenWatched = false;

  function clipboardBox() {
    return document.getElementById('noVNC_clipboard_text');
  }

  function screenElement() {
    return document.getElementById('noVNC_container') ||
      document.getElementById('noVNC_screen');
  }

  function canvasElement() {
    var screen = screenElement();
    return (screen && screen.querySelector('canvas')) ||
      document.querySelector('#noVNC_screen canvas');
  }

  function valueDescriptor() {
    return Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value');
  }

  function pushClipboardToVnc(text) {
    var box = clipboardBox();
    if (!box || typeof text !== 'string') return false;
    lastSentFromHost = text;
    var descriptor = valueDescriptor();
    if (descriptor && descriptor.set) {
      descriptor.set.call(box, text);
    } else {
      box.value = text;
    }
    box.dispatchEvent(new Event('change', { bubbles: true }));
    return true;
  }

  function syncHostClipboard() {
    if (!navigator.clipboard || !navigator.clipboard.readText) return;
    navigator.clipboard.readText().then(function (text) {
      if (typeof text !== 'string' || text.length < 1) return;
      if (text === lastSentFromHost) return;
      pushClipboardToVnc(text);
    }).catch(function () {});
  }

  function replayCtrlVOn(canvas) {
    var keys = [
      ['keydown', 'Control', 'ControlLeft', 17, true],
      ['keydown', 'v', 'KeyV', 86, true],
      ['keyup', 'v', 'KeyV', 86, true],
      ['keyup', 'Control', 'ControlLeft', 17, false]
    ];
    replayingPaste = true;
    try {
      for (var i = 0; i < keys.length; i++) {
        var spec = keys[i];
        canvas.dispatchEvent(new KeyboardEvent(spec[0], {
          key: spec[1],
          code: spec[2],
          keyCode: spec[3],
          which: spec[3],
          ctrlKey: spec[4],
          bubbles: true,
          cancelable: true
        }));
      }
    } finally {
      replayingPaste = false;
    }
  }

  function installRemoteClipboardHook() {
    if (remoteHookInstalled) return;
    var box = clipboardBox();
    if (!box || !(box instanceof HTMLTextAreaElement)) return;
    var descriptor = valueDescriptor();
    if (!descriptor || !descriptor.get || !descriptor.set) return;
    Object.defineProperty(box, 'value', {
      configurable: true,
      get: function () {
        return descriptor.get.call(this);
      },
      set: function (value) {
        descriptor.set.call(this, value);
        if (typeof value !== 'string' || value.length < 1) return;
        if (value === lastSentFromHost) return;
        if (!navigator.clipboard || !navigator.clipboard.writeText) return;
        lastSentFromHost = value;
        navigator.clipboard.writeText(value).catch(function () {});
      }
    });
    remoteHookInstalled = true;
  }

  function watchRemoteScreen() {
    if (screenWatched) return;
    var screen = screenElement();
    if (!screen) return;
    screen.addEventListener('pointerdown', function () {
      syncHostClipboard();
    }, true);
    screenWatched = true;
  }

  function onKeyDown(event) {
    if (replayingPaste) return;
    var target = event.target;
    if (target && (target.tagName === 'INPUT' || target.tagName === 'TEXTAREA')) return;
    if (!event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return;
    var key = (event.key || '').toLowerCase();
    if (event.code !== 'KeyV' && key !== 'v') return;
    var canvas = canvasElement();
    if (!canvas) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    if (!navigator.clipboard || !navigator.clipboard.readText) return;
    navigator.clipboard.readText().then(function (text) {
      if (typeof text !== 'string' || text.length < 1) return;
      pushClipboardToVnc(text);
      setTimeout(function () {
        replayCtrlVOn(canvas);
      }, 60);
    }).catch(function () {});
  }

  function boot() {
    installRemoteClipboardHook();
    watchRemoteScreen();
  }

  window.addEventListener('focus', syncHostClipboard);
  window.addEventListener('keydown', onKeyDown, true);
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', boot);
  } else {
    boot();
  }
})();
"#;

/// Compact strip above the surface.
const COMPUTER_HEADER_HEIGHT_PX: f32 = 34.0;

/// Width of the drag handle between the chat column and the Computer View pane. The
/// handle draws the hairline the pane used to own, so the pane still shows one edge.
pub(crate) const COMPUTER_SPLIT_HANDLE_WIDTH_PX: f32 = 6.0;

/// Where the surface body sits, in window-client logical pixels. The origin matters:
/// the WebView2 child window is placed in the parent window's client coordinates, so
/// dropping it would pin the webview to the top-left corner over the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct PaneRect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// Computer View's share of the chat column, and the live state of a drag on its
/// divider.
///
/// The pane stores a ratio rather than a pixel width so the same setting reads the
/// same on a laptop and an ultrawide, and so the split follows a window resize. It
/// mirrors the browser pane's split state deliberately: one shape, one set of clamps.
pub(crate) struct ComputerSplitState {
    /// Share of the split container the pane takes, clamped on every use.
    pub(crate) ratio: f32,
    /// True between the divider's mouse-down and the drag's mouse-up.
    pub(crate) dragging: bool,
    /// Measured split container, refreshed by the divider's canvas.
    pub(crate) container_bounds: Option<gpui_kit::Bounds<gpui_kit::Pixels>>,
}

impl Default for ComputerSplitState {
    fn default() -> Self {
        Self {
            ratio: multibot_core::browser_pane::DEFAULT_SPLIT_RATIO,
            dragging: false,
            container_bounds: None,
        }
    }
}

impl ComputerSplitState {
    /// Reads the saved share, clamping a value written by another build or edited by
    /// hand. `None` means the user has never dragged the divider.
    pub(crate) fn with_ratio(ratio: Option<f32>) -> Self {
        Self {
            ratio: ratio.map_or(multibot_core::browser_pane::DEFAULT_SPLIT_RATIO, |ratio| {
                multibot_core::browser_pane::clamp_split_ratio(ratio, 0.0)
            }),
            ..Self::default()
        }
    }

    /// Ends a drag and, on Windows, hands the mouse back from the native webview
    /// child window that a drag over the pane would otherwise keep capturing.
    pub(crate) fn cancel_drag(&mut self) {
        if self.dragging {
            self.dragging = false;
            #[cfg(windows)]
            crate::browser_pane::native::release_mouse_capture();
        }
    }
}

impl Drop for ComputerSplitState {
    fn drop(&mut self) {
        self.cancel_drag();
    }
}

/// [`PaneRect`] in physical pixels, never zero-sized.
#[cfg(any(test, target_os = "windows"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PhysicalPaneRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PaneRect {
    /// Scales to physical pixels. A collapsed or not-yet-measured pane becomes 1x1 so
    /// the native window is never asked to be zero-sized.
    #[cfg(any(test, target_os = "windows"))]
    pub(crate) fn to_physical(self, scale_factor: f32) -> PhysicalPaneRect {
        let scale = if scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let side = |logical: f32| ((logical * scale).round() as u32).max(1);
        PhysicalPaneRect {
            x: (self.x * scale).round() as i32,
            y: (self.y * scale).round() as i32,
            width: side(self.width),
            height: side(self.height),
        }
    }
}

/// Why a typed URL was rejected. Carries the user-facing sentence because the same
/// text is rendered in the toolbar and asserted by the tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UrlError {
    Empty,
    TooLong,
    ControlCharacters,
    NotAllowed,
    MissingScheme,
    MissingHost,
    NotHttp,
}

impl UrlError {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::Empty => "Enter a URL to connect.",
            Self::TooLong => "That URL is too long.",
            Self::ControlCharacters => "That URL contains control characters.",
            Self::NotAllowed => "Only http:// and https:// links are allowed.",
            Self::MissingScheme => "URLs need http:// or https:// in front.",
            Self::MissingHost => "That URL has no host.",
            Self::NotHttp => "Only http:// and https:// links are allowed.",
        }
    }
}

/// The scheme a URL settled on, kept beside the normalised string so the toolbar and
/// the WebView2 backend never re-parse it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UrlScheme {
    Http,
    Https,
}

impl UrlScheme {
    fn parse(scheme: &str) -> Option<Self> {
        if scheme.eq_ignore_ascii_case("http") {
            Some(Self::Http)
        } else if scheme.eq_ignore_ascii_case("https") {
            Some(Self::Https)
        } else {
            None
        }
    }

    /// Shown in the toolbar so an `https://` page is visibly not an `http://` one.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

/// A URL that passed validation. Only constructible through [`validate_url`] or
/// [`normalise_user_input`], so nothing downstream can hand a `file://` or
/// `javascript:` string to a webview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SafeUrl {
    scheme: UrlScheme,
    normalised: String,
    host: String,
}

impl SafeUrl {
    pub(crate) fn scheme(&self) -> UrlScheme {
        self.scheme
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.normalised
    }

    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    fn from_parts(scheme: UrlScheme, normalised: &str, host: &str) -> Self {
        Self {
            scheme,
            normalised: normalised.to_string(),
            host: host.to_string(),
        }
    }
}

/// Validates a user-typed URL and returns only http/https links that have a host.
///
/// Rejects, in order: empty input, over-long input, any control character (including
/// the newline and carriage return that traffic a URL bar), a missing scheme, and any
/// scheme that is not `http` or `https` — which covers `file:`, `javascript:`,
/// `data:`, `about:`, `ws:` and the rest.
pub(crate) fn validate_url(input: &str) -> Result<SafeUrl, UrlError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(UrlError::Empty);
    }
    if trimmed.len() > MAX_URL_LEN {
        return Err(UrlError::TooLong);
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(UrlError::ControlCharacters);
    }
    let Some((scheme_part, rest)) = trimmed.split_once("://") else {
        // A URL with a scheme but no `//` (`javascript:x`, `mailto:x`, `file:/x`)
        // is a scheme we refuse, not a missing one. Saying "add http://" to someone
        // who typed `javascript:` would be nonsense.
        return Err(if looks_like_bare_scheme(trimmed) {
            UrlError::NotHttp
        } else {
            UrlError::MissingScheme
        });
    };
    let scheme = UrlScheme::parse(scheme_part).ok_or(UrlError::NotAllowed)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority_host(authority);
    if host.is_empty() {
        return Err(UrlError::MissingHost);
    }
    Ok(SafeUrl::from_parts(scheme, trimmed, host))
}

/// Accepts a full URL, or a bare `host:port` typed by someone who did not want to type
/// a scheme: `localhost:6080` becomes `http://localhost:6080`.
pub(crate) fn normalise_user_input(input: &str) -> Result<SafeUrl, UrlError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(UrlError::Empty);
    }
    if trimmed.contains("://") {
        return validate_url(trimmed);
    }
    if looks_like_bare_scheme(trimmed) {
        return Err(UrlError::NotHttp);
    }
    validate_url(&format!("http://{trimmed}"))
}

/// True when the text starts with something that reads as a URL scheme rather than a
/// host, e.g. `javascript:alert(1)` or `file:/etc/passwd`.
fn looks_like_bare_scheme(text: &str) -> bool {
    let Some((head, _)) = text.split_once(':') else {
        return false;
    };
    !head.is_empty()
        && head.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && head.chars().any(|c| c.is_ascii_alphabetic())
        // `localhost:6080` has a dot-free head but is a host, not a scheme: a real
        // scheme is followed by something that is not an all-digit port.
        && !text
            .split_once(':')
            .map(|(_, tail)| tail.chars().all(|c| c.is_ascii_digit() || c == '/'))
            .unwrap_or(false)
}

/// The host part of a URL authority, dropping any `user:password@` prefix and port.
///
/// A bracketed IPv6 literal keeps its brackets and everything inside them, so
/// `http://[::1]:6080` reports `[::1]` and not `[`.
fn authority_host(authority: &str) -> &str {
    let after_credentials = authority.rsplit('@').next().unwrap_or(authority);
    let trimmed = after_credentials.trim();
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some(end) = rest.find(']')
    {
        // Include both brackets: `[` + the literal + `]`.
        return &trimmed[..end + 2];
    }
    trimmed.split(':').next().unwrap_or(trimmed)
}

/// True when the URL's authority is exactly `127.0.0.1:<port>`, which is the shape the
/// pane's own SSH forward serves.
fn url_points_at_loopback_port(url: &SafeUrl, port: u16) -> bool {
    let Some((_, rest)) = url.as_str().split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Some((host, authority_port)) = authority.rsplit_once(':') else {
        return false;
    };
    host == "127.0.0.1" && authority_port.parse::<u16>().is_ok_and(|value| value == port)
}

/// Resolves the WebView2 user-data-dir.
///
/// Honors `MULTIBOT_DATA_DIR` for isolated test profiles (the same override the settings
/// store uses), then falls back to the app data dir. Always appends [`WEBVIEW2_DIR_NAME`]
/// so the result can never be a bare data dir that the rest of the app also writes into.
#[cfg(any(test, target_os = "windows"))]
pub(crate) fn webview2_data_dir() -> PathBuf {
    let base = std::env::var_os("MULTIBOT_DATA_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(multibot_core::MultibotSettings::data_dir);
    base.join(WEBVIEW2_DIR_NAME)
}

/// Rejects a data dir that escaped the Multibot tree, e.g. an override pointing at the
/// legacy install. [`webview2_data_dir`] already only appends a child folder; this is
/// the guard that keeps a future change honest.
#[cfg(test)]
pub(crate) fn data_dir_is_isolated(dir: &Path) -> bool {
    let text = dir.to_string_lossy().to_ascii_lowercase();
    !text.contains("zigshell") && !text.contains("multiprompt")
}

/// Which engine presents the pane. Tests assert on this instead of probing the OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComputerBackend {
    /// A live WebView2 controller exists (Windows only).
    WebView2,
    /// Dark preview surface: Linux dev builds and headless tests.
    Preview,
}

impl ComputerBackend {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::WebView2 => "WebView2",
            Self::Preview => "Preview",
        }
    }

    /// True when this backend can hold an OS-level browser process worth reclaiming.
    #[cfg(test)]
    pub(crate) fn owns_process(self) -> bool {
        matches!(self, Self::WebView2)
    }
}

fn current_backend() -> ComputerBackend {
    if cfg!(target_os = "windows") {
        ComputerBackend::WebView2
    } else {
        ComputerBackend::Preview
    }
}

/// What the toolbar and status line report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ComputerStatus {
    /// No URL loaded yet: the pane shows the connect prompt and owns no backend.
    NeedsUrl,
    Connecting,
    Loaded,
    Failed(String),
}

impl ComputerStatus {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::NeedsUrl => "Enter a URL to start".to_string(),
            Self::Connecting => "Connecting…".to_string(),
            Self::Loaded => "Connected".to_string(),
            Self::Failed(error) => format!("Could not connect: {error}"),
        }
    }
}

/// The status line's text, naming the host while the pane is following one.
///
/// A pane on a hand-typed address says exactly what it always said, so the tunnel host
/// never appears for a URL the user chose.
pub(crate) fn computer_status_label(
    status: &ComputerStatus,
    tunnel_host: Option<&SshHostConfig>,
) -> String {
    let Some(host) = tunnel_host else {
        return status.label();
    };
    match status {
        ComputerStatus::Loaded => format!("Connected · {}", host.name),
        ComputerStatus::Connecting => format!("Connecting · {}", host.name),
        ComputerStatus::NeedsUrl | ComputerStatus::Failed(_) => status.label(),
    }
}

/// True when two configured hosts point at the same machine over the same account.
///
/// Names and hostnames compare case-insensitively because a user retyping
/// `VPS Hetzner` and `vps hetzner` means the same host, and a reconnect that keeps the
/// same tunnel would be a visible stall for nothing.
pub(crate) fn computer_hosts_match(a: &SshHostConfig, b: &SshHostConfig) -> bool {
    a.name.eq_ignore_ascii_case(&b.name)
        && a.hostname.eq_ignore_ascii_case(&b.hostname)
        && a.user == b.user
        && a.port == b.port
}

/// What a render should do about the host the pane follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComputerHostSync {
    /// Closed pane, hand-typed address, or already on the session's host.
    Idle,
    /// The active session moved to another host, so the forward must follow it.
    Reconnect,
}

/// Decides whether the pane follows the active session onto another host.
///
/// A pane with no tunnel host is showing an address the user typed, and following the
/// session would silently throw that address away.
pub(crate) fn computer_host_sync_decision(
    tunnel_host: Option<&SshHostConfig>,
    active_host: Option<&SshHostConfig>,
) -> ComputerHostSync {
    match (tunnel_host, active_host) {
        (Some(current), Some(next)) if !computer_hosts_match(current, next) => {
            ComputerHostSync::Reconnect
        }
        _ => ComputerHostSync::Idle,
    }
}

/// What a render should do about the session that owns the pane.
///
/// Computer View is per session, like the docked browser pane: the backend lives only
/// while its own session is on screen, and the session keeps its open preference so
/// returning restores the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ComputerSessionSync {
    /// The pane already matches the active session, or no session is selected.
    Keep,
    /// The active session never wanted the pane, so hide it and remember that the
    /// session that owned it still does.
    CloseAndKeepPreference,
    /// The active session wants the pane and it is closed, so reopen it.
    ReopenForActiveSession,
    /// The pane is open for a session that also wants it, so hand it to the active one.
    AttachAndSyncHost,
}

/// Decides whether the pane keeps, hides, reopens or changes hands on a render.
///
/// `room_open` covers a room covering the chat column: a session-owned pane goes, but a
/// sessionless one (headless tests) is left alone. A `None` active session means no
/// session is selected, which leaves the pane exactly as the user left it.
pub(crate) fn computer_session_sync_decision(
    pane_open: bool,
    owner_session: Option<&str>,
    active_session: Option<&str>,
    active_session_wants_open: bool,
    room_open: bool,
) -> ComputerSessionSync {
    if room_open {
        return if pane_open && owner_session.is_some() {
            ComputerSessionSync::CloseAndKeepPreference
        } else {
            ComputerSessionSync::Keep
        };
    }
    match active_session {
        None => ComputerSessionSync::Keep,
        Some(_) if !active_session_wants_open => {
            if pane_open {
                ComputerSessionSync::CloseAndKeepPreference
            } else {
                ComputerSessionSync::Keep
            }
        }
        Some(_) if pane_open => ComputerSessionSync::AttachAndSyncHost,
        Some(_) => ComputerSessionSync::ReopenForActiveSession,
    }
}

/// The pane's whole lifecycle in one type.
///
/// `Closed` carries no URL string, no focus handle, no input entity and no backend,
/// which is the "0 MB when closed" promise made concrete. `Open` allocates only once
/// the user asks for the pane.
#[derive(Default)]
pub(crate) enum ComputerViewState {
    #[default]
    Closed,
    Open(Box<ComputerViewOpen>),
}

pub(crate) struct ComputerViewOpen {
    /// URL currently loaded in the backend, if any. `None` while the connect prompt is
    /// up: the pane can be open with no webview at all.
    pub url: Option<SafeUrl>,
    pub status: ComputerStatus,
    pub backend: ComputerBackend,
    pub focus_handle: FocusHandle,
    pub url_input: Entity<InputState>,
    /// Keeps the URL field's Enter handler alive exactly as long as the pane.
    pub _input_sub: Subscription,
    /// Measured position and size of the surface, refreshed by the prepaint hook.
    pub bounds: Option<PaneRect>,
    backend_state: BackendState,
    /// SSH forward feeding the pane's own noVNC page. `None` when the pane shows a
    /// hand-typed address, and gone with the pane on close.
    tunnel: Option<computer_tunnel::ComputerTunnel>,
    /// The host that forward points at. `Some` only while the pane is following a host,
    /// so switching sessions can retarget it and a hand-typed address is never replaced.
    pub tunnel_host: Option<SshHostConfig>,
    /// The session that opened this pane, so switching sessions can tell whose pane this
    /// is. `None` for a pane opened with no session selected.
    pub owner_session_key: Option<String>,
}

impl ComputerViewOpen {
    /// True when a backend is holding resources right now. A pane open on the connect
    /// prompt is `false`: nothing has been initialized.
    pub(crate) fn backend_live(&self) -> bool {
        self.backend_state.is_live()
    }
}

impl ComputerViewState {
    pub(crate) fn is_open(&self) -> bool {
        matches!(self, Self::Open(_))
    }

    pub(crate) fn open(&self) -> Option<&ComputerViewOpen> {
        match self {
            Self::Open(open) => Some(open),
            Self::Closed => None,
        }
    }

    pub(crate) fn open_mut(&mut self) -> Option<&mut ComputerViewOpen> {
        match self {
            Self::Open(open) => Some(open),
            Self::Closed => None,
        }
    }

    /// Number of live backend handles. Zero whenever the pane is closed, and zero while
    /// it is open on the connect prompt.
    #[cfg(test)]
    pub(crate) fn backend_handle_count(&self) -> usize {
        match self {
            Self::Closed => 0,
            Self::Open(open) => usize::from(open.backend_state.is_live()),
        }
    }

    #[cfg(test)]
    pub(crate) fn backend(&self) -> Option<ComputerBackend> {
        self.open().map(|open| open.backend)
    }
}

impl Drop for ComputerViewState {
    fn drop(&mut self) {
        // Taking the backend out runs its own `Drop`, which is where WebView2 teardown
        // lives. Explicit so a closed pane can never leave a process behind.
        if let Self::Open(open) = self {
            open.backend_state.teardown();
        }
    }
}

/// What a finished connect hands back when its attempt is already stale.
///
/// The caller drops it after releasing the `App` borrow: tearing down a WebView2 sends
/// Win32 messages back into the GPUI window procedure, and killing the forward is a
/// child-process wait. Neither may happen inside a click or key handler.
struct StaleConnect {
    backend: Option<BackendState>,
    tunnel: Option<computer_tunnel::ComputerTunnel>,
}

impl StaleConnect {
    /// Releases whatever a stale (or failed) connect produced.
    fn release(self) {
        let Self { backend, tunnel } = self;
        let _ = backend;
        drop(tunnel);
    }

    #[cfg(test)]
    fn holds_backend(&self) -> bool {
        self.backend.as_ref().is_some_and(BackendState::is_live)
    }
}

/// Puts `next` in the pane's backend slot and hands back whatever live backend it
/// replaced.
///
/// Overwriting the slot directly would drop a live `WebView2Backend` inside the GPUI
/// `App` borrow, and destroying that child window re-enters the borrow and panics. A
/// replaced backend therefore always travels back to the caller in [`StaleConnect`].
fn replace_computer_backend(slot: &mut BackendState, next: BackendState) -> StaleConnect {
    let replaced = std::mem::replace(slot, next);
    StaleConnect {
        backend: replaced.is_live().then_some(replaced),
        tunnel: None,
    }
}

/// Platform backend holder. The Windows variant owns the WebView2 webview; the other
/// variant is a placeholder so Linux builds and headless tests compile and prove the
/// same lifecycle code.
enum BackendState {
    Detached,
    #[cfg(target_os = "windows")]
    WebView2(Box<WebView2Backend>),
    #[cfg(not(target_os = "windows"))]
    Preview(PreviewBackend),
}

impl BackendState {
    fn is_live(&self) -> bool {
        match self {
            Self::Detached => false,
            #[cfg(target_os = "windows")]
            Self::WebView2(_) => true,
            #[cfg(not(target_os = "windows"))]
            Self::Preview(_) => true,
        }
    }

    fn teardown(&mut self) {
        // Assigning over the variant drops the old backend immediately. On Windows that
        // closes the controller, destroys the child window and lets `msedgewebview2.exe`
        // exit; on Linux it just frees the bounds bookkeeping.
        *self = Self::Detached;
    }

    fn set_bounds(&mut self, bounds: PaneRect) {
        match self {
            Self::Detached => {}
            #[cfg(target_os = "windows")]
            Self::WebView2(backend) => backend.set_bounds(bounds),
            #[cfg(not(target_os = "windows"))]
            Self::Preview(backend) => backend.set_bounds(bounds),
        }
    }

    fn navigate(&self, url: &str) -> Result<(), String> {
        match self {
            Self::Detached => Err("The pane is not connected yet.".to_string()),
            #[cfg(target_os = "windows")]
            Self::WebView2(backend) => backend.navigate(url),
            #[cfg(not(target_os = "windows"))]
            Self::Preview(_) => {
                let _ = url;
                Ok(())
            }
        }
    }

    fn reload(&self) -> Result<(), String> {
        match self {
            Self::Detached => Err("The pane is not connected yet.".to_string()),
            #[cfg(target_os = "windows")]
            Self::WebView2(backend) => backend.reload(),
            #[cfg(not(target_os = "windows"))]
            Self::Preview(_) => Ok(()),
        }
    }

    /// The WebView2 profile folder, for tests and status text. `None` on backends that
    /// keep no profile on disk.
    #[cfg(test)]
    fn data_dir(&self) -> Option<&Path> {
        match self {
            Self::Detached => None,
            #[cfg(target_os = "windows")]
            Self::WebView2(backend) => Some(backend.data_dir()),
            #[cfg(not(target_os = "windows"))]
            Self::Preview(_) => None,
        }
    }
}

/// Linux / headless backend. Holds nothing but paint bookkeeping, so the
/// open/navigate/close lifecycle is fully testable without an OS browser.
#[cfg(not(target_os = "windows"))]
pub(crate) struct PreviewBackend {
    /// Last bounds the pane was laid out at, so the preview keeps up with resizes
    /// exactly like the real backend does.
    bounds: Option<PaneRect>,
}

#[cfg(not(target_os = "windows"))]
impl PreviewBackend {
    fn new() -> Self {
        Self { bounds: None }
    }

    fn set_bounds(&mut self, bounds: PaneRect) {
        self.bounds = Some(bounds);
    }

    #[cfg(test)]
    fn bounds(&self) -> Option<PaneRect> {
        self.bounds
    }
}

/// Backends taken off a closed pane, waiting to be dropped from a foreground task.
///
/// Closing WebView2 destroys a child window, which sends Win32 messages straight back
/// into the GPUI window procedure. Dropping it inside a click or key handler, while
/// GPUI holds the `App` borrow, would re-enter that borrow and panic, so teardown parks
/// the backend here and [`crate::app::MultibotView::release_retired_computer_backends`]
/// drops it once the handler has returned.
#[derive(Default)]
pub(crate) struct RetiredBackends(Vec<BackendState>);

impl RetiredBackends {
    fn retire(&mut self, backend: BackendState) {
        if backend.is_live() {
            self.0.push(backend);
        }
    }

    fn take(&mut self) -> Option<Vec<BackendState>> {
        (!self.0.is_empty()).then(|| std::mem::take(&mut self.0))
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
}

/// Windows WebView2 backend, kept in its own module so the unsafe COM glue stays out of
/// the pane's UI code.
#[cfg(target_os = "windows")]
mod windows_backend {
    #[cfg(test)]
    use std::path::Path;
    use std::path::PathBuf;

    use raw_window_handle::{
        HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    };
    use wry::WebViewBuilderExtWindows;

    use super::PaneRect;

    /// Chromium flags for the pane. The GPU stack is disabled on purpose: a webview
    /// that enumerates adapters can wake the discrete adapter the app skips for its own
    /// rendering, which would break Hard Invariant #1 from a side process.
    const BROWSER_ARGS: &str = "--disable-gpu \
        --disable-gpu-compositing \
        --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection \
        --autoplay-policy=no-user-gesture-required";

    /// The GPUI window's HWND, copied out so the webview can be created after the event
    /// handler that asked for it has returned and released the `App` borrow.
    pub(crate) struct ParentWindow(Win32WindowHandle);

    impl ParentWindow {
        pub(crate) fn capture(window: &gpui_kit::Window) -> Result<Self, String> {
            match HasWindowHandle::window_handle(window).map(|handle| handle.as_raw()) {
                Ok(RawWindowHandle::Win32(handle)) => Ok(Self(handle)),
                Ok(_) => Err("The app window is not a Win32 window.".to_string()),
                Err(error) => Err(format!("No native window to attach to: {error}")),
            }
        }

        /// The GPUI window's HWND, copied out so a teardown can hand the keyboard back.
        pub(crate) fn hwnd(&self) -> usize {
            self.0.hwnd.get() as usize
        }
    }

    impl HasWindowHandle for ParentWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            // SAFETY: the HWND belongs to the GPUI window that owns the view. The
            // connect task only uses it after confirming that view (and so its window)
            // is still alive, on the same thread, with no await in between.
            Ok(unsafe { WindowHandle::borrow_raw(RawWindowHandle::Win32(self.0)) })
        }
    }

    /// The live WebView2 webview plus the context that owns its user data.
    ///
    /// Field order matters: the webview is created from the context and must be dropped
    /// before it, so it is declared first.
    pub(crate) struct WebView2Backend {
        webview: Option<wry::WebView>,
        context: Option<wry::WebContext>,
        /// The GPUI window this webview is a child of, kept so the drop can give the
        /// keyboard back to it.
        parent_hwnd: usize,
        #[cfg(test)]
        data_dir: PathBuf,
        bounds: Option<PaneRect>,
        scale_factor: f32,
    }

    impl WebView2Backend {
        /// Creates the webview as a child of `parent`, loading `url`.
        ///
        /// This is the only place in the app that starts a browser process, and it is
        /// only reached from an explicit user action. WebView2 pumps Win32 messages
        /// while it starts, so this must never run while GPUI holds the `App` borrow.
        pub(crate) fn create(
            parent: &ParentWindow,
            url: &str,
            data_dir: PathBuf,
            bounds: PaneRect,
            scale_factor: f32,
        ) -> Result<Self, String> {
            let rect = rect_from_bounds(bounds, scale_factor);
            let mut context = wry::WebContext::new(Some(data_dir.clone()));
            // Canvas color behind the page so a slow first paint never flashes a
            // mismatched color (obsidian on Night, paper on Day).
            let canvas = gpui_kit::Rgba::from(crate::theme::bg_canvas());
            let channel = |value: f32| (value * 255.0).round() as u8;
            let webview = wry::WebViewBuilder::new_with_web_context(&mut context)
                .with_url(url)
                .with_bounds(rect)
                .with_background_color((
                    channel(canvas.r),
                    channel(canvas.g),
                    channel(canvas.b),
                    255,
                ))
                .with_devtools(false)
                .with_hotkeys_zoom(false)
                // WebView2 defaults to focused, so a finished async initialization calls
                // `MoveFocus(PROGRAMMATIC)` and pulls Win32 keyboard focus off the GPUI
                // window, which kills every Multibot shortcut and the composer.
                .with_focused(false)
                // Auto-allow the clipboard-read permission so the noVNC bridge can read
                // the Windows clipboard on Ctrl+V.
                .with_clipboard(true)
                .with_initialization_script(super::NOVNC_CLIPBOARD_BRIDGE_JS)
                .with_additional_browser_args(BROWSER_ARGS)
                .build_as_child(parent)
                .map_err(|error| format!("Could not start WebView2: {error}"))?;
            Ok(Self {
                webview: Some(webview),
                context: Some(context),
                parent_hwnd: parent.hwnd(),
                #[cfg(test)]
                data_dir,
                bounds: Some(bounds),
                scale_factor,
            })
        }

        pub(crate) fn navigate(&self, url: &str) -> Result<(), String> {
            match self.webview.as_ref() {
                Some(webview) => webview
                    .load_url(url)
                    .map_err(|error| format!("Navigation failed: {error}")),
                None => Err("The webview is no longer running.".to_string()),
            }
        }

        pub(crate) fn reload(&self) -> Result<(), String> {
            match self.webview.as_ref() {
                Some(webview) => webview
                    .reload()
                    .map_err(|error| format!("Reload failed: {error}")),
                None => Err("The webview is no longer running.".to_string()),
            }
        }

        /// Re-fits the webview to the pane. No-op when the bounds are unchanged, so a
        /// repaint never touches the native window.
        pub(crate) fn set_bounds(&mut self, bounds: PaneRect) {
            if self.bounds == Some(bounds) {
                return;
            }
            if let Some(webview) = self.webview.as_ref() {
                let _ = webview.set_bounds(rect_from_bounds(bounds, self.scale_factor));
            }
            self.bounds = Some(bounds);
        }

        #[cfg(test)]
        pub(crate) fn data_dir(&self) -> &Path {
            &self.data_dir
        }

        #[cfg(test)]
        pub(crate) fn bounds(&self) -> Option<PaneRect> {
            self.bounds
        }
    }

    impl Drop for WebView2Backend {
        fn drop(&mut self) {
            // Explicit order: close the controller before the environment it came from,
            // so `msedgewebview2.exe` sees a clean shutdown and exits.
            self.webview = None;
            self.context = None;
            // Destroying the child window leaves Win32 focus on a dead HWND, so every
            // keystroke in Multibot stays dead. Give it back to the GPUI window. This
            // runs from a retired-backend drop outside the `App` borrow by design.
            crate::browser_pane::native::focus(self.parent_hwnd);
        }
    }

    /// Maps the logical pane rectangle to the physical `wry::Rect` the child window
    /// expects, in the parent window's client coordinates.
    pub(crate) fn rect_from_bounds(bounds: PaneRect, scale_factor: f32) -> wry::Rect {
        let physical = bounds.to_physical(scale_factor);
        wry::Rect {
            position: wry::dpi::PhysicalPosition::new(physical.x, physical.y).into(),
            size: wry::dpi::PhysicalSize::new(physical.width, physical.height).into(),
        }
    }
}

#[cfg(target_os = "windows")]
use windows_backend::WebView2Backend;

/// Launches the OS browser for an already-validated http/https URL.
///
/// The URL is passed as its own argv element (never through a shell) and was re-checked
/// by the caller, so an injected flag cannot reach a command interpreter.
pub(crate) fn open_in_external_browser(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        // Opens the default browser without a shell and refuses anything but a URL.
        std::process::Command::new("rundll32")
            .arg("url.dll,FileProtocolHandler")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open a browser: {error}"))
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open a browser: {error}"))
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open a browser: {error}"))
    }
}

impl crate::app::MultibotView {
    /// `Ctrl+K → Toggle Computer View` and the chat `...` menu.
    pub(crate) fn toggle_computer_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.computer.is_open() {
            self.close_computer_view(window, cx);
        } else {
            self.open_computer_view(window, cx);
        }
        cx.notify();
    }

    /// Opens the pane on the active host's own desktop when one is configured, else on
    /// the connect prompt. A configured host gets its SSH forward straight away;
    /// without one, opening the pane alone starts nothing.
    pub(crate) fn open_computer_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_computer_view_inner(window, cx, true);
    }

    /// Opens the pane and records that the active session wants it open.
    ///
    /// `focus_url_input` is true for an explicit open, so the first keystroke is the
    /// address. It is false when a render restores the pane on return to a session, which
    /// keeps the keyboard in the composer and skips the extra notification: the frame
    /// that restored the pane already paints it.
    fn open_computer_view_inner(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        focus_url_input: bool,
    ) {
        if self.computer.is_open() {
            return;
        }
        // The pane splits the chat column, so opening it from another surface brings the chat
        // surface back instead of docking beside something invisible.
        if self.main_surface != crate::state::MainSurface::Chat {
            self.set_main_surface(crate::state::MainSurface::Chat);
        }
        let owner_session_key = self.active_computer_session_key();
        if let Some(key) = owner_session_key.as_ref() {
            self.computer_open_sessions.insert(key.clone());
        }
        let focus_handle = cx.focus_handle();
        let url_input = cx.new(|cx| InputState::new(window, cx).placeholder(DEFAULT_COMPUTER_URL));
        let input_sub = cx.subscribe_in(&url_input, window, |this, _input, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.connect_computer_view_with_window(window, cx);
            }
        });
        // The last URL this pane connected to is offered again, but the pane still
        // starts nothing until the user presses Enter: remembering an address is not
        // permission to launch a browser.
        let remembered = self.last_computer_url.clone();
        let open = ComputerViewOpen {
            url: None,
            status: ComputerStatus::NeedsUrl,
            backend: current_backend(),
            focus_handle: focus_handle.clone(),
            url_input: url_input.clone(),
            _input_sub: input_sub,
            bounds: None,
            backend_state: BackendState::Detached,
            tunnel: None,
            tunnel_host: None,
            owner_session_key,
        };
        self.computer = ComputerViewState::Open(Box::new(open));
        url_input.update(cx, |state, cx| {
            if let Some(safe) = remembered.as_ref() {
                state.set_value(safe.as_str(), window, cx);
            }
        });
        if focus_url_input {
            // Focus lands in the URL bar so the first keystroke is the address, not a Tab.
            let input_focus = url_input.read(cx).focus_handle(cx);
            self.shell_host.focus_parent();
            self.restore_parent_window_focus(window);
            window.focus(&input_focus, cx);
            cx.notify();
        }
        let _ = focus_handle;
        // A configured host gets its desktop straight away: opening the pane opens the
        // forward and loads that host's own noVNC page, with no address to type.
        if let Some(host) = self.active_computer_ssh_host(cx) {
            self.start_computer_tunnel_connect(host, window, cx);
        }
    }

    /// The session key that would own a pane opened right now.
    ///
    /// A room covers the chat column and owns no session split, so it reports `None`.
    /// Shell sessions have a real selection and do share the split with the pane.
    pub(crate) fn active_computer_session_key(&self) -> Option<String> {
        if self.rooms.open.is_some() {
            return None;
        }
        self.selection
            .selected_session
            .as_ref()
            .map(|session| self.session_key_for(session))
    }

    /// Closes the pane and destroys the backend, so a closed Computer View owns no
    /// process, no thread and no native window.
    pub(crate) fn close_computer_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // An explicit close forgets the preference too, so coming back to this session
        // later does not reopen a pane the user just dismissed.
        let owner = self
            .computer
            .open()
            .and_then(|open| open.owner_session_key.clone());
        if let Some(key) = owner {
            self.computer_open_sessions.remove(&key);
        }
        if let Some(key) = self.active_computer_session_key() {
            self.computer_open_sessions.remove(&key);
        }
        self.teardown_computer_view();
        // Hand the keyboard back now rather than when the retired webview finishes
        // dropping, so shortcuts work the instant the pane is gone.
        self.restore_parent_window_focus(window);
        self.release_retired_computer_backends(cx);
        self.focus.pending_focus_input = true;
        cx.notify();
    }

    /// Hands Win32 keyboard focus back to the GPUI window.
    ///
    /// The Computer View webview is a real Win32 child window. While it holds focus every
    /// keystroke goes to the remote desktop, so the composer, `Ctrl+K`, `Esc` and every
    /// other chord in Multibot go deaf. A click inside the webview never reaches GPUI, and
    /// a click anywhere in the GPUI chrome does, which is exactly when this runs.
    pub(crate) fn restore_parent_window_focus(&self, window: &Window) {
        #[cfg(windows)]
        if let Some(parent) = crate::browser_pane::windows::parent_handle(window) {
            crate::browser_pane::native::focus(parent);
        }
        #[cfg(not(windows))]
        let _ = window;
    }

    /// Drops the pane's state without a notification. Used by surface transitions that
    /// already repaint (the Inbox unmount owns no `Context`) and by
    /// [`Self::close_computer_view`].
    ///
    /// The backend is parked in [`RetiredBackends`] rather than dropped here, and the
    /// next render releases it outside the `App` borrow.
    pub(crate) fn teardown_computer_view(&mut self) {
        // A connect still creating its webview must not land in this pane or a later one.
        // A drag that is still running lets go of the mouse here too, so a pane closed
        // mid-drag never leaves the window capturing it.
        self.computer_split.cancel_drag();
        self.computer_connect_generation = self.computer_connect_generation.wrapping_add(1);
        if let Some(open) = self.computer.open_mut() {
            let backend = std::mem::replace(&mut open.backend_state, BackendState::Detached);
            self.retired_computer_backends.retire(backend);
        }
        // Dropping the state also drops the URL input entity, its subscription and the
        // SSH forward, so a closed pane owns no ssh child.
        self.computer = ComputerViewState::Closed;
    }

    /// Drops retired backends from a foreground task, which runs after the current
    /// event handler or frame has released the `App` borrow. Called from `render` and
    /// [`Self::close_computer_view`].
    pub(crate) fn release_retired_computer_backends(&mut self, cx: &mut Context<Self>) {
        if let Some(retired) = self.retired_computer_backends.take() {
            cx.spawn(async move |_, _| drop(retired)).detach();
        }
    }

    /// Marks a new connect attempt and returns its generation. Any attempt still
    /// creating its backend becomes stale.
    pub(crate) fn begin_computer_connect(&mut self) -> u64 {
        self.computer_connect_generation = self.computer_connect_generation.wrapping_add(1);
        if let Some(open) = self.computer.open_mut() {
            open.status = ComputerStatus::Connecting;
        }
        self.computer_connect_generation
    }

    /// Installs the outcome of connect attempt `generation` if it is still the current
    /// attempt on an open pane. A stale attempt (pane closed, or a newer connect began)
    /// changes nothing and hands its backend and tunnel back, so the caller can drop
    /// them outside any `App` borrow.
    ///
    /// `display_url` is the address the pane shows and remembers; the URL the webview
    /// navigated to may carry a password fragment and never lands in either place.
    #[must_use]
    fn finish_computer_connect(
        &mut self,
        generation: u64,
        display_url: SafeUrl,
        remember: bool,
        created: Result<BackendState, String>,
        tunnel: Option<computer_tunnel::ComputerTunnel>,
    ) -> StaleConnect {
        let current = generation == self.computer_connect_generation;
        let Some(open) = self.computer.open_mut().filter(|_| current) else {
            return StaleConnect {
                backend: created.ok(),
                tunnel,
            };
        };
        match created {
            Ok(mut backend) => {
                // The pane may have moved or resized while the webview was starting.
                if let Some(bounds) = open.bounds {
                    backend.set_bounds(bounds);
                }
                let replaced = replace_computer_backend(&mut open.backend_state, backend);
                open.url = Some(display_url.clone());
                open.status = ComputerStatus::Loaded;
                open.tunnel = tunnel;
                self.remember_computer_url(&display_url, remember);
                replaced
            }
            Err(error) => {
                let replaced =
                    replace_computer_backend(&mut open.backend_state, BackendState::Detached);
                open.status = ComputerStatus::Failed(error);
                StaleConnect {
                    backend: replaced.backend,
                    tunnel,
                }
            }
        }
    }

    /// Finishes attempt `generation` with a fresh preview backend, the way the Windows
    /// connect task finishes with a WebView2 one. True when the backend was installed.
    #[cfg(all(test, not(target_os = "windows")))]
    pub(crate) fn finish_preview_connect(&mut self, generation: u64, url: SafeUrl) -> bool {
        let current = generation == self.computer_connect_generation;
        let created = Ok(BackendState::Preview(PreviewBackend::new()));
        let stale = self.finish_computer_connect(generation, url, true, created, None);
        // A preview backend holds no native window, so releasing a replaced one here is
        // safe; the helper exists only on this platform.
        stale.release();
        current && self.computer.is_open()
    }

    /// The bounds connect attempt `generation` should create its webview at, or `None`
    /// when the attempt is stale.
    #[cfg(target_os = "windows")]
    fn computer_connect_bounds(&self, generation: u64) -> Option<PaneRect> {
        if generation != self.computer_connect_generation {
            return None;
        }
        self.computer
            .open()
            .map(|open| open.bounds.unwrap_or_default())
    }

    /// Creates the WebView2 backend for `url`.
    ///
    /// `wry` pumps Win32 messages while WebView2 starts. Doing that inside this click or
    /// Enter handler, while GPUI holds the `App` borrow, re-enters the borrow and
    /// panics (MBRU-391). So the handler only records the attempt; a foreground task
    /// creates the webview after the handler has returned, then installs it if the
    /// attempt is still current.
    #[cfg(target_os = "windows")]
    fn start_computer_backend(
        &mut self,
        url: SafeUrl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.begin_computer_connect();
        cx.notify();
        let parent = match windows_backend::ParentWindow::capture(window) {
            Ok(parent) => parent,
            Err(error) => {
                let stale = self.finish_computer_connect(generation, url, true, Err(error), None);
                stale.release();
                return;
            }
        };
        let scale_factor = window.scale_factor();
        cx.spawn(async move |this, cx| {
            let Ok(Some(bounds)) =
                this.read_with(cx, |view, _| view.computer_connect_bounds(generation))
            else {
                return;
            };
            let created = WebView2Backend::create(
                &parent,
                url.as_str(),
                webview2_data_dir(),
                bounds,
                scale_factor,
            )
            .map(|backend| BackendState::WebView2(Box::new(backend)));
            let stale = this.update(cx, |view, cx| {
                let stale = view.finish_computer_connect(generation, url, true, created, None);
                cx.notify();
                stale
            });
            // Released here, after `update` let go of the `App` borrow.
            if let Ok(stale) = stale {
                stale.release();
            }
        })
        .detach();
    }

    /// The preview backend holds no native window, so it is created synchronously
    /// through the same begin/finish bookkeeping the Windows path uses.
    #[cfg(not(target_os = "windows"))]
    fn start_computer_backend(
        &mut self,
        url: SafeUrl,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.begin_computer_connect();
        let created = Ok(BackendState::Preview(PreviewBackend::new()));
        let stale = self.finish_computer_connect(generation, url, true, created, None);
        // A synchronous connect always wins its generation, so nothing can be stranded.
        stale.release();
        cx.notify();
    }

    /// Records a successful connection so the next open can offer the same address.
    ///
    /// A tunnel address is never remembered: it is an ephemeral loopback port that stops
    /// forwarding the moment the pane closes, so re-opening always builds a fresh forward
    /// instead of offering a dead one. Only addresses the user typed last.
    fn remember_computer_url(&mut self, url: &SafeUrl, remember: bool) {
        if remember {
            self.last_computer_url = Some(url.clone());
            return;
        }
        if self
            .last_computer_url
            .as_ref()
            .is_some_and(|url| url.host() == "127.0.0.1")
        {
            self.last_computer_url = None;
        }
    }

    /// The SSH host whose desktop the pane should open by itself.
    ///
    /// Only a window that owns persisted user state gets one, so a headless GPUI test
    /// keeps the connect prompt it asserts on. The session's host wins, then the
    /// connected host, then the only configured host.
    pub(crate) fn active_computer_ssh_host(&self, cx: &gpui_kit::App) -> Option<SshHostConfig> {
        if !self.is_disk_persistence_enabled(cx) {
            return None;
        }
        let hosts = &self.settings.ssh_hosts;
        let active = self
            .selection
            .selected_session_host
            .as_deref()
            .or(self.connection.connected_host.as_deref());
        if let Some(active) = active
            && let Some(host) = hosts.iter().find(|host| {
                host.name.eq_ignore_ascii_case(active) || host.hostname.eq_ignore_ascii_case(active)
            })
        {
            return Some(host.clone());
        }
        if hosts.len() == 1 {
            return hosts.first().cloned();
        }
        None
    }

    /// Opens the host's noVNC desktop behind a fresh SSH forward.
    ///
    /// The forward and the password fetch both block, so they run on a blocking thread
    /// while the pane keeps painting its `Connecting…` state.
    fn start_computer_tunnel_connect(
        &mut self,
        host: SshHostConfig,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.begin_computer_connect();
        // A host switch replaces a live webview. Park it first so it drops outside the
        // `App` borrow, exactly as closing the pane does.
        self.retire_computer_backend();
        self.release_retired_computer_backends(cx);
        self.drop_computer_tunnel();
        // Recorded before the spawn, so a render that lands mid-connect sees the pane
        // already following this host and never starts a duplicate reconnect.
        if let Some(open) = self.computer.open_mut() {
            open.tunnel_host = Some(host.clone());
        }
        cx.notify();

        #[cfg(target_os = "windows")]
        let parent = match windows_backend::ParentWindow::capture(window) {
            Ok(parent) => parent,
            Err(error) => {
                self.fail_computer_connect(generation, error);
                cx.notify();
                return;
            }
        };
        #[cfg(target_os = "windows")]
        let scale_factor = window.scale_factor();
        let runtime = self.runtime.clone();

        cx.spawn_in(window, async move |this, cx| {
            let (tx, rx) = tokio::sync::oneshot::channel();
            drop(runtime.spawn_blocking(move || {
                let _ = tx.send(computer_tunnel::ComputerTunnel::open(
                    &host,
                    computer_tunnel::DEFAULT_REMOTE_NOVNC_PORT,
                ));
            }));
            let Ok(opened) = rx.await else {
                return;
            };
            let (tunnel, password) = match opened {
                Ok(opened) => opened,
                Err(error) => {
                    let _ = this.update_in(cx, |view, _, cx| {
                        view.fail_computer_connect(generation, error);
                        cx.notify();
                    });
                    return;
                }
            };
            let (display_url, navigate_url) =
                computer_tunnel::build_novnc_urls(tunnel.local_port(), password.as_deref());
            let prepared = this.update_in(cx, |view, window, cx| {
                view.prepare_tunnel_connect(generation, &display_url, window, cx)
            });
            let Ok(Some(bounds)) = prepared else {
                // Stale: the pane closed or a newer connect started. The forward dies
                // here, outside the `App` borrow.
                drop(tunnel);
                return;
            };
            // Windows places the WebView2 child at these bounds; the preview surface
            // paints the pane itself and ignores them.
            #[cfg(not(target_os = "windows"))]
            let _ = bounds;
            #[cfg(target_os = "windows")]
            let created = WebView2Backend::create(
                &parent,
                &navigate_url,
                webview2_data_dir(),
                bounds,
                scale_factor,
            )
            .map(|backend| BackendState::WebView2(Box::new(backend)));
            #[cfg(not(target_os = "windows"))]
            let created = {
                // Nothing to navigate here: the preview surface paints the pane itself.
                let _ = &navigate_url;
                Ok(BackendState::Preview(PreviewBackend::new()))
            };
            let stale = this.update_in(cx, |view, _, cx| {
                let stale = view.finish_computer_connect(
                    generation,
                    display_url,
                    false,
                    created,
                    Some(tunnel),
                );
                cx.notify();
                stale
            });
            if let Ok(stale) = stale {
                // Released here, after `update_in` let go of the `App` borrow.
                stale.release();
            }
        })
        .detach();
    }

    /// Puts the forward's real address in the URL bar and reports the bounds the webview
    /// must be created at, or `None` when this attempt is already stale.
    fn prepare_tunnel_connect(
        &mut self,
        generation: u64,
        url: &SafeUrl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<PaneRect> {
        if generation != self.computer_connect_generation {
            return None;
        }
        let input = self.computer.open()?.url_input.clone();
        input.update(cx, |state, cx| state.set_value(url.as_str(), window, cx));
        self.computer
            .open()
            .map(|open| open.bounds.unwrap_or_default())
    }

    /// Marks attempt `generation` failed, unless a newer attempt or a close won first.
    fn fail_computer_connect(&mut self, generation: u64, error: String) {
        if generation != self.computer_connect_generation {
            return;
        }
        if let Some(open) = self.computer.open_mut() {
            open.status = ComputerStatus::Failed(error);
        }
    }

    /// Kills the pane's SSH forward, if it has one, and stops following its host.
    fn drop_computer_tunnel(&mut self) {
        if let Some(open) = self.computer.open_mut() {
            open.tunnel = None;
            open.tunnel_host = None;
        }
    }

    /// Moves the pane's backend into [`RetiredBackends`], leaving an empty slot.
    fn retire_computer_backend(&mut self) {
        let Some(open) = self.computer.open_mut() else {
            return;
        };
        let backend = std::mem::replace(&mut open.backend_state, BackendState::Detached);
        self.retired_computer_backends.retire(backend);
    }

    /// True when `url` points at the port the pane's own forward serves, so the address
    /// shown in the bar keeps the tunnel it belongs to.
    fn computer_url_uses_tunnel(&self, url: &SafeUrl) -> bool {
        let Some(port) = self
            .computer
            .open()
            .and_then(|open| open.tunnel.as_ref())
            .map(computer_tunnel::ComputerTunnel::local_port)
        else {
            return false;
        };
        url_points_at_loopback_port(url, port)
    }

    /// Navigates an already-validated URL, creating the backend when there is none.
    fn navigate_computer_view_with_window(
        &mut self,
        url: SafeUrl,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A hand-typed address replaces the auto-opened forward unless it points at the
        // port that forward serves.
        if !self.computer_url_uses_tunnel(&url) {
            self.drop_computer_tunnel();
        }
        let Some(open) = self.computer.open_mut() else {
            return;
        };
        if !open.backend_state.is_live() {
            self.start_computer_backend(url, window, cx);
            return;
        }
        let result = open.backend_state.navigate(url.as_str());
        let navigated = result.is_ok();
        if navigated {
            let url = url.clone();
            self.remember_computer_url(&url, true);
        }
        if let Some(open) = self.computer.open_mut() {
            match result {
                Ok(()) => {
                    open.url = Some(url);
                    open.status = ComputerStatus::Loaded;
                }
                Err(error) => open.status = ComputerStatus::Failed(error),
            }
        }
        cx.notify();
    }

    /// Connect from a key handler or a click that already has the window.
    pub(crate) fn connect_computer_view_with_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.computer.open() else {
            return;
        };
        let typed = open.url_input.read(cx).value().to_string();
        match normalise_user_input(&typed) {
            Ok(url) => self.navigate_computer_view_with_window(url, window, cx),
            Err(error) => {
                if let Some(open) = self.computer.open_mut() {
                    open.status = ComputerStatus::Failed(error.message().to_string());
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn reload_computer_view_with_window(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.computer.open() else {
            return;
        };
        let live = open.backend_state.is_live();
        let loaded = open.url.clone();
        let failed = matches!(&open.status, ComputerStatus::Failed(_));
        if !live {
            // Nothing connected yet, or the last attempt failed: a configured host gets
            // a fresh forward instead of a dead ephemeral port.
            if (loaded.is_none() || failed)
                && let Some(host) = self.active_computer_ssh_host(cx)
            {
                self.start_computer_tunnel_connect(host, window, cx);
                return;
            }
            match loaded {
                Some(url) => self.navigate_computer_view_with_window(url, window, cx),
                None => self.connect_computer_view_with_window(window, cx),
            }
            return;
        }
        let result = self
            .computer
            .open()
            .map(|open| open.backend_state.reload())
            .unwrap_or(Ok(()));
        if let Some(open) = self.computer.open_mut() {
            match result {
                Ok(()) => open.status = ComputerStatus::Loaded,
                Err(error) => open.status = ComputerStatus::Failed(error),
            }
        }
        cx.notify();
    }

    /// Opens the loaded page in the user's normal browser. Starts nothing while the pane
    /// has no URL.
    pub(crate) fn open_computer_view_externally(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self
            .computer
            .open()
            .and_then(|open| open.url.as_ref())
            .map(|url| url.as_str().to_string())
        else {
            return;
        };
        // Re-validate at the boundary: only http/https ever reaches the OS.
        let Ok(safe) = validate_url(&url) else {
            return;
        };
        match open_in_external_browser(safe.as_str()) {
            Ok(()) => {
                self.notice = Some(format!("Opened {} in your browser.", safe.host()));
            }
            Err(error) => {
                if let Some(open) = self.computer.open_mut() {
                    open.status = ComputerStatus::Failed(error);
                }
            }
        }
        cx.notify();
    }

    /// Re-fits the backend to the pane measured this frame. Called from `render`, so it
    /// never notifies: the frame being built already carries the new size.
    pub(crate) fn sync_computer_view_bounds(&mut self) {
        let Some(open) = self.computer.open_mut() else {
            return;
        };
        let Some(bounds) = open.bounds else {
            return;
        };
        open.backend_state.set_bounds(bounds);
    }

    /// Keeps the pane on the session that owns it. Called from `render` before the pane
    /// itself is built, so a hide or a restore lands on the very same frame.
    ///
    /// A session that never opened the pane gets a clean full-width chat with no webview
    /// and no SSH forward, while the session that did open it keeps its preference and
    /// gets the pane back on return (Hard Invariant #4).
    pub(crate) fn sync_computer_view_session(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.active_computer_session_key();
        let owner = self
            .computer
            .open()
            .and_then(|open| open.owner_session_key.clone());
        // A pane already owned by the active session counts as wanted even when its key
        // moved (a session's host label settles once the daemon connects), so the pane
        // never closes under the session that just opened it.
        let wants_open = active.as_ref().is_some_and(|key| {
            self.computer_open_sessions.contains(key) || owner.as_ref() == Some(key)
        });
        let decision = computer_session_sync_decision(
            self.computer.is_open(),
            owner.as_deref(),
            active.as_deref(),
            wants_open,
            self.rooms.open.is_some(),
        );
        match decision {
            ComputerSessionSync::Keep => {}
            ComputerSessionSync::CloseAndKeepPreference => {
                self.teardown_computer_view();
                self.restore_parent_window_focus(window);
                self.release_retired_computer_backends(cx);
            }
            ComputerSessionSync::ReopenForActiveSession => {
                self.open_computer_view_inner(window, cx, false);
            }
            ComputerSessionSync::AttachAndSyncHost => {
                if let Some(open) = self.computer.open_mut() {
                    open.owner_session_key.clone_from(&active);
                }
                if let Some(key) = active {
                    self.computer_open_sessions.insert(key);
                }
                self.sync_computer_view_host(window, cx);
            }
        }
    }

    /// Retargets an open Computer View when the active session moves to another VPS.
    ///
    /// Only a pane that is already following a host moves. A hand-typed address stays
    /// exactly where the user put it. The new host is recorded before the forward starts,
    /// so every render during the connect sees the pane already on that host and starts
    /// no second forward.
    pub(crate) fn sync_computer_view_host(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tunnel_host = self
            .computer
            .open()
            .and_then(|open| open.tunnel_host.clone());
        let desired = self.active_computer_ssh_host(cx);
        if let Some(next_host) = desired
            && computer_host_sync_decision(tunnel_host.as_ref(), Some(&next_host))
                == ComputerHostSync::Reconnect
        {
            self.start_computer_tunnel_connect(next_host, window, cx);
        }
    }

    /// Escape closes the pane only while the URL field has focus, so the global
    /// `CloseOverlay` still owns Escape everywhere else.
    pub(crate) fn handle_computer_view_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.active_modal != crate::state::ActiveModal::None {
            return false;
        }
        let Some(open) = self.computer.open() else {
            return false;
        };
        if !open.url_input.read(cx).focus_handle(cx).is_focused(window) {
            return false;
        }
        if ev.keystroke.key.eq_ignore_ascii_case("escape") {
            self.close_computer_view(window, cx);
            window.prevent_default();
            cx.stop_propagation();
            return true;
        }
        false
    }

    /// Renders the pane, or `None` when it is closed so a closed Computer View adds no
    /// layout node and no allocation.
    pub(crate) fn render_computer_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        if !self.computer.is_open() {
            return None;
        }
        let open = self.computer.open()?;
        let status = open.status.clone();
        let backend = open.backend;
        // The scheme leads the readable URL so an `https://` page is visibly not an
        // `http://` one in the status line.
        let url_text = open
            .url
            .as_ref()
            .map(|url| format!("{}://{}", url.scheme().label(), url.host()))
            .unwrap_or_else(|| "No URL loaded".to_string());
        let live = open.backend_live();
        let input = open.url_input.clone();
        let focus_handle = open.focus_handle.clone();
        let dot = match &status {
            ComputerStatus::Loaded => theme::accent_green(),
            ComputerStatus::Connecting => theme::accent_amber(),
            ComputerStatus::Failed(_) => theme::accent_amber(),
            ComputerStatus::NeedsUrl => theme::text_muted(),
        };
        let status_color = match &status {
            ComputerStatus::NeedsUrl => theme::text_muted(),
            _ => theme::text_secondary(),
        };
        let status_label = computer_status_label(&status, open.tunnel_host.as_ref());

        let header = h_flex()
            .id("computer-header")
            .test_support()
            .w_full()
            .h(px(COMPUTER_HEADER_HEIGHT_PX))
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .px_3()
            .bg(theme::bg_sidebar())
            .border_b_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .w(px(7.0))
                    .h(px(7.0))
                    .flex_shrink_0()
                    .rounded(RADIUS_CHIP)
                    .bg(dot),
            )
            .child(
                div()
                    .id("computer-status")
                    .test_support()
                    .flex_shrink_0()
                    .text_size(px(11.5))
                    .text_color(status_color)
                    // Advertised so headless tests can read the pane's state without a
                    // screen reader or a screenshot.
                    .aria_value(status_label.clone())
                    .child(status_label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .rounded(RADIUS_CHIP)
                    .bg(theme::bg_canvas())
                    .border_1()
                    .border_color(theme::border_subtle())
                    .px_2()
                    .child(
                        Input::new(&input)
                            .id("computer-url-input")
                            .appearance(false),
                    ),
            )
            .child(
                Button::new("computer-reload")
                    .xsmall()
                    .icon(lucide_icon(icons::REFRESH_CW, 16.0))
                    .label("Reload")
                    .accessibility_label("Reload Computer View")
                    .tooltip("Reload")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.reload_computer_view_with_window(window, cx);
                    })),
            )
            .child(
                Button::new("computer-external")
                    .xsmall()
                    .icon(lucide_icon(icons::EXTERNAL_LINK, 16.0))
                    .label("Browser")
                    .accessibility_label("Open in external browser")
                    .tooltip("Open in browser")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_computer_view_externally(cx);
                    })),
            )
            .child(
                Button::new("computer-close")
                    .xsmall()
                    .icon(lucide_icon(icons::X, 12.0))
                    .label("Close")
                    .accessibility_label("Close Computer View")
                    .tooltip(crate::icons::shortcut_tooltip(
                        "Close Computer",
                        "browser.toggle",
                    ))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_computer_view(window, cx);
                    })),
            );

        let body: gpui_kit::AnyElement = if live {
            // The native webview paints over this area as a child window, so the body
            // reserves the space and advertises the URL underneath it.
            div()
                .id("computer-surface")
                .test_support()
                .flex_1()
                .min_h_0()
                .bg(theme::bg_canvas())
                .aria_value(url_text.clone())
                .child(
                    div()
                        .p_3()
                        .text_size(px(11.5))
                        .text_color(theme::text_muted())
                        .child(format!("{} · {url_text}", backend.label())),
                )
                .into_any_element()
        } else {
            let hint = match &status {
                ComputerStatus::Failed(_) => "Check the URL, then press Enter.",
                _ => "Type a noVNC or preview URL, then press Enter.",
            };
            v_flex()
                .id("computer-connect-prompt")
                .test_support()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .gap_2()
                .p_6()
                .bg(theme::bg_canvas())
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::text_primary())
                        .child("Computer View"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(theme::text_muted())
                        .child(hint),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(theme::text_muted())
                        .child(format!("Example: {DEFAULT_COMPUTER_URL}")),
                )
                .child(
                    div()
                        .id("computer-connect")
                        .role(Role::Button)
                        .test_support()
                        .rounded(RADIUS_CHIP)
                        .border_1()
                        .border_color(theme::border_subtle())
                        .bg(theme::bg_surface())
                        .px_3()
                        .py_1()
                        .text_size(px(11.5))
                        .text_color(theme::text_primary())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::bg_hover()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                if let Some(open) = this.computer.open() {
                                    open.url_input.update(cx, |state, cx| {
                                        state.set_value(DEFAULT_COMPUTER_URL, window, cx);
                                    });
                                }
                                this.connect_computer_view_with_window(window, cx);
                            }),
                        )
                        .child(format!("Connect to {DEFAULT_COMPUTER_URL}")),
                )
                .into_any_element()
        };

        let weak = cx.entity().downgrade();
        Some(
            v_flex()
                // The split wrapper owns the width and the divider draws the edge, so the
                // pane fills whatever the drag leaves it.
                .w_full()
                .min_w_0()
                .h_full()
                .flex_shrink_0()
                .min_h_0()
                .bg(theme::bg_canvas())
                .track_focus(&focus_handle)
                .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                    this.handle_computer_view_key_down(ev, window, cx);
                }))
                .capture_action(cx.listener(|this, _: &input::Escape, window, cx| {
                    if this.active_modal == crate::state::ActiveModal::None {
                        this.close_computer_view(window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                }))
                .capture_action(
                    cx.listener(|this, _: &crate::app::CloseOverlay, window, cx| {
                        if this.active_modal == crate::state::ActiveModal::None {
                            this.close_computer_view(window, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                        }
                    }),
                )
                .child(header)
                .child(body)
                .on_children_prepainted(move |child_bounds, _window, cx| {
                    // The surface body is the measured child; its window-client rectangle
                    // is what the backend should fill. No notify: layout already changed,
                    // so this frame carries the resize and the next one re-fits the webview.
                    let Some(bounds) = child_bounds.last() else {
                        return;
                    };
                    let rect = PaneRect {
                        x: bounds.origin.x.as_f32(),
                        y: bounds.origin.y.as_f32(),
                        width: bounds.size.width.as_f32(),
                        height: bounds.size.height.as_f32(),
                    };
                    let _ = weak.update(cx, |view, _cx| {
                        if let Some(open) = view.computer.open_mut() {
                            open.bounds = Some(rect);
                        }
                        view.sync_computer_view_bounds();
                    });
                })
                .id("computer-pane")
                .test_support()
                .into_any_element(),
        )
    }
}

impl crate::app::MultibotView {
    /// Saves the Computer View width the user settled on, into this window's settings
    /// and every other window sharing the same store.
    pub(crate) fn persist_computer_split(&mut self, cx: &mut Context<Self>) {
        self.settings.computer_split_ratio = Some(self.computer_split.ratio);
        self.sync_settings_to_shared(cx);
        if self.is_disk_persistence_enabled(cx)
            && let Err(error) = self.settings.save()
        {
            self.notice = Some(format!("Could not save computer pane width: {error}"));
        }
    }

    fn finish_computer_split_drag(&mut self, cx: &mut Context<Self>) {
        if self.computer_split.dragging {
            self.computer_split.cancel_drag();
            self.persist_computer_split(cx);
            cx.notify();
        }
    }

    /// Lays the chat surface and the Computer View pane side by side with a draggable
    /// divider between them, the same split the docked browser pane uses.
    ///
    /// Dragging writes a ratio and nothing else: settings are saved once, on mouse-up,
    /// so a drag across the window never hits the disk.
    pub(crate) fn render_chat_computer_split(
        &self,
        surface: gpui_kit::AnyElement,
        pane: gpui_kit::AnyElement,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        use gpui_kit::{
            MouseExitEvent, MouseMoveEvent, MouseUpEvent, component::h_flex,
            prelude::FluentBuilder, relative,
        };
        use multibot_core::browser_pane::{
            DEFAULT_SPLIT_RATIO, clamp_split_ratio, split_ratio_from_pointer_x,
        };

        let geometry_view = cx.entity().downgrade();
        let pointer_view = geometry_view.clone();
        let dragging = self.computer_split.dragging;
        let geometry = gpui_kit::canvas(
            move |bounds, _, cx| {
                let _ = geometry_view.update(cx, |view, cx| {
                    if view.computer_split.container_bounds != Some(bounds) {
                        view.computer_split.container_bounds = Some(bounds);
                        cx.notify();
                    }
                });
            },
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let view = pointer_view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if !phase.capture() {
                        return;
                    }
                    let _ = view.update(cx, |view, cx| {
                        if !view.computer_split.dragging {
                            return;
                        }
                        if event.pressed_button != Some(MouseButton::Left) {
                            view.computer_split.cancel_drag();
                            cx.notify();
                            return;
                        }
                        if let Some(bounds) = view.computer_split.container_bounds {
                            // Exclude the handle itself so both content panes keep their
                            // minimum width.
                            view.computer_split.ratio = split_ratio_from_pointer_x(
                                event.position.x.as_f32() + COMPUTER_SPLIT_HANDLE_WIDTH_PX / 2.0,
                                bounds.left().as_f32() + COMPUTER_SPLIT_HANDLE_WIDTH_PX,
                                bounds.size.width.as_f32() - COMPUTER_SPLIT_HANDLE_WIDTH_PX,
                            );
                            cx.notify();
                        }
                    });
                });
                let view = pointer_view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase.capture() && event.button == MouseButton::Left {
                        let _ = view.update(cx, |view, cx| view.finish_computer_split_drag(cx));
                    }
                });
                let view = pointer_view.clone();
                window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                    if phase.capture() {
                        let _ = view.update(cx, |view, cx| {
                            view.computer_split.cancel_drag();
                            cx.notify();
                        });
                    }
                });
            },
        )
        .absolute()
        .inset_0()
        .size_full();

        let divider = div()
            .id("computer-split-divider")
            .test_support()
            .group("computer-split-divider")
            .w(px(COMPUTER_SPLIT_HANDLE_WIDTH_PX))
            .h_full()
            .flex_shrink_0()
            .cursor_col_resize()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(1.0))
                    .h_full()
                    .bg(theme::border_subtle())
                    .group_hover("computer-split-divider", |el| {
                        el.w(px(2.0)).bg(theme::accent_blue())
                    })
                    .when(dragging, |el| el.w(px(2.0)).bg(theme::accent_blue())),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &gpui_kit::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if event.click_count >= 2 {
                        view.computer_split.cancel_drag();
                        view.computer_split.ratio = DEFAULT_SPLIT_RATIO;
                        view.persist_computer_split(cx);
                    } else {
                        view.computer_split.dragging = true;
                        #[cfg(windows)]
                        if let Some(parent) = crate::browser_pane::windows::parent_handle(window) {
                            crate::browser_pane::native::set_mouse_capture(parent);
                        }
                        #[cfg(not(windows))]
                        let _ = window;
                    }
                    cx.notify();
                }),
            );
        let ratio = self.computer_split.ratio;
        let pane = div()
            .h_full()
            .flex_shrink_0()
            .min_w_0()
            .w(relative(ratio))
            .when_some(self.computer_split.container_bounds, |el, bounds| {
                let width = (bounds.size.width.as_f32() - COMPUTER_SPLIT_HANDLE_WIDTH_PX).max(0.0);
                el.w(px(width * clamp_split_ratio(ratio, width)))
            })
            .child(pane);
        h_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .id("computer-split-chat")
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(surface),
            )
            .child(divider)
            .child(pane)
            .child(geometry)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expect_ok(input: &str) -> SafeUrl {
        validate_url(input).unwrap_or_else(|error| panic!("{input} must validate: {error:?}"))
    }

    fn test_host(name: &str, hostname: &str, user: &str, port: u16) -> SshHostConfig {
        SshHostConfig {
            name: name.to_string(),
            hostname: hostname.to_string(),
            user: user.to_string(),
            port,
            identity_file: None,
        }
    }

    #[test]
    fn computer_hosts_match_checks_name_endpoint_user_and_port() {
        let hetzner = test_host("VPS Hetzner", "hetzner.example.com", "valentin", 22);
        assert!(computer_hosts_match(
            &hetzner,
            &test_host("vps hetzner", "HETZNER.example.com", "valentin", 22)
        ));
        assert!(!computer_hosts_match(
            &hetzner,
            &test_host("VPS Contabo", "hetzner.example.com", "valentin", 22)
        ));
        assert!(!computer_hosts_match(
            &hetzner,
            &test_host("VPS Hetzner", "contabo.example.com", "valentin", 22)
        ));
        assert!(!computer_hosts_match(
            &hetzner,
            &test_host("VPS Hetzner", "hetzner.example.com", "root", 22)
        ));
        assert!(!computer_hosts_match(
            &hetzner,
            &test_host("VPS Hetzner", "hetzner.example.com", "valentin", 2222)
        ));
    }

    #[test]
    fn computer_status_label_includes_tunnel_host_only_when_tunneled() {
        let hetzner = test_host("VPS Hetzner", "hetzner.example.com", "valentin", 22);
        let contabo = test_host("VPS Contabo", "contabo.example.com", "valentin", 22);
        // A hand-typed address keeps every word the pane always said.
        assert_eq!(
            computer_status_label(&ComputerStatus::Loaded, None),
            "Connected"
        );
        assert_eq!(
            computer_status_label(&ComputerStatus::Connecting, None),
            "Connecting…"
        );
        assert_eq!(
            computer_status_label(&ComputerStatus::NeedsUrl, None),
            "Enter a URL to start"
        );
        // A tunnelled pane names the host it is looking at.
        assert_eq!(
            computer_status_label(&ComputerStatus::Loaded, Some(&hetzner)),
            "Connected · VPS Hetzner"
        );
        assert_eq!(
            computer_status_label(&ComputerStatus::Connecting, Some(&contabo)),
            "Connecting · VPS Contabo"
        );
        // A prompt or a failure reads the same with or without a host.
        assert_eq!(
            computer_status_label(&ComputerStatus::NeedsUrl, Some(&hetzner)),
            "Enter a URL to start"
        );
        assert_eq!(
            computer_status_label(&ComputerStatus::Failed("boom".into()), Some(&hetzner)),
            "Could not connect: boom"
        );
    }

    #[test]
    fn computer_view_is_owned_by_the_session_that_opened_it() {
        use ComputerSessionSync as Sync;
        // Session A opened the pane and we switch to session B, which never did: the
        // pane goes so B holds no webview, and A keeps its preference in the set.
        assert_eq!(
            computer_session_sync_decision(true, Some("a"), Some("b"), false, false),
            Sync::CloseAndKeepPreference
        );
        // Back on A, which still wants it open, and no pane is mounted: restore it.
        assert_eq!(
            computer_session_sync_decision(false, None, Some("a"), true, false),
            Sync::ReopenForActiveSession
        );
        // A and C both want it open: hand the live pane to C instead of rebuilding it,
        // so two sessions on the same host keep one seamless connection.
        assert_eq!(
            computer_session_sync_decision(true, Some("a"), Some("c"), true, false),
            Sync::AttachAndSyncHost
        );
        // A session that wants the pane and already owns it has nothing to change.
        assert_eq!(
            computer_session_sync_decision(true, Some("a"), Some("a"), true, false),
            Sync::AttachAndSyncHost
        );
        // A session with no preference and no pane renders a plain full-width chat.
        assert_eq!(
            computer_session_sync_decision(false, None, Some("b"), false, false),
            Sync::Keep
        );
    }

    #[test]
    fn computer_view_sessionless_and_room_panes_are_left_alone() {
        use ComputerSessionSync as Sync;
        // No session selected (headless tests): whatever the pane is doing stays as is.
        assert_eq!(
            computer_session_sync_decision(true, None, None, false, false),
            Sync::Keep
        );
        assert_eq!(
            computer_session_sync_decision(false, None, None, false, false),
            Sync::Keep
        );
        // A room covers the chat column, so a session-owned pane is hidden and its
        // session keeps the preference for when the room closes.
        assert_eq!(
            computer_session_sync_decision(true, Some("a"), None, false, true),
            Sync::CloseAndKeepPreference
        );
        // A sessionless pane is not owned by anyone, so a room leaves it untouched.
        assert_eq!(
            computer_session_sync_decision(true, None, None, false, true),
            Sync::Keep
        );
        assert_eq!(
            computer_session_sync_decision(false, None, Some("a"), true, true),
            Sync::Keep
        );
    }

    #[test]
    fn switching_session_host_triggers_tunnel_host_change_only_for_tunneled_pane() {
        let hetzner = test_host("VPS Hetzner", "hetzner.example.com", "valentin", 22);
        let contabo = test_host("VPS Contabo", "contabo.example.com", "valentin", 22);
        // Same host: nothing to do, so a normal render never restarts the forward.
        assert_eq!(
            computer_host_sync_decision(Some(&hetzner), Some(&hetzner)),
            ComputerHostSync::Idle
        );
        // Another host while following one: the forward must follow the session.
        assert_eq!(
            computer_host_sync_decision(Some(&hetzner), Some(&contabo)),
            ComputerHostSync::Reconnect
        );
        // A hand-typed address is never clobbered by a session switch.
        assert_eq!(
            computer_host_sync_decision(None, Some(&contabo)),
            ComputerHostSync::Idle
        );
        // No host on either side leaves the pane alone.
        assert_eq!(
            computer_host_sync_decision(Some(&hetzner), None),
            ComputerHostSync::Idle
        );
    }

    #[test]
    fn replace_computer_backend_returns_replaced_live_backend_in_stale_connect() {
        let mut slot = BackendState::Detached;
        // The first connect replaces an empty slot, so it strands nothing.
        assert!(!replace_computer_backend(&mut slot, BackendState::Detached).holds_backend());
        #[cfg(not(target_os = "windows"))]
        {
            let first =
                replace_computer_backend(&mut slot, BackendState::Preview(PreviewBackend::new()));
            assert!(!first.holds_backend());
            assert!(slot.is_live());
            // A host switch replaces a live backend, and it travels back in the stale
            // handoff instead of being dropped inside the `App` borrow.
            let replaced =
                replace_computer_backend(&mut slot, BackendState::Preview(PreviewBackend::new()));
            assert!(replaced.holds_backend());
        }
    }

    #[test]
    fn novnc_clipboard_bridge_is_scoped_to_loopback_vnc_html() {
        let script = NOVNC_CLIPBOARD_BRIDGE_JS;
        // Scoped to the pane's own forward, so a typed address never gets the bridge.
        assert!(script.contains("'127.0.0.1'"));
        assert!(script.contains("'localhost'"));
        assert!(script.contains("/vnc.html"));
        assert!(script.contains("location.hostname"));
        // Host to remote rides noVNC's own change handler, so the paste reaches X11.
        assert!(script.contains("noVNC_clipboard_text"));
        assert!(script.contains("new Event('change'"));
        // Both paste chords are bridged, and a right-click paste sees a fresh clipboard.
        assert!(script.contains("KeyV"));
        assert!(script.contains("pointerdown"));
        assert!(script.contains("clipboard.readText"));
        // Remote to host copies back through the textarea setter noVNC writes.
        assert!(script.contains("clipboard.writeText"));
        assert!(script.contains("Object.defineProperty"));
        // Nothing fires before the page has a DOM.
        assert!(script.contains("DOMContentLoaded"));
    }

    #[test]
    fn http_and_https_urls_are_allowed() {
        assert_eq!(expect_ok("http://localhost:6080").scheme(), UrlScheme::Http);
        assert_eq!(
            expect_ok("https://vnc.example.com").scheme(),
            UrlScheme::Https
        );
        assert_eq!(
            expect_ok("  https://vnc.example.com/a/b  ").as_str(),
            "https://vnc.example.com/a/b"
        );
        assert_eq!(
            expect_ok("http://127.0.0.1:6080/vnc.html?autoconnect=1").host(),
            "127.0.0.1"
        );
        assert_eq!(
            expect_ok("https://user:pw@vnc.example.com").host(),
            "vnc.example.com"
        );
        assert_eq!(expect_ok("http://[::1]:6080").host(), "[::1]");
        assert_eq!(expect_ok("http://user@[fe80::1]:80/x").host(), "[fe80::1]");
    }

    #[test]
    fn dangerous_schemes_are_rejected() {
        for bad in [
            "javascript:alert(1)",
            "file:///c:/windows/system32/calc.exe",
            "data:text/html,<script>alert(1)</script>",
            "about:blank",
            "ws://localhost:6080",
            "vnc://localhost:6080",
        ] {
            assert!(validate_url(bad).is_err(), "{bad} must be rejected");
        }
        assert_eq!(validate_url("javascript:alert(1)"), Err(UrlError::NotHttp));
        assert_eq!(validate_url("file:///c:/x"), Err(UrlError::NotAllowed));
        assert_eq!(validate_url("data:text/html,x"), Err(UrlError::NotHttp));
    }

    #[test]
    fn control_characters_and_empty_input_are_rejected() {
        assert_eq!(validate_url("   "), Err(UrlError::Empty));
        assert_eq!(
            validate_url("http://localhost:6080\r\nHost: evil"),
            Err(UrlError::ControlCharacters)
        );
        assert_eq!(
            validate_url("http://local\u{0}host"),
            Err(UrlError::ControlCharacters)
        );
        assert_eq!(
            validate_url("http://local\thost"),
            Err(UrlError::ControlCharacters)
        );
    }

    #[test]
    fn over_long_and_hostless_urls_are_rejected() {
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_LEN));
        assert_eq!(validate_url(&long), Err(UrlError::TooLong));
        assert_eq!(validate_url("http://"), Err(UrlError::MissingHost));
        assert_eq!(validate_url("https:///path"), Err(UrlError::MissingHost));
        assert_eq!(validate_url("http://:6080"), Err(UrlError::MissingHost));
        assert_eq!(
            validate_url("http://user@:6080"),
            Err(UrlError::MissingHost)
        );
        assert_eq!(validate_url("localhost:6080"), Err(UrlError::MissingScheme));
    }

    #[test]
    fn bare_host_and_port_gain_an_http_scheme() {
        assert_eq!(
            normalise_user_input("localhost:6080").unwrap().as_str(),
            "http://localhost:6080"
        );
        assert_eq!(
            normalise_user_input("127.0.0.1:6080/vnc.html")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:6080/vnc.html"
        );
        assert_eq!(
            normalise_user_input("https://vnc.example.com")
                .unwrap()
                .as_str(),
            "https://vnc.example.com"
        );
    }

    #[test]
    fn bare_input_cannot_smuggle_a_scheme() {
        assert_eq!(
            normalise_user_input("javascript:alert(1)"),
            Err(UrlError::NotHttp)
        );
        assert_eq!(
            normalise_user_input("file:/etc/passwd"),
            Err(UrlError::NotHttp)
        );
        assert!(normalise_user_input("data:text/html,x").is_err());
        assert_eq!(normalise_user_input("  "), Err(UrlError::Empty));
    }

    #[test]
    fn webview2_data_dir_lives_inside_the_multibot_tree() {
        let dir = webview2_data_dir();
        assert!(dir.ends_with(WEBVIEW2_DIR_NAME), "unexpected dir: {dir:?}");
        assert!(
            data_dir_is_isolated(&dir),
            "data dir must stay isolated: {dir:?}"
        );
        let lower = dir.to_string_lossy().to_ascii_lowercase();
        assert!(
            !lower.contains("zigshell"),
            "leaked legacy profile path: {dir:?}"
        );
    }

    #[test]
    fn webview2_data_dir_honors_the_isolated_profile_override() {
        // A child process keeps the override away from the parallel test process.
        let dir = std::env::temp_dir().join("multibot-computer-view-profile-test");
        if std::env::var_os("MULTIBOT_COMPUTER_VIEW_TEST_CHILD").is_some() {
            let resolved = webview2_data_dir();
            assert!(resolved.starts_with(&dir), "override ignored: {resolved:?}");
            assert!(resolved.ends_with(WEBVIEW2_DIR_NAME));
            return;
        }
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "computer_view::tests::webview2_data_dir_honors_the_isolated_profile_override",
            ])
            .env("MULTIBOT_DATA_DIR", &dir)
            .env("MULTIBOT_COMPUTER_VIEW_TEST_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn closed_pane_owns_no_backend_handle() {
        let state = ComputerViewState::default();
        assert!(!state.is_open());
        assert_eq!(state.backend_handle_count(), 0);
        assert!(state.backend().is_none());
        assert!(state.open().is_none());
    }

    #[test]
    fn backend_labels_and_process_ownership_are_stable() {
        assert_eq!(ComputerBackend::WebView2.label(), "WebView2");
        assert_eq!(ComputerBackend::Preview.label(), "Preview");
        assert!(ComputerBackend::WebView2.owns_process());
        assert!(!ComputerBackend::Preview.owns_process());
        assert_eq!(
            current_backend(),
            if cfg!(target_os = "windows") {
                ComputerBackend::WebView2
            } else {
                ComputerBackend::Preview
            }
        );
    }

    #[test]
    fn status_lines_read_plainly() {
        assert_eq!(ComputerStatus::NeedsUrl.label(), "Enter a URL to start");
        assert_eq!(ComputerStatus::Loaded.label(), "Connected");
        assert_eq!(
            ComputerStatus::Failed("boom".into()).label(),
            "Could not connect: boom"
        );
    }

    #[test]
    fn url_errors_say_what_to_do_next() {
        assert_eq!(UrlError::Empty.message(), "Enter a URL to connect.");
        assert_eq!(
            UrlError::NotAllowed.message(),
            "Only http:// and https:// links are allowed."
        );
        assert_eq!(UrlError::MissingHost.message(), "That URL has no host.");
    }

    #[test]
    fn detached_backend_refuses_work_and_holds_no_dir() {
        let mut backend = BackendState::Detached;
        assert!(!backend.is_live());
        assert!(backend.navigate("http://localhost:6080").is_err());
        assert!(backend.reload().is_err());
        assert!(backend.data_dir().is_none());
        backend.teardown();
        assert!(!backend.is_live());
    }

    #[test]
    fn pane_rect_keeps_its_origin_and_scales_to_physical_pixels() {
        let rect = PaneRect {
            x: 260.0,
            y: 34.0,
            width: 300.0,
            height: 200.0,
        };
        assert_eq!(
            rect.to_physical(1.5),
            PhysicalPaneRect {
                x: 390,
                y: 51,
                width: 450,
                height: 300,
            }
        );
        assert_eq!(
            rect.to_physical(1.0),
            PhysicalPaneRect {
                x: 260,
                y: 34,
                width: 300,
                height: 200,
            }
        );
    }

    #[test]
    fn unmeasured_pane_rect_never_asks_for_a_zero_sized_window() {
        assert_eq!(
            PaneRect::default().to_physical(2.0),
            PhysicalPaneRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }
        );
        // A bogus scale factor falls back to 1x instead of collapsing the pane.
        let rect = PaneRect {
            x: 10.0,
            y: 20.0,
            width: 30.0,
            height: 40.0,
        };
        assert_eq!(
            rect.to_physical(0.0),
            PhysicalPaneRect {
                x: 10,
                y: 20,
                width: 30,
                height: 40,
            }
        );
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn retired_backends_hold_only_live_backends_until_taken() {
        let mut retired = RetiredBackends::default();
        retired.retire(BackendState::Detached);
        assert_eq!(retired.len(), 0);
        assert!(retired.take().is_none());
        retired.retire(BackendState::Preview(PreviewBackend::new()));
        assert_eq!(retired.len(), 1);
        assert_eq!(retired.take().map(|backends| backends.len()), Some(1));
        assert_eq!(retired.len(), 0);
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn preview_backend_tracks_bounds_and_is_torn_down() {
        let mut backend = BackendState::Preview(PreviewBackend::new());
        assert!(backend.is_live());
        let rect = PaneRect {
            x: 260.0,
            y: 34.0,
            width: 640.0,
            height: 480.0,
        };
        backend.set_bounds(rect);
        match &backend {
            BackendState::Preview(preview) => assert_eq!(preview.bounds(), Some(rect)),
            _ => panic!("expected the preview backend"),
        }
        assert!(backend.navigate("http://localhost:6080").is_ok());
        assert!(backend.reload().is_ok());
        backend.teardown();
        assert!(!backend.is_live());
    }

    #[test]
    fn only_the_forwards_own_port_keeps_the_tunnel() {
        let url = |text: &str| validate_url(text).unwrap();
        assert!(url_points_at_loopback_port(
            &url("http://127.0.0.1:43117/vnc.html?autoconnect=1&resize=scale"),
            43117
        ));
        assert!(url_points_at_loopback_port(
            &url("http://127.0.0.1:43117"),
            43117
        ));
        assert!(!url_points_at_loopback_port(
            &url("http://127.0.0.1:43118/vnc.html"),
            43117
        ));
        assert!(!url_points_at_loopback_port(
            &url("http://localhost:43117/vnc.html"),
            43117
        ));
        assert!(!url_points_at_loopback_port(
            &url("https://vnc.example.com"),
            43117
        ));
    }
}

#[cfg(all(test, target_os = "windows"))]
mod windows_tests {
    use super::*;

    #[test]
    fn webview2_bounds_convert_to_physical_pixels() {
        let bounds = PaneRect {
            x: 260.0,
            y: 34.0,
            width: 300.0,
            height: 200.0,
        };
        let rect = windows_backend::rect_from_bounds(bounds, 2.0);
        let size = match rect.size {
            wry::dpi::Size::Physical(size) => size,
            other => panic!("expected a physical size, got {other:?}"),
        };
        assert_eq!((size.width, size.height), (600, 400));
        let position = match rect.position {
            wry::dpi::Position::Physical(position) => position,
            other => panic!("expected a physical position, got {other:?}"),
        };
        assert_eq!((position.x, position.y), (520, 68));
    }

    #[test]
    fn zero_bounds_never_ask_for_a_zero_sized_window() {
        let rect = windows_backend::rect_from_bounds(PaneRect::default(), 1.0);
        let size = match rect.size {
            wry::dpi::Size::Physical(size) => size,
            other => panic!("expected a physical size, got {other:?}"),
        };
        assert_eq!((size.width, size.height), (1, 1));
    }
}
