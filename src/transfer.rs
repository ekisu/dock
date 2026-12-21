use crate::{Workspace, ssh::Connection};
use anyhow::{Context, Result, ensure};
use sha2::Digest;
use std::process::{Command, Stdio};

pub fn copy(
    conn: &Connection,
    w: &Workspace,
    push: bool,
    dereference: bool,
    src: &str,
    dst: &str,
) -> Result<()> {
    let (local, remote, local_mode, remote_mode) = if push {
        (
            src,
            dst,
            if dereference { "push-deref" } else { "push" },
            "receive",
        )
    } else {
        (dst, src, "receive", "pull")
    };
    ensure!(
        !src.is_empty() && !dst.is_empty(),
        "expected nonempty transfer paths"
    );
    let helper = include_str!("transfer.py");
    let mut local_cmd = Command::new("python3");
    local_cmd.args(["-ISc", helper, local_mode, local]);
    let mut remote_cmd = conn.session(
        w,
        Some(&[
            "python3".into(),
            "-ISc".into(),
            helper.into(),
            remote_mode.into(),
            remote.into(),
        ]),
    )?;
    let (sender, receiver) = if push {
        (&mut local_cmd, &mut remote_cmd)
    } else {
        (&mut remote_cmd, &mut local_cmd)
    };
    stream(sender, receiver)
}

fn stream(sender: &mut Command, receiver: &mut Command) -> Result<()> {
    let mut child = sender
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("cannot start transfer source")?;
    let pipe = child.stdout.take().context("missing transfer stream")?;
    let status = receiver.stdin(pipe).status();
    // Drop the command's copy of the read end before waiting for the producer.
    receiver.stdin(Stdio::null());
    let sent = child.wait()?;
    ensure!(status?.success() && sent.success(), "transfer failed");
    Ok(())
}

pub fn sync(
    conn: &Connection,
    w: &Workspace,
    root: &std::path::Path,
    dir: &std::path::Path,
    name: &str,
) -> Result<()> {
    let cache = dir.join(format!(
        "{}.manifest",
        w.cwd
            .as_deref()
            .context("missing scratch path")?
            .rsplit('/')
            .next()
            .unwrap()
    ));
    let key = hex::encode(sha2::Sha256::digest(cache.as_os_str().as_encoded_bytes()));
    let _lock = crate::lock(dir, "sync", &key)?;
    let pending = tempfile::NamedTempFile::new_in(dir)?;
    let helper = include_str!("transfer.py");
    let mut local = Command::new("python3");
    local
        .args(["-ISc", helper, "sync"])
        .arg(root)
        .arg(&cache)
        .arg(pending.path());
    let mut remote = conn.session(
        w,
        Some(&[
            "python3".into(),
            "-ISc".into(),
            helper.into(),
            "merge".into(),
            ".".into(),
        ]),
    )?;
    eprintln!("dock: syncing {name}");
    stream(&mut local, &mut remote)?;
    pending.persist(cache)?;
    Ok(())
}
