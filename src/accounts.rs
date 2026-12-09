//! Offline accounts and Microsoft login (device code flow -> Xbox Live -> XSTS -> Minecraft).

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::Path;
use std::time::Duration;

use crate::net::{self, Body};
use crate::{paths, util};

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum AccountKind {
    Microsoft {
        refresh_token: String,
        access_token: String,
        expires_at: i64,
    },
    Offline,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Account {
    /// Minecraft UUID without dashes.
    pub uuid: String,
    pub name: String,
    pub kind: AccountKind,
}

impl Account {
    pub fn offline(name: &str) -> Self {
        Self {
            uuid: offline_uuid(name),
            name: name.to_string(),
            kind: AccountKind::Offline,
        }
    }
    pub fn expires_at(&self) -> i64 {
        match &self.kind {
            AccountKind::Microsoft { expires_at, .. } => *expires_at,
            AccountKind::Offline => 0,
        }
    }
    pub fn is_microsoft(&self) -> bool {
        matches!(self.kind, AccountKind::Microsoft { .. })
    }
    pub fn access_token(&self) -> &str {
        match &self.kind {
            AccountKind::Microsoft { access_token, .. } => access_token,
            AccountKind::Offline => "0",
        }
    }
    pub fn user_type(&self) -> &'static str {
        if self.is_microsoft() { "msa" } else { "legacy" }
    }
    /// True if the Minecraft token is missing or expires within 5 minutes.
    /// The Minecraft token runs out within 5 minutes: refresh before using it.
    pub fn needs_refresh(&self) -> bool {
        self.is_microsoft() && util::unix_now() + 300 >= self.expires_at()
    }
    /// Less than 12 hours left, when Prism refreshes too: keeping every login refreshed at least
    /// daily keeps Microsoft's refresh token from running out.
    pub fn should_refresh(&self) -> bool {
        self.is_microsoft() && util::unix_now() + 12 * 3600 >= self.expires_at()
    }
}

/// Same UUID vanilla servers derive in offline mode: nameUUIDFromBytes("OfflinePlayer:" + name).
pub fn offline_uuid(name: &str) -> String {
    let mut h = crate::hash::md5(format!("OfflinePlayer:{name}").as_bytes());
    h[6] = (h[6] & 0x0f) | 0x30;
    h[8] = (h[8] & 0x3f) | 0x80;
    util::hex(&h)
}

pub fn valid_offline_name(name: &str) -> bool {
    (3..=16).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[derive(Serialize, Deserialize, Default, Clone)]
pub struct AccountStore {
    pub accounts: Vec<Account>,
    pub selected: Option<String>,
}

impl AccountStore {
    pub fn load() -> Self {
        Self::load_checked().0
    }
    /// Like `load`, plus a warning when the file was damaged.
    pub fn load_checked() -> (Self, Option<String>) {
        util::load_or_default(&paths::accounts_file())
    }
    /// Saves, first taking newer logins another launcher process wrote (a desktop shortcut
    /// refreshes and saves on its own), so their fresh tokens aren't overwritten with old ones.
    pub fn save(&mut self) -> Result<()> {
        self.take_newer_logins(None)?;
        util::write_json(&paths::accounts_file(), self)
    }
    /// Takes logins newer than the ones in memory from accounts.json and, when given, from
    /// Prism Launcher's accounts.json (see `prism`). Returns whether Prism had newer ones, which
    /// accounts.json doesn't have yet.
    pub fn take_newer_logins(&mut self, prism: Option<&Path>) -> Result<bool> {
        let path = paths::accounts_file();
        if path.exists() {
            self.merge_newer(util::read_json::<AccountStore>(&path)?.accounts);
        }
        match prism {
            Some(prism) => Ok(self.merge_newer(crate::prism::logins(prism)?)),
            None => Ok(false),
        }
    }
    /// Returns whether any login was taken.
    fn merge_newer(&mut self, others: Vec<Account>) -> bool {
        let mut taken = false;
        for theirs in others {
            let Some(mine) = self.accounts.iter_mut().find(|a| a.uuid == theirs.uuid) else {
                continue;
            };
            if theirs.expires_at() > mine.expires_at() {
                mine.kind = theirs.kind;
                taken = true;
            }
        }
        taken
    }
    pub fn selected(&self) -> Option<&Account> {
        let sel = self.selected.as_deref();
        self.accounts
            .iter()
            .find(|a| Some(a.uuid.as_str()) == sel)
            .or(self.accounts.first())
    }
    /// Adds or replaces (by UUID) and selects the account.
    pub fn upsert(&mut self, acc: Account) {
        self.selected = Some(acc.uuid.clone());
        match self.accounts.iter_mut().find(|a| a.uuid == acc.uuid) {
            Some(existing) => *existing = acc,
            None => self.accounts.push(acc),
        }
    }
    pub fn remove(&mut self, uuid: &str) {
        self.accounts.retain(|a| a.uuid != uuid);
        if self.selected.as_deref() == Some(uuid) {
            self.selected = self.accounts.first().map(|a| a.uuid.clone());
        }
    }
}

// ---- Microsoft ----

const MS_TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
const MS_DEVICE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
/// Exactly what Prism Launcher asks for (launcher/minecraft/auth/steps/MSAStep.cpp). Both use the
/// same client ID and share logins; renewing a login with other scopes than it was signed in with
/// fails (AADSTS70000), and accounts signed in through Prism only agreed to these.
const SCOPE: &str = "XboxLive.SignIn XboxLive.offline_access";

#[derive(Deserialize, Clone, Debug)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    pub interval: u64,
}

