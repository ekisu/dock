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
