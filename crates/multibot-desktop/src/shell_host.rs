use crate::app::MultibotView;
use crate::state::{ActiveModal, MainSurface};
use crate::theme;
use anyhow::{Result, bail};
use gpui_kit::{
    Context, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled,
    TestSupportExt, Window,
    component::{Sizable, button::Button, h_flex, v_flex},
    div,
    prelude::FluentBuilder,
    px,
};
use multibot_core::{SshHostConfig, daemon_client::validate_ssh_host};
use multibot_proto::{AgentKind, LocalWindowsShell, valid_shell_client_id, valid_shell_session_id};
use std::{collections::HashMap, ffi::OsStr, path::Path};

pub const SHELL_HEADER_HEIGHT: f32 = 44.0;

#[cfg(any(windows, test))]
fn shell_hooks_needed(windows: impl IntoIterator<Item = usize>) -> bool {
    windows.into_iter().any(|hwnd| hwnd != 0)
}

#[cfg(any(windows, test))]
fn shell_mouse_hook_interested(code: i32, message: u32, visible: bool) -> bool {
    // WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEWHEEL. Never inspect mouse movement.
    code >= 0 && matches!(message, 0x0201 | 0x0202 | 0x020A) && visible
}

#[cfg(any(windows, test))]
fn compute_console_grid(
    client_w: i32,
    client_h: i32,
    cell_w: i32,
    cell_h: i32,
) -> Option<(i16, i16)> {
    if client_w <= 0 || client_h <= 0 || cell_w <= 0 || cell_h <= 0 {
        return None;
    }
    Some((
        (client_w / cell_w).clamp(20, 32766) as i16,
        (client_h / cell_h).clamp(4, 32766) as i16,
    ))
}

#[cfg(any(windows, test))]
fn console_url_at_cell(cells: &[u16], cols: usize, row: usize, col: usize) -> Option<String> {
    if cols == 0 || col >= cols || row.checked_mul(cols)?.checked_add(col)? >= cells.len() {
        return None;
    }
    let mut first = row;
    while first > 0 && cells[first * cols - 1] > b' ' as u16 {
        first -= 1;
    }
    let mut last = row;
    while (last + 1) * cols < cells.len() && cells[(last + 1) * cols - 1] > b' ' as u16 {
        last += 1;
    }
    let start = first * cols;
    let clicked = row * cols + col;
    let end = ((last + 1) * cols).min(cells.len());
    let text = String::from_utf16_lossy(&cells[start..end]);
    let byte = String::from_utf16_lossy(&cells[start..clicked]).len();
    crate::external_url::url_at_byte(&text, byte).map(str::to_string)
}

#[cfg(any(windows, test))]
fn console_paste_chunks(
    text: &[u16],
    bracketed_paste: bool,
) -> impl Iterator<Item = Vec<u16>> + '_ {
    let bracketed = bracketed_paste && text.iter().any(|&c| c == 13 || c == 10);
    let mut input = text.iter().copied().peekable();
    let normalized = std::iter::from_fn(move || {
        let c = input.next()?;
        if c == 13 && input.peek() == Some(&10) {
            input.next();
        }
        Some(if c == 10 { 13 } else { c })
    });
    let prefix: &[u16] = if bracketed {
        &[27, 91, 50, 48, 48, 126]
    } else {
        &[]
    };
    let suffix: &[u16] = if bracketed {
        &[27, 91, 50, 48, 49, 126]
    } else {
        &[]
    };
    let mut encoded = prefix
        .iter()
        .copied()
        .chain(normalized)
        .chain(suffix.iter().copied());
    std::iter::from_fn(move || {
        let chunk: Vec<_> = encoded.by_ref().take(128).collect();
        (!chunk.is_empty()).then_some(chunk)
    })
}

#[cfg(any(windows, test))]
fn console_wheel_params(delta: i16, ctrl: bool, shift: bool, x: i32, y: i32) -> (usize, isize) {
    let modifiers = if ctrl { 0x0008 } else { 0 } | if shift { 0x0004 } else { 0 };
    let wparam = ((delta as u16 as u32) << 16) | modifiers;
    let lparam = (x as u16 as u32) | ((y as u16 as u32) << 16);
    (wparam as usize, lparam as isize)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellLaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    /// Starting folder of a local shell; an SSH shell already starts where its tmux session does.
    pub cwd: Option<String>,
    /// A remote shell understands paste markers; `cmd` and PowerShell would type them out.
    pub bracketed_paste: bool,
}

