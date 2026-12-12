use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::process::Command;
pub fn default_cli() -> String {
    dirs::data_local_dir()
        .map(|dir| dir.join("dock/bin/codex"))
        .filter(|path| path.is_file())
        .and_then(|path| path.into_os_string().into_string().ok())
        .unwrap_or_else(|| "codex".into())
}

pub const HOST: &str = "dock-cloud";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Portal {
    pub environment: String,
    pub user: String,
    pub host_key: String,
    pub codex: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pub revision: Option<String>,
}
impl Portal {
    pub fn validate(&self) -> Result<()> {
        // ProxyCommand runs through a shell after OpenSSH token expansion.
        let safe = |b: u8| b.is_ascii_alphanumeric() || b"_-".contains(&b);
        ensure!(
            self.environment.starts_with("ccarenv_")
                && self.environment.len() <= 256
                && self.environment.bytes().all(safe),
            "invalid Codex runtime ID"
        );
        ensure!(
            self.codex == "codex"
                || (self.codex.starts_with('/')
                    && self.codex.bytes().all(|b| safe(b) || b"./".contains(&b))),
            "expected codex or an absolute CLI path without spaces or shell metacharacters"
        );
        ensure!(
            self.user
                .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                && self.user.bytes().all(safe),
            "invalid portal user"
        );
        ensure!(
            self.host_key
                .strip_prefix("ssh-ed25519 ")
                .is_some_and(|key| key.starts_with("AAAAC3NzaC1lZDI1NTE5AAAAI")
                    && key.len() == 68
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"+/".contains(&b))),
            "expected verified public host key: ssh-ed25519 BASE64 (no comment)"
        );
        ensure!(
            self.revision
                .as_ref()
                .is_none_or(|r| r.len() == 40 && r.bytes().all(|b| b.is_ascii_hexdigit())),
            "expected full Git SHA"
        );
        Ok(())
    }
    pub fn configure(&self, cmd: &mut Command) {
        cmd.args([
            "-l",
            &self.user,
            "-oBatchMode=yes",
            "-oIdentityAgent=none",
            "-oPreferredAuthentications=none",
            "-oStrictHostKeyChecking=yes",
            "-oUpdateHostKeys=no",
            "-oUserKnownHostsFile=/dev/null",
            "-oGlobalKnownHostsFile=/dev/null",
        ])
        .arg(format!(
            "-oKnownHostsCommand=/usr/bin/env echo {HOST} {}",
            self.host_key
        ))
        .arg(format!(
            "-oProxyCommand={} tcp-tunnel --environment-id {} --port 22",
            self.codex, self.environment
        ));
    }
}

pub fn parse_identity(output: &str) -> Result<(String, String)> {
    let mut lines = output.lines();
    let user = lines.next().context("missing remote username")?;
    for kind in ["directory", "directory", "regular file"] {
        let mut fields = lines
            .next()
            .context("missing host key metadata")?
            .splitn(3, ' ');
        let uid = fields.next();
        let mode = u32::from_str_radix(fields.next().unwrap_or(""), 8)?;
        ensure!(
            uid == Some("0") && mode & 0o022 == 0 && fields.next() == Some(kind),
            "untrusted host key path"
        );
    }
    let key = lines.next().context("missing SSH public host key")?;
    ensure!(lines.next().is_none(), "unexpected host identity output");
    Ok((user.into(), key.into()))
}

pub fn provision(
    template: &str,
    resume: Option<&str>,
    codex: String,
    revision: Option<String>,
    web: bool,
) -> Result<Portal> {
    ensure!(
        revision
            .as_ref()
            .is_none_or(|r| r.len() == 40 && r.bytes().all(|b| b.is_ascii_hexdigit())),
        "expected full Git SHA"
    );
    check_cli(&codex)?;
    ensure!(
        Command::new(&codex)
            .args(["login", "status"])
            .output()?
            .status
            .success(),
        "run codex login first"
    );

    if web {
        crate::browser::provision(
            template,
            resume,
            codex,
            revision.context("missing --revision")?,
        )
    } else {
        crate::cloud::provision(template, resume, codex, revision)
    }
}

pub fn check_cli(codex: &str) -> Result<()> {
    ensure!(
        Command::new(codex)
            .args(["tcp-tunnel", "--help"])
            .output()
            .context("install Codex CLI or specify --codex")?
            .status
            .success(),
        "Codex CLI lacks tcp-tunnel"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn require_trusted_host_key_chain() {
        let evidence =
            "agent\n0 755 directory\n0 750 directory\n0 644 regular file\nssh-ed25519 key";
        assert_eq!(
            super::parse_identity(evidence).unwrap(),
            ("agent".into(), "ssh-ed25519 key".into())
        );
        for bad in [
            "65534 755 directory",
            "0 775 directory",
            "0 755 symbolic link",
            "0 777 regular file",
        ] {
            assert!(super::parse_identity(&evidence.replace("0 755 directory", bad)).is_err());
        }
        assert!(super::parse_identity(&evidence.replace("644", "646")).is_err());
    }
}
