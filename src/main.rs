mod auth;
mod cloud;
mod credentials;
mod devenv;
mod portal;
mod run;
mod ssh;
mod template;
mod transfer;
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        process::CommandExt,
    },
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Clone, Copy, ValueEnum)]
enum Provider {
    Codex,
}

#[derive(Subcommand)]
enum Action {
    /// Run in a worktree workspace, or choose an existing workspace with -w
    Run(run::Args),
    /// Manage temporary authorizations on a trusted portal workspace
    #[command(subcommand)]
    Lease(run::LeaseAction),
    /// Inspect local credential availability without printing tokens
    Credentials,
    /// List remote jobs in the current or specified workspace
    Jobs {
        #[arg(short, long, value_parser=id)]
        workspace: Option<String>,
        /// Print a JSON array with structured job fields
        #[arg(long)]
        json: bool,
    },
    /// Print a detached job's status
    Status {
        job: String,
        /// Print the status as a JSON object
        #[arg(long)]
        json: bool,
    },
    /// Print a detached job's output
    Logs { job: String },
    /// Follow a detached job across dropped connections and return its exit code
    Attach { job: String },
    /// Request termination of a detached job
    Cancel { job: String },
    /// Print the bundled agent skill as Markdown
    Skill,
    /// Sign in to Codex Cloud and verify or create the private base template
    Auth {
        #[arg(default_value = "codex")]
        provider: Provider,
        /// Path to a Codex CLI with Cloud and tcp-tunnel support
        #[arg(long)]
        codex: Option<String>,
    },
    /// Start a fresh workspace from base, or register a runtime
    New(Box<NewArgs>),
    /// List runnable saved Codex Cloud environments
    Environments,
    /// Publish prepared devenv workspaces for dock new --devenv to start from
    #[command(subcommand)]
    Template(template::TemplateAction),
    /// Upload a file or directory, respecting Git ignore rules for directory uploads
    #[command(
        long_about = "Upload a file or directory, respecting Git ignore rules for directory uploads.\n\nSelected symlinks cause an error unless --dereference is given."
    )]
    Push {
        #[arg(value_parser=id)]
        name: String,
        local: String,
        #[arg(conflicts_with = "to")]
        remote: Option<String>,
        #[arg(long)]
        to: Option<String>,
        /// Follow selected symlinks and upload their target contents
        #[arg(long)]
        dereference: bool,
    },
    /// Download a file or directory
    Pull {
        #[arg(value_parser=id)]
        name: String,
        remote: String,
        local: String,
    },
    /// List registered workspaces and local SSH connection state
    Ls {
        #[arg(long)]
        json: bool,
    },
    /// Show local workspace metadata and remote runtime facts
    Info {
        #[arg(value_parser=id)]
        name: String,
        #[arg(long)]
        json: bool,
    },
    /// Open a remote shell or print the OpenSSH configuration for *.dock
    Ssh {
        #[arg(value_parser=id, required_unless_present="config")]
        name: Option<String>,
        /// Print a wildcard Host block to include in ~/.ssh/config
        #[arg(long, conflicts_with = "name")]
        config: bool,
    },
    #[command(hide = true)]
    Proxy { host: String },
    #[command(hide = true)]
    SshKey { host: String },
    /// Run a command with literal arguments and forward its exit status
    Exec {
        #[arg(value_parser=id)]
        name: String,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// Close Dock's SSH connection, keeping the workspace registered
    Stop {
        #[arg(value_parser=id)]
        name: String,
    },
    /// Forget a disconnected workspace locally
    Rm {
        #[arg(value_parser=id)]
        name: String,
    },
}

