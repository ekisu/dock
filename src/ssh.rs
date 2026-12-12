use crate::Workspace;
use anyhow::{Context, Result, ensure};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub const SETUP: &str = "1. Open a running cloud chat in Codex Desktop with SSH enabled.\n2. Choose SSH → Set up SSH, name the profile, then select Create and copy command.";

fn ssh(portal: bool) -> Command {
    let mut cmd = Command::new("ssh");
    if portal {
        cmd.args(["-F", "/dev/null"]);
    } else if let Some(path) = std::env::var_os("DOCK_SSH_CONFIG") {
        cmd.arg("-F").arg(path);
    }
    cmd.args([
        "-oConnectTimeout=20",
        "-oClearAllForwardings=yes",
        "-oForwardAgent=no",
        "-oPermitLocalCommand=no",
    ]);
    cmd
}

fn configured(host: &str) -> Result<()> {
    let out = ssh(false)
        .args(["-G", "-T", host])
        .output()
        .context("install OpenSSH client")?;
    let config = String::from_utf8_lossy(&out.stdout);
    ensure!(
        out.status.success()
            && config.lines().any(|l| {
                l.strip_prefix("hostname ")
                    .is_some_and(|v| !v.eq_ignore_ascii_case(host))
                    || l.starts_with("proxycommand ")
                    || l.starts_with("proxyjump ")
            }),
        "no SSH mapping for {host}. {SETUP}"
    );
    Ok(())
}

pub fn verify(host: &str) -> Result<()> {
    configured(host)?;
    ensure!(
        ssh(false)
            .args(["-S", "none", "-nT", host, "true"])
            .status()?
            .success(),
        "SSH authentication failed. {SETUP}"
    );
    Ok(())
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn remote(w: &Workspace, args: Option<&[String]>) -> String {
    let mut parts = vec![];
    if let Some(path) = &w.source {
        parts.push(format!(". {}", quote(path)))
    }
    if let Some(path) = &w.cwd {
        parts.push(format!("cd {}", quote(path)));
        if let Some(revision) = w.portal.as_ref().and_then(|p| p.revision.as_ref()) {
            let expected = quote(&format!("{}\n{}", path, revision));
            parts.push(format!(r#"{{ actual=$(git rev-parse --show-toplevel HEAD) && test "$actual" = {expected} || {{ echo 'dock: checkout root or revision mismatch' >&2; exit 1; }}; }}"#));
        } else if w.portal.is_some() {
            parts.push(format!(r#"{{ test "$(pwd -P)" = {} || {{ echo 'dock: workspace path mismatch' >&2; exit 1; }}; }}"#,quote(path)));
        }
    }
    parts.push(match args {
        Some(args) => args.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" "),
        None => "exec \"${SHELL:-/bin/sh}\" -i".to_string(),
    });
    parts.join(" && ")
}

pub fn is_scratch(path: &str) -> bool {
    path.strip_prefix("/workspace/dock.").is_some_and(|suffix| {
        suffix.len() == 12 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

pub struct Connection {
    socket: PathBuf,
}
impl Connection {
    pub fn new(dir: &Path, name: &str) -> Self {
        Self {
            socket: dir.join(format!("{name}.sock")),
        }
    }

    fn base(&self, w: &Workspace) -> Command {
        let mut cmd = ssh(w.portal.is_some());
        cmd.arg("-S").arg(&self.socket);
        cmd
    }

    pub fn active(&self, w: &Workspace) -> Result<bool> {
        if !self.socket.try_exists()? {
            return Ok(false);
        }
        Ok(self
            .base(w)
            .args(["-O", "check", &w.host])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?
            .success())
    }

    pub fn stop(&self, w: &Workspace) -> Result<()> {
        if self.active(w)? {
            ensure!(
                self.base(w)
                    .args(["-O", "exit", &w.host])
                    .status()?
                    .success(),
                "failed to close SSH connection"
            );
        }
        Ok(())
    }

    pub fn scratch(&self, w: &Workspace) -> Result<String> {
        let out = self
            .session(
                w,
                Some(&[
                    "mktemp".into(),
                    "-d".into(),
                    "/workspace/dock.XXXXXXXXXXXX".into(),
                ]),
            )?
            .output()?;
        ensure!(
            out.status.success(),
            "cannot create private remote workspace"
        );
        let path = String::from_utf8(out.stdout)?;
        let path = path.trim_end();
        ensure!(is_scratch(path), "unexpected remote workspace path");
        Ok(path.into())
    }

    pub fn connect(&self, w: &Workspace) -> Result<()> {
        ensure!(
            !self.socket.as_os_str().as_encoded_bytes().contains(&b'%')
                && self.socket.as_os_str().len() < 86,
            "SSH socket path too long or contains %; use a shorter DOCK_HOME or name"
        );
        let result = self
            .session(w, Some(&["true".into()]))?
            .stdin(Stdio::null())
            .status()?;
        if !result.success() || !self.active(w)? {
            self.stop(w)?;
            ensure!(
                w.portal.is_none(),
                "portal connection failed; check codex login status, runtime, host key and checkout"
            );
            anyhow::bail!(
                "cannot open SSH master; check profile, remote paths and multiplexing support. {SETUP}"
            );
        }
        Ok(())
    }

    pub fn session(&self, w: &Workspace, args: Option<&[String]>) -> Result<Command> {
        let mut cmd = self.base(w);
        if let Some(portal) = &w.portal {
            portal.configure(&mut cmd);
        } else if !self.active(w)? {
            configured(&w.host)?;
        }
        cmd.args([
            "-oControlMaster=auto",
            "-oControlPersist=600",
            "-oServerAliveInterval=30",
            "-oServerAliveCountMax=3",
        ]);
        cmd.arg(if args.is_none() { "-t" } else { "-T" })
            .arg(&w.host);
        if args.is_some() || w.cwd.is_some() || w.source.is_some() {
            cmd.arg(remote(w, args));
        }
        Ok(cmd)
    }
}
