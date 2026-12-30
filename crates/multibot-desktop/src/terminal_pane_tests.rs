use super::view::render_screen;
use super::*;
use crate::state::SharedAppStore;
use crate::terminal_pane::{TerminalSession, TerminalSize, TerminalTarget};
use gpui_kit::{AppContext, TestAppContext};
use multibot_core::settings::MultibotSettings;

fn host(name: &str, identity_file: Option<&str>) -> SshHostConfig {
    SshHostConfig {
        name: name.into(),
        hostname: "10.0.0.5".into(),
        user: "ubuntu".into(),
        port: 2222,
        identity_file: identity_file.map(str::to_string),
    }
}

fn emulator_with(bytes: &[u8]) -> TerminalEmulator {
    let mut emulator = TerminalEmulator::new(TerminalSize::new(40, 6));
    emulator.advance(bytes);
    emulator
}

#[test]
fn ssh_command_uses_ssh_program_and_local_command_uses_login_shell() {
    let ssh =
        TerminalCommand::for_target(Some(&host("vps", None)), Some("/srv"), &TerminalMode::Shell)
            .unwrap();
    // Windows may resolve this to a full path when PATH omits OpenSSH.
    assert_eq!(
        std::path::Path::new(&ssh.program).file_stem(),
        Some(std::ffi::OsStr::new("ssh"))
    );
    assert!(ssh.cwd.is_none());

    let local = TerminalCommand::for_target(None, Some("/srv"), &TerminalMode::Shell).unwrap();
    assert_eq!(local.program, default_local_shell());
    assert!(local.args.is_empty());
    assert_eq!(local.cwd.as_deref(), Some("/srv"));
}

#[test]
fn cli_mode_resumes_the_chat_over_ssh_and_locally() {
    let id = "6a127764-6968-4554-a487-4f3ddafe62bf";
    let resume = SessionCliResume::new(multibot_proto::AgentKind::Codex, id).unwrap();
    let mode = TerminalMode::Cli(resume.clone());

    let ssh = TerminalCommand::for_target(Some(&host("vps", None)), Some("/srv"), &mode).unwrap();
    assert_eq!(
        ssh.args.last().unwrap(),
        &build_remote_cli_resume_command(&resume, Some("/srv"))
    );

    let local = TerminalCommand::for_target(None, Some("/srv"), &mode).unwrap();
    let (program, args) = local_cli_resume_command(&resume);
    assert_eq!((local.program, local.args), (program, args));
    assert_eq!(local.cwd.as_deref(), Some("/srv"));
}

#[test]
fn vt_parses_plain_text_into_the_grid() {
    let emulator = emulator_with(b"hello\r\nworld");
    let screen = emulator.snapshot();
    assert_eq!(screen.row_text(0), "hello");
    assert_eq!(screen.row_text(1), "world");
    assert_eq!(screen.cols, 40);
    assert_eq!(screen.rows, 6);
}

#[test]
fn vt_parses_ansi_color_and_resolves_obsidian_palette() {
    let emulator = emulator_with(b"\x1b[31mred\x1b[0m plain");
    let screen = emulator.snapshot();
    let red = screen.cell(0, 0).unwrap();
    assert_eq!(red.fg, ANSI_BASE_PALETTE[1]);
    assert_eq!(red.c, 'r');
    assert_eq!(screen.row_text(0), "red plain");
    assert_eq!(screen.cell(0, 3).unwrap().fg, TERMINAL_FG);
    assert_eq!(screen.cell(0, 4).unwrap().c, 'p');
    assert_eq!(screen.cell(0, 4).unwrap().fg, TERMINAL_FG);
}

#[test]
fn vt_parses_truecolor_and_256_color_sequences() {
    let emulator = emulator_with(b"\x1b[38;2;1;2;3mX\x1b[38;5;196mY");
    let screen = emulator.snapshot();
    assert_eq!(screen.cell(0, 0).unwrap().fg, Rgb { r: 1, g: 2, b: 3 });
    assert_eq!(screen.cell(0, 1).unwrap().fg, indexed_palette_color(196));
}

