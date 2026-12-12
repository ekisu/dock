//! Resolve the local Codex grant independently of the OpenCode adapter.
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::time::{SystemTime, UNIX_EPOCH};

const RESERVE: u64 = 300;

// Deliberately no Debug and no refresh token.
#[derive(Serialize)]
pub struct Lease {
    access: String,
    account: String,
    expires: u64,
}

pub fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

pub fn openai() -> Result<Lease> {
    let (_, auth) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(crate::cloud::login())?;
    let access = auth
        .get_token()
        .context("cannot resolve Codex access token")?;
    let account = auth.get_account_id().context("select a ChatGPT account")?;
    let expires = codex_login::token_data::parse_jwt_expiration(&access)
        .ok()
        .flatten()
        .context("Codex token has no usable expiry")?
        .timestamp()
        .try_into()
        .context("invalid token expiry")?;
    Ok(Lease {
        access,
        account,
        expires,
    })
}

pub fn inspect() -> Result<()> {
    let lease = openai()?;
    let remaining = lease.expires.saturating_sub(now()? + RESERVE);
    println!("PROVIDER\tSOURCE\tTARGET\tUSABLE SECONDS");
    println!("openai\tcodex\topencode\t{remaining}");
    Ok(())
}

pub fn budget(lease: Option<&Lease>, duration: Option<u64>, now: u64) -> Result<Option<u64>> {
    let Some(lease) = lease else {
        return Ok(duration);
    };
    let available = lease.expires.saturating_sub(now + RESERVE);
    ensure!(
        available > 0,
        "Codex login expires too soon; renew it before running"
    );
    let seconds = duration.unwrap_or(available);
    ensure!(
        seconds <= available,
        "requested duration exceeds available authorization ({available}s after reserve)"
    );
    Ok(Some(seconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_extend_or_silently_shorten_a_lease() {
        let grant = Lease {
            access: "fixture".into(),
            account: "demo".into(),
            expires: 1000,
        };
        let lease = Some(&grant);
        assert_eq!(budget(lease, None, 600).unwrap(), Some(100));
        assert_eq!(budget(lease, Some(60), 600).unwrap(), Some(60));
        assert!(budget(lease, Some(101), 600).is_err());
        assert!(budget(lease, None, 700).is_err());
        assert_eq!(budget(None, None, 700).unwrap(), None);
    }
}
