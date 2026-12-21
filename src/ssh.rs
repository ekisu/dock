use crate::Workspace;
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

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
        "no SSH config entry for {host}"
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
    lock: PathBuf,
}
impl Connection {
    pub fn new(dir: &Path, name: &str) -> Self {
        Self {
            socket: dir.join(format!("{name}.sock")),
            lock: crate::lock_path(dir, "ssh", name),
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

    fn stop_locked(&self, w: &Workspace) -> Result<()> {
        if self.active(w)? {
            ensure!(
                self.base(w)
                    .args(["-O", "exit", &w.host])
                    .status()?
                    .success(),
                "failed to close SSH connection"
            );
        } else if self.socket.try_exists()? {
            match fs::remove_file(&self.socket) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!(
                            "cannot remove stale SSH control socket {}",
                            self.socket.display()
                        )
                    });
                }
            }
        }
        Ok(())
    }

    pub fn stop(&self, w: &Workspace) -> Result<()> {
        let _lock = crate::lock_file(&self.lock)?;
        self.stop_locked(w)
    }

    fn ensure_master(&self, w: &Workspace) -> Result<bool> {
        ensure!(
            !self.socket.as_os_str().as_encoded_bytes().contains(&b'%')
                && self.socket.as_os_str().len() < 86,
            "SSH socket path too long or contains %; use a shorter DOCK_HOME or name"
        );
        if self.active(w)? {
            return Ok(true);
        }
        let _lock = crate::lock_file(&self.lock)?;
        if self.active(w)? {
            return Ok(true);
        }
        if self.socket.try_exists()? {
            fs::remove_file(&self.socket).with_context(|| {
                format!(
                    "cannot remove stale SSH control socket {}",
                    self.socket.display()
                )
            })?;
        }
        if w.portal.is_none() {
            configured(&w.host)?;
        }
        let mut cmd = self.base(w);
        if let Some(portal) = &w.portal {
            portal.configure(&mut cmd);
        }
        cmd.args([
            "-oControlMaster=yes",
            "-oControlPersist=600",
            "-oServerAliveInterval=30",
            "-oServerAliveCountMax=3",
            "-T",
        ])
        .arg(&w.host)
        .arg(remote(w, Some(&["true".into()])));
        let status = cmd
            .stdin(Stdio::null())
            .status()
            .context("cannot start SSH master")?;
        if status.success() && self.active(w)? {
            return Ok(true);
        }
        self.stop_locked(w)?;
        // The caller can still run one direct client without racing to create
        // a master, preserving remote command errors and exit codes.
        Ok(false)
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
        let result = self.ensure_master(w).and_then(|established| {
            ensure!(established, "SSH master did not stay active");
            let status = self
                .session(w, Some(&["true".into()]))?
                .stdin(Stdio::null())
                .status()?;
            ensure!(status.success() && self.active(w)?);
            Ok(())
        });
        if let Err(err) = result {
            self.stop(w)?;
            ensure!(
                w.portal.is_none(),
                "portal connection failed; check codex login status, runtime, host key and checkout"
            );
            return Err(err).context(
                "cannot open SSH master; check host, remote paths and multiplexing support",
            );
        }
        Ok(())
    }

    pub fn session(&self, w: &Workspace, args: Option<&[String]>) -> Result<Command> {
        let established = self.ensure_master(w)?;
        let mut cmd = if established {
            self.base(w)
        } else {
            ssh(w.portal.is_some())
        };
        if let Some(portal) = &w.portal {
            portal.configure(&mut cmd);
        }
        cmd.args([
            "-oControlMaster=no",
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