#[derive(clap::Args)]
struct NewArgs {
    #[arg(value_parser=id)]
    name: String,
    #[arg(long, default_value = "codex")]
    provider: Provider,
    /// Register an existing OpenSSH host instead of provisioning
    #[arg(long, value_parser=id)]
    host: Option<String>,
    /// Provision from an SSH-enabled saved environment (default: base)
    #[arg(long, value_parser=id, conflicts_with_all=["host","portal","source"])]
    from: Option<String>,
    /// Work in a fresh private directory outside the template's Git checkout
    #[arg(long,conflicts_with_all=["cwd","revision","host","portal","source"])]
    empty: bool,
    /// Run a local shell script remotely once before registering
    #[arg(long, alias = "setup",conflicts_with_all=["host","portal","source"])]
    setup_file: Option<PathBuf>,
    /// Bootstrap a scratch workspace from a local devenv configuration directory
    #[arg(long, value_name="DIR", conflicts_with_all=["host","portal","source","setup_file","cwd","revision"])]
    devenv: Option<PathBuf>,
    /// Personal devenv profile from DOCK_HOME/profiles (default: default.nix; none disables it)
    #[arg(long, requires = "devenv", value_parser = id)]
    machine: Option<String>,
    /// Provision without starting the profile's processes
    #[arg(long, requires = "devenv")]
    no_up: bool,
    /// Read a prior setup chat by UUID instead of creating another one
    #[arg(long,conflicts_with_all=["host","portal","source"])]
    resume_setup: Option<String>,
    /// Codex runtime ID with an SSH portal (experimental)
    #[arg(long, requires_all=["cwd","revision","user","host_key"], conflicts_with_all=["host","source"])]
    portal: Option<String>,
    /// Remote portal login name
    #[arg(long, requires = "portal")]
    user: Option<String>,
    /// Verified public SSH server key without comment
    #[arg(long, requires = "portal")]
    host_key: Option<String>,
    /// Codex CLI executable (defaults to Dock-local installation or PATH)
    #[arg(long)]
    codex: Option<String>,
    /// Pin portal commands to this full Git commit
    #[arg(long)]
    revision: Option<String>,
    /// Remote working directory
    #[arg(long, value_parser=absolute)]
    cwd: Option<String>,
    /// Trusted remote shell file to source before running commands
    #[arg(long, value_parser=absolute)]
    source: Option<String>,
}
fn id(s: &str) -> Result<String, String> {
    if s.len() <= 63
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        Ok(s.into())
    } else {
        Err("expected a name or SSH alias (letters, digits, dots, underscores, hyphens; start with a letter or digit; max 63)".into())
    }
}

fn absolute(s: &str) -> Result<String, String> {
    if s.starts_with('/') {
        Ok(s.into())
    } else {
        Err("expected an absolute remote path".into())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Workspace {
    #[serde(skip_serializing_if = "Option::is_none")]
    portal: Option<portal::Portal>,
    host: String,
    cwd: Option<String>,
    source: Option<String>,
}

fn workspace_json(name: &str, w: &Workspace, connected: bool) -> serde_json::Value {
    let portal = w.portal.as_ref();
    serde_json::json!({
        "name": name,
        "provider": "codex",
        "host": w.host.as_str(),
        "connected": connected,
        "transport": if portal.is_some() { "portal" } else { "ssh" },
        "cwd": w.cwd.as_deref(),
        "source": w.source.as_deref(),
        "environment": portal.map(|p| p.environment.as_str()),
        "revision": portal.and_then(|p| p.revision.as_deref()),
    })
}

const INFO_SCRIPT: &str = r#"set -u
printf 'remoteCwd\t%s\n' "$(pwd -P)"
printf 'arch\t%s\n' "$(uname -m 2>/dev/null || :)"
cpu=$(nproc 2>/dev/null || :)
case "$cpu" in ''|*[!0-9]*|0) cpu=$(getconf _NPROCESSORS_ONLN 2>/dev/null || :) ;; esac
case "$cpu" in ''|*[!0-9]*|0) cpu=$(grep -c '^processor' /proc/cpuinfo 2>/dev/null || :) ;; esac
printf 'cpus\t%s\n' "$cpu"
mem=0
setmin() {
    v=$1
    case "$v" in ''|max|*[!0-9]*) return 0 ;; esac
    if [ "$v" -le 0 ]; then return 0; fi
    if [ "$mem" -eq 0 ]; then
        if [ "$v" -le 1152921504606846976 ]; then mem=$v; fi
    elif [ "$v" -lt "$mem" ]; then
        mem=$v
    fi
}
if [ -r /proc/meminfo ]; then
    kb=$(awk '/^MemTotal:/ {print $2; exit}' /proc/meminfo 2>/dev/null || :)
    case "$kb" in ''|*[!0-9]*) ;; *) mem=$((kb * 1024)) ;; esac