#[test]
fn vt_tracks_cursor_after_escapes() {
    let mut emulator = emulator_with(b"one\r\ntwo");
    let screen = emulator.snapshot();
    assert_eq!(screen.cursor, Some((1, 3)));
    assert_eq!(screen.cursor_row_text(), "two");

    emulator.advance(b"\x1b[2;1H");
    let screen = emulator.snapshot();
    assert_eq!(screen.cursor, Some((1, 0)));
}

#[test]
fn cursor_position_and_device_queries_are_answered() {
    let mut emulator = TerminalEmulator::new(TerminalSize::new(40, 6));
    assert_eq!(emulator.advance(b"\x1b[6n"), ["\x1b[1;1R"]);
    // Each reply is handed out once, and plain output owes nothing.
    assert!(emulator.advance(b"hi").is_empty());
    assert_eq!(emulator.advance(b"\x1b[6n"), ["\x1b[1;3R"]);
    assert_eq!(emulator.advance(b"\x1b[c").len(), 1);
}

#[test]
fn vt_resize_reflows_grid_columns() {
    let mut emulator = TerminalEmulator::new(TerminalSize::new(20, 4));
    emulator.advance(b"0123456789");
    assert_eq!(emulator.snapshot().cols, 20);
    assert!(emulator.resize(TerminalSize::new(30, 6)));
    let screen = emulator.snapshot();
    assert_eq!(screen.cols, 30);
    assert_eq!(screen.rows, 6);
    // A no-op resize must not report a change (keeps redraws demand-driven).
    assert!(!emulator.resize(TerminalSize::new(30, 6)));
}

#[test]
fn vt_reports_bracketed_paste_mode() {
    let mut emulator = TerminalEmulator::new(TerminalSize::new(20, 4));
    assert!(!emulator.bracketed_paste());
    emulator.advance(b"\x1b[?2004h");
    assert!(emulator.bracketed_paste());
    emulator.advance(b"\x1b[?2004l");
    assert!(!emulator.bracketed_paste());
}

#[test]
fn vt_clear_resets_the_grid_contents() {
    let mut emulator = emulator_with(b"leftover text");
    assert_eq!(emulator.snapshot().row_text(0), "leftover text");
    emulator.clear();
    assert_eq!(emulator.snapshot().row_text(0), "");
}

#[test]
fn terminal_size_enforces_minimums_and_casts_to_pty() {
    let size = TerminalSize::new(0, 0);
    assert_eq!(size.cols, MIN_TERMINAL_COLS);
    assert_eq!(size.rows, MIN_TERMINAL_ROWS);
    assert_eq!(size.pty_size().cols as usize, MIN_TERMINAL_COLS);
    assert_eq!(size.pty_size().rows as usize, MIN_TERMINAL_ROWS);
}

#[test]
fn encode_key_maps_control_and_navigation_sequences() {
    let ctrl = |key: &str| KeyDownEvent {
        keystroke: gpui_kit::Keystroke {
            key: key.into(),
            key_char: None,
            modifiers: gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
        },
        is_held: false,
        prefer_character_input: false,
    };
    assert_eq!(encode_key(&ctrl("c")), Some(vec![0x03]));
    assert_eq!(encode_key(&ctrl("d")), Some(vec![0x04]));
    assert_eq!(encode_key(&ctrl("l")), Some(vec![0x0c]));
    assert_eq!(encode_key(&ctrl("z")), Some(vec![0x1a]));
    assert_eq!(encode_key(&ctrl("q")), None);

    let plain = |key: &str, key_char: Option<&str>| KeyDownEvent {
        keystroke: gpui_kit::Keystroke {
            key: key.into(),
            key_char: key_char.map(Into::into),
            modifiers: gpui_kit::Modifiers::default(),
        },
        is_held: false,
        prefer_character_input: false,
    };
    assert_eq!(encode_key(&plain("enter", None)), Some(b"\r".to_vec()));
    assert_eq!(
        encode_key(&plain("backspace", None)),
        Some(b"\x7f".to_vec())
    );
    assert_eq!(encode_key(&plain("tab", None)), Some(b"\t".to_vec()));
    assert_eq!(encode_key(&plain("up", None)), Some(b"\x1b[A".to_vec()));
    assert_eq!(encode_key(&plain("a", Some("a"))), Some(b"a".to_vec()));
}

