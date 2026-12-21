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
pub enum Integration {
    Openai,
}

#[derive(clap::Args)]
pub struct Args {
    /// Existing workspace; skips automatic provisioning and sync
    #[arg(short,long,value_parser=id)]
    workspace: Option<String>,
    /// Explicitly send a temporary Codex access token to the command on a trusted portal
    #[arg(long)]
    with: Option<Integration>,
    /// Run independently and print a job ID
    #[arg(short, long)]
    detach: bool,
    /// Print a single JSON line with job and workspace when detached
    #[arg(long, requires = "detach")]
    json: bool,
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

pub fn up(dir: &Path, name: String, processes: Vec<String>) -> Result<()> {
    let mut command = vec!["./dv".into(), "up".into()];
    command.extend(processes);
    start(
        dir,
        Args {
            workspace: Some(name),
            with: None,
            detach: true,
            json: false,
            limit: None,
            no_sync: false,
            command,
        },
    )
}

pub fn start(dir: &Path, args: Args) -> Result<()> {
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
    if !args.detach && lease.is_none() && args.limit.is_none() {
        bail!("{}", conn.session(&w, Some(&args.command))?.exec());
    }
    let job = format!("{name}:{}", Uuid::new_v4().simple());
    let mut argv = helper(if args.detach { "detach" } else { "run" }, &job);
    let limit = credentials::budget(lease.as_ref(), args.limit, credentials::now()?)?;
    argv.push(limit.unwrap_or(0).to_string());
    argv.push(if lease.is_some() { "openai" } else { "none" }.into());
    argv.extend(args.command);
    if args.json {
        ensure!(args.detach, "--json requires --detach");
        return execute_detach_json(conn.session(&w, Some(&argv))?, lease, &job, &name);
    }
    execute(conn.session(&w, Some(&argv))?, lease, args.detach)
}

fn execute_detach_json(
    mut ssh: Command,
    lease: Option<credentials::Lease>,
    job: &str,
    workspace: &str,
) -> Result<()> {
    if lease.is_some() {
        ssh.stdin(Stdio::piped());
    } else {
        ssh.stdin(Stdio::null());
    }
    let mut child = ssh
        .stdout(Stdio::piped())
        .spawn()
        .context("cannot start detached job")?;
    let sent = if let Some(grant) = lease {
        let mut input = child.stdin.take().context("missing SSH input")?;
        let sent = serde_json::to_writer(&mut input, &grant);
        drop(input);
        sent
    } else {
        Ok(())
    };
    let out = child.wait_with_output()?;
    sent.context("could not deliver authorization")?;
    if !out.status.success() {
        std::process::exit(out.status.code().unwrap_or(255));
    }
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "job": job,
            "workspace": workspace,
        }))?
    );
    Ok(())
}

fn execute(mut ssh: Command, lease: Option<credentials::Lease>, detach: bool) -> Result<()> {
    if let Some(grant) = lease {
        let mut child = ssh.stdin(Stdio::piped()).spawn()?;
        let mut input = child.stdin.take().context("missing SSH input")?;
        let sent = serde_json::to_writer(&mut input, &grant);
        drop(input);
        let status = child.wait()?;
        sent.context("could not deliver authorization")?;
        std::process::exit(status.code().unwrap_or(255));
    }
    if detach {
        ssh.stdin(Stdio::null());
    }
    bail!("{}", ssh.exec())
}

fn job_target(job: &str) -> Result<(&str, &str)> {
    let (name, key) = job.split_once(':').context("expected WORKSPACE:JOB_ID")?;
    ensure!(
        id(name).is_ok() && key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid job ID"
    );
    Ok((name, key))
}

fn parse_job_state(raw: &str) -> Result<(String, Option<i32>)> {
    let raw = raw.trim();
    match raw {
        "running" | "unknown" => Ok((raw.to_owned(), None)),
        _ => {
            let (state, code) = raw
                .split_once(' ')
                .context("unexpected remote job status")?;
            ensure!(
                matches!(state, "completed" | "failed" | "cancelled" | "timed-out"),
                "unexpected remote job status: {raw}"
            );
            let code: i32 = code.parse().context("invalid remote job exit code")?;
            Ok((state.to_owned(), Some(code)))
        }
    }
}

