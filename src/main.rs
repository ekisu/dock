mod auth;
mod browser;
mod cloud;
mod portal;
mod ssh;
mod transfer;
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::{self, Write},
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
    /// Print the bundled agent skill as Markdown
    Skill,
    /// Sign in to Codex Cloud and verify or create the private base template
    Auth {
        #[arg(default_value = "codex")]
        provider: Provider,
        /// Path to a Codex CLI with Cloud and tcp-tunnel support
        #[arg(long, conflicts_with_all=["host","profile"])]
        codex: Option<String>,
        /// Prompt for a legacy SSH profile instead of configuring Cloud
        #[arg(long, conflicts_with = "host")]
        profile: bool,
        /// Check a specific SSH profile instead of configuring Cloud
        #[arg(long, value_parser=id)]
        host: Option<String>,
    },
    /// Start a fresh workspace from base, or register a runtime
    New(Box<NewArgs>),
    /// List runnable saved Codex Cloud environments
    Environments,
    /// Upload a file or directory, respecting Git ignore rules for directory uploads
    Push {
        #[arg(value_parser=id)]
        name: String,
        local: String,
        #[arg(conflicts_with = "to")]
        remote: Option<String>,
        #[arg(long)]
        to: Option<String>,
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
    /// Open an interactive remote shell
    Ssh {
        #[arg(value_parser=id)]
        name: String,
    },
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
    /// Register an existing SSH profile instead of provisioning
    #[arg(long, value_parser=id)]
    host: Option<String>,
    /// Codex Web chat URL (experimental, requires browse and an idle desktop)
    #[arg(long, requires_all=["cwd","revision"], conflicts_with_all=["host","source"])]
    browser: Option<String>,
    /// Provision from an SSH-enabled saved environment (default: base)
    #[arg(long, value_parser=id, conflicts_with_all=["host","portal","browser","source"])]
    from: Option<String>,
    /// Work in a fresh private directory outside the template's Git checkout
    #[arg(long,conflicts_with_all=["cwd","revision","web_setup","host","portal","browser","source"])]
    empty: bool,
    /// Run a local shell script remotely once before registering
    #[arg(long, alias = "setup",conflicts_with_all=["host","browser","portal","source"])]
    setup_file: Option<PathBuf>,
    /// Use the legacy Codex Web setup instead of the native Cloud client
    #[arg(long, requires = "from")]
    web_setup: bool,
    /// Read a prior setup chat by UUID instead of creating another one
    #[arg(long,conflicts_with_all=["host","browser","portal","source"])]
    resume_setup: Option<String>,
    /// Codex runtime ID with an SSH portal (experimental)
    #[arg(long, requires_all=["cwd","revision","user","host_key"], conflicts_with_all=["host","browser","source"])]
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
    /// Pin portal or browser commands to this full Git commit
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
#[serde(untagged)]
enum Registration {
    Web { browser: browser::Browser },
    Ssh(Workspace),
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

fn read(path: &Path) -> Result<Registration> {
    let data =
        fs::read(path).with_context(|| format!("cannot read {}; see dock ls", path.display()))?;
    let registration: Registration = serde_json::from_slice(&data)?;
    if let Registration::Ssh(w) = &registration {
        ensure!(
            id(&w.host).is_ok(),
            "invalid SSH profile in {}",
            path.display()
        );
    }
    if let Registration::Ssh(Workspace {
        portal: Some(p),
        host,
        cwd,
        source,
    }) = &registration
    {
        ensure!(
            host == portal::HOST
                && cwd.as_deref().is_some_and(|p| p.starts_with('/'))
                && source.is_none()
                && (p.revision.is_some() || cwd.as_deref().is_some_and(ssh::is_scratch)),
            "invalid portal workspace"
        );
        p.validate()?;
    }
    Ok(registration)
}

fn prompt_profile() -> Result<String> {
    eprintln!("Codex Cloud SSH setup\n{}", ssh::SETUP);
    eprintln!("Enter the profile name or a simple 'ssh NAME' command. Never paste keys or tokens.");
    loop {
        eprint!("SSH profile (Ctrl-D to cancel): ");
        io::stderr().flush()?;
        let mut line = String::new();
        if io::stdin().read_line(&mut line)? == 0 {
            eprintln!();
            bail!(
                "no profile provided; run dock auth --profile in a terminal or use dock auth --host NAME"
            );
        }
        // Parse only an alias. Never execute pasted commands or SSH options.
        let words: Vec<_> = line.split_whitespace().collect();
        let host = match words.as_slice() {
            [name] | ["ssh", name] if id(name).is_ok() => *name,
            _ => {
                eprintln!(
                    "Expected a profile name like spatula or 'ssh spatula', without options."
                );
                continue;
            }
        };
        match ssh::verify(host) {
            Ok(()) => return Ok(host.to_owned()),
            Err(err) => eprintln!("{err:#}"),
        }
    }
}

fn run() -> Result<()> {
    let action = Cli::parse().command;
    if matches!(action, Action::Skill) {
        print!("{}", include_str!("../skills/dock/SKILL.md"));
        return Ok(());
    }
    let dir = home()?;
    let file = |name: &str| dir.join(format!("{name}.json"));
    match action {
        Action::Skill => unreachable!(),
        Action::Auth {
            provider: Provider::Codex,
            host,
            profile,
            codex,
        } => {
            if !profile && host.is_none() {
                let guard = fs::File::open(&dir)?;
                guard.lock()?;
                return auth::run(&codex.unwrap_or_else(portal::default_cli));
            }
            let host = match host {
                Some(h) => {
                    ssh::verify(&h)?;
                    h
                }
                None => prompt_profile()?,
            };
            println!("Authenticated via {host}");
            eprintln!("To register this workspace: dock new {host} --host {host}");
        }
        Action::Environments => cloud::environments()?,
        Action::New(args) => {
            let NewArgs {
                name,
                provider: Provider::Codex,
                host,
                browser,
                from,
                empty,
                setup_file,
                resume_setup,
                web_setup,
                portal,
                user,
                host_key,
                codex,
                revision,
                cwd,
                source,
            } = *args;
            // Select the template before any network request. Never retry a
            // failed provisioning attempt as a same-named SSH profile.
            let provision =
                host.is_none() && browser.is_none() && portal.is_none() && source.is_none();
            let from = from.or_else(|| provision.then(|| "base".to_owned()));
            let empty = empty
                || (from.as_deref() == Some("base")
                    && cwd.is_none()
                    && revision.is_none()
                    && !web_setup);
            // Serialize registration so two creators cannot reuse the same master.
            let guard = fs::File::open(&dir)?;
            guard.lock()?;
            let path = file(&name);
            ensure!(
                !path.try_exists()?,
                "{name} already registered; use dock stop and dock rm before replacing it"
            );
            ensure!(
                codex.is_none() || from.is_some() || portal.is_some(),
                "--codex requires --from or --portal"
            );
            if let Some(url) = browser {
                let browser = browser::Browser {
                    url,
                    cwd: cwd.context("missing --cwd")?,
                    revision: revision.context("missing --revision")?,
                };
                ensure!(browser.exec(&["pwd".into()])? == 0, "browser probe failed");
                let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
                serde_json::to_writer_pretty(tmp.as_file_mut(), &Registration::Web { browser })?;
                tmp.persist_noclobber(path)?;
                eprintln!("Registered {name} via Codex Web");
                return Ok(());
            }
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
                    web_setup,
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
                ensure!(
                    revision.is_none(),
                    "--revision requires --from, --portal or --browser"
                );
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
            let register = || -> Result<()> {
                if empty {
                    w.cwd = Some(conn.scratch(&w)?);
                }
                conn.connect(&w)?;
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
            println!("Connected {name} via {}", w.host);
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
                match read(&path)? {
                    Registration::Ssh(w) => {
                        let connected = ssh::Connection::new(&dir, name).active(&w)?;
                        rows.push((
                            name.to_string(),
                            Some(w.host),
                            connected,
                            if w.portal.is_some() { "portal" } else { "ssh" },
                        ));
                    }
                    Registration::Web { .. } => {
                        rows.push((name.to_string(), None, false, "browser"))
                    }
                }
            }
            rows.sort();
            if json {
                let entries: Vec<_> = rows
                    .iter()
                    .map(|(name, host, connected, transport)| {
                        serde_json::json!({
                            "name": name, "provider": "codex",
                            "host": host, "connected": connected,
                            "transport": transport
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string(&entries)?);
            } else {
                println!("NAME\tPROVIDER\tSSH PROFILE\tCONNECTION");
                for (name, host, up, transport) in rows {
                    let Some(host) = host else {
                        println!("{name}\tcodex\t-\tbrowser (on demand)");
                        continue;
                    };
                    let host = if transport == "portal" {
                        "(portal)"
                    } else {
                        &host
                    };
                    println!(
                        "{name}\tcodex\t{host}\t{}",
                        if up { "connected" } else { "disconnected" }
                    );
                }
            }
        }
        Action::Ssh { ref name }
        | Action::Push { ref name, .. }
        | Action::Pull { ref name, .. }
        | Action::Exec { ref name, .. }
        | Action::Stop { ref name }
        | Action::Rm { ref name } => {
            let path = file(name);
            let w = match read(&path)? {
                Registration::Ssh(w) => w,
                Registration::Web { browser } => {
                    match &action {
                        Action::Exec { command, .. } => {
                            let lock = fs::File::open(&dir)?;
                            lock.try_lock()
                                .context("another Dock operation is using the desktop")?;
                            let code = browser.exec(command)?;
                            io::stdout().flush()?;
                            std::process::exit(code);
                        }
                        Action::Rm { .. } => fs::remove_file(path)?,
                        Action::Stop { .. } => {
                            eprintln!("Browser sessions close after each command.")
                        }
                        _ => bail!("browser workspaces support dock exec, not interactive SSH"),
                    }
                    return Ok(());
                }
            };
            let conn = ssh::Connection::new(&dir, name);
            match &action {
                Action::Push {
                    local, remote, to, ..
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
                    transfer::copy(&conn, &w, true, local, &dest)?;
                }
                Action::Pull { remote, local, .. } => {
                    transfer::copy(&conn, &w, false, remote, local)?
                }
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
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("dock: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
