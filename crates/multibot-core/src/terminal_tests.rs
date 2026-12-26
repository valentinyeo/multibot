use super::*;

fn host(name: &str, identity_file: Option<&str>) -> SshHostConfig {
    SshHostConfig {
        name: name.into(),
        hostname: "10.0.0.5".into(),
        user: "ubuntu".into(),
        port: 2222,
        identity_file: identity_file.map(str::to_string),
    }
}
#[test]
fn session_with_ssh_host_resolves_to_ssh_target_with_cwd() {
    let hosts = vec![host("vps", None)];
    let (target, _) = resolve_terminal_transport(&hosts, "vps", Some("/srv/app"));
    assert_eq!(
        target,
        TerminalTarget::Ssh {
            host_label: "vps".into(),
            target: "ubuntu@10.0.0.5".into(),
            cwd: Some("/srv/app".into()),
        }
    );
    assert!(target.is_ssh());
    assert_eq!(target.label(), "ubuntu@10.0.0.5:/srv/app");
}

#[test]
fn local_label_falls_back_to_local_shell_when_host_is_not_configured() {
    let hosts = vec![host("vps", None), host("prod", None)];
    let (target, _) = resolve_terminal_transport(&hosts, "local", Some("/srv/app"));
    assert_eq!(
        target,
        TerminalTarget::Local {
            cwd: Some("/srv/app".into())
        }
    );
    assert!(!target.is_ssh());
    assert_eq!(target.label(), "local:/srv/app");
}

#[test]
fn unmatched_host_label_never_leaks_onto_a_configured_ssh_host() {
    let hosts = vec![host("vps", None)];
    // A session on an unknown/offline label must stay local, never silently SSH
    // into a different server.
    assert_eq!(
        resolve_terminal_transport(&hosts, "host-a", Some("/srv")).0,
        TerminalTarget::Local {
            cwd: Some("/srv".into())
        }
    );
}

#[test]
fn configured_host_with_blank_hostname_falls_back_to_local() {
    let mut blank = host("vps", None);
    blank.hostname = "   ".into();
    assert_eq!(
        resolve_terminal_transport(&[blank], "vps", None).0,
        TerminalTarget::Local { cwd: None }
    );
}

#[test]
fn ssh_pty_argv_uses_dash_dash_port_and_validated_identity_file() {
    let args = build_ssh_pty_args(&host("vps", None), Some("/srv/app")).unwrap();
    assert_eq!(args[0], "-tt");
    assert!(args.contains(&"--".to_string()));
    let dash = args.iter().position(|arg| arg == "--").unwrap();
    assert_eq!(args[dash + 1], "ubuntu@10.0.0.5");
    assert!(
        args[..dash]
            .windows(2)
            .any(|pair| pair == ["-o", "StrictHostKeyChecking=accept-new"])
    );
    assert!(args.contains(&"-p".to_string()));
    assert!(args.contains(&"2222".to_string()));
    assert!(!args.contains(&"-i".to_string()));
    // The remote command is one argv element and never shell-interpolated locally.
    assert!(
        args.last()
            .unwrap()
            .contains("exec \"${SHELL:-/bin/sh}\" -l")
    );
}

#[test]
fn ssh_pty_argv_passes_identity_file_as_its_own_argument() {
    let args = build_ssh_pty_args(
        &host("vps", Some("  C:/Users/Example User/.ssh/id_ed25519  ")),
        None,
    )
    .unwrap();
    let index = args.iter().position(|arg| arg == "-i").unwrap();
    assert_eq!(args[index + 1], "C:/Users/Example User/.ssh/id_ed25519");
    let dash = args.iter().position(|arg| arg == "--").unwrap();
    assert!(index < dash, "-i must come before the argv terminator");
}

#[test]
fn ssh_pty_argv_rejects_injecting_identity_files() {
    for bad in [
        "",
        "   ",
        "-oProxyCommand=evil",
        "/key\nProxyCommand=id",
        "/key\rfoo",
        "/key\tfoo",
    ] {
        assert!(
            build_ssh_pty_args(&host("vps", Some(bad)), None).is_err(),
            "identity file {bad:?} must be rejected"
        );
    }
}

#[test]
fn ssh_pty_argv_rejects_zero_port_and_empty_hostname() {
    let mut zero_port = host("vps", None);
    zero_port.port = 0;
    assert!(build_ssh_pty_args(&zero_port, None).is_err());

    let mut empty_hostname = host("vps", None);
    empty_hostname.hostname = "   ".into();
    let args = build_ssh_pty_args(&empty_hostname, None);
    assert!(args.is_err() || !args.unwrap().iter().any(|arg| arg.trim().is_empty()));
}

#[test]
fn remote_cd_is_single_quoted_and_never_interpolates_shell_metacharacters() {
    let command = build_remote_shell_command(Some("/srv/my app; rm -rf ~ #"));
    assert!(
        command.starts_with("cd -- '/srv/my app; rm -rf ~ #' 2>/dev/null;"),
        "unexpected command: {command}"
    );
    assert!(!command.contains("cd -- /srv/my app;"));
}

#[test]
fn remote_cd_escapes_embedded_single_quotes() {
    let quoted = posix_shell_quote("/tmp/it's here").unwrap();
    assert_eq!(quoted, "'/tmp/it'\\''s here'");
    let command = build_remote_shell_command(Some("/tmp/it's here"));
    assert!(command.contains("'\\''"), "unexpected command: {command}");
}

#[test]
fn remote_cd_rejects_control_characters_and_falls_back_to_plain_shell() {
    assert!(posix_shell_quote("/srv\napp").is_none());
    let command = build_remote_shell_command(Some("/srv\napp"));
    assert_eq!(command, "exec \"${SHELL:-/bin/sh}\" -l");
    assert!(!command.contains('\n'));
}

#[test]
fn empty_or_missing_cwd_skips_cd_entirely() {
    for cwd in [None, Some(""), Some("   ")] {
        assert_eq!(
            build_remote_shell_command(cwd),
            "exec \"${SHELL:-/bin/sh}\" -l"
        );
    }
}