/// PowerShell 7 from `PATH` or its standard install folder, else the PowerShell Windows ships.
fn resolve_pwsh(path: Option<&OsStr>, program_files: Option<&OsStr>) -> String {
    path.into_iter()
        .flat_map(std::env::split_paths)
        .chain(program_files.map(|dir| Path::new(dir).join("PowerShell").join("7")))
        .map(|dir| dir.join("pwsh.exe"))
        .find(|candidate| candidate.is_file())
        .map_or_else(
            || "powershell.exe".into(),
            |program| program.to_string_lossy().into_owned(),
        )
}

impl ShellLaunchSpec {
    pub fn for_local_windows(flavor: &str, cwd: Option<&str>) -> Result<Self> {
        let (program, args) = match LocalWindowsShell::from_id(flavor) {
            Some(LocalWindowsShell::Pwsh) => (
                resolve_pwsh(
                    std::env::var_os("PATH").as_deref(),
                    std::env::var_os("ProgramFiles").as_deref(),
                ),
                vec!["-NoLogo".into()],
            ),
            Some(LocalWindowsShell::Cmd) => (
                std::env::var("COMSPEC")
                    .ok()
                    .filter(|program| !program.trim().is_empty())
                    .unwrap_or_else(|| "cmd.exe".into()),
                Vec::new(),
            ),
            None => bail!("Unknown local shell: {flavor}"),
        };
        Ok(Self {
            program,
            args,
            cwd: cwd.map(Into::into),
            bracketed_paste: false,
        })
    }

