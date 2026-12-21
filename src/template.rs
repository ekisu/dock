//! Publish a prepared devenv as a private Codex Cloud environment, so that new
//! workspaces start from its filesystem. The name ends in a hash of everything
//! that is installed, which lets `dock new --devenv` find it without a registry.
use crate::{
    Workspace,
    auth::{self, Api},
    cloud, devenv, portal,
    ssh::Connection,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Fixed, because devenv and Nix state refer to absolute paths.
pub const DIR: &str = "/workspace/dock-template";
/// Starts every description. Only environments carrying it can be deleted.
const LABEL: &str = "Dock template";
/// Needed on top of the package manager preset: Nix, devenv and Docker Hub.
const HOSTS: [&str; 8] = [
    "cache.nixos.org",
    "releases.nixos.org",
    "devenv.cachix.org",
    "api.github.com",
    "registry-1.docker.io",
    "auth.docker.io",
    "production.cloudflare.docker.com",
    "production.cloudfront.docker.com",
];

#[derive(clap::Subcommand)]
pub enum TemplateAction {
    /// Publish the devenv in DIR, so dock new --devenv DIR starts with it installed
    Build {
        /// Directory with devenv.nix and devenv.lock; project sources are not used
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Personal devenv profile, as in dock new --devenv
        #[arg(long, value_parser = crate::id)]
        machine: Option<String>,
    },
    /// List your templates and what they contain
    Ls,
    /// Delete a template; workspaces created from it keep working
    Rm {
        #[arg(value_parser = crate::id)]
        name: String,
    },
}

pub fn run(home: &Path, action: TemplateAction) -> Result<()> {
    match action {
        TemplateAction::Build { dir, machine } => build(home, &dir, machine.as_deref()),
        TemplateAction::Ls => cloud::block_on(async {
            for item in auth::api().await?.catalog().await? {
                if ours(&item) {
                    println!("{}\t{}", text(&item, "name")?, text(&item, "description")?);
                }
            }
            Ok(())
        }),
        TemplateAction::Rm { name } => cloud::block_on(async {
            let api = auth::api().await?;
            let item = named(&api, &name)
                .await?
                .with_context(|| format!("no environment named {name}"))?;
            ensure!(
                ours(&item),
                "{name} is not a private template created by Dock; delete it in Codex Cloud"
            );
            api.delete(auth::config_id(&item)?).await?;
            eprintln!("Deleted {name}");
            Ok(())
        }),
    }
}

fn ours(item: &Value) -> bool {
    item["is_owner"] == true
        && item["share_settings"] == "private"
        && item["description"]
            .as_str()
            .is_some_and(|d| d.starts_with(LABEL))
}

fn text<'a>(item: &'a Value, key: &str) -> Result<&'a str> {
    item[key]
        .as_str()
        .with_context(|| format!("missing {key} in Codex Cloud response"))
}

async fn named(api: &Api, name: &str) -> Result<Option<Value>> {
    let mut found = api.catalog().await?;
    found.retain(|item| item["name"] == name);
    ensure!(found.len() < 2, "several environments are named {name}");
    Ok(found.pop())
}

/// Runnable personal template for this content, whatever its folder was called.
pub fn find(hash: &str) -> Result<Option<String>> {
    let saved = cloud::block_on(cloud::saved())?;
    Ok(saved
        .into_iter()
        .filter(|e| !e.workspace_shared)
        .find(|e| e.name.rsplit_once('-').is_some_and(|(_, h)| h == hash))
        .map(|e| e.name))
}

/// Ask the VM itself, because names can be reused and setups resumed.
pub fn present(conn: &Connection, w: &Workspace, hash: &str) -> Result<bool> {
    let status = conn
        .session(
            w,
            Some(&[
                "grep".into(),
                "-qsxF".into(),
                hash.into(),
                format!("{DIR}/.dock/hash"),
            ]),
        )?
        .stdin(Stdio::null())
        .status()?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1 | 2) => Ok(false),
        _ => bail!("cannot inspect the new workspace"),
    }
}

fn label(root: &Path) -> Result<String> {
    let root = root.canonicalize()?;
    let name: String = root
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(40)
        .collect();
    let name = name.trim_matches('-');
    Ok(if name.is_empty() { "devenv" } else { name }.to_lowercase())
}

fn build(home: &Path, root: &Path, machine: Option<&str>) -> Result<()> {
    ensure!(
        root.join("devenv.lock").is_file(),
        "{} has no devenv.lock; create it with devenv update, so the template keeps its versions",
        root.display()
    );
    let staged = devenv::stage(root, home, machine)?;
    let _lock = crate::lock(home, "template", &staged.hash)?;
    if let Some(name) = find(&staged.hash)? {
        eprintln!("Already published");
        println!("{name}");
        return Ok(());
    }
    let codex = portal::default_cli();
    portal::check_cli(&codex)?;
    let name = format!("{}-{}", label(root)?, staged.hash);
    let (id, thread) = cloud::block_on(create(&name))?;
    let socket = format!("template-{}", staged.hash);
    let conn = Connection::new(home, &socket);
    let result = prepare(&conn, &codex, &thread, staged)
        .and_then(|packages| cloud::block_on(snapshot(&id, &packages)));
    let operation = match result {
        Ok(operation) => operation,
        Err(err) => {
            // Nothing was published yet, so this only removes our own draft.
            match cloud::block_on(async { auth::api().await?.delete(&id).await }) {
                Ok(()) => eprintln!("Removed the unfinished {name}"),
                Err(e) => eprintln!("Could not remove {name}; run dock template rm {name}: {e:#}"),
            }
            return Err(err);
        }
    };
    cloud::block_on(publish(&id, &operation)).with_context(|| {
        format!("publication of {name} did not finish; check dock environments before retrying")
    })?;
    println!("{name}");
    Ok(())
}

