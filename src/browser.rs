//! Experimental, bounded execution through the visible Codex Web desktop.
//! `browse` owns browser authentication; Dock only handles the chat URL.
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Write},
    process::{Command, Stdio},
};

#[derive(Serialize, Deserialize)]
pub struct Browser {
    pub url: String,
    pub cwd: String,
    pub revision: String,
}

struct Tab(u64);

impl Drop for Tab {
    fn drop(&mut self) {
        let _ = Command::new("browse")
            .args(["tabs", "close", "--tab", &self.0.to_string()])
            .output();
    }
}

impl Browser {
    fn validate(&self) -> Result<()> {
        let id = self
            .url
            .strip_prefix("https://chatgpt.com/local/")
            .and_then(|rest| rest.strip_suffix("?hostId=local"))
            .context("use the Codex Web chat URL https://chatgpt.com/local/<uuid>?hostId=local")?;
        ensure!(
            id.len() == 36
                && id
                    .bytes()
                    .enumerate()
                    .all(|(i, b)| if [8, 13, 18, 23].contains(&i) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }),
            "invalid Codex chat ID"
        );
        ensure!(
            self.cwd.starts_with("/workspace/"),
            "expected a checkout under /workspace/"
        );
        ensure!(
            self.revision.len() == 40 && self.revision.bytes().all(|b| b.is_ascii_hexdigit()),
            "expected the full Git commit hash for --revision"
        );
        Ok(())
    }

    fn open(url: &str) -> Result<Tab> {
        let opts = json!({"url":url,"group":"Dock","keepVisible":true,
            "allowedOrigins":["https://chatgpt.com"],"waitUntil":"settle"});
        let out = Command::new("browse")
            .args(["navigate", "--json", &opts.to_string()])
            .output()
            .context("install the browse CLI and pair its Chrome extension")?;
        let nav: serde_json::Value = serde_json::from_slice(&out.stdout)
            .context("cannot open Codex Web; check browse status and sign in to ChatGPT")?;
        let tab = Tab(nav["tab"]
            .as_u64()
            .context("no browser tab; check browse status")?);
        ensure!(
            out.status.success() && nav["url"] == url && nav.get("challenge").is_none(),
            "open the configured chat and complete sign-in in your browser"
        );
        Ok(tab)
    }

    pub fn exec(&self, argv: &[String]) -> Result<i32> {
        self.validate()?;
        let raw = serde_json::to_vec(&(&self.cwd, &self.revision, argv))?;
        ensure!(
            raw.len() <= 1000,
            "browser mode supports up to 1000 bytes of request data"
        );
        let mut nonce = [0u8; 8];
        File::open("/dev/urandom")?.read_exact(&mut nonce)?;
        let tag = hex::encode(nonce);
        // The fixed reader is independent of user input. Pass argv as a second
        // line only after a fresh challenge appears in the expected terminal.
        let source = include_str!("reader.py")
            .lines()
            .filter(|s| !s.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n");
        ensure!(!source.contains('\''), "invalid terminal reader");
        let reader = format!(
            " python3 -c 'TAG=\"{tag}\";EXPECTED=\"{:x}\";exec({})'",
            Sha256::digest(&raw),
            serde_json::to_string(&source)?
        );
        let input = json!({"tag":tag,"url":self.url,"reader":reader,"request":hex::encode(raw)});
        let tab = Self::open(&self.url)?;
        let frame = tab.script(input, include_str!("desktop.js"))?;
        let bytes = hex::decode(&frame).context("unreadable remote result")?;
        let (code, stdout, stderr) = decode(&tag, &bytes)?;
        std::io::stdout().write_all(stdout)?;
        std::io::stderr().write_all(stderr)?;
        Ok(code)
    }
}

fn decode<'a>(tag: &str, bytes: &'a [u8]) -> Result<(i32, &'a [u8], &'a [u8])> {
    ensure!(bytes.len() >= 35, "truncated remote result");
    let (digest, data) = bytes.split_at(32);
    ensure!(
        Sha256::new()
            .chain_update(tag)
            .chain_update(data)
            .finalize()[..]
            == *digest,
        "remote result checksum failed; command may have run"
    );
    let n = u16::from_be_bytes([data[1], data[2]]);
    if n == u16::MAX {
        bail!("remote: {}", String::from_utf8_lossy(&data[3..]))
    }
    ensure!(n as usize <= data.len() - 3, "invalid remote output length");
    let (stdout, stderr) = data[3..].split_at(n as usize);
    Ok((data[0].into(), stdout, stderr))
}

impl Tab {
    fn script(&self, input: serde_json::Value, script: &str) -> Result<String> {
        let mut child = Command::new("browse")
            .args([
                "execute",
                "--tab",
                &self.0.to_string(),
                "--file",
                "-",
                "--timeoutMs=170000",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        writeln!(
            child.stdin.take().unwrap(),
            "const input={input};\n{}",
            script
        )?;
        let out = child.wait_with_output()?;
        let text = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let message = text
                .lines()
                .chain(stderr.lines())
                .find(|s| s.starts_with("Error:") || s.starts_with("TimeoutError:"))
                .unwrap_or("check that Codex Web is signed in, idle and has a Desktop panel");
            bail!("browser execution failed: {message}");
        }
        let frame = text
            .lines()
            .find_map(|s| s.strip_prefix("DOCK:"))
            .context("no remote result; command may have run")?;
        Ok(frame.into())
    }
}
#[derive(Deserialize)]
struct Evidence {
    environment: String,
    output: String,
}

pub fn provision(
    template: &str,
    resume: Option<&str>,
    codex: String,
    revision: String,
) -> Result<crate::portal::Portal> {
    let url = if let Some(id) = resume {
        ensure!(
            id.len() == 36
                && id
                    .bytes()
                    .enumerate()
                    .all(|(i, b)| if matches!(i, 8 | 13 | 18 | 23) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }),
            "expected setup chat UUID"
        );
        format!("https://chatgpt.com/local/{id}?hostId=local")
    } else {
        eprintln!(
            "Starting Codex Cloud from {template} in your browser. Check for permission prompts."
        );
        "https://chatgpt.com/".into()
    };
    let tab = Browser::open(&url)?;
    let frame = tab
        .script(
            json!({"template":template,"resume":resume}),
            include_str!("provision.js"),
        )
        .context("check the new Cloud chat before retrying; it may already exist")?;
    let evidence: Evidence = serde_json::from_str(&frame)
        .context("missing verified Environment status or host identity; inspect the Cloud chat and SSH setting")?;
    let (user, host_key) = crate::portal::parse_identity(&evidence.output)?;
    let portal = crate::portal::Portal {
        environment: evidence.environment,
        user,
        host_key,
        codex,
        revision: Some(revision),
    };
    portal.validate()?;
    Ok(portal)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_stale_or_corrupted_terminal_output() {
        let data = b"\x25\0\x03a\0bproblem";
        let mut frame = Sha256::new()
            .chain_update(b"current")
            .chain_update(data)
            .finalize()
            .to_vec();
        frame.extend_from_slice(data);
        assert_eq!(
            decode("current", &frame).unwrap(),
            (37, &b"a\0b"[..], &b"problem"[..])
        );
        assert!(decode("stale", &frame).is_err());
        frame[35] ^= 1;
        assert!(decode("current", &frame).is_err());
        assert!(decode("current", &frame[..28]).is_err());
    }
}