    pub fn from_host_and_session(
        host: &SshHostConfig,
        client_id: &str,
        session_name: &str,
    ) -> Result<Self> {
        validate_ssh_host(host)?;
        if !valid_shell_client_id(client_id) {
            bail!("Invalid shell client ID");
        }
        if !valid_shell_session_id(session_name) {
            bail!("Invalid tmux session name");
        }
        let mut args = vec![
            "-t".into(),
            "-o".into(),
            "ServerAliveInterval=30".into(),
            "-o".into(),
            "ServerAliveCountMax=3".into(),
            "-o".into(),
            "StrictHostKeyChecking=accept-new".into(),
            "-p".into(),
            host.port.to_string(),
        ];
        if let Some(key) = host.validated_identity_file()? {
            args.extend(["-i".into(), key.into()]);
        }
        args.extend([
            "--".into(),
            host.ssh_target(),
            format!(
                // The outer shell owns cleanup; the subshell becomes tmux, not another SSH client.
                "trap 'rm -f -- \"$HOME/.multibot/clients/{client_id}.tty\"' EXIT; trap 'exit 129' HUP INT TERM; \
                 (mkdir -p \"$HOME/.multibot/clients\" && \
                 tty > \"$HOME/.multibot/clients/{client_id}.tty\" && \
                 exec tmux set-option -w -t '={target}:' window-size latest \\; attach-session -t '={target}')",
                target = session_name.replace('\'', "'\\''")
            ),
        ]);
        Ok(Self {
            program: multibot_core::resolve_ssh_program("ssh.exe")
                .to_string_lossy()
                .into_owned(),
            args,
            cwd: None,
            bracketed_paste: true,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellViewportRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}
impl ShellViewportRect {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn from_window(width: f32, height: f32, sidebar: f32, header: f32, scale: f32) -> Self {
        Self::from_bounds(
            sidebar,
            header,
            (width - sidebar).max(0.0),
            (height - header).max(0.0),
            scale,
        )
    }
    pub fn from_bounds(x: f32, y: f32, width: f32, height: f32, scale: f32) -> Self {
        let pixels = |n: f32| (n.max(0.0) * scale.max(0.0)).round() as i32;
        let x1 = pixels(x);
        let y1 = pixels(y);
        Self {
            x: x1,
            y: y1,
            width: (pixels(x + width.max(0.0)) - x1).max(0),
            height: (pixels(y + height.max(0.0)) - y1).max(0),
        }
    }
}

pub(crate) fn should_show_embedded_shell(
    surface: MainSurface,
    modal: ActiveModal,
    agent: Option<AgentKind>,
    find_open: bool,
    rename_open: bool,
) -> bool {
    surface == MainSurface::Chat
        && modal == ActiveModal::None
        && agent == Some(AgentKind::Shell)
        && !find_open
        && !rename_open
}

#[cfg(any(windows, test))]
fn should_restore_shell_focus(
    window_active: bool,
    surface: MainSurface,
    modal: ActiveModal,
    agent: Option<AgentKind>,
    find_open: bool,
    rename_open: bool,
    browser_url_focused: bool,
) -> bool {
    window_active
        && !browser_url_focused
        && should_show_embedded_shell(surface, modal, agent, find_open, rename_open)
}

#[cfg(any(windows, test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShellShortcut {
    Paste,
    Forward(&'static str),
}

#[cfg(any(windows, test))]
fn shell_shortcut(key: u32, ctrl: bool, alt: bool, shift: bool) -> Option<ShellShortcut> {
    if key == 0x56 && ctrl && !alt {
        return Some(ShellShortcut::Paste);
    }
    registered_native_shortcut(key, ctrl, alt, shift)
        .map(|spec| ShellShortcut::Forward(spec.gpui_key))
}

#[cfg(any(windows, test))]
pub(crate) fn registered_native_shortcut(
    key: u32,
    ctrl: bool,
    alt: bool,
    shift: bool,
) -> Option<&'static multibot_keys::ShortcutSpec> {
    // Keep interrupt, EOF, suspend, and Escape terminal-owned even if the app binds them.
    if (ctrl && alt) || (ctrl && !alt && !shift && matches!(key, 0x43 | 0x44 | 0x5A)) || key == 0x1B
    {
        return None;
    }
    let name = match key {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(key)?.to_ascii_lowercase().to_string(),
        0xBC => ",".into(),
        0xBD => "-".into(),
        0xBB => "=".into(),
        0xBA => ";".into(),
        0xBF => "/".into(),
        0xDB => "[".into(),
        0xDD => "]".into(),
        0x09 => "tab".into(),
        0x20 => "space".into(),
        0x25 => "left".into(),
        0x27 => "right".into(),
        0x26 => "up".into(),
        0x28 => "down".into(),
        0x70 => "f1".into(),
        0x71 => "f2".into(),
        0x1B => "escape".into(),
        _ => return None,
    };
    let chord = format!(
        "{}{}{}{name}",
        if ctrl { "ctrl-" } else { "" },
        if alt { "alt-" } else { "" },
        if shift { "shift-" } else { "" }
    );
    // Only app-owned bindings escape the console. Unbound Ctrl+C/L stay terminal-owned.
    multibot_keys::by_gpui_key(&chord).filter(|spec| spec.wired)
}

#[cfg(any(windows, test))]
fn windows_quote(arg: &str) -> String {
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        if c == '\\' {
            slashes += 1;
            continue;
        }
        if c == '"' {
            out.extend(std::iter::repeat_n('\\', slashes * 2 + 1));
        } else {
            out.extend(std::iter::repeat_n('\\', slashes));
        }
        out.push(c);
        slashes = 0;
    }
    out.extend(std::iter::repeat_n('\\', slashes * 2));
    out.push('"');
    out
}

enum ShellConnection {
    #[cfg(any(windows, test))]
    Connecting(u64),
    #[cfg(windows)]
    Connected {
        handle: native::EmbeddedShellHandle,
    },
    #[cfg(test)]
    TestConnected {
        handle: TestShellHandle,
    },
    Disconnected(String),
}

#[cfg(test)]
#[derive(Default)]
struct TestShellHandle {
    rect: Option<ShellViewportRect>,
    visible: bool,
    resizes: usize,
}

#[cfg(any(windows, test))]
impl ShellConnection {
    fn reconcile(
        &mut self,
        parent: usize,
        active: bool,
        rect: Option<ShellViewportRect>,
        focus: bool,
    ) {
        match self {
            #[cfg(windows)]
            Self::Connected { handle } => handle.reconcile(parent, active, rect, focus),
            #[cfg(test)]
            Self::TestConnected { handle } => {
                let _ = (parent, focus);
                handle.visible = active;
                if active
                    && let Some(rect) = rect
                    && handle.rect != Some(rect)
                {
                    handle.rect = Some(rect);
                    handle.resizes += 1;
                }
            }
            _ => {}
        }
    }
}

struct ShellState {
    client_id: String,
    last_used_seq: u64,
    connection: ShellConnection,
    #[cfg(windows)]
    spawn_control: native::SpawnControl,
}

impl ShellState {
    fn new(connection: ShellConnection) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_CLIENT: AtomicU64 = AtomicU64::new(0);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        Self {
            client_id: format!(
                "mb-{:x}-{now:x}-{:x}",
                std::process::id(),
                NEXT_CLIENT.fetch_add(1, Ordering::Relaxed)
            ),
            last_used_seq: 0,
            connection,
            #[cfg(windows)]
            spawn_control: native::SpawnControl::default(),
        }
    }
}

const MAX_WARM_SHELLS: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ShellEntryKey {
    host: String,
    session_id: String,
}

impl ShellEntryKey {
    fn new(host: &str, session_id: &str) -> Self {
        Self {
            host: host.into(),
            session_id: session_id.into(),
        }
    }

    /// A shell on `This PC` runs inside the console process itself, with no tmux behind it, so
    /// closing the console ends the shell and whatever it was running.
    fn is_local(&self) -> bool {
        self.host.eq_ignore_ascii_case("localhost")
    }

