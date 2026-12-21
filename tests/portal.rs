use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn portal_rejects_shell_tokens_and_never_falls_back_on_tunnel_failure() {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let marker = dir.path().join("unexpected");
    let cli = dir.path().join("codex");
    fs::write(&cli, "#!/bin/sh\necho \"$@\" > \"$0.args\"\nexit 1\n").unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    for (id, message) in [
        ("ccarenv_fake;exit", "invalid Codex runtime ID"),
        (
            "ccarenv_Test",
            "tcp-tunnel --environment-id ccarenv_Test --port 22",
        ),
    ] {
        let config = serde_json::json!({
            "host":"dock-cloud", "cwd":"/workspace/demo",
            "portal":{
                "environment":id,"user":"agent","codex":cli,
                "host_key":format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{}", "A".repeat(43)),
                "revision":"0".repeat(40)
            }
        });
        fs::write(dir.path().join("demo.json"), config.to_string()).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_dock"))
            .env("DOCK_HOME", dir.path())
            .env("DOCK_SSH_CONFIG", dir.path().join("nonexistent"))
            .args(["exec", "demo", "--", "touch"])
            .arg(&marker)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let err = String::from_utf8_lossy(&out.stderr);
        let log = cli.with_extension("args");
        if id.contains(';') {
            assert!(err.contains(message), "{err}");
            assert!(!log.exists());
        } else {
            assert_eq!(fs::read_to_string(log).unwrap().trim(), message);
            assert_eq!(out.status.code(), Some(255));
        }
        assert!(!marker.exists());
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn wildcard_resolves_only_registered_portals_and_pins_their_key() {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dock"))
            .env("DOCK_HOME", dir.path())
            .args(args)
            .output()
            .unwrap()
    };
    let config = run(&["ssh", "--config"]);
    assert!(config.status.success());
    let path = dir.path().join("config");
    fs::write(&path, config.stdout).unwrap();
    let ssh = Command::new("ssh")
        .args(["-G", "-F"])
        .arg(path)
        .arg("demo.dock")
        .output()
        .unwrap();
    assert!(ssh.status.success());
    let options = String::from_utf8(ssh.stdout).unwrap();
    assert!(options.contains("proxycommand /usr/bin/env dock proxy"));
    assert!(options.contains("knownhostscommand /usr/bin/env dock ssh-key"));
    let key = format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{}", "A".repeat(43));
    let cli = dir.path().join("codex");
    fs::write(&cli, "#!/bin/sh\necho \"$@\"\n").unwrap();
    fs::set_permissions(&cli, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.path().join("profile.json"), r#"{"host":"cloud"}"#).unwrap();
    // Without a pinned revision, only directories that Dock creates are valid.
    for (cwd, valid) in [
        ("/workspace/other", false),
        ("/workspace/dock-template", true),
        ("/workspace/dock.123456789012", true),
    ] {
        let workspace = serde_json::json!({
            "host":"dock-cloud","cwd":cwd,
            "portal":{"user":"agent","environment":"ccarenv_demo","host_key":key,
                      "codex":cli,"revision":null}
        });
        fs::write(dir.path().join("demo.json"), workspace.to_string()).unwrap();
        let result = run(&["ssh-key", "demo.dock"]);
        assert_eq!(result.status.success(), valid, "{cwd}");
        if valid {
            assert_eq!(result.stdout, format!("demo.dock {key}\n").as_bytes());
        }
    }
    let proxy = run(&["proxy", "demo.dock"]);
    assert_eq!(
        proxy.stdout,
        b"tcp-tunnel --environment-id ccarenv_demo --port 22\n"
    );
    for host in ["demo", "../demo.dock", "missing.dock", "profile.dock"] {
        for action in ["proxy", "ssh-key"] {
            let out = run(&[action, host]);
            assert!(!out.status.success());
            assert!(out.stdout.is_empty());
        }
    }
}
