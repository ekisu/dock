mod ssh;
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
    /// Guide SSH setup and test access to a running Codex workspace
    Auth {
        #[arg(default_value = "codex")]
        provider: Provider,
        /// Check this SSH profile once instead of prompting
        #[arg(long, value_parser=id)]
        host: Option<String>,
    },
    /// Connect an existing cloud runtime and remember it by name
    New {
        #[arg(value_parser=id)]
        name: String,
        #[arg(long, default_value = "codex")]
        provider: Provider,
        /// SSH profile from Codex Desktop (defaults to NAME)
        #[arg(long, value_parser=id)]
        host: Option<String>,
        /// Remote working directory
        #[arg(long, value_parser=absolute)]
        cwd: Option<String>,
        /// Trusted remote shell file to source before running commands
        #[arg(long, value_parser=absolute)]
        source: Option<String>,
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
struct Workspace {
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

fn read(path: &Path) -> Result<Workspace> {
    let data =
        fs::read(path).with_context(|| format!("cannot read {}; see dock ls", path.display()))?;
    let w: Workspace = serde_json::from_slice(&data)?;
    ensure!(
        id(&w.host).is_ok(),
        "invalid SSH profile in {}",
        path.display()
    );
    Ok(w)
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
            bail!("no profile provided; run dock auth in a terminal or use dock auth --host NAME");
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
    let dir = home()?;
    let file = |name: &str| dir.join(format!("{name}.json"));
    match action {
        Action::Auth {
            provider: Provider::Codex,
            host,
        } => {
            let host = match host {
                Some(h) => {
                    ssh::verify(&h)?;
                    h
                }
                None => prompt_profile()?,
            };
            println!("Authenticated via {host}");
            eprintln!("To register this workspace: dock new {host} --provider codex");
        }
        Action::New {
            name,
            provider: Provider::Codex,
            host,
            cwd,
            source,
        } => {
            // Serialize registration so two creators cannot reuse the same master.
            let guard = fs::File::open(&dir)?;
            guard.lock()?;
            let path = file(&name);
            ensure!(
                !path.try_exists()?,
                "{name} already registered; use dock stop and dock rm before replacing it"
            );
            let w = Workspace {
                host: host.unwrap_or_else(|| name.clone()),
                cwd,
                source,
            };
            let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
            serde_json::to_writer_pretty(tmp.as_file_mut(), &w)?;
            let conn = ssh::Connection::new(&dir, &name);
            ensure!(
                !conn.active(&w)?,
                "an SSH master already exists for {name}; wait for its idle timeout"
            );
            conn.connect(&w)?;
            if let Err(err) = tmp.persist_noclobber(path) {
                conn.stop(&w)?;
                return Err(err.into());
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
                let w = read(&path)?;
                let connected = ssh::Connection::new(&dir, name).active(&w)?;
                rows.push((name.to_string(), w.host, connected));
            }
            rows.sort();
            if json {
                let entries: Vec<_> = rows
                    .iter()
                    .map(|(name, host, connected)| {
                        serde_json::json!({
                            "name": name, "provider": "codex",
                            "host": host, "connected": connected
                        })
                    })
                    .collect();
                println!("{}", serde_json::to_string(&entries)?);
            } else {
                println!("NAME\tPROVIDER\tSSH PROFILE\tCONNECTION");
                for (name, host, up) in rows {
                    println!(
                        "{name}\tcodex\t{host}\t{}",
                        if up { "connected" } else { "disconnected" }
                    );
                }
            }
        }
        Action::Ssh { ref name }
        | Action::Exec { ref name, .. }
        | Action::Stop { ref name }
        | Action::Rm { ref name } => {
            let path = file(name);
            let w = read(&path)?;
            let conn = ssh::Connection::new(&dir, name);
            match &action {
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