impl DeviceCode {
    /// The sign-in page with the code already filled in (`otc`, as Prism Launcher uses it).
    pub fn link(&self) -> String {
        format!("{}?otc={}", self.verification_uri, self.user_code)
    }
}

#[derive(Deserialize)]
struct MsToken {
    access_token: String,
    refresh_token: String,
}

#[derive(Deserialize)]
struct MsError {
    error: String,
    #[serde(default)]
    error_description: String,
}

pub fn start_device_login(client_id: &str) -> Result<DeviceCode> {
    if client_id.trim().is_empty() {
        bail!("No Microsoft client ID set. Add one under Settings first.");
    }
    let resp = net::send(
        net::Method::Post,
        MS_DEVICE_URL,
        None,
        Body::Form(vec![
            ("client_id", client_id.trim().to_string()),
            ("scope", SCOPE.to_string()),
        ]),
    )?;
    let body = resp.text();
    if !resp.is_success() {
        let err: Option<MsError> = serde_json::from_str(&body).ok();
        let desc = err.map(|e| e.error_description).unwrap_or(body);
        if desc.contains("AADSTS700016") {
            bail!(
                "Microsoft doesn't know the client ID {}. Check it in Settings > Accounts.",
                client_id.trim()
            );
        }
        if desc.contains("AADSTS70002") || desc.contains("AADSTS7000218") {
            bail!(
                "This Azure app doesn't allow device login. Enable \"Allow public client flows\" in its Authentication settings."
            );
        }
        // Microsoft appends trace/correlation IDs; the first sentence is the useful part.
        let short = desc.split(" Trace ID").next().unwrap_or(&desc).trim();
        bail!("Microsoft rejected the login request: {short}");
    }
    Ok(serde_json::from_str(&body)?)
}

/// Polls until the user finishes signing in, then runs the rest of the chain.
pub fn finish_device_login(client_id: &str, code: &DeviceCode) -> Result<Account> {
    let mut interval = code.interval.max(1);
    let deadline = std::time::Instant::now() + Duration::from_secs(code.expires_in);
    let token = loop {
        std::thread::sleep(Duration::from_secs(interval));
        if std::time::Instant::now() > deadline {
            bail!("The login code expired. Try again.");
        }
        let resp = net::send(
            net::Method::Post,
            MS_TOKEN_URL,
            None,
            Body::Form(vec![
                (
                    "grant_type",
                    "urn:ietf:params:oauth:grant-type:device_code".to_string(),
                ),
                ("client_id", client_id.trim().to_string()),
                ("device_code", code.device_code.clone()),
            ]),
        )?;
        let body = resp.text();
        if resp.is_success() {
            break serde_json::from_str::<MsToken>(&body)?;
        }
        let err: MsError = serde_json::from_str(&body).context("unexpected token response")?;
        match err.error.as_str() {
            "authorization_pending" => {}
            "slow_down" => interval += 5,
            "authorization_declined" => bail!("Login was declined."),
            "expired_token" => bail!("The login code expired. Try again."),
            _ => bail!("{}: {}", err.error, err.error_description),
        }
    };
    minecraft_login(token.access_token, token.refresh_token)
}

pub fn refresh(client_id: &str, account: &Account) -> Result<Account> {
    let AccountKind::Microsoft { refresh_token, .. } = &account.kind else {
        return Ok(account.clone());
    };
    if let Err(e) = crate::validate::client_id(client_id) {
        bail!("The Microsoft client ID in Settings > Accounts is missing or wrong. {e}");
    }
    let resp = net::send(
        net::Method::Post,
        MS_TOKEN_URL,
        None,
        Body::Form(vec![
            ("grant_type", "refresh_token".to_string()),
            ("client_id", client_id.trim().to_string()),
            ("refresh_token", refresh_token.clone()),
            ("scope", SCOPE.to_string()),
        ]),
    )?;
    // A busy or failing Microsoft says nothing about the login: kept as an HTTP error, so it
    // counts as temporary (`net::is_temporary`) and the login is tried again later.
    if resp.status == 429 || resp.status >= 500 {
        return Err(net::HttpError { url: MS_TOKEN_URL.into(), kind: net::HttpErrorKind::Status(resp.status) }.into());
    }
    if !resp.is_success() {
        let desc = serde_json::from_slice::<MsError>(&resp.body)
            .map(|e| e.error_description)
            .map_err(|_| String::from_utf8_lossy(&resp.body).into_owned());
        // Microsoft's text is long; its error code (AADSTS...) is enough to look it up.
        let code = match &desc {
            Ok(d) => d.split(':').next().unwrap_or(d).trim().to_string(),
            Err(raw) => format!("HTTP {}: {raw}", resp.status),
        };
        bail!(
            "Microsoft no longer accepts the saved login ({code}). Sign in again with \"Add Microsoft\" in Settings > Accounts."
        );
    }
    let token: MsToken = resp.json()?;
    minecraft_login(token.access_token, token.refresh_token)
}

