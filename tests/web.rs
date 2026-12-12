use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn unavailable_web_transport_never_runs_the_payload_locally() {
    let dir = tempfile::tempdir().unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let marker = dir.path().join("unexpected");
    let config = serde_json::json!({"browser":{
        "url":"https://chatgpt.com/local/11111111-1111-1111-1111-111111111111?hostId=local",
        "cwd":"/workspace/demo",
        "revision":"1234567890123456789012345678901234567890"
    }});
    fs::write(dir.path().join("demo.json"), config.to_string()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dock"))
        .env("DOCK_HOME", dir.path())
        .env("PATH", dir.path())
        .args([
            "exec",
            "demo",
            "--",
            "/bin/sh",
            "-c",
            "echo local > \"$1\"",
            "sh",
        ])
        .arg(&marker)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("browse CLI"));
    assert!(!marker.exists());
    assert!(out.stdout.is_empty());
}
