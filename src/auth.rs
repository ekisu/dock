//! Bootstrap the private, repository-free `base` template. The desktop v1
//! API manages configs; the CLI's v2 catalog only lists runnable revisions.
use crate::cloud::{self, ORIGIN};
use anyhow::{Context, Result, bail, ensure};
use codex_http_client::{
    ClientRouteClass, HttpClient, HttpClientBuilder, RequestBuilder, bounded_response_bytes,
};
use codex_login::CodexAuth;
use serde_json::{Value, json};
use std::{io::IsTerminal, process::Command, time::Duration};
use uuid::Uuid;

const CONFIGS: &str = "/v1/environment-configs";

pub(crate) struct Api {
    http: HttpClient,
    auth: CodexAuth,
    account: String,
}

impl Api {
    async fn send(&self, request: RequestBuilder) -> Result<Value> {
        let response = request
            .header("chatgpt-account-id", &self.account)
            .header("x-openai-product-sku", "codex")
            .bearer_auth(self.auth.get_token()?)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .context("Codex Cloud request failed")?;
        let status = response.status();
        ensure!(
            status.is_success(),
            "Codex Cloud environment API returned {status}; check account access and CLI compatibility"
        );
        let body = bounded_response_bytes(response, 1 << 20).await?;
        if body.is_empty() {
            return Ok(Value::Null);
        }
        Ok(serde_json::from_slice(&body)?)
    }

    pub(crate) async fn get(&self, path: &str) -> Result<Value> {
        self.send(self.http.get(format!("{ORIGIN}{CONFIGS}/{path}")))
            .await
    }

    pub(crate) async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.send(
            self.http
                .post(format!("{ORIGIN}{CONFIGS}/{path}"))
                .json(body),
        )
        .await
    }

    pub(crate) async fn patch(&self, path: &str, body: &Value) -> Result<Value> {
        let url = format!("{ORIGIN}{CONFIGS}/{path}");
        self.send(self.http.request("PATCH".parse()?, url).json(body))
            .await
    }

    pub(crate) async fn create(&self, body: &Value) -> Result<Value> {
        self.send(self.http.post(format!("{ORIGIN}{CONFIGS}")).json(body))
            .await
    }

    pub(crate) async fn delete(&self, id: &str) -> Result<()> {
        let url = format!("{ORIGIN}{CONFIGS}/{id}");
        self.send(self.http.request("DELETE".parse()?, url)).await?;
        Ok(())
    }

    pub(crate) async fn operation(&self, id: &str) -> Result<Value> {
        let url = format!("{ORIGIN}/v1/environment-operations/{id}");
        self.send(self.http.get(url)).await
    }

    /// Every personal and workspace configuration, including drafts.
    pub(crate) async fn catalog(&self) -> Result<Vec<Value>> {
        let mut found: Vec<Value> = Vec::new();
        for scope in ["user", "workspace"] {
            let mut cursor = None;
            let mut seen = std::collections::HashSet::new();
            loop {
                let mut req = self.http.get(format!("{ORIGIN}{CONFIGS}")).query(&[
                    ("scope", scope),
                    ("limit", "100"),
                    ("omitDraft", "false"),
                ]);
                if let Some(value) = &cursor {
                    req = req.query(&[("cursor", value)]);
                }
                let page = self.send(req).await?;
                for item in page["data"]
                    .as_array()
                    .context("missing environment catalog")?
                {
                    if !found.iter().any(|prior| prior["id"] == item["id"]) {
                        found.push(item.clone());
                    }
                }
                match page.get("next_cursor") {
                    Some(Value::Null) => break,
                    Some(Value::String(next)) if !next.is_empty() && seen.insert(next.clone()) => {
                        cursor = Some(next.clone())
                    }
                    _ => bail!("invalid Cloud environment catalog cursor"),
                }
            }
        }
        Ok(found)
    }

    // The scan includes drafts and shared entries, so a hidden base cannot
    // cause an accidental duplicate. Never PATCH an ID found in it.
    async fn existing(&self) -> Result<Option<String>> {
        let mut found = self.catalog().await?;
        found.retain(|item| item["name"] == "base");
        ensure!(
            found.len() < 2,
            "multiple environments named base; resolve the name conflict in Codex Cloud"
        );
        found
            .first()
            .map(|item| config_id(item).map(str::to_owned))
            .transpose()
    }

    async fn create_base(&self) -> Result<String> {
        let created = self
            .create(&spec())
            .await
            .context("could not create base; check the catalog before retrying")?;
        let id = config_id(&created)?;
        validate(&created, id)?;
        if created["version_revision"] == 1 {
            // Revision 1 is omitted by the CLI. Publish only the exact
            // repository-free configuration we just created.
            ensure!(
                created["draft"].is_null(),
                "unexpected existing draft; refusing to publish"
            );
            let version = created["version_id"]
                .as_str()
                .context("missing base version")?;
            let url = format!("{id}/draft");
            let patch = json!({
                "base_version_id": version,
                "repositories": [],
                "portals": {"ssh":true, "http_ports":[]}
            });
            let draft = self
                .patch(&url, &patch)
                .await
                .context("base created, but could not prepare its first published revision")?;
            let revision = validate_draft(&draft, id, version)?;
            let published = self
                .post(
                    &format!("{url}/approve"),
                    &json!({"expected_revision": revision}),
                )
                .await
                .context("base created, but publication failed; inspect it in Codex Cloud")?;
            validate(&published, id)?;
        }
        Ok(id.to_owned())
    }
}