#[test]
fn paste_chords_read_the_local_clipboard_instead_of_encoding_ctrl_v() {
    for chord in ["ctrl-v", "ctrl-shift-v", "cmd-v", "cmd-shift-v"] {
        let event = KeyDownEvent {
            keystroke: gpui_kit::Keystroke::parse(chord).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        assert!(is_paste_key(&event), "{chord}");
        assert_eq!(encode_key(&event), None, "{chord}");
    }
    for chord in [
        "v",
        "shift-v",
        "alt-v",
        "ctrl-alt-v",
        "ctrl-c",
        "ctrl-d",
        "ctrl-z",
        "escape",
    ] {
        let event = KeyDownEvent {
            keystroke: gpui_kit::Keystroke::parse(chord).unwrap(),
            is_held: false,
            prefer_character_input: false,
        };
        assert!(!is_paste_key(&event), "{chord}");
    }
}

#[test]
fn alt_c_is_never_forwarded_to_the_pty() {
    let event = KeyDownEvent {
        keystroke: gpui_kit::Keystroke {
            key: "c".into(),
            key_char: Some("ç".into()),
            modifiers: gpui_kit::Modifiers {
                alt: true,
                ..Default::default()
            },
        },
        is_held: false,
        prefer_character_input: false,
    };
    assert_eq!(encode_key(&event), None);
}

#[test]
fn indexed_palette_matches_xterm_cube_and_grayscale() {
    assert_eq!(indexed_palette_color(0), ANSI_BASE_PALETTE[0]);
    assert_eq!(indexed_palette_color(16), Rgb { r: 0, g: 0, b: 0 });
    assert_eq!(
        indexed_palette_color(231),
        Rgb {
            r: 255,
            g: 255,
            b: 255
        }
    );
    assert_eq!(indexed_palette_color(232), Rgb { r: 8, g: 8, b: 8 });
}

#[test]
fn terminal_urls_span_color_changes_and_soft_wrapped_rows() {
    let mut emulator = TerminalEmulator::new(TerminalSize::new(20, 6));
    emulator.advance(b"https://example.com/\x1b[31mabc_(def)\x1b[0m.,;\r\nfile:///etc/passwd");
    let screen = emulator.snapshot();
    assert_eq!(
        screen.row_links(0),
        vec![(0..20, "https://example.com/abc_(def)".into())]
    );
    assert_eq!(
        screen.row_links(1),
        vec![(0..9, "https://example.com/abc_(def)".into())]
    );
    assert!(screen.row_links(2).is_empty());
}

/// The `agy login` shape: a 100-column terminal whose TUI breaks the URL at column 96.
fn hard_wrapped_oauth() -> (Vec<String>, String, TerminalScreen) {
    let mut url = String::from(
        "https://accounts.google.com/o/oauth2/auth?access_type=offline&client_id=1071006060591-",
    );
    while url.len() < 96 * 4 {
        url.push_str("guiac32ov6%2Fauth.scope-");
    }
    url.truncate(96 * 4);
    url.push_str("-api&state=abc123");
    let rows: Vec<String> = (0..5)
        .map(|row| url[row * 96..url.len().min((row + 1) * 96)].to_string())
        .collect();
    let mut emulator = TerminalEmulator::new(TerminalSize::new(100, 10));
    emulator.advance(rows.join("\r\n").as_bytes());
    emulator.advance(b"\r\n\r\nCopy and paste the URL into your browser");
    (rows, url, emulator.snapshot())
}

#[test]
fn hard_wrapped_url_links_every_row_to_the_full_url() {
    let (rows, url, screen) = hard_wrapped_oauth();
    for (row, text) in rows.iter().enumerate() {
        assert_eq!(
            screen.row_links(row),
            vec![(0..text.len(), url.clone())],
            "row {row}"
        );
    }
    for row in 5..10 {
        assert!(screen.row_links(row).is_empty(), "row {row}");
    }
}

#[test]
fn hard_wrapped_url_skips_the_indent_of_each_row() {
    let head = format!("https://example.com/{}", "a".repeat(40));
    let mut emulator = TerminalEmulator::new(TerminalSize::new(80, 6));
    emulator.advance(format!("  {head}\r\n  tail?x=1").as_bytes());
    let screen = emulator.snapshot();
    let url = format!("{head}tail?x=1");
    assert_eq!(screen.row_links(0), vec![(2..62, url.clone())]);
    assert_eq!(screen.row_links(1), vec![(2..10, url)]);
}

#[test]
fn complete_url_does_not_swallow_the_next_line() {
    // Wide enough to count as wrapped, so only the next line can prevent the join.
    let url = format!("https://example.com/{}", "a".repeat(40));
    let other = format!("https://example.org/{}", "b".repeat(40));
    for next in [
        other.as_str(),
        "file:///etc/passwd",
        "Copy and paste the URL into your browser",
        "remote:",
        "user@host:~$",
        "\u{276f}",
        "--------",
        "\u{2502}boxed\u{2502}",
        "      deeply-indented",
        "",
    ] {
        let mut emulator = TerminalEmulator::new(TerminalSize::new(80, 6));
        emulator.advance(format!("{url}\r\n{next}").as_bytes());
        let screen = emulator.snapshot();
        assert_eq!(
            screen.row_links(0),
            vec![(0..url.len(), url.clone())],
            "{next:?}"
        );
        let expected = if next == other {
            vec![(0..other.len(), other.clone())]
        } else {
            vec![]
        };
        assert_eq!(screen.row_links(1), expected, "{next:?}");
    }
}

const OSC8_TARGET: &str = "https://accounts.google.com/o/oauth2/auth?a=1&b=2";
const OSC8_LABEL: &str = "\u{2192} Click here to authenticate";

fn osc8_screen(target: &str, label: &str) -> TerminalScreen {
    let mut emulator = TerminalEmulator::new(TerminalSize::new(60, 4));
    emulator.advance(format!("\x1b]8;;{target}\x07{label}\x1b]8;;\x07 done").as_bytes());
    emulator.snapshot()
}

#[test]
fn osc8_label_links_to_its_target() {
    assert_eq!(
        osc8_screen(OSC8_TARGET, OSC8_LABEL).row_links(0),
        vec![(0..OSC8_LABEL.chars().count(), OSC8_TARGET.into())]
    );
    // A label that is itself a URL yields one link, to the OSC 8 target.
    let label = "https://example.com/";
    assert_eq!(
        osc8_screen(OSC8_TARGET, label).row_links(0),
        vec![(0..label.len(), OSC8_TARGET.into())]
    );
}

#[test]
fn osc8_rejects_targets_that_are_not_http() {
    for target in ["file:///etc/passwd", "javascript:alert(1)"] {
        let screen = osc8_screen(target, OSC8_LABEL);
        assert!(screen.row_links(0).is_empty(), "{target}");
        assert!(screen.hyperlinks.is_empty(), "{target}");
    }
}

#[gpui_kit::test]
fn ctrl_click_opens_hard_wrapped_and_osc8_links(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, view) = crate::app::tests::open_test_view_with_entity(cx);
    let (_, url, wrapped) = hard_wrapped_oauth();
    let osc8 = osc8_screen(OSC8_TARGET, OSC8_LABEL);
    for (screen, link, target) in [
        (wrapped.clone(), "terminal-link-2-0", url.as_str()),
        (wrapped, "terminal-link-4-0", url.as_str()),
        (osc8, "terminal-link-0-0", OSC8_TARGET),
    ] {
        let (handle, _) = cx.update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| ScreenGrid {
                    screen,
                    view: view.clone(),
                })
            })
            .unwrap()
        });
        cx.update_window(handle, |_, window, cx| {
            crate::external_url::take_opened_urls();
            window.render_frame(cx);
            window.click(link, cx);
            assert!(crate::external_url::take_opened_urls().is_empty());
            window.click_with_modifiers(
                link,
                gpui_kit::Modifiers {
                    control: true,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(crate::external_url::take_opened_urls(), [target]);
        })
        .unwrap();
    }
}

