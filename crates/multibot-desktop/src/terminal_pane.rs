//! Built-in native GPU terminal pane (`Alt+C`).
//!
//! Every chat owns its own terminal. Switching chats hides one and shows the other's, and a
//! hidden terminal keeps running until its chat closes it or is dissolved.
//!
//! Hard Invariant #4 (lazy lifecycle): nothing in this module allocates a PTY, spawns a
//! child process, or starts a polling loop until the user opens the pane. Closing the
//! pane drops the [`TerminalSession`], which closes the PTY master and kills the child,
//! so a closed pane costs 0 MB and 0% CPU.
//!
//! Rendering is strictly demand-driven: the reader thread parses PTY bytes into an
//! `alacritty_terminal` grid and then wakes the GPUI view exactly once per read batch.
//! There is no timer and no redraw loop.
//!
//! Transport selection:
//! * A session with a configured SSH host spawns `ssh -tt` in a portable PTY. `cwd` is
//!   `cd`-ed through a single-quoted POSIX literal, so no shell metacharacters in the
//!   path can escape into the remote command line.
//! * Local/offline mode spawns the user's login shell in the same portable PTY.

use crate::icons::{self, lucide_icon};
use alacritty_terminal::Term;
use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Processor, Rgb};
use anyhow::Context as _;
use anyhow::Result;
use gpui_kit::{
    Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    StatefulInteractiveElement, Styled, TestSupportExt, Window,
    component::{ActiveTheme, Sizable, button::Button, h_flex, v_flex},
    div, px, relative,
};
use multibot_core::SshHostConfig;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::HashMap;
use std::io::{Read, Write};
#[cfg(test)]
use std::sync::OnceLock;
#[cfg(test)]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// Scrollback kept while the pane is open. 1,000 lines stays under 2 MB of grid cells,
/// which keeps Hard Invariant #4 honest on a low-RAM laptop.
pub(crate) const TERMINAL_SCROLLBACK_LINES: usize = 1000;
/// Minimum grid size so a freshly spawned PTY never reports `0 x 0`.
pub(crate) const MIN_TERMINAL_COLS: usize = 20;
pub(crate) const MIN_TERMINAL_ROWS: usize = 4;
/// Default grid before the pane has been measured once.
pub(crate) const DEFAULT_TERMINAL_COLS: usize = 100;
pub(crate) const DEFAULT_TERMINAL_ROWS: usize = 24;
/// Font size for the terminal grid (px).
pub(crate) const TERMINAL_FONT_SIZE_PX: f32 = 12.5;
/// Height of the compact terminal header bar.
pub(crate) const TERMINAL_HEADER_HEIGHT_PX: f32 = 34.0;
/// Share of the chat surface the pane takes when docked on its right.
pub(crate) const TERMINAL_PANE_WIDTH_RATIO: f32 = 0.45;
/// Narrowest useful pane: about 45 columns, and room for every header button.
pub(crate) const TERMINAL_PANE_MIN_WIDTH_PX: f32 = 360.0;
/// Inner padding of the grid body, in px (subtracted before converting to columns/rows).
const TERMINAL_GRID_PADDING_PX: f32 = 16.0;
/// Line height multiple used by the grid rows.
const TERMINAL_LINE_HEIGHT_MULT: f32 = 1.35;
/// Monospace advance divided by font size. 0.6 is the common ratio for Consolas,
/// DejaVu Sans Mono and Menlo, so the grid never overflows the pane.
const TERMINAL_CELL_WIDTH_RATIO: f32 = 0.6;

/// Cell advance for the terminal font, used to convert measured pixels into columns.
pub(crate) fn terminal_cell_width_px() -> f32 {
    TERMINAL_FONT_SIZE_PX * TERMINAL_CELL_WIDTH_RATIO
}
/// Bytes read from the PTY per `read` call.
const PTY_READ_BUFFER: usize = 8192;

pub(crate) use multibot_core::terminal::*;

#[path = "terminal_pane/emulator.rs"]
mod emulator;
pub(crate) use emulator::*;
#[path = "terminal_pane/session.rs"]
mod session;
pub(crate) use session::TerminalSession;
#[path = "terminal_pane/view.rs"]
mod view;

/// The exact program and argv a freshly opened pane starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TerminalCommand {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
}

impl TerminalCommand {
    pub(crate) fn for_target(
        host: Option<&SshHostConfig>,
        cwd: Option<&str>,
        mode: &TerminalMode,
    ) -> Result<Self> {
        let resume = match mode {
            TerminalMode::Shell => None,
            TerminalMode::Cli(resume) => Some(resume),
        };
        if let Some(host) = host {
            return Ok(Self {
                program: multibot_core::resolve_ssh_program("ssh")
                    .to_string_lossy()
                    .into_owned(),
                args: build_ssh_pty_args(host, cwd, resume)?,
                cwd: None,
            });
        }
        let (program, args) = match resume {
            Some(resume) => local_cli_resume_command(resume),
            None => (default_local_shell(), Vec::new()),
        };
        Ok(Self {
            program,
            args,
            cwd: cwd.map(str::to_string),
        })
    }