pub(crate) fn config_id(value: &Value) -> Result<&str> {
    value["id"]
        .as_str()
        .filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_~-".contains(&b))
        })
        .context("invalid Cloud config ID")
}

fn spec() -> Value {
    json!({"name":"base","share_settings":"private","repositories":[],
        "network_policy":{"type":"restricted","presets":["package_managers"],"egress_rules":[]},
        "portals":{"ssh":true,"http_ports":[]},"start_onboarding":false,
        "idempotency_key":Uuid::new_v4().to_string()})
}

fn validate(value: &Value, id: &str) -> Result<()> {
    ensure!(
        value["id"] == id
            && value["name"] == "base"
            && value["is_owner"] == true
            && value["share_settings"] == "private"
            && value["provider"] == "caas",
        "base must be a private Codex Cloud environment you own; existing settings preserved"
    );
    ensure!(
        value["repositories"] == json!([]) && value["portals"]["ssh"] == true,
        "base must have SSH enabled and no repositories; existing settings preserved"
    );
    Ok(())
}

fn validate_draft(value: &Value, id: &str, version: &str) -> Result<u64> {
    validate(value, id)?;
    let draft = &value["draft"];
    ensure!(
        draft["base_version_id"] == version
            && draft["repositories"] == json!([])
            && draft["portals"]["ssh"] == true
            && draft["revision"] == 1,
        "unexpected base draft; refusing to publish"
    );
    Ok(1)
}

pub(crate) async fn api() -> Result<Api> {
    let (factory, auth) = cloud::login().await?;
    let account = auth.get_account_id().context("missing Codex account")?;
    let http = HttpClientBuilder::new()
        .without_redirects()
        .without_request_logging()
        .build_respecting_outbound_proxy_policy(&factory, ORIGIN, ClientRouteClass::Api)?;
    Ok(Api {
        http,
        auth,
        account,
    })
}

async fn bootstrap() -> Result<()> {
    let client = cloud::client().await?;
    let api = api().await?;
    let existing = api.existing().await?;
    let created = existing.is_none();
    let id = match existing {
        Some(id) => id,
        None => {
            ensure!(
                !client
                    .list_saved_environments()
                    .await?
                    .iter()
                    .any(|e| e.name == "base"),
                "Cloud catalogs disagree about base; refusing to create a duplicate"
            );
            api.create_base().await?
        }
    };
    let current = api.get(&id).await?;
    validate(&current, &id)?;
    ensure!(
        current["status"] == "ready"
            && current["latest_ready_version_id"].is_string()
            && current["latest_ready_version_id"] == current["version_id"],
        "base is not ready; check publication and retry dock auth"
    );
    let catalog = client.list_saved_environments().await?;
    let mut matches = catalog.iter().filter(|e| e.name == "base");
    let saved = matches.next().context(
        "base exists but is not runnable yet; check publication in Codex Cloud, then run dock auth again",
    )?;
    ensure!(
        !saved.workspace_shared && matches.next().is_none(),
        "base must be unique and personal"
    );
    println!(
        "Codex Cloud: {} private base (SSH enabled, no repositories).",
        if created { "created" } else { "verified" }
    );
    Ok(())
}

pub fn run(codex: &str) -> Result<()> {
    crate::portal::check_cli(codex)?;
    let help = Command::new(codex).args(["exec", "--help"]).output()?;
    let flags = String::from_utf8_lossy(&help.stdout);
    ensure!(
        help.status.success() && flags.contains("--cloud") && flags.contains("--env"),
        "install a Codex CLI with exec --cloud --env support"
    );
    ensure!(
        Command::new("ssh")
            .arg("-V")
            .output()
            .is_ok_and(|o| o.status.success()),
        "install OpenSSH client"
    );
    if !Command::new(codex)
        .args(["login", "status"])
        .output()?
        .status
        .success()
    {
        ensure!(
            std::io::stdin().is_terminal(),
            "run codex login interactively first"
        );
        ensure!(
            Command::new(codex).arg("login").status()?.success(),
            "Codex login failed"
        );
    }
    cloud::block_on(bootstrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Value {
        json!({"name":"base","id":"cfg","is_owner":true,"share_settings":"private",
            "provider":"caas","repositories":[],"portals":{"ssh":true}})
    }

    #[test]
    fn reject_incompatible_same_named_templates() {
        for (key, value) in [
            ("share_settings", json!("workspace")),
            ("provider", json!("self_hosted")),
            ("repositories", json!([{"repository_id":"repo"}])),
            ("is_owner", json!(false)),
            ("portals", json!({"ssh":false})),
        ] {
            let mut current = config();
            current[key] = value;
            assert!(validate(&current, "cfg").is_err(), "{key}");
        }
    }

    #[test]
    fn reject_drafts_with_different_lineage_or_revision() {
        let mut current = config();
        current["draft"] =
            json!({"revision":1,"base_version_id":"v1","repositories":[],"portals":{"ssh":true}});
        assert_eq!(validate_draft(&current, "cfg", "v1").unwrap(), 1);
        assert!(validate_draft(&current, "other", "v1").is_err());
        assert!(validate_draft(&current, "cfg", "other").is_err());
        current["draft"]["revision"] = json!(2);
        assert!(validate_draft(&current, "cfg", "v1").is_err());
    }
}