    fn connecting_status(&self) -> &'static str {
        if self.is_local() {
            "Starting local shell..."
        } else {
            "Connecting to server shell..."
        }
    }

    #[cfg(any(windows, test))]
    fn connected_status(&self) -> &'static str {
        if self.is_local() {
            "Connected in local shell"
        } else {
            "Connected in native shell"
        }
    }

    #[cfg(any(windows, test))]
    fn exited_status(&self) -> &'static str {
        if self.is_local() {
            "Shell exited"
        } else {
            "SSH exited"
        }
    }
}

#[derive(Default)]
pub(crate) struct ShellHost {
    entries: HashMap<ShellEntryKey, ShellState>,
    access_seq: u64,
    #[cfg(windows)]
    generation: u64,
    #[cfg(windows)]
    native: Option<native::NativeHost>,
}

impl ShellHost {
    fn status(&self, key: &ShellEntryKey) -> String {
        match self.entries.get(key).map(|s| &s.connection) {
            #[cfg(any(windows, test))]
            Some(ShellConnection::Connecting(_)) => key.connecting_status().into(),
            #[cfg(windows)]
            Some(ShellConnection::Connected { .. }) => key.connected_status().into(),
            #[cfg(test)]
            Some(ShellConnection::TestConnected { .. }) => key.connected_status().into(),
            Some(ShellConnection::Disconnected(error)) => {
                format!("Disconnected — click Reconnect · {error}")
            }
            None => key.connecting_status().into(),
        }
    }

    pub(crate) fn prepare_selection(&mut self, host: &str, session_id: &str) {
        let key = ShellEntryKey::new(host, session_id);
        if matches!(
            self.entries.get(&key).map(|s| &s.connection),
            Some(ShellConnection::Disconnected(_))
        ) {
            self.entries.remove(&key);
        }
    }

    fn touch(&mut self, key: &ShellEntryKey) {
        if let Some(state) = self.entries.get_mut(key) {
            self.access_seq += 1;
            state.last_used_seq = self.access_seq;
        }
    }

    fn insert(&mut self, key: ShellEntryKey, state: ShellState) {
        if !self.entries.contains_key(&key) && self.entries.len() >= MAX_WARM_SHELLS {
            let oldest = self
                .entries
                .iter()
                .filter(|(candidate, _)| *candidate != &key)
                // A dropped SSH console can reattach to tmux; a dropped local one is gone.
                .min_by_key(|(key, state)| (key.is_local(), state.last_used_seq))
                .map(|(key, _)| key.clone());
            if let Some(oldest) = oldest {
                self.entries.remove(&oldest);
            }
        }
        self.entries.insert(key.clone(), state);
        self.touch(&key);
    }

    pub(crate) fn focus_parent(&self) {
        #[cfg(windows)]
        if let Some(host) = &self.native {
            host.focus_parent();
        }
    }

    pub(crate) fn focus_session(&self, host: &str, session_id: &str) {
        #[cfg(windows)]
        if let Some(ShellState {
            connection: ShellConnection::Connected { handle },
            ..
        }) = self.entries.get(&ShellEntryKey::new(host, session_id))
        {
            handle.focus();
        }
        #[cfg(not(windows))]
        let _ = (host, session_id);
    }

    pub(crate) fn reconcile(
        &mut self,
        active: Option<&ShellEntryKey>,
        rect: Option<ShellViewportRect>,
        focus_on_show: bool,
    ) {
        #[cfg(windows)]
        let parent = self.native.as_ref().map(|host| host.parent);
        #[cfg(all(test, not(windows)))]
        let parent = Some(0);
        #[cfg(any(windows, test))]
        if let Some(parent) = parent {
            for (key, state) in &mut self.entries {
                if Some(key) != active {
                    state.connection.reconcile(parent, false, None, false);
                }
            }
            if let Some(key) = active
                && let Some(state) = self.entries.get_mut(key)
            {
                state
                    .connection
                    .reconcile(parent, true, rect, focus_on_show);
            }
        }
        #[cfg(not(any(windows, test)))]
        let _ = (active, rect, focus_on_show);
    }

    pub(crate) fn close_session(&mut self, host: &str, session_id: &str) {
        self.entries.remove(&ShellEntryKey::new(host, session_id));
    }

    pub(crate) fn retain_live(&mut self, live: &[(String, String)]) {
        self.entries.retain(|key, _| {
            live.iter()
                .any(|(host, session)| host == &key.host && session == &key.session_id)
        });
    }
}

#[path = "shell_host/view.rs"]
mod view;

#[cfg(windows)]
#[path = "shell_host_windows.rs"]
mod native;

#[cfg(test)]
#[path = "shell_host_tests.rs"]
mod tests;