#[derive(Deserialize)]
struct XblResponse {
    #[serde(rename = "Token")]
    token: String,
    #[serde(rename = "DisplayClaims")]
    display_claims: XblClaims,
}

#[derive(Deserialize)]
struct XblClaims {
    xui: Vec<XblUser>,
}

#[derive(Deserialize)]
struct XblUser {
    uhs: String,
}

#[derive(Deserialize)]
struct McLogin {
    access_token: String,
    expires_in: i64,
}

#[derive(Deserialize)]
struct McProfile {
    id: String,
    name: String,
}

fn minecraft_login(ms_access: String, ms_refresh: String) -> Result<Account> {
    let xbl: XblResponse = net::post_json(
        "https://user.auth.xboxlive.com/user/authenticate",
        json!({
            "Properties": {"AuthMethod": "RPS", "SiteName": "user.auth.xboxlive.com", "RpsTicket": format!("d={ms_access}")},
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT"
        }),
    )
    .context("Xbox Live authentication failed")?;

    let resp = net::send(
        net::Method::Post,
        "https://xsts.auth.xboxlive.com/xsts/authorize",
        None,
        Body::Json(json!({
            "Properties": {"SandboxId": "RETAIL", "UserTokens": [xbl.token]},
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT"
        })),
    )?;
    if resp.status == 401 {
        let v: serde_json::Value = resp.json().unwrap_or_default();
        let msg = match v["XErr"].as_u64() {
            Some(2148916233) => {
                "This Microsoft account has no Xbox profile. Sign in once at xbox.com to create one."
            }
            Some(2148916235) => "Xbox Live is not available in your country.",
            Some(2148916236 | 2148916237) => "This account needs adult verification on xbox.com.",
            Some(2148916238) => {
                "This is a child account; it must be added to a Family by an adult."
            }
            _ => "XSTS authorization was denied.",
        };
        bail!(msg);
    }
    let xsts: XblResponse = resp.error_for_status()?.json()?;
    let uhs = &xsts
        .display_claims
        .xui
        .first()
        .context("XSTS response has no user hash")?
        .uhs;

    let mc: McLogin = net::post_json(
        "https://api.minecraftservices.com/authentication/login_with_xbox",
        json!({"identityToken": format!("XBL3.0 x={uhs};{}", xsts.token)}),
    )
    .context("Minecraft login failed. If this keeps happening, the client ID may not be approved for Minecraft.")?;

    let resp = net::send(
        net::Method::Get,
        "https://api.minecraftservices.com/minecraft/profile",
        Some(mc.access_token.clone()),
        Body::Empty,
    )?;
    if resp.status == 404 {
        bail!("This Microsoft account does not own Minecraft: Java Edition.");
    }
    let profile: McProfile = resp.error_for_status()?.json()?;

    Ok(Account {
        uuid: profile.id,
        name: profile.name,
        kind: AccountKind::Microsoft {
            refresh_token: ms_refresh,
            access_token: mc.access_token,
            expires_at: util::unix_now() + mc.expires_in,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn microsoft(uuid: &str, token: &str, expires_at: i64) -> Account {
        Account {
            uuid: uuid.into(),
            name: uuid.into(),
            kind: AccountKind::Microsoft {
                refresh_token: token.into(),
                access_token: token.into(),
                expires_at,
            },
        }
    }

    /// A login refreshed by another process wins over an older one in memory, never the reverse,
    /// and accounts only one side has are left alone.
    #[test]
    fn keeps_the_newest_login() {
        let mut mine = AccountStore {
            accounts: vec![microsoft("a", "old", 100), microsoft("b", "fresh", 300), Account::offline("Steve")],
            selected: None,
        };
        let disk = AccountStore {
            accounts: vec![microsoft("a", "new", 200), microsoft("b", "stale", 250), microsoft("c", "other", 999)],
            selected: None,
        };
        mine.merge_newer(disk.accounts);
        let tokens: Vec<&str> = mine.accounts.iter().map(|a| a.access_token()).collect();
        assert_eq!(tokens, ["new", "fresh", "0"]);
    }

    #[test]
    fn offline() {
        // Matches UUID.nameUUIDFromBytes("OfflinePlayer:Notch") on the JVM.
        assert_eq!(offline_uuid("Notch"), "b50ad385829d3141a2167e7d7539ba7f");
        assert!(valid_offline_name("Player_1"));
        assert!(!valid_offline_name("ab"));
        assert!(!valid_offline_name("has space"));
    }
}
