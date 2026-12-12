use crate::{Workspace, ssh::Connection};
use anyhow::{Context, Result, ensure};
use std::process::{Command, Stdio};

pub fn copy(conn: &Connection, w: &Workspace, push: bool, src: &str, dst: &str) -> Result<()> {
    let (local, remote, local_mode, remote_mode) = if push {
        (src, dst, "push", "receive")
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
    let mut child = sender
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .context("cannot start transfer source")?;
    let pipe = child.stdout.take().context("missing transfer stream")?;
    let status = receiver.stdin(pipe).status();
    // Drop the command's copy of the read end before waiting for the producer.
    drop(local_cmd);
    drop(remote_cmd);
    let sent = child.wait()?;
    ensure!(status?.success() && sent.success(), "transfer failed");
    Ok(())
}