async fn create(name: &str) -> Result<(String, String)> {
    let api = auth::api().await?;
    ensure!(
        named(&api, name).await?.is_none(),
        "{name} exists but is not published, probably from an interrupted build; run dock template rm {name} and retry"
    );
    let model = cloud::default_model().await?;
    eprintln!("Preparing {name} on Codex Cloud...");
    let hosts: Vec<_> = HOSTS.iter().map(|h| json!({ "host": h })).collect();
    let config = api
        .create(&json!({
            "name": name,
            "description": format!("{LABEL} (unfinished)"),
            "share_settings": "private",
            "repositories": [],
            "portals": {"ssh": true, "http_ports": []},
            "network_policy": {"type": "restricted", "presets": ["package_managers"], "egress_rules": hosts},
            "start_onboarding": true,
            "model": model,
            "idempotency_key": Uuid::new_v4().to_string(),
        }))
        .await?;
    let id = auth::config_id(&config)?.to_owned();
    let thread = text(&config, "thread_id")?.to_owned();
    Ok((id, thread))
}

/// Install on the preparation VM and return the package list.
fn prepare(conn: &Connection, codex: &str, thread: &str, staged: devenv::Staged) -> Result<String> {
    let mut w = Workspace {
        portal: Some(cloud::adopt(thread, codex)?),
        host: portal::HOST.into(),
        cwd: None,
        source: None,
    };
    let result = (|| {
        let status = conn
            .session(
                &w,
                Some(&["mkdir".into(), "-m".into(), "700".into(), DIR.into()]),
            )?
            .status()?;
        ensure!(status.success(), "cannot create {DIR}");
        w.cwd = Some(DIR.into());
        devenv::install(conn, &w, staged)?;
        devenv::packages(conn, &w)
    })();
    conn.stop(&w)?;
    result
}

/// Start the snapshot. Failures here leave nothing published.
async fn snapshot(id: &str, packages: &str) -> Result<String> {
    let api = auth::api().await?;
    let description: String = format!("{LABEL}: {packages}").chars().take(500).collect();
    api.patch(
        id,
        &json!({"description": description, "idempotency_key": Uuid::new_v4().to_string()}),
    )
    .await?;
    let mut config = api.get(id).await?;
    if config["draft"].is_null() {
        config = api
            .patch(
                &format!("{id}/draft"),
                &json!({"base_version_id": text(&config, "version_id")?, "repositories": []}),
            )
            .await?;
    }
    let begun = api
        .post(
            &format!("{id}/draft/approve/begin"),
            &json!({
                "expected_revision": config["draft"]["revision"],
                "idempotency_key": Uuid::new_v4().to_string(),
            }),
        )
        .await?;
    eprintln!("Publishing the prepared filesystem...");
    Ok(text(&begun, "id")?.to_owned())
}

async fn publish(id: &str, operation: &str) -> Result<()> {
    let api = auth::api().await?;
    let started = Instant::now();
    let mut failures = 0;
    loop {
        tokio::time::sleep(Duration::from_secs(3)).await;
        ensure!(
            started.elapsed() < Duration::from_secs(1800),
            "Codex Cloud took over 30 minutes"
        );
        match api.operation(operation).await {
            Ok(op) if op["state"] == "SUCCEEDED" => break,
            Ok(op) if op["state"] == "FAILED" => {
                bail!("Codex Cloud rejected it: {}", op["failure"])
            }
            Ok(_) => failures = 0,
            Err(err) => {
                failures += 1;
                if failures == 5 {
                    return Err(err);
                }
            }
        }
    }
    api.post(
        &format!("{id}/draft/approve/complete"),
        &json!({ "operation_id": operation }),
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_valid_environment_names() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        for (folder, expected) in [
            ("Preview Lab_2", "preview-lab-2"),
            ("...", "devenv"),
            (&"x".repeat(80), &"x".repeat(40)),
        ] {
            let dir = tmp.path().join(folder);
            std::fs::create_dir(&dir)?;
            let label = label(&dir)?;
            assert_eq!(label, expected);
            assert!(crate::id(&format!("{label}-0123abcd")).is_ok());
        }
        Ok(())
    }

    #[test]
    fn only_own_private_templates_can_be_managed() {
        let item = json!({"is_owner": true, "share_settings": "private",
            "description": "Dock template: go-1.27.4"});
        assert!(ours(&item));
        for (key, value) in [
            ("is_owner", json!(false)),
            ("share_settings", json!("workspace")),
            ("description", json!("My environment")),
            ("description", Value::Null),
        ] {
            let mut other = item.clone();
            other[key] = value;
            assert!(!ours(&other), "{key}");
        }
    }
}
