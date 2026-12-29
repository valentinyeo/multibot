use super::*;
use gpui_kit::AppContext;

#[test]
fn input_hooks_follow_visible_windows_across_multiple_hosts() {
    assert!(!shell_hooks_needed([]));
    assert!(!shell_hooks_needed([0, 0]));
    assert!(shell_hooks_needed([42, 0]));
    assert!(shell_hooks_needed([0, 84]));
    assert!(shell_hooks_needed([42, 84]));
    assert!(!shell_hooks_needed([0, 0]));
}

#[test]
fn mouse_hook_bypasses_moves_negative_codes_and_hidden_shells() {
    for message in [0x0200, 0x0203, 0x0204, 0x020E, 0] {
        assert!(!shell_mouse_hook_interested(0, message, true));
    }
    for message in [0x0201, 0x0202, 0x020A] {
        assert!(shell_mouse_hook_interested(0, message, true));
        assert!(!shell_mouse_hook_interested(-1, message, true));
        assert!(!shell_mouse_hook_interested(0, message, false));
    }
}

#[test]
fn console_grid_tracks_client_pixels_and_font_size() {
    assert_eq!(compute_console_grid(1896, 960, 8, 16), Some((237, 60)));
    assert_eq!(compute_console_grid(743, 800, 8, 16), Some((92, 50)));
    assert_eq!(compute_console_grid(759, 799, 8, 16), Some((94, 49)));
    assert_eq!(compute_console_grid(1, 1, 8, 16), Some((20, 4)));
    assert_eq!(
        compute_console_grid(i32::MAX, i32::MAX, 1, 1),
        Some((32766, 32766))
    );
    for dimensions in [
        (0, 800, 8, 16),
        (760, 0, 8, 16),
        (-1, 800, 8, 16),
        (760, -1, 8, 16),
        (760, 800, 0, 16),
        (760, 800, 8, 0),
        (760, 800, -8, 16),
        (760, 800, 8, -16),
    ] {
        let (w, h, cw, ch) = dimensions;
        assert_eq!(compute_console_grid(w, h, cw, ch), None);
    }
}

fn connected_shell() -> ShellState {
    ShellState::new(ShellConnection::TestConnected {
        handle: TestShellHandle::default(),
    })
}

#[test]
fn same_host_sessions_have_independent_connections_and_launch_targets() {
    let mut host = ShellHost::default();
    let btop = ShellEntryKey::new("host-a", "btop");
    let multibot = ShellEntryKey::new("host-a", "multibot");
    host.insert(btop.clone(), connected_shell());
    host.insert(
        multibot.clone(),
        ShellState::new(ShellConnection::Connecting(7)),
    );
    assert_eq!(host.entries.len(), 2);
    assert_ne!(
        host.entries[&btop].client_id,
        host.entries[&multibot].client_id
    );
    assert_eq!(host.status(&btop), "Connected in native shell");
    assert!(matches!(
        host.entries[&multibot].connection,
        ShellConnection::Connecting(7)
    ));
    for key in [&btop, &multibot] {
        let spec = ShellLaunchSpec::from_host_and_session(
            &SshHostConfig {
                name: "host-a".into(),
                hostname: "example.com".into(),
                user: "test".into(),
                port: 22,
                identity_file: None,
            },
            &host.entries[key].client_id,
            &key.session_id,
        )
        .unwrap();
        assert!(
            spec.args
                .last()
                .unwrap()
                .contains(&format!("attach-session -t '={}'", key.session_id))
        );
        assert!(!spec.args.last().unwrap().contains("switch-client"));
    }
    host.close_session("host-a", "btop");
    assert!(!host.entries.contains_key(&btop));
    assert!(host.entries.contains_key(&multibot));
}