pub fn list(dir: &Path, workspace_name: Option<String>, json: bool) -> Result<()> {
    let name = match workspace_name {
        Some(n) => n,
        None => worktree()?.0,
    };
    let (conn, w) = workspace(dir, &name)?;
    if !json {
        bail!("{}", conn.session(&w, Some(&helper("list", &name)))?.exec())
    }
    let out = conn
        .session(&w, Some(&helper("list", &name)))?
        .stdin(Stdio::null())
        .output()
        .context("cannot list remote jobs")?;
    ensure!(
        out.status.success(),
        "cannot list remote jobs{}: {}",
        out.status
            .code()
            .map(|code| format!(" (exit {code})"))
            .unwrap_or_default(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let text = String::from_utf8(out.stdout).context("remote jobs output is not UTF-8")?;
    let mut items = vec![];
    for line in text.lines().filter(|line| !line.is_empty()) {
        let (job, raw) = line
            .split_once('\t')
            .context("unexpected remote jobs output")?;
        let (job_workspace, _) = job_target(job)?;
        let (state, exit_code) = parse_job_state(raw)?;
        items.push(serde_json::json!({
            "job": job,
            "workspace": job_workspace,
            "state": state,
            "exitCode": exit_code,
        }));
    }
    println!("{}", serde_json::to_string(&items)?);
    Ok(())
}

pub fn status(dir: &Path, job: &str, json: bool) -> Result<()> {
    let (name, _) = job_target(job)?;
    let (conn, w) = workspace(dir, name)?;
    if !json {
        bail!("{}", conn.session(&w, Some(&helper("status", job)))?.exec())
    }
    let out = conn
        .session(&w, Some(&helper("status", job)))?
        .stdin(Stdio::null())
        .output()
        .context("cannot query remote job status")?;
    ensure!(
        out.status.success(),
        "cannot query remote job status{}: {}",
        out.status
            .code()
            .map(|code| format!(" (exit {code})"))
            .unwrap_or_default(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let raw = String::from_utf8(out.stdout).context("remote status output is not UTF-8")?;
    let (state, exit_code) = parse_job_state(&raw)?;
    println!(
        "{}",
        serde_json::to_string(&serde_json::json!({
            "job": job,
            "state": state,
            "exitCode": exit_code,
        }))?
    );
    Ok(())
}

pub fn job(dir: &Path, action: &str, job: &str) -> Result<()> {
    let (name, _) = job_target(job)?;
    let (conn, w) = workspace(dir, name)?;
    bail!("{}", conn.session(&w, Some(&helper(action, job)))?.exec())
}

#[derive(clap::Args)]
pub struct Grant {
    #[arg(value_parser=id)]
    name: String,
    provider: Integration,
    /// Lease lifetime (e.g. 30s, 15m or 2h)
    #[arg(long="for",value_parser=duration)]
    limit: Option<u64>,
}

#[derive(clap::Subcommand)]
pub enum LeaseAction {
    /// Create a workspace lease
    Grant(Grant),
    /// Replace an active lease using the current local login
    Renew(Grant),
    /// Remove a managed secret (does not invalidate copies)
    Revoke {
        #[arg(value_parser=id)]
        name: String,
        provider: Integration,
    },
    /// List active workspace leases, without secret values
    Ls {
        #[arg(value_parser=id)]
        name: String,
        #[arg(long)]
        json: bool,
    },
}

pub fn lease(dir: &Path, action: LeaseAction) -> Result<()> {
    use LeaseAction::*;
    let (name, operation) = match &action {
        Grant(g) => (&g.name, "grant"),
        Renew(g) => (&g.name, "renew"),
        Revoke { name, .. } => (name, "revoke"),
        Ls { name, .. } => (name, "ls"),
    };
    let (conn, mut w) = workspace(dir, name)?;
    ensure!(w.portal.is_some(), "leases require a verified Codex portal");
    // A checkout may have moved since grant. Revocation must still work.
    w.cwd = None;
    let mut argv = helper("lease", operation);
    let mut lease = None;
    match action {
        Grant(g) | Renew(g) => {
            let grant = match g.provider {
                Integration::Openai => credentials::openai()?,
            };
            let seconds = credentials::budget(Some(&grant), g.limit, credentials::now()?)?
                .context("missing lease budget")?;
            argv.extend(["openai".into(), seconds.to_string()]);
            lease = Some(grant);
        }
        Revoke {
            provider: Integration::Openai,
            ..
        } => argv.push("openai".into()),
        Ls { json, .. } => argv.push(if json { "json" } else { "text" }.into()),
    }
    execute(conn.session(&w, Some(&argv))?, lease, false)
}
