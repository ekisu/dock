//! Exercise the CLI boundary without contacting a provider or starting an SSH daemon.
use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn grant_is_opt_in_stdin_only_and_never_contains_refresh_material() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    let portal = serde_json::json!({
        "host":"dock-cloud", "cwd":"/workspace/dock.abcdefghijkl",
        "portal":{
            "environment":"ccarenv_fixture","user":"agent","codex":"codex",
            "host_key":format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{}", "A".repeat(43)),
            "revision":null
        }
    });
    fs::write(dir.join("demo.json"), portal.to_string()).unwrap();
    let token = "example.eyJleHAiOjQxMDI0NDQ4MDB9.signature";
    let login = serde_json::json!({
        "auth_mode":"chatgpt",
        "tokens":{"id_token":"example.e30.signature","access_token":token,
        "refresh_token":"never-forward-this","account_id":"sample"},
        "last_refresh":"2026-12-12T00:00:00Z"
    });
    fs::write(dir.join("auth.json"), login.to_string()).unwrap();
    let ssh = dir.join("ssh");
    fs::write(
        &ssh,
        r#"#!/bin/sh
printf '%s\n' "$@" > "$DOCK_HOME/args"
IFS= read -r payload || :
printf '%s' "$payload" > "$DOCK_HOME/input"
exit 23
"#,
    )
    .unwrap();
    fs::set_permissions(ssh, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dock"))
            .env("DOCK_HOME", dir)
            .env("CODEX_HOME", dir)
            .env("PATH", dir)
            .args(args)
            .output()
            .unwrap()
    };
    let check = run(&["credentials"]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(!String::from_utf8_lossy(&check.stdout).contains(token));
    let out = run(&["run", "-w", "demo", "--with", "openai", "--", "my-consumer"]);
    assert_eq!(
        out.status.code(),
        Some(23),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let args = fs::read_to_string(dir.join("args")).unwrap();
    assert!(!args.contains(token) && !args.contains("never-forward-this"));
    let grant: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("input")).unwrap()).unwrap();
    assert_eq!(
        grant,
        serde_json::json!({"account":"sample","access":token,"expires":4102444800u64})
    );

    let out = run(&["lease", "grant", "demo", "openai", "--for", "5m"]);
    assert_eq!(out.status.code(), Some(23));
    assert!(
        !fs::read_to_string(dir.join("args"))
            .unwrap()
            .contains(token)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&fs::read(dir.join("input")).unwrap()).unwrap(),
        grant
    );
    fs::write(dir.join("profile.json"), r#"{"host":"localhost"}"#).unwrap();
    fs::remove_file(dir.join("args")).unwrap();
    assert!(
        !run(&["lease", "grant", "profile", "openai"])
            .status
            .success()
    );
    assert!(!dir.join("args").exists());
}