#[cfg(not(windows))]
#[test]
fn switching_preserves_each_shells_rect_and_only_shows_the_active_session() {
    let mut host = ShellHost::default();
    let btop = ShellEntryKey::new("host-a", "btop");
    let multibot = ShellEntryKey::new("host-a", "multibot");
    host.insert(btop.clone(), connected_shell());
    host.insert(multibot.clone(), connected_shell());
    let wide = ShellViewportRect {
        x: 0,
        y: 44,
        width: 1900,
        height: 900,
    };
    let narrow = ShellViewportRect {
        x: 500,
        y: 44,
        width: 760,
        height: 900,
    };
    host.reconcile(Some(&btop), Some(wide), true);
    host.reconcile(Some(&multibot), Some(narrow), true);
    for _ in 0..5 {
        host.reconcile(Some(&btop), None, true);
        host.reconcile(Some(&btop), Some(wide), true);
        host.reconcile(Some(&multibot), None, true);
        host.reconcile(Some(&multibot), Some(narrow), true);
    }
    for (key, rect, visible) in [(&btop, wide, false), (&multibot, narrow, true)] {
        let ShellConnection::TestConnected { handle } = &host.entries[key].connection else {
            panic!("expected connected shell")
        };
        assert_eq!(handle.rect, Some(rect));
        assert_eq!(handle.visible, visible);
        assert_eq!(handle.resizes, 1);
    }
    host.reconcile(None, None, false);
    for state in host.entries.values() {
        let ShellConnection::TestConnected { handle } = &state.connection else {
            panic!("expected connected shell")
        };
        assert!(!handle.visible);
    }
}

#[test]
fn closing_one_pending_attach_keeps_other_sessions_alive() {
    let mut host = ShellHost::default();
    let a = ShellEntryKey::new("host-a", "a");
    let b = ShellEntryKey::new("host-a", "b");
    host.insert(a.clone(), ShellState::new(ShellConnection::Connecting(1)));
    host.insert(b.clone(), connected_shell());
    host.close_session("host-a", "a");
    assert!(!host.entries.contains_key(&a));
    assert!(host.entries.contains_key(&b));
}

#[test]
fn preparing_selection_only_removes_that_disconnected_session() {
    let mut host = ShellHost::default();
    let a = ShellEntryKey::new("host-a", "a");
    let b = ShellEntryKey::new("host-a", "b");
    let c = ShellEntryKey::new("host-b", "a");
    host.insert(
        a.clone(),
        ShellState::new(ShellConnection::Disconnected("SSH exited".into())),
    );
    host.insert(b.clone(), connected_shell());
    host.insert(c.clone(), connected_shell());
    host.prepare_selection("host-a", "b");
    assert_eq!(host.entries.len(), 3);
    host.prepare_selection("host-a", "a");
    assert!(!host.entries.contains_key(&a));
    assert!(host.entries.contains_key(&b));
    assert!(host.entries.contains_key(&c));
}

#[test]
fn lru_caps_warm_shells_and_keeps_the_active_and_recently_used_sessions() {
    let mut host = ShellHost::default();
    for i in 0..MAX_WARM_SHELLS {
        host.insert(
            ShellEntryKey::new("host-a", &i.to_string()),
            connected_shell(),
        );
    }
    let recent = ShellEntryKey::new("host-a", "0");
    host.touch(&recent);
    let active = ShellEntryKey::new("host-a", "active");
    host.insert(active.clone(), connected_shell());
    assert_eq!(host.entries.len(), MAX_WARM_SHELLS);
    assert!(host.entries.contains_key(&active));
    assert!(host.entries.contains_key(&recent));
    assert!(
        !host
            .entries
            .contains_key(&ShellEntryKey::new("host-a", "1"))
    );
    host.insert(active.clone(), connected_shell());
    assert_eq!(host.entries.len(), MAX_WARM_SHELLS);
    assert!(host.entries.contains_key(&recent));
    for i in 0..30 {
        let active = ShellEntryKey::new("host-b", &i.to_string());
        host.insert(active.clone(), connected_shell());
        assert_eq!(host.entries.len(), MAX_WARM_SHELLS);
        assert!(host.entries.contains_key(&active));
    }
}

#[test]
fn retain_live_matches_both_host_and_session() {
    let mut host = ShellHost::default();
    for (h, s) in [("host-a", "a"), ("host-a", "b"), ("host-b", "a")] {
        host.insert(ShellEntryKey::new(h, s), connected_shell());
    }
    host.retain_live(&[("host-a".into(), "b".into()), ("host-b".into(), "a".into())]);
    assert_eq!(host.entries.len(), 2);
    assert!(
        host.entries
            .contains_key(&ShellEntryKey::new("host-a", "b"))
    );
    assert!(
        host.entries
            .contains_key(&ShellEntryKey::new("host-b", "a"))
    );
    host.retain_live(&[]);
    assert!(host.entries.is_empty());
}

