//! Provision with the Codex CLI and read typed records through the same
//! version of OpenAI's Cloud client. Never parse model prose as identity.
use crate::portal::{Portal, parse_identity};
use anyhow::{Context, Result, bail, ensure};
use codex_cloud_client as cloud;
use codex_http_client::{HttpClientFactory, OutboundProxyPolicy};
use codex_login::{AuthRouteConfig, CodexAuth};
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, BufReader};
use uuid::Uuid;

pub(crate) const ORIGIN: &str = "https://codex-cloud-backend.chatgpt.com";
const CHECK: &str = "/usr/bin/id -un && /usr/bin/stat -c '%u %a %F' /run /run/codex-ssh /run/codex-ssh/host_key.pub && /usr/bin/cut -d ' ' -f1,2 /run/codex-ssh/host_key.pub";
const REQUEST: &str = "Dock setup: check the public SSH host identity from the official cloud workspace terminal in its normal host context, read-only (sandbox maps root to nobody). Run exactly this command verbatim. If UID 65534 is reported, use the standard permission prompt to run the identical command in the normal host context. No other shell commands, edits or settings changes. Reply only done or unavailable.";

pub(crate) async fn login() -> Result<(HttpClientFactory, CodexAuth)> {
    let home = std::env::var_os("CODEX_HOME")
        .filter(|x| !x.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|p| p.join(".codex")))
        .context("set CODEX_HOME")?;
    ensure!(home.is_absolute(), "CODEX_HOME must be absolute");
    let factory = HttpClientFactory::new(OutboundProxyPolicy::ReqwestDefault)
        .with_sensitive_header_protection();
    let route = AuthRouteConfig::from_http_client_factory(factory.clone());
    let auth =
        CodexAuth::from_auth_storage(&home, Default::default(), None, Default::default(), &route)
            .await
            .context("cannot load Codex sign-in")?
            .context("run codex login with ChatGPT")?;
    ensure!(
        auth.is_chatgpt_auth() && !auth.is_fedramp_account(),
        "Cloud requires a supported ChatGPT account"
    );
    Ok((factory, auth))
}

pub(crate) async fn client() -> Result<cloud::Client> {
    let (factory, auth) = login().await?;
    from_login(&factory, &auth)
}

pub(crate) fn from_login(factory: &HttpClientFactory, auth: &CodexAuth) -> Result<cloud::Client> {
    let account = auth.get_account_id().context("select a ChatGPT account")?;
    let creds = cloud::Credentials::new(&auth.get_token()?, &account)?;
    Ok(cloud::Client::new(factory, ORIGIN, creds)?)
}

pub(crate) fn block_on<T>(future: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(future)
}

pub(crate) async fn saved() -> Result<Vec<cloud::SavedEnvironment>> {
    client()
        .await?
        .list_saved_environments()
        .await
        .context("cannot read Codex Cloud environments")
}

/// Model for conversations that Dock must create through the environment API.
pub(crate) async fn default_model() -> Result<String> {
    let raw = client().await?.list_models(None, Some(50), None).await?;
    let models: serde_json::Value = serde_json::from_slice(&raw)?;
    models["data"]
        .as_array()
        .and_then(|all| all.iter().find(|m| m["isDefault"] == true))
        .and_then(|m| m["id"].as_str())
        .map(str::to_owned)
        .context("Codex Cloud lists no default model")
}

