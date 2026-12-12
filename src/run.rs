use crate::{Cli, Workspace, credentials, dispatch, id, read, ssh::Connection, transfer};
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, ValueEnum};
use sha2::{Digest, Sha256};
use std::{
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use uuid::Uuid;

#[derive(Clone, Copy, ValueEnum)]
enum Integration {
    Openai,
}

#[derive(clap::Args)]
pub struct Args {
    /// Existing workspace; skips automatic provisioning and sync
    #[arg(short,long,value_parser=id)]
    workspace: Option<String>,
    /// Explicitly send a temporary Codex access token to OpenCode on a trusted portal
    #[arg(long)]
    with: Option<Integration>,
    /// Run independently and print a job ID
    #[arg(short, long)]
    detach: bool,
    /// Maximum runtime (e.g. 30s, 15m or 2h)
    #[arg(long="for",value_parser=duration)]
    limit: Option<u64>,
    /// Skip automatic worktree upload
    #[arg(long, conflicts_with = "workspace")]
    no_sync: bool,
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    command: Vec<String>,
}

fn duration(s: &str) -> Result<u64, String> {
    let (n, unit) = match s.as_bytes().last() {
        Some(b's') => (&s[..s.len() - 1], 1),
        Some(b'm') => (&s[..s.len() - 1], 60),
        Some(b'h') => (&s[..s.len() - 1], 3600),
        _ => return Err("expected a duration like 30s, 15m or 2h".into()),
    };
    n.parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(unit))
        .filter(|n| (1..=u32::MAX as u64).contains(n))
        .ok_or_else(|| "invalid duration".into())
}

fn worktree() -> Result<(String, PathBuf)> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    ensure!(
        out.status.success(),
        "run inside a Git worktree or specify -w NAME"
    );
    let path =
        PathBuf::from(String::from_utf8(out.stdout)?.trim_end_matches('\n')).canonicalize()?;
    let hash = hex::encode(Sha256::digest(path.as_os_str().as_encoded_bytes()));
    Ok((format!("wt-{}", &hash[..16]), path))
}

fn workspace(dir: &Path, name: &str) -> Result<(Connection, Workspace)> {
    let w = read(&dir.join(format!("{name}.json")))?
        .context("retired workspace; register an SSH workspace")?;
    Ok((Connection::new(dir, name), w))
}

const RUNNER: &str = include_str!("runner.py");

fn helper(action: &str, id: &str) -> Vec<String> {
    ["python3", "-ISc", RUNNER, action, id]
        .map(String::from)
        .into()
}

pub fn start(dir: &Path, args: Args) -> Result<()> {
    let opencode = args.command[0] == "opencode";
    if args.with.is_some() {
        ensure!(
            opencode && args.command.get(1).is_some_and(|c| c == "run"),
            "--with openai requires opencode run"
        );
        ensure!(
            !args
                .command
                .iter()
                .any(|s| s == "--server" || s.starts_with("--server=")),
            "cannot delegate to another OpenCode server"
        );
    }
    let lease = args
        .with
        .map(|Integration::Openai| credentials::openai())
        .transpose()?;
    credentials::budget(lease.as_ref(), args.limit, credentials::now()?)?;
    let (name, root) = match args.workspace {
        Some(name) => (name, None),
        None => {
            let (name, root) = worktree()?;
            if !dir.join(format!("{name}.json")).try_exists()? {
                eprintln!("dock: provisioning {name}");
                dispatch(Cli::try_parse_from(["dock", "new", &name])?.command)?;
            }
            (name, Some(root))
        }
    };
    let (conn, w) = workspace(dir, &name)?;
    ensure!(
        lease.is_none() || w.portal.is_some(),
        "credential delegation requires a verified Codex portal"
    );
    if let Some(root) = root {
        ensure!(
            w.portal.is_some() && w.cwd.as_deref().is_some_and(crate::ssh::is_scratch),
            "automatic sync requires a Dock scratch workspace"
        );
        if !args.no_sync {
            transfer::sync(&conn, &w, &root, dir, &name)?;
        }
    }
    if !args.detach && !opencode && args.limit.is_none() {
        bail!("{}", conn.session(&w, Some(&args.command))?.exec());
    }
    let job = format!("{name}:{}", Uuid::new_v4().simple());
    let mut argv = helper(if args.detach { "detach" } else { "run" }, &job);
    let limit = credentials::budget(lease.as_ref(), args.limit, credentials::now()?)?;
    argv.push(limit.unwrap_or(0).to_string());
    argv.push(if lease.is_some() { "openai" } else { "none" }.into());
    argv.extend(args.command);
    let mut ssh = conn.session(&w, Some(&argv))?;
    if let Some(grant) = lease {
        let mut child = ssh.stdin(Stdio::piped()).spawn()?;
        let mut input = child.stdin.take().context("missing SSH input")?;
        let sent = serde_json::to_writer(&mut input, &grant);
        drop(input);
        let status = child.wait()?;
        sent.context("could not deliver authorization")?;
        std::process::exit(status.code().unwrap_or(255));
    }
    if args.detach {
        ssh.stdin(Stdio::null());
    }
    bail!("{}", ssh.exec())
}

pub fn list(dir: &Path, workspace_name: Option<String>) -> Result<()> {
    let name = match workspace_name {
        Some(n) => n,
        None => worktree()?.0,
    };
    let (conn, w) = workspace(dir, &name)?;
    bail!("{}", conn.session(&w, Some(&helper("list", &name)))?.exec())
}

pub fn job(dir: &Path, action: &str, job: &str) -> Result<()> {
    let (name, key) = job.split_once(':').context("expected WORKSPACE:JOB_ID")?;
    ensure!(
        id(name).is_ok() && key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid job ID"
    );
    let (conn, w) = workspace(dir, name)?;
    bail!("{}", conn.session(&w, Some(&helper(action, job)))?.exec())
}