#[gpui_kit::test]
fn syncing_discards_archived_missing_and_non_shell_entries(cx: &mut gpui_kit::TestAppContext) {
    let (window, view) = crate::app::tests::open_test_view_with_entity(cx);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            let live = multibot_proto::SessionSummary {
                id: "live".into(),
                agent: AgentKind::Shell,
                ..Default::default()
            };
            let archived = multibot_proto::SessionSummary {
                id: "archived".into(),
                archived: true,
                ..live.clone()
            };
            let chat = multibot_proto::SessionSummary {
                id: "chat".into(),
                agent: AgentKind::Claude,
                ..live.clone()
            };
            view.selection.selected_session = None;
            view.connection.host_sessions = vec![
                ("host-a".into(), live.clone()),
                ("host-b".into(), live),
                ("host-a".into(), archived),
                ("host-a".into(), chat),
            ];
            for (h, id) in [
                ("host-a", "live"),
                ("host-b", "live"),
                ("host-a", "archived"),
                ("host-a", "chat"),
                ("host-a", "missing"),
            ] {
                view.shell_host
                    .insert(ShellEntryKey::new(h, id), connected_shell());
            }
            view.sync_embedded_shell(window, cx);
            assert_eq!(view.shell_host.entries.len(), 2);
            for host in ["host-a", "host-b"] {
                assert!(
                    view.shell_host
                        .entries
                        .contains_key(&ShellEntryKey::new(host, "live"))
                );
            }
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn selecting_reconnecting_and_closing_shells_never_sends_switch_requests(
    cx: &mut gpui_kit::TestAppContext,
) {
    use multibot_proto::ClientRequest;
    let (window, view) = crate::app::tests::open_test_view_with_entity(cx);
    let (tx_a, mut rx_a) = tokio::sync::mpsc::unbounded_channel();
    let (tx_b, mut rx_b) = tokio::sync::mpsc::unbounded_channel();
    cx.update_window(window, |_, _, cx| {
        view.update(cx, |view, cx| {
            let a = multibot_proto::SessionSummary {
                id: "a".into(), agent: AgentKind::Shell, ..Default::default()
            };
            let b = multibot_proto::SessionSummary { id: "b".into(), ..a.clone() };
            view.connection.host_sessions = vec![("host-a".into(), a.clone()), ("host-a".into(), b.clone())];
            view.connection.sessions = vec![a.clone(), b.clone()];
            view.connection.host_txs.insert("host-a".into(), tx_a);
            view.connection.host_txs.insert("host-b".into(), tx_b);
            let key_a = ShellEntryKey::new("host-a", "a");
            let key_b = ShellEntryKey::new("host-a", "b");
            view.shell_host.insert(key_a.clone(), connected_shell());
            view.shell_host.insert(key_b.clone(), connected_shell());
            let client_a = view.shell_host.entries[&key_a].client_id.clone();
            for session in [a.clone(), b.clone(), a.clone(), b.clone()] {
                view.select_session_on_host("host-a".into(), session, cx);
            }
            assert_eq!(view.shell_host.entries.len(), 2);
            view.reconnect_embedded_shell(cx);
            assert!(!view.shell_host.entries.contains_key(&key_b));
            assert_eq!(view.shell_host.entries[&key_a].client_id, client_a);
            view.shell_host.insert(key_b.clone(), connected_shell());
            let key = multibot_core::workspaces::canonical_session_key("host-a", AgentKind::Shell, "b");
            view.dissolve_session_key(&key, cx);
            view.dissolve_session_key(&key, cx);
            let requests: Vec<_> = std::iter::from_fn(|| rx_a.try_recv().ok()).collect();
            assert!(!requests.iter().any(|r| matches!(r, ClientRequest::SwitchShellClient { .. })));
            assert!(requests.iter().any(|r| matches!(r, ClientRequest::ArchiveSession { session_id, .. } if session_id == "b")));
            assert!(rx_b.try_recv().is_err());
            assert_eq!(view.shell_host.entries.len(), 1);
            assert_eq!(view.shell_host.entries[&key_a].client_id, client_a);
        });
    }).unwrap();
}

#[test]
fn dissolve_chord_is_forwarded_on_each_distinct_press() {
    for _ in 0..2 {
        assert_eq!(
            shell_shortcut(0x57, true, false, true),
            Some(ShellShortcut::Forward("ctrl-shift-w"))
        );
    }
    assert!(shell_shortcut(0x57, true, false, false).is_none());
}

#[test]
fn console_paste_encodes_urls_multiline_empty_and_bounded_utf16_chunks() {
    for (text, expected) in [
        (
            "https://screencast2.com/abc.png",
            "https://screencast2.com/abc.png",
        ),
        (
            "one\r\ntwo\nthree\rfour",
            "\x1b[200~one\rtwo\rthree\rfour\x1b[201~",
        ),
        ("", ""),
    ] {
        let input: Vec<_> = text.encode_utf16().collect();
        let chunks: Vec<_> = console_paste_chunks(&input, true).collect();
        assert!(chunks.iter().all(|chunk| chunk.len() <= 128));
        assert_eq!(chunks.concat(), expected.encode_utf16().collect::<Vec<_>>());
        if text.is_empty() {
            assert!(chunks.is_empty());
        }
    }
    let input: Vec<_> = "😀x".repeat(200).encode_utf16().collect();
    let chunks: Vec<_> = console_paste_chunks(&input, true).collect();
    assert!(chunks.len() > 1);
    assert!(chunks.iter().all(|chunk| chunk.len() <= 128));
    assert_eq!(chunks.concat(), input);
}

#[test]
fn console_paste_into_a_local_shell_has_no_paste_markers() {
    let input: Vec<_> = "one\r\ntwo\nthree".encode_utf16().collect();
    let pasted = console_paste_chunks(&input, false)
        .collect::<Vec<_>>()
        .concat();
    assert_eq!(String::from_utf16(&pasted).unwrap(), "one\rtwo\rthree");
}

#[test]
fn console_wheel_packs_signed_delta_coordinates_and_modifiers() {
    for delta in [-120i16, 120] {
        for (ctrl, shift, modifiers) in [
            (false, false, 0),
            (true, false, 8),
            (false, true, 4),
            (true, true, 12),
        ] {
            let (w, l) = console_wheel_params(delta, ctrl, shift, -250, -40);
            assert_eq!((w >> 16) as i16, delta);
            assert_eq!(w & 0xffff, modifiers);
            assert_eq!(l as i16, -250);
            assert_eq!((l >> 16) as i16, -40);
        }
    }
}

#[test]
fn page_scrolling_stays_terminal_owned() {
    for key in [0x21, 0x22] {
        for shift in [false, true] {
            assert_eq!(shell_shortcut(key, false, false, shift), None);
        }
    }
}

#[test]
fn console_url_hit_test_uses_utf16_cells_and_wrapped_rows() {
    let cols = 20;
    let mut cells: Vec<u16> = "é https://example.com/abc_(def)).,;"
        .encode_utf16()
        .collect();
    cells.resize(cols * 2, b' ' as u16);
    for (row, col) in [(0, 6), (1, 2)] {
        let url = console_url_at_cell(&cells, cols, row, col).unwrap();
        assert_eq!(url, "https://example.com/abc_(def)");
        crate::external_url::take_opened_urls();
        crate::external_url::open_external_url(&url).unwrap();
        assert_eq!(crate::external_url::take_opened_urls(), [url]);
    }
    for (row, col) in [(0, 0), (1, 19), (2, 0), (0, 20)] {
        assert_eq!(console_url_at_cell(&cells, cols, row, col), None);
    }
    assert_eq!(console_url_at_cell(&[], 0, 0, 0), None);
    let unsafe_url: Vec<_> = "file:///etc/passwd".encode_utf16().collect();
    assert_eq!(
        console_url_at_cell(&unsafe_url, unsafe_url.len(), 0, 4),
        None
    );
}

#[test]
fn activation_restores_only_visible_shell_without_editing_overlays() {
    let eligible = |active, surface, modal, agent, find, rename, url| {
        should_restore_shell_focus(active, surface, modal, agent, find, rename, url)
    };
    assert!(eligible(
        true,
        MainSurface::Chat,
        ActiveModal::None,
        Some(AgentKind::Shell),
        false,
        false,
        false
    ));
    assert!(!eligible(
        false,
        MainSurface::Chat,
        ActiveModal::None,
        Some(AgentKind::Shell),
        false,
        false,
        false
    ));
    for modal in [
        ActiveModal::Palette,
        ActiveModal::Shortcuts,
        ActiveModal::Changelog,
        ActiveModal::ChatInfo,
    ] {
        assert!(!eligible(
            true,
            MainSurface::Chat,
            modal,
            Some(AgentKind::Shell),
            false,
            false,
            false
        ));
    }
    for (find, rename, url) in [
        (true, false, false),
        (false, true, false),
        (false, false, true),
    ] {
        assert!(!eligible(
            true,
            MainSurface::Chat,
            ActiveModal::None,
            Some(AgentKind::Shell),
            find,
            rename,
            url
        ));
    }
    assert!(!eligible(
        true,
        MainSurface::Inbox,
        ActiveModal::None,
        Some(AgentKind::Shell),
        false,
        false,
        false
    ));
    assert!(!eligible(
        true,
        MainSurface::Chat,
        ActiveModal::None,
        Some(AgentKind::Claude),
        false,
        false,
        false
    ));
    assert!(!eligible(
        true,
        MainSurface::Chat,
        ActiveModal::None,
        None,
        false,
        false,
        false
    ));
}

#[test]
fn local_windows_launch_uses_the_chosen_program_and_folder() {
    let runs = |spec: &ShellLaunchSpec, names: &[&str]| {
        let program = spec.program.to_lowercase();
        names.iter().any(|name| program.ends_with(name))
    };
    let pwsh = ShellLaunchSpec::for_local_windows("pwsh", Some("C:\\repo")).unwrap();
    assert!(runs(&pwsh, &["pwsh.exe", "powershell.exe"]), "{pwsh:?}");
    assert_eq!(pwsh.args, ["-NoLogo"]);
    assert_eq!(pwsh.cwd.as_deref(), Some("C:\\repo"));

    let cmd = ShellLaunchSpec::for_local_windows("cmd", Some("C:\\repo")).unwrap();
    assert!(runs(&cmd, &["cmd.exe"]), "{cmd:?}");
    assert!(cmd.args.is_empty());
    assert_eq!(cmd.cwd.as_deref(), Some("C:\\repo"));

    let homeless = ShellLaunchSpec::for_local_windows("cmd", None).unwrap();
    assert_eq!(homeless.cwd, None);
    assert!([&pwsh, &cmd].iter().all(|spec| !spec.bracketed_paste));
    assert!(ShellLaunchSpec::for_local_windows("bash", None).is_err());
}

#[test]
fn powershell_7_is_preferred_and_windows_powershell_is_the_fallback() {
    let root = std::env::temp_dir().join(format!("{}-pwsh", connected_shell().client_id));
    let on_path = root.join("bin");
    let installed = root.join("PowerShell").join("7");
    for dir in [&on_path, &installed] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let resolve = || resolve_pwsh(Some(on_path.as_os_str()), Some(root.as_os_str()));
    assert_eq!(resolve(), "powershell.exe");
    assert_eq!(resolve_pwsh(None, None), "powershell.exe");
    for dir in [&installed, &on_path] {
        let program = dir.join("pwsh.exe");
        std::fs::write(&program, "").unwrap();
        assert_eq!(resolve(), program.to_string_lossy());
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn local_shells_read_as_local_and_are_the_last_to_be_dropped() {
    let mut host = ShellHost::default();
    let local = ShellEntryKey::new("localhost", "term-1");
    let remote = ShellEntryKey::new("host-a", "term-1");
    assert_eq!(host.status(&local), "Starting local shell...");
    assert_eq!(host.status(&remote), "Connecting to server shell...");
    assert_eq!(local.exited_status(), "Shell exited");
    assert_eq!(remote.exited_status(), "SSH exited");

    host.insert(local.clone(), connected_shell());
    assert_eq!(host.status(&local), "Connected in local shell");
    for i in 0..MAX_WARM_SHELLS * 2 {
        host.insert(
            ShellEntryKey::new("host-a", &i.to_string()),
            connected_shell(),
        );
    }
    assert_eq!(host.entries.len(), MAX_WARM_SHELLS);
    assert!(host.entries.contains_key(&local));
}

#[gpui_kit::test]
fn local_shell_needs_no_ssh_host_and_survives_a_daemon_restart(cx: &mut gpui_kit::TestAppContext) {
    let (window, view) = crate::app::tests::open_test_view_with_entity(cx);
    cx.update_window(window, |_, window, cx| {
        view.update(cx, |view, cx| {
            let session = multibot_proto::SessionSummary {
                id: "term-1".into(),
                agent: AgentKind::Shell,
                source_path: LocalWindowsShell::Cmd.source_path("term-1"),
                cwd: Some("C:\\repo".into()),
                ..Default::default()
            };
            let key = ShellEntryKey::new("localhost", "term-1");
            view.selection.selected_session = Some(session.clone());
            let spec = view.shell_launch_spec(&key, "mb-1", cx).unwrap();
            assert!(spec.program.to_lowercase().ends_with("cmd.exe"));
            assert_eq!(spec.cwd.as_deref(), Some("C:\\repo"));
            let error = view
                .shell_launch_spec(&ShellEntryKey::new("vps", "term-1"), "mb-1", cx)
                .unwrap_err();
            assert!(error.to_string().contains("No SSH host configured"));

            view.selection.selected_session = None;
            view.shell_host.insert(key.clone(), connected_shell());
            view.connection.host_sessions = vec![("localhost".into(), session.clone())];
            view.sync_embedded_shell(window, cx);
            assert!(view.shell_host.entries.contains_key(&key));

            view.connection.host_sessions.clear();
            view.sync_embedded_shell(window, cx);
            assert!(view.shell_host.entries.contains_key(&key));

            let archived = multibot_proto::SessionSummary {
                archived: true,
                ..session
            };
            view.connection.host_sessions = vec![("localhost".into(), archived)];
            view.sync_embedded_shell(window, cx);
            assert!(!view.shell_host.entries.contains_key(&key));
        });
    })
    .unwrap();
}

#[test]
fn launch_is_exact_quoted_and_uses_host_identity() {
    let host = SshHostConfig {
        name: "vps".into(),
        hostname: "example.com".into(),
        user: "valentin".into(),
        port: 2222,
        identity_file: Some("C:/Users/A B/ZigShell/key".into()),
    };
    let spec = ShellLaunchSpec::from_host_and_session(&host, "mb-client_1", "term-'$(echo nope)'")
        .unwrap();
    assert!(
        spec.program == "ssh.exe"
            || std::path::Path::new(&spec.program)
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("ssh.exe")),
        "unexpected ssh program: {}",
        spec.program
    );
    assert_eq!(
        spec.args.last().unwrap(),
        "trap 'rm -f -- \"$HOME/.multibot/clients/mb-client_1.tty\"' EXIT; trap 'exit 129' HUP INT TERM; \
         (mkdir -p \"$HOME/.multibot/clients\" && \
         tty > \"$HOME/.multibot/clients/mb-client_1.tty\" && \
         exec tmux set-option -w -t '=term-'\\''$(echo nope)'\\'':' window-size latest \\; attach-session -t '=term-'\\''$(echo nope)'\\''')"
    );
    let options = spec.args.split(|arg| arg == "--").next().unwrap();
    assert!(
        options.windows(4).any(|w| w
            == [
                "-o",
                "IdentitiesOnly=yes",
                "-i",
                "C:/Users/A B/ZigShell/key"
            ]),
        "{options:?}"
    );
    let keyless = SshHostConfig {
        identity_file: None,
        ..host.clone()
    };
    let keyless = ShellLaunchSpec::from_host_and_session(&keyless, "mb-client_1", "ok").unwrap();
    assert!(
        !keyless
            .args
            .iter()
            .any(|arg| arg == "-i" || arg == "IdentitiesOnly=yes")
    );
    assert!(spec.args.windows(2).any(|w| w == ["-p", "2222"]));
    assert_eq!(spec.args[spec.args.len() - 2], "valentin@example.com");
    assert!(spec.bracketed_paste);
    for session in ["bad\nname", "../bad", "bad\\name", ""] {
        assert!(ShellLaunchSpec::from_host_and_session(&host, "mb-client_1", session).is_err());
    }
    for client in [
        "",
        "../",
        "/",
        "a..b",
        "$(evil)",
        "a'b",
        "a\n",
        &"a".repeat(65),
    ] {
        assert!(ShellLaunchSpec::from_host_and_session(&host, client, "ok").is_err());
    }
    assert!(
        ShellLaunchSpec::from_host_and_session(
            &SshHostConfig {
                hostname: "-oProxyCommand=evil".into(),
                ..host
            },
            "mb-client_1",
            "ok"
        )
        .is_err()
    );
}
#[cfg(unix)]
#[test]
fn launch_registers_tty_preserves_literal_target_and_cleans_up_on_exit() {
    use std::os::unix::fs::PermissionsExt;
    let state = ShellState::new(ShellConnection::TestConnected {
        handle: TestShellHandle::default(),
    });
    let home = std::env::temp_dir().join(&state.client_id);
    std::fs::create_dir_all(&home).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(home.clone());
    let tmux = home.join("tmux");
    std::fs::write(&tmux, "#!/bin/sh\n[ -s \"$HOME/.multibot/clients/test-client.tty\" ] || exit 42\nprintf '%s\\n' \"$@\" > \"$HOME/args\"\nexit 7\n").unwrap();
    std::fs::set_permissions(&tmux, std::fs::Permissions::from_mode(0o700)).unwrap();
    let host = SshHostConfig {
        name: "test".into(),
        hostname: "example.com".into(),
        user: "test".into(),
        port: 22,
        identity_file: None,
    };
    let session = "term-'$(echo nope)'";
    let spec = ShellLaunchSpec::from_host_and_session(&host, "test-client", session).unwrap();
    let output = std::process::Command::new("script")
        .args(["-q", "-e", "-c", spec.args.last().unwrap(), "/dev/null"])
        .env("HOME", &home)
        .env(
            "PATH",
            format!("{}:{}", home.display(), std::env::var("PATH").unwrap()),
        )
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert_eq!(
        std::fs::read_to_string(home.join("args")).unwrap(),
        format!(
            "set-option\n-w\n-t\n={session}:\nwindow-size\nlatest\n;\nattach-session\n-t\n={session}\n"
        )
    );
    let registration = home.join(".multibot/clients/test-client.tty");
    assert!(!registration.exists());
    std::fs::write(&registration, "/dev/pts/1\n").unwrap();
    let traps = spec.args.last().unwrap().split_once("; (").unwrap().0;
    let mut shell = std::process::Command::new("sh")
        .args(["-c", &format!("{traps}; echo ready; read value")])
        .env("HOME", &home)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    std::io::BufRead::read_line(
        &mut std::io::BufReader::new(shell.stdout.take().unwrap()),
        &mut ready,
    )
    .unwrap();
    assert_eq!(ready, "ready\n");
    assert!(
        std::process::Command::new("kill")
            .args(["-HUP", &shell.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(shell.wait().unwrap().code(), Some(129));
    assert!(!registration.exists());
}

#[test]
fn viewport_handles_dpi_sidebar_modes_and_small_windows() {
    assert_eq!(
        ShellViewportRect::from_window(1200., 800., 280., 44., 1.5),
        ShellViewportRect {
            x: 420,
            y: 66,
            width: 1380,
            height: 1134
        }
    );
    assert_eq!(
        ShellViewportRect::from_window(1200., 800., 56., 44., 2.).x,
        112
    );
    assert_eq!(
        ShellViewportRect::from_window(1200., 800., 0., 44., 1.).width,
        1200
    );
    assert_eq!(
        ShellViewportRect::from_window(100., 20., 280., 44., 1.).height,
        0
    );
    assert_eq!(
        ShellViewportRect::from_bounds(0.3, 0., 10.3, 20., 1.25).width,
        13
    );
}
#[test]
fn overlays_and_non_shells_always_hide_native_child() {
    for surface in [MainSurface::Chat, MainSurface::Inbox, MainSurface::Settings] {
        for modal in [
            ActiveModal::None,
            ActiveModal::Palette,
            ActiveModal::Shortcuts,
        ] {
            for agent in [None, Some(AgentKind::Shell), Some(AgentKind::Claude)] {
                for find in [false, true] {
                    for rename in [false, true] {
                        assert_eq!(
                            should_show_embedded_shell(surface, modal, agent, find, rename),
                            surface == MainSurface::Chat
                                && modal == ActiveModal::None
                                && agent == Some(AgentKind::Shell)
                                && !find
                                && !rename
                        );
                    }
                }
            }
        }
    }
}
#[test]
fn daily_driver_browser_shortcuts_are_forwarded_without_changing_terminal_keys() {
    assert_eq!(
        shell_shortcut(0x41, false, true, false),
        Some(ShellShortcut::Forward("alt-a"))
    );
    assert_eq!(
        shell_shortcut(0x51, false, true, false),
        Some(ShellShortcut::Forward("alt-q"))
    );
    assert_eq!(
        shell_shortcut(0x42, true, false, true),
        Some(ShellShortcut::Forward("ctrl-shift-b"))
    );
    assert!(shell_shortcut(0x57, true, false, false).is_none());
    assert!(shell_shortcut(0x4C, true, false, false).is_none());
}

#[test]
fn keyboard_escape_preserves_terminal_control_keys() {
    for key in [0x4B, 0x31, 0x39, 0xBC, 0x4E] {
        assert!(shell_shortcut(key, true, false, false).is_some());
    }
    assert!(shell_shortcut(0x49, false, true, false).is_some());
    assert!(shell_shortcut(0x4B, false, true, false).is_some());
    assert!(shell_shortcut(0x70, false, false, false).is_some());
    assert!(shell_shortcut(0x43, true, false, false).is_none());
    assert!(shell_shortcut(0x44, true, false, false).is_none());
    assert!(shell_shortcut(0x5A, true, false, false).is_none());
    assert!(shell_shortcut(0x41, false, false, false).is_none());
    assert!(shell_shortcut(0x1B, false, false, false).is_none());
    assert!(shell_shortcut(0x4B, true, true, false).is_none());
}
#[test]
fn both_paste_chords_stay_in_the_shell_instead_of_forwarding_ctrl_v() {
    for shift in [false, true] {
        assert_eq!(
            shell_shortcut(0x56, true, false, shift),
            Some(ShellShortcut::Paste)
        );
        assert!(shell_shortcut(0x56, false, false, shift).is_none());
        assert!(shell_shortcut(0x56, true, true, shift).is_none());
        for key in [0x43, 0x44, 0x5A, 0x1B] {
            assert_ne!(
                shell_shortcut(key, true, false, shift),
                Some(ShellShortcut::Paste)
            );
        }
    }
}

#[test]
fn workspace_shortcut_is_forwarded_from_native_terminal_and_browser() {
    assert_eq!(
        shell_shortcut(0x57, false, true, true),
        Some(ShellShortcut::Forward("alt-shift-w"))
    );
    assert_eq!(
        registered_native_shortcut(0x57, false, true, true)
            .unwrap()
            .id,
        "workspace.switcher"
    );
    assert!(shell_shortcut(0x57, false, true, false).is_none());
    assert!(registered_native_shortcut(0x57, true, true, true).is_none());
}

#[test]
fn windows_command_line_quotes_spaces_quotes_and_trailing_slashes() {
    assert_eq!(windows_quote("a b"), "\"a b\"");
    assert_eq!(windows_quote("a\"b"), "\"a\\\"b\"");
    assert_eq!(windows_quote("C:\\a b\\"), "\"C:\\a b\\\\\"");
    assert_eq!(windows_quote(""), "\"\"");
}