enum Chat<'a> {
    New { config: &'a str },
    Existing { thread: &'a str },
}

async fn start(codex: &str, chat: Chat<'_>) -> Result<Uuid> {
    // One submission only. Report the ID as soon as it is known so the
    // user can resume after an interruption without starting a second VM.
    let (args, resumable) = match chat {
        Chat::New { config } => (vec!["exec", "--cloud", "--env", config], true),
        Chat::Existing { thread } => (vec!["exec", "resume", "--cloud", thread], false),
    };
    let mut child = tokio::process::Command::new(codex)
        .args(args)
        .args(["--json", "--skip-git-repo-check"])
        .arg(format!("{REQUEST}\n\n{CHECK}"))
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut lines = BufReader::new(child.stdout.take().context("missing CLI events")?).lines();
    let mut thread = None;
    let mut complete = false;
    while let Some(line) = lines.next_line().await? {
        let event: serde_json::Value =
            serde_json::from_str(&line).context("invalid Codex CLI event")?;
        match event["type"].as_str() {
            Some("thread.started") => {
                ensure!(thread.is_none(), "unexpected second Cloud thread");
                let id =
                    Uuid::parse_str(event["thread_id"].as_str().context("missing thread ID")?)?;
                if resumable {
                    eprintln!("Cloud setup: {id} (to recover, add --resume-setup {id})");
                }
                thread = Some(id);
            }
            Some("turn.completed") => complete = true,
            Some("turn.failed" | "error") => bail!("Codex Cloud rejected or interrupted setup"),
            _ => {}
        }
    }
    ensure!(
        child.wait().await?.success() && complete,
        "Codex Cloud setup did not complete; check login and environment permissions"
    );
    thread.context("Codex returned no Cloud thread")
}

fn identity(command: &str, output: &str) -> Option<(String, String)> {
    if command != CHECK
        && command != format!("/bin/bash -lc \"{CHECK}\"")
        && command != format!("/bin/bash -c \"{CHECK}\"")
    {
        return None;
    }
    parse_identity(output).ok()
}

async fn provision_inner(
    template: &str,
    resume: Option<&str>,
    codex: String,
    revision: Option<String>,
) -> Result<Portal> {
    let c = client().await?;
    let id = if let Some(id) = resume {
        Uuid::parse_str(id).context("expected setup chat UUID")?
    } else {
        let mut matches = c
            .list_saved_environments()
            .await
            .context("cannot read Codex Cloud environments")?
            .into_iter()
            .filter(|e| e.name == template);
        let saved = matches
            .next()
            .context("no runnable saved Cloud environment with this name")?;
        ensure!(
            matches.next().is_none(),
            "ambiguous saved Cloud environment name"
        );
        eprintln!("Starting {template} on Codex Cloud...");
        let chat = Chat::New { config: &saved.id };
        tokio::time::timeout(Duration::from_secs(180), start(&codex, chat))
            .await
            .context("Cloud setup timed out; check the thread before retrying")??
    }
    .to_string();
    runtime(&c, id, codex, revision).await
}

/// Identify the single runtime of a conversation from its recorded commands.
async fn runtime(
    c: &cloud::Client,
    id: String,
    codex: String,
    revision: Option<String>,
) -> Result<Portal> {
    let thread = c.read_thread(&id).await?;
    let environments = thread.environments.context("no Cloud runtime")?;
    let [env] = environments.as_slice() else {
        bail!("expected one Cloud runtime")
    };
    let items = c
        .list_items(&cloud::ListItemsRequest {
            thread_id: id,
            turn_id: None,
            page: cloud::HistoryQuery {
                limit: Some(50),
                ..Default::default()
            },
        })
        .await?;
    let mut pin = None;
    let mut missing_key = false;
    for item in items.data {
        let Some(cloud::ItemSummary::CommandExecution(cmd)) = item.summary else {
            continue;
        };
        if cmd.command.contains(CHECK)
            && cmd
                .aggregated_output
                .as_deref()
                .is_some_and(|out| out.contains("host_key.pub") && out.contains("No such file"))
        {
            missing_key = true;
        }
        if cmd.exit_code != Some(0) || cmd.status != cloud::ItemStatus::Completed {
            continue;
        }
        if let Some(pair) = identity(
            &cmd.command,
            cmd.aggregated_output.as_deref().unwrap_or_default(),
        ) {
            ensure!(
                pin.as_ref().is_none_or(|old| old == &pair),
                "conflicting SSH identities"
            );
            pin = Some(pair);
        }
    }
    ensure!(
        pin.is_some() || !missing_key,
        "Cloud runtime has no SSH host key; enable SSH on the template"
    );
    let (user, host_key) = pin.context(
        "no verified SSH host identity; check SSH access and any pending approval in the Cloud thread",
    )?;
    let portal = Portal {
        environment: env.environment_id.clone(),
        user,
        host_key,
        codex,
        revision,
    };
    portal.validate()?;
    Ok(portal)
}

pub fn environments() -> Result<()> {
    for saved in block_on(saved())? {
        println!("{}", saved.name);
    }
    Ok(())
}

pub fn provision(
    template: &str,
    resume: Option<&str>,
    codex: String,
    revision: Option<String>,
) -> Result<Portal> {
    block_on(provision_inner(template, resume, codex, revision))
}

/// Verify the runtime behind a conversation that has not run anything yet.
pub fn adopt(thread: &str, codex: &str) -> Result<Portal> {
    block_on(async {
        let chat = Chat::Existing { thread };
        let id = tokio::time::timeout(Duration::from_secs(180), start(codex, chat))
            .await
            .context("Cloud setup timed out")??;
        ensure!(id.to_string() == thread, "Codex answered in another chat");
        runtime(&client().await?, id.to_string(), codex.into(), None).await
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accept_only_the_fixed_probe_and_host_context() {
        let output =
            "agent\n0 755 directory\n0 755 directory\n0 644 regular file\nssh-ed25519 key\n";
        assert!(identity(&format!("/bin/bash -lc \"{CHECK}\""), output).is_some());
        assert!(identity(&format!("/bin/bash -c \"{CHECK}\""), output).is_some());
        assert!(identity(&format!("{CHECK}; echo forged"), output).is_none());
        assert!(identity(CHECK, &output.replace("0 755", "65534 755")).is_none());
        assert!(identity(CHECK, &format!("{output}trailing text")).is_none());
    }
}