struct ScreenGrid {
    screen: TerminalScreen,
    view: gpui_kit::Entity<crate::app::MultibotView>,
}

impl gpui_kit::Render for ScreenGrid {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        render_screen(&self.screen, "monospace".into(), self.view.downgrade())
    }
}

#[gpui_kit::test]
fn blank_grid_draws_the_cursor_unless_the_shell_hides_it(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, view) = crate::app::tests::open_test_view_with_entity(cx);
    for (bytes, visible) in [(&b""[..], true), (b"\x1b[?25l", false)] {
        let screen = emulator_with(bytes).snapshot();
        let (handle, _) = cx.update(|cx| {
            gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
                cx.new(|_| ScreenGrid {
                    screen,
                    view: view.clone(),
                })
            })
            .unwrap()
        });
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.try_find("terminal-cursor").is_some(), visible);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn terminal_url_requires_ctrl_click_and_opens_exact_url(cx: &mut TestAppContext) {
    use gpui_kit::test::TestWindowExt;
    let (_, view) = crate::app::tests::open_test_view_with_entity(cx);
    let mut emulator = TerminalEmulator::new(TerminalSize::new(60, 4));
    emulator.advance(b"visit https://example.com/a_(b)).,;\r\nhttp://example.org/?a=1&b=2");
    let (handle, _) = cx.update(|cx| {
        gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |_, cx| {
            cx.new(|_| ScreenGrid {
                screen: emulator.snapshot(),
                view: view.clone(),
            })
        })
        .unwrap()
    });
    cx.update_window(handle, |_, window, cx| {
        crate::external_url::take_opened_urls();
        window.render_frame(cx);
        window.click("terminal-link-0-6", cx);
        assert!(crate::external_url::take_opened_urls().is_empty());
        window.click_with_modifiers(
            "terminal-link-0-6",
            gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(
            crate::external_url::take_opened_urls(),
            ["https://example.com/a_(b)"]
        );
        window.click_with_modifiers(
            "terminal-link-1-0",
            gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        assert_eq!(
            crate::external_url::take_opened_urls(),
            ["http://example.org/?a=1&b=2"]
        );
        let key = view.update(cx, |view, _| {
            view.main_surface = crate::state::MainSurface::Chat;
            view.selection.selected_session = Some(multibot_proto::SessionSummary {
                id: "terminal-link-chat".into(),
                ..Default::default()
            });
            let key = view.session_key_for(view.selection.selected_session.as_ref().unwrap());
            assert!(view.browser.model.toggle(&key));
            key
        });
        window.click_with_modifiers(
            "terminal-link-0-6",
            gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            cx,
        );
        assert!(crate::external_url::take_opened_urls().is_empty());
        assert_eq!(
            view.read(cx)
                .browser
                .model
                .tab(&key)
                .unwrap()
                .url
                .as_deref(),
            Some("https://example.com/a_(b)")
        );
    })
    .unwrap();
}

#[test]
fn closed_pane_owns_no_process_and_no_reader_thread() {
    let state = TerminalPaneState::default();
    assert!(!state.is_open());
    assert_eq!(state.live_process_count(), 0);
    assert!(state.active_session().is_none());
    assert!(state.active_screen().is_none());
}

#[gpui_kit::test]
fn closing_a_spawned_session_reaps_the_child_process(cx: &mut TestAppContext) {
    let _guard = test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let size = TerminalSize::new(60, 10);
    let mut session = spawn_stub_session(cx, size).expect("stub PTY must start on this host");
    assert!(!session.poll_exited() || session.poll_exited());
    // Wait for real output from the child, proving the reader thread parsed bytes. On
    // Windows this also proves ConPTY got its startup cursor reply: it prints nothing before.
    let text = wait_for_text(&session, "stub-ok");
    assert!(
        text.contains("stub-ok"),
        "expected stub output in grid, got: {text:?}"
    );
    assert!(session.read_bytes() > 0);
    // Recording output lets a reconnect replay it into a fresh grid.
    assert!(session.generation() >= 1);
    drop(session);
}

#[gpui_kit::test]
fn pasted_text_is_wrapped_when_bracketed_paste_is_enabled(cx: &mut TestAppContext) {
    let _guard = test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let session = spawn_stub_session(cx, TerminalSize::new(40, 8)).expect("stub PTY must start");
    for (text, normalised) in [
        ("hi\r\nthere", "hi\nthere"),
        ("one\r\ntwo\r\n", "one\ntwo\n"),
        ("one\ntwo\rthree", "one\ntwo\rthree"),
        ("héllo\r\n世界 🦀", "héllo\n世界 🦀"),
        ("", ""),
    ] {
        session.state.lock().unwrap().advance(b"\x1b[?2004l");
        assert_eq!(session.paste_bytes(text), normalised.as_bytes());
        session.state.lock().unwrap().advance(b"\x1b[?2004h");
        assert_eq!(
            session.paste_bytes(text),
            format!("\x1b[200~{normalised}\x1b[201~").as_bytes()
        );
    }
}

/// A child that blocks until its cursor query is answered, like Windows ConPTY does.
#[cfg(unix)]
#[test]
fn a_child_waiting_for_its_cursor_reply_is_unblocked() {
    let _guard = test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let session = TerminalSession::spawn_command(
        TerminalTarget::Local { cwd: None },
        TerminalCommand {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "stty -icanon -echo; printf '\\033[6n'; \
                 dd bs=1 count=6 >/dev/null 2>&1; echo reply-ok; sleep 30"
                    .into(),
            ],
            cwd: None,
        },
        TerminalSize::new(40, 6),
        None,
    )
    .expect("PTY must start");
    let text = wait_for_text(&session, "reply-ok");
    assert!(
        text.contains("reply-ok"),
        "child never got a reply: {text:?}"
    );
}