    fn to_builder(&self) -> CommandBuilder {
        let mut builder = CommandBuilder::new(&self.program);
        for arg in &self.args {
            builder.arg(arg);
        }
        if let Some(cwd) = self.cwd.as_deref().filter(|cwd| !cwd.trim().is_empty()) {
            builder.cwd(cwd);
        }
        builder.env("TERM", "xterm-256color");
        builder.env("COLORTERM", "truecolor");
        builder
    }
}

/// What the open pane runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TerminalMode {
    Shell,
    /// The agent's own CLI, resumed on this chat.
    Cli(SessionCliResume),
}

/// Scope of a terminal opened while no chat is on screen: a new draft or an empty window.
pub(crate) const DRAFT_TERMINAL_SCOPE: &str = "__draft__";

/// One chat's own terminal. It keeps running while another chat is on screen.
pub(crate) struct SessionTerminal {
    pub session: Option<TerminalSession>,
    pub mode: TerminalMode,
    pub screen: Option<TerminalScreen>,
    pub error: Option<String>,
}

impl Default for SessionTerminal {
    fn default() -> Self {
        Self {
            session: None,
            mode: TerminalMode::Shell,
            screen: None,
            error: None,
        }
    }
}

impl SessionTerminal {
    pub(crate) fn is_open(&self) -> bool {
        self.session.is_some() || self.error.is_some()
    }

    /// Ends the running program but keeps the mode for the next one.
    pub(crate) fn stop_session(&mut self) {
        if let Some(session) = self.session.take() {
            session.request_reader_stop();
        }
        self.screen = None;
        self.error = None;
    }

    /// Caches the newest grid and notices an ended program. Returns `true` when what the
    /// pane shows changed.
    fn refresh(&mut self) -> bool {
        let Some(session) = self.session.as_mut() else {
            return false;
        };
        let exited = session.poll_exited();
        let screen = Some(session.snapshot());
        let changed = self.screen != screen;
        self.screen = screen;
        if exited {
            self.session = None;
            self.error =
                Some("Terminal session ended. Press Reconnect to start a new one.".to_string());
        }
        changed || exited
    }
}

/// The `Alt+C` terminals of one window, one per chat, plus the geometry, focus and wake task
/// they share. With every pane closed it owns no PTY, no child process, no reader thread and
/// no task.
pub(crate) struct TerminalPaneState {
    /// Terminals by sidebar key, or [`DRAFT_TERMINAL_SCOPE`].
    panes: HashMap<String, SessionTerminal>,
    /// The scope on screen. Only its terminal is ever rendered or takes keys.
    active_scope: String,
    pub focus_handle: Option<FocusHandle>,
    pub size: TerminalSize,
    /// Test-only hook: replaces the real SSH/shell command with a stub transport.
    /// Production always resolves the command from the active session.
    #[cfg(test)]
    pub command_override: Option<TerminalCommand>,
    /// Wake-up channel fed by every terminal's PTY read batches. Only alive while at least
    /// one terminal is open.
    pub wake_tx: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    pub wake_rx: Option<tokio::sync::mpsc::UnboundedReceiver<()>>,
    pub wake_task: Option<gpui_kit::Task<()>>,
    /// Measured pixel size of the pane body, written during prepaint.
    pub bounds_slot: Arc<Mutex<Option<(gpui_kit::Pixels, gpui_kit::Pixels)>>>,
}

impl Default for TerminalPaneState {
    fn default() -> Self {
        Self {
            panes: HashMap::new(),
            active_scope: DRAFT_TERMINAL_SCOPE.to_string(),
            focus_handle: None,
            size: TerminalSize::default(),
            #[cfg(test)]
            command_override: None,
            wake_tx: None,
            wake_rx: None,
            wake_task: None,
            bounds_slot: Arc::new(Mutex::new(None)),
        }
    }
}

impl TerminalPaneState {
    /// Puts another scope on screen. Every draft shares one scope, so a draft's terminal ends
    /// when the draft is left; otherwise it would show up again in the next, unrelated draft.
    pub(crate) fn set_active_scope(&mut self, scope: String) {
        if self.active_scope == scope {
            return;
        }
        if self.active_scope == DRAFT_TERMINAL_SCOPE {
            self.close_active();
        }
        self.active_scope = scope;
    }

    pub(crate) fn active(&self) -> Option<&SessionTerminal> {
        self.panes.get(&self.active_scope)
    }

    pub(crate) fn active_mut(&mut self) -> Option<&mut SessionTerminal> {
        self.panes.get_mut(&self.active_scope)
    }

    pub(crate) fn active_or_insert(&mut self) -> &mut SessionTerminal {
        self.panes.entry(self.active_scope.clone()).or_default()
    }

    pub(crate) fn active_session(&self) -> Option<&TerminalSession> {
        self.active()?.session.as_ref()
    }

    /// What the terminal on screen runs. A closed one reports a plain shell.
    pub(crate) fn active_mode(&self) -> &TerminalMode {
        self.active().map_or(&TerminalMode::Shell, |pane| &pane.mode)
    }

    pub(crate) fn active_screen(&self) -> Option<&TerminalScreen> {
        self.active()?.screen.as_ref()
    }