fi
mount2=$(awk '{for (i=1;i<=NF;i++) if ($i=="-" && $(i+1)=="cgroup2") {print $5; exit}}' /proc/self/mountinfo 2>/dev/null || :)
[ -n "$mount2" ] || mount2=/sys/fs/cgroup
rel=$(awk -F: '$1=="0" && $2=="" {print $3; exit}' /proc/self/cgroup 2>/dev/null || :)
case "$rel" in ''|/) suffix= ;; *) suffix=$rel ;; esac
p="$mount2$suffix"
while :; do
    if [ -r "$p/memory.max" ]; then
        IFS= read -r v < "$p/memory.max" || v=
        setmin "$v"
    fi
    [ "$p" = "$mount2" ] && break
    np=${p%/*}
    [ -n "$np" ] || np=/
    [ "$np" = "$p" ] && break
    p=$np
done
mountmem=$(awk '{sep=0; for (i=1;i<=NF;i++) if ($i=="-") {sep=i; break}; if (sep && $(sep+1)=="cgroup" && $(sep+3) ~ /(^|,)memory(,|$)/) {print $5; exit}}' /proc/self/mountinfo 2>/dev/null || :)
[ -n "$mountmem" ] || mountmem=/sys/fs/cgroup/memory
rel=$(awk -F: '$2=="memory" {print $3; exit}' /proc/self/cgroup 2>/dev/null || :)
case "$rel" in ''|/) suffix= ;; *) suffix=$rel ;; esac
p="$mountmem$suffix"
while :; do
    if [ -r "$p/memory.limit_in_bytes" ]; then
        IFS= read -r v < "$p/memory.limit_in_bytes" || v=
        setmin "$v"
    fi
    [ "$p" = "$mountmem" ] && break
    np=${p%/*}
    [ -n "$np" ] || np=/
    [ "$np" = "$p" ] && break
    p=$np
done
printf 'memoryBytes\t%s\n' "$mem"
"#;

struct RemoteInfo {
    cwd: String,
    arch: String,
    cpus: u64,
    memory_bytes: u64,
}

fn remote_info(conn: &ssh::Connection, w: &Workspace) -> Result<RemoteInfo> {
    let out = conn
        .session(w, Some(&["sh".into(), "-c".into(), INFO_SCRIPT.into()]))?
        .stdin(std::process::Stdio::null())
        .output()
        .context("cannot run remote info command")?;
    ensure!(
        out.status.success(),
        "remote info failed{}: {}",
        out.status
            .code()
            .map(|code| format!(" (exit {code})"))
            .unwrap_or_default(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let text = String::from_utf8(out.stdout).context("remote info output is not UTF-8")?;
    let mut remote_cwd = None;
    let mut arch = None;
    let mut cpus = None;
    let mut memory_bytes = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('\t') else {
            continue;
        };
        match key {
            "remoteCwd" => remote_cwd = Some(value.to_owned()),
            "arch" => arch = Some(value.to_owned()),
            "cpus" => cpus = Some(value.to_owned()),
            "memoryBytes" => memory_bytes = Some(value.to_owned()),
            _ => {}
        }
    }
    let cwd = remote_cwd.context("missing remoteCwd from info output")?;
    ensure!(cwd.starts_with('/'), "invalid remoteCwd from info output");
    let arch = arch.context("missing arch from info output")?;
    ensure!(!arch.is_empty(), "invalid arch from info output");
    let cpus: u64 = cpus
        .context("missing cpus from info output")?
        .parse()
        .context("invalid cpus from info output")?;
    ensure!(cpus > 0, "invalid cpus from info output");
    let memory_bytes: u64 = memory_bytes
        .context("missing memoryBytes from info output")?
        .parse()
        .context("invalid memoryBytes from info output")?;
    ensure!(memory_bytes > 0, "invalid memoryBytes from info output");
    Ok(RemoteInfo {
        cwd,
        arch,
        cpus,
        memory_bytes,
    })
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn text_or_dash(value: Option<&str>) -> &str {
    value.unwrap_or("-")
}

fn info(conn: &ssh::Connection, w: &Workspace, name: &str, json: bool) -> Result<()> {
    let remote = remote_info(conn, w)?;
    let connected = conn.active(w)?;
    if json {
        let mut value = workspace_json(name, w, connected);
        let obj = value
            .as_object_mut()
            .context("invalid workspace JSON object")?;
        obj.insert("remoteCwd".into(), serde_json::Value::String(remote.cwd));
        obj.insert("arch".into(), serde_json::Value::String(remote.arch));
        obj.insert("cpus".into(), serde_json::json!(remote.cpus));
        obj.insert("memoryBytes".into(), serde_json::json!(remote.memory_bytes));
        println!("{}", serde_json::to_string(&value)?);
    } else {
        let portal = w.portal.as_ref();
        println!("name: {name}");
        println!("provider: codex");
        println!("host: {}", w.host);
        println!(
            "transport: {}",
            if portal.is_some() { "portal" } else { "ssh" }
        );
        println!("connected: {connected}");
        println!("cwd: {}", text_or_dash(w.cwd.as_deref()));
        println!("source: {}", text_or_dash(w.source.as_deref()));
        println!(
            "environment: {}",
            text_or_dash(portal.map(|p| p.environment.as_str()))
        );
        println!(
            "revision: {}",
            text_or_dash(portal.and_then(|p| p.revision.as_deref()))
        );
        println!("remoteCwd: {}", remote.cwd);
        println!("arch: {}", remote.arch);
        println!("cpus: {}", remote.cpus);
        println!("memoryBytes: {}", remote.memory_bytes);
        println!("memory: {}", human_bytes(remote.memory_bytes));
    }
    Ok(())
}

fn home() -> Result<PathBuf> {
    let dir = env::var_os("DOCK_HOME")
        .map(PathBuf::from)
        .or_else(|| dirs::config_dir().map(|p| p.join("dock")))
        .context("set DOCK_HOME to a private absolute directory")?;
    ensure!(dir.is_absolute(), "DOCK_HOME must be absolute");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    let meta = fs::symlink_metadata(&dir)?;
    ensure!(
        meta.is_dir() && meta.mode() & 0o077 == 0,
        "{} must be a private directory (mode 700)",
        dir.display()
    );
    Ok(dir)
}

pub(crate) fn lock_path(dir: &Path, kind: &str, key: &str) -> PathBuf {
    dir.join(format!(".dock-{kind}-{key}.lock"))
}

pub(crate) fn lock_file(path: &Path) -> Result<fs::File> {
    let file = fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .with_context(|| format!("cannot open lock {}", path.display()))?;
    file.lock()
        .with_context(|| format!("cannot lock {}", path.display()))?;
    Ok(file)
}

fn lock(dir: &Path, kind: &str, key: &str) -> Result<fs::File> {
    lock_file(&lock_path(dir, kind, key))
}

// Retired browser registrations may still be present in DOCK_HOME. They
// can be forgotten explicitly but are never treated as SSH workspaces.
fn read(path: &Path) -> Result<Option<Workspace>> {
    let data =
        fs::read(path).with_context(|| format!("cannot read {}; see dock ls", path.display()))?;
    let w: Workspace = match serde_json::from_slice(&data) {
        Ok(w) => w,
        Err(err) => {
            let value: serde_json::Value = serde_json::from_slice(&data)?;
            if value.as_object().is_some_and(|obj| {
                obj.len() == 1 && obj.get("browser").is_some_and(serde_json::Value::is_object)
            }) {
                return Ok(None);
            }
            return Err(err).with_context(|| format!("invalid workspace {}", path.display()));
        }
    };
    ensure!(
        id(&w.host).is_ok(),
        "invalid SSH host in {}",
        path.display()
    );
    if let Some(p) = &w.portal {
        ensure!(
            w.host == portal::HOST
                && w.cwd.as_deref().is_some_and(|p| p.starts_with('/'))
                && w.source.is_none()
                && (p.revision.is_some()
                    || w.cwd
                        .as_deref()
                        .is_some_and(|p| p == template::DIR || ssh::is_scratch(p))),
            "invalid portal workspace"
        );
        p.validate()?;
    }
    Ok(Some(w))
}

fn dispatch(action: Action) -> Result<()> {
    if matches!(action, Action::Skill) {
        print!("{}", include_str!("../skills/dock/SKILL.md"));
        return Ok(());
    }
    if matches!(action, Action::Ssh { config: true, .. }) {
        print!("{}", include_str!("ssh_config"));
        return Ok(());
    }
    let dir = home()?;
    let file = |name: &str| dir.join(format!("{name}.json"));
    match action {
        Action::Skill => unreachable!(),
        Action::Lease(action) => run::lease(&dir, action)?,
        Action::Credentials => credentials::inspect()?,
        Action::Run(args) => run::start(&dir, args)?,
        Action::Jobs { workspace, json } => run::list(&dir, workspace, json)?,
        Action::Status { job, json } => run::status(&dir, &job, json)?,
        Action::Logs { job } => run::job(&dir, "logs", &job)?,
        Action::Attach { job } => run::attach(&dir, &job)?,
        Action::Cancel { job } => run::job(&dir, "cancel", &job)?,
        Action::Auth {
            provider: Provider::Codex,
            codex,
        } => {
            let _lock = lock(&dir, "auth", "codex")?;
            auth::run(&codex.unwrap_or_else(portal::default_cli))?;
        }
        Action::Environments => cloud::environments()?,
        Action::Template(action) => template::run(&dir, action)?,
        Action::New(args) => {
            let NewArgs {
                name,
                provider: Provider::Codex,
                host,
                from,
                empty,
                setup_file,
                devenv,
                machine,
                no_up,
                resume_setup,
                portal,
                user,
                host_key,
                codex,
                revision,
                cwd,
                source,
            } = *args;
            // Select the template before any network request. Never retry a
            // failed provisioning attempt as a same-named SSH host.
            let provision = host.is_none() && portal.is_none() && source.is_none();
            let staged = devenv
                .as_deref()
                .map(|root| devenv::stage(root, &dir, machine.as_deref()))
                .transpose()?;
            let ready = match &staged {
                Some(s) if from.is_none() => template::find(&s.hash)?,
                _ => None,
            };
            if let (Some(root), Some(s), None) = (&devenv, &staged, &ready) {
                eprintln!(
                    "dock: no template for {} ({}), so this installs from scratch; dock template build prepares one",
                    root.display(),
                    s.hash
                );
            }
            let from = from
                .or(ready)
                .or_else(|| provision.then(|| "base".to_owned()));
            let empty = empty
                || devenv.is_some()
                || (from.as_deref() == Some("base") && cwd.is_none() && revision.is_none());
            // Serialize only creators of this name; different workspaces must
            // be able to provision and connect concurrently.
            let guard = lock(&dir, "name", &name)?;
            let path = file(&name);
            ensure!(
                !path.try_exists()?,
                "{name} already registered; use dock stop and dock rm before replacing it"
            );
            ensure!(
                codex.is_none() || from.is_some() || portal.is_some(),
                "--codex requires --from or --portal"
            );
            let setup = setup_file.map(fs::File::open).transpose()?;
            let portal = if let Some(template) = from {
                ensure!(
                    empty || (cwd.is_some() && revision.is_some()),
                    "use --empty or supply --cwd and --revision"
                );
                Some(portal::provision(
                    &template,
                    resume_setup.as_deref(),
                    codex.unwrap_or_else(portal::default_cli),
                    revision.map(|r| r.to_ascii_lowercase()),
                )?)
            } else if let Some(environment) = portal {
                let p = portal::Portal {
                    environment,
                    user: user.context("missing --user")?,
                    host_key: host_key.context("missing --host-key")?,
                    codex: codex.unwrap_or_else(portal::default_cli),
                    revision: Some(revision.context("missing --revision")?.to_ascii_lowercase()),
                };
                p.validate()?;
                Some(p)
            } else {
                ensure!(revision.is_none(), "--revision requires --from or --portal");
                None
            };
            let mut w = Workspace {
                host: if portal.is_some() {
                    portal::HOST.into()
                } else {
                    host.unwrap_or_else(|| name.clone())
                },
                portal,
                cwd,
                source,
            };
            let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
            let conn = ssh::Connection::new(&dir, &name);
            ensure!(
                !conn.active(&w)?,
                "an SSH master already exists for {name}; wait for its idle timeout"
            );
            let mut processes = Vec::new();
            let register = || -> Result<()> {
                let ready = match &staged {
                    Some(s) => template::present(&conn, &w, &s.hash)?,
                    None => false,
                };
                if ready {
                    w.cwd = Some(template::DIR.into());
                } else if empty {
                    w.cwd = Some(conn.scratch(&w)?);
                }
                conn.connect(&w)?;
                if let Some(staged) = staged {
                    if !ready {
                        devenv::install(&conn, &w, staged)?;
                    }
                    if !no_up {
                        processes = devenv::auto_start(&conn, &w)?;
                    }
                }
                if let Some(script) = setup {
                    ensure!(
                        conn.session(&w, Some(&["sh".into(), "-se".into()]))?
                            .stdin(script)
                            .status()?
                            .success(),
                        "remote setup failed"
                    );
                }
                serde_json::to_writer_pretty(tmp.as_file_mut(), &w)?;
                tmp.persist_noclobber(path)?;
                Ok(())
            };
            if let Err(err) = register() {
                conn.stop(&w)?;
                return Err(err);
            }
            drop(guard);
            eprintln!("Connected {name} via {}", w.host);
            if !processes.is_empty() {
                run::up(&dir, name, processes)?;
            }
        }
        Action::Ls { json } => {
            let mut rows = vec![];
            for item in fs::read_dir(&dir)? {
                let path = item?.path();
                if path.extension().and_then(|x| x.to_str()) != Some("json") {
                    continue;
                }
                let name = path
                    .file_stem()
                    .and_then(|x| x.to_str())
                    .context("invalid workspace filename")?;
                ensure!(id(name).is_ok(), "invalid workspace name");
                let Some(w) = read(&path)? else { continue };
                let connected = ssh::Connection::new(&dir, name).active(&w)?;
                rows.push((name.to_string(), w, connected));
            }
            rows.sort_by(|a, b| a.0.cmp(&b.0));
            if json {
                let entries: Vec<_> = rows
                    .iter()
                    .map(|(name, w, connected)| workspace_json(name, w, *connected))
                    .collect();
                println!("{}", serde_json::to_string(&entries)?);
            } else {
                println!("NAME\tPROVIDER\tHOST\tCONNECTION");
                for (name, w, up) in rows {
                    let portal = w.portal.is_some();
                    let host = if portal { "(portal)" } else { &w.host };
                    println!(
                        "{name}\tcodex\t{host}\t{}",
                        if up { "connected" } else { "disconnected" }
                    );
                }
            }
        }
        Action::Proxy { ref host } | Action::SshKey { ref host } => {
            let name = host.strip_suffix(".dock").context("expected NAME.dock")?;
            let name = id(name).map_err(anyhow::Error::msg)?;
            let portal = read(&file(&name))?
                .and_then(|workspace| workspace.portal)
                .context("*.dock requires a Codex portal workspace")?;
            if matches!(action, Action::Proxy { .. }) {
                bail!(
                    "{}",
                    std::process::Command::new(portal.codex)
                        .args([
                            "tcp-tunnel",
                            "--environment-id",
                            &portal.environment,
                            "--port",
                            "22"
                        ])
                        .exec()
                );
            }
            println!("{} {}", host.to_ascii_lowercase(), portal.host_key);
        }
        Action::Ssh { name: None, .. } => unreachable!(),
        Action::Ssh {
            name: Some(ref name),
            ..
        }
        | Action::Push { ref name, .. }
        | Action::Pull { ref name, .. }
        | Action::Info { ref name, .. }
        | Action::Exec { ref name, .. }
        | Action::Stop { ref name }
        | Action::Rm { ref name } => {
            let path = file(name);
            let Some(w) = read(&path)? else {
                if matches!(action, Action::Rm { .. }) {
                    fs::remove_file(path)?;
                    return Ok(());
                }
                bail!(
                    "{name} uses a retired transport; run dock rm {name} and register an SSH workspace"
                );
            };
            let conn = ssh::Connection::new(&dir, name);
            match &action {
                Action::Push {
                    local,
                    remote,
                    to,
                    dereference,
                    ..
                } => {
                    let dest = if let Some(dst) = remote.as_ref().or(to.as_ref()) {
                        dst.clone()
                    } else if Path::new(local) == Path::new(".") {
                        ".".to_owned()
                    } else {
                        Path::new(local)
                            .canonicalize()?
                            .file_name()
                            .context("specify destination")?
                            .to_str()
                            .context("expected UTF-8")?
                            .to_owned()
                    };
                    transfer::copy(&conn, &w, true, *dereference, local, &dest)?;
                }
                Action::Pull { remote, local, .. } => {
                    transfer::copy(&conn, &w, false, false, remote, local)?
                }
                Action::Info { json, .. } => info(&conn, &w, name, *json)?,
                Action::Stop { .. } => conn.stop(&w)?,
                Action::Rm { .. } => {
                    ensure!(!conn.active(&w)?, "run dock stop {name} first");
                    fs::remove_file(path)?;
                }
                Action::Exec { command, .. } => {
                    bail!("{}", conn.session(&w, Some(command))?.exec())
                }
                Action::Ssh { .. } => bail!("{}", conn.session(&w, None)?.exec()),
                _ => unreachable!(),
            }
        }
    }
    Ok(())
}

fn main() -> std::process::ExitCode {
    match dispatch(Cli::parse().command) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dock: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