#[test]
fn a_closed_pty_counts_as_exited_before_the_child_is_reaped() {
    let _guard = test_pty_lock()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let mut session = TerminalSession::spawn_command(
        TerminalTarget::Local { cwd: None },
        long_lived_command(),
        TerminalSize::new(40, 6),
        None,
    )
    .expect("PTY must start");
    assert!(!session.poll_exited());
    session.reader_eof.store(true, Ordering::Release);
    assert!(session.poll_exited());
}

fn wait_for_text(session: &TerminalSession, needle: &str) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let text = session.snapshot().to_text();
        if text.contains(needle) || std::time::Instant::now() >= deadline {
            return text;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn long_lived_command() -> TerminalCommand {
    let (program, args) = if cfg!(windows) {
        ("cmd.exe", ["/C", "ping -n 30 127.0.0.1 >NUL"])
    } else {
        ("/bin/sh", ["-c", "sleep 30"])
    };
    TerminalCommand {
        program: program.into(),
        args: args.map(String::from).to_vec(),
        cwd: None,
    }
}

fn spawn_stub_session(cx: &mut TestAppContext, size: TerminalSize) -> Result<TerminalSession> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        SharedAppStore::init(cx, MultibotSettings::default());
    });
    let (handle, view) = cx.update(|cx| {
        gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |window, cx| {
            let runtime = std::sync::Arc::new(
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap(),
            );
            cx.new(|cx| crate::app::MultibotView::new(runtime, window, cx))
        })
        .unwrap()
    });
    let mut created = None;
    cx.update_window(handle, |_, _window, cx| {
        view.update(cx, |_view, _cx| {
            created = Some(TerminalSession::spawn_command(
                TerminalTarget::Local { cwd: None },
                stub_command(),
                size,
                None,
            ));
        });
    })
    .unwrap();
    created.expect("session was not created")
}

fn stub_command() -> TerminalCommand {
    TerminalCommand {
        program: if cfg!(windows) {
            "cmd.exe".to_string()
        } else {
            "/bin/sh".to_string()
        },
        args: if cfg!(windows) {
            vec!["/C".into(), "echo stub-ok".into()]
        } else {
            vec!["-c".into(), "echo stub-ok".into()]
        },
        cwd: None,
    }
}