    pub(crate) fn active_error(&self) -> Option<&str> {
        self.active()?.error.as_deref()
    }

    /// Whether the chat on screen has its terminal open. Hidden terminals do not count.
    pub(crate) fn is_open(&self) -> bool {
        self.active().is_some_and(SessionTerminal::is_open)
    }

    /// Runs `action` on the live terminal on screen and caches the grid it leaves behind.
    /// Returns `false` when there is none.
    fn update_active_session(&mut self, action: impl FnOnce(&mut TerminalSession)) -> bool {
        let Some(pane) = self.active_mut() else {
            return false;
        };
        let Some(session) = pane.session.as_mut() else {
            return false;
        };
        action(session);
        pane.screen = Some(session.snapshot());
        true
    }

    /// Refreshes every terminal after a wake. Returns `true` only when the one on screen
    /// changed, so output in a hidden terminal never causes a redraw.
    fn refresh_all(&mut self) -> bool {
        let mut visible_changed = false;
        for (scope, pane) in &mut self.panes {
            let changed = pane.refresh();
            visible_changed |= changed && *scope == self.active_scope;
        }
        visible_changed
    }

    /// Closes the terminal on screen and leaves the other chats' terminals running.
    pub(crate) fn close_active(&mut self) {
        let scope = self.active_scope.clone();
        self.close_scope(&scope);
    }

    /// Drops one chat's PTY, its child and its reader thread, and forgets its mode. The last
    /// one to close takes the wake task and its channel with it.
    pub(crate) fn close_scope(&mut self, scope: &str) {
        if let Some(mut pane) = self.panes.remove(scope) {
            pane.stop_session();
        }
        if self.panes.is_empty() {
            self.wake_task = None;
            self.wake_tx = None;
            self.wake_rx = None;
        }
    }

    pub(crate) fn close_all(&mut self) {
        let scopes: Vec<String> = self.panes.keys().cloned().collect();
        for scope in scopes {
            self.close_scope(&scope);
        }
    }

    /// Hands a terminal over when its chat continues under a new key.
    pub(crate) fn move_scope(&mut self, from: &str, to: &str) {
        if let Some(pane) = self.panes.remove(from) {
            self.panes.insert(to.to_string(), pane);
        }
    }

    /// Live child processes across every chat's terminal, hidden ones included.
    #[cfg(test)]
    pub(crate) fn live_process_count(&self) -> usize {
        self.panes
            .values()
            .filter(|pane| pane.session.is_some())
            .count()
    }
}

impl TerminalPaneState {
    /// Creates the grid's focus handle once, on first open. Closed panes hold none.
    pub(crate) fn ensure_focus_handle(&mut self, cx: &mut Context<crate::app::MultibotView>) {
        if self.focus_handle.is_none() {
            self.focus_handle = Some(cx.focus_handle());
        }
    }
}

fn is_paste_key(ev: &KeyDownEvent) -> bool {
    let modifiers = ev.keystroke.modifiers;
    ev.keystroke.key.eq_ignore_ascii_case("v")
        && (modifiers.platform || modifiers.control)
        && !modifiers.alt
}

/// Key bytes for a terminal keystroke, or `None` when GPUI should keep the key.
///
/// `Alt+C` is deliberately absent: the global `ToggleTerminal` action must win so the
/// pane always closes cleanly, even while the grid has focus.
pub(crate) fn encode_key(ev: &KeyDownEvent) -> Option<Vec<u8>> {
    let keystroke = &ev.keystroke;
    let modifiers = keystroke.modifiers;
    let key = keystroke.key.to_ascii_lowercase();
    if modifiers.alt {
        return None;
    }
    if modifiers.control {
        return match key.as_str() {
            "c" => Some(vec![0x03]),
            "d" => Some(vec![0x04]),
            "l" => Some(vec![0x0c]),
            "z" => Some(vec![0x1a]),
            "a" => Some(vec![0x01]),
            "e" => Some(vec![0x05]),
            "u" => Some(vec![0x15]),
            "k" => Some(vec![0x0b]),
            "w" => Some(vec![0x17]),
            "r" => Some(vec![0x12]),
            _ => None,
        };
    }
    let seq = match key.as_str() {
        "enter" | "return" => "\r",
        "tab" => "\t",
        "backspace" => "\x7f",
        "escape" => "\x1b",
        "space" => " ",
        "up" => "\x1b[A",
        "down" => "\x1b[B",
        "right" => "\x1b[C",
        "left" => "\x1b[D",
        "home" => "\x1b[H",
        "end" => "\x1b[F",
        "pageup" => "\x1b[5~",
        "pagedown" => "\x1b[6~",
        "delete" => "\x1b[3~",
        "insert" => "\x1b[2~",
        _ => {
            if modifiers.platform {
                return None;
            }
            return keystroke
                .key_char
                .as_ref()
                .map(|text| text.as_bytes().to_vec());
        }
    };
    Some(seq.as_bytes().to_vec())
}

#[cfg(test)]
pub(crate) fn test_pty_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[cfg(test)]
#[path = "terminal_pane_tests.rs"]
mod tests;
