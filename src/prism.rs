//! Keeps Microsoft logins shared with Prism Launcher in step. Both launchers sign in with the
//! same client ID, so an account in both has one chain of refresh tokens: whichever launcher
//! refreshes gets the new token, and the other's copy may stop working. So the newest login
//! wins in both directions: TxLauncher takes Prism's when it is newer, and writes its own back
//! into Prism's accounts.json while Prism isn't running (Prism would overwrite the file).

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::path::{Path, PathBuf};

use crate::accounts::{Account, AccountKind};
use crate::config::Config;

/// Prism's accounts.json: the folder set in the settings, else Prism's usual data folder.
pub fn accounts_file(cfg: &Config) -> Option<PathBuf> {
    let dir = match &cfg.prism_dir {
        Some(dir) => dir.clone(),
        None => crate::paths::data_dir()?.join("PrismLauncher"),
    };
    Some(dir.join("accounts.json")).filter(|p| p.is_file())
}

/// Whether Prism Launcher is open.
pub fn running() -> Result<bool> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new(crate::util::system32().join("tasklist.exe"));
        c.args(["/FI", "IMAGENAME eq prismlauncher.exe", "/FO", "CSV", "/NH"]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("pgrep");
        c.args(["-x", "prismlauncher"]);
        c
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = crate::util::output_with_timeout(cmd, std::time::Duration::from_secs(10))
        .context("couldn't check whether Prism Launcher is running")?;
    Ok(String::from_utf8_lossy(&out.stdout).to_lowercase().contains("prismlauncher"))
}

fn read(path: &Path) -> Result<Value> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes).with_context(|| format!("parsing {}", path.display()))
}

/// Prism's Microsoft accounts as TxLauncher accounts (Minecraft token and refresh token).
pub fn logins(path: &Path) -> Result<Vec<Account>> {
    let root = read(path)?;
    let list = root["accounts"]
        .as_array()
        .with_context(|| format!("{} has no account list", path.display()))?;
    Ok(list.iter().filter_map(login).collect())
}

fn login(entry: &Value) -> Option<Account> {
    if entry["type"].as_str() != Some("MSA") {
        return None;
    }
    Some(Account {
        uuid: entry["profile"]["id"].as_str()?.to_string(),
        name: entry["profile"]["name"].as_str()?.to_string(),
        kind: AccountKind::Microsoft {
            refresh_token: entry["msa"]["refresh_token"].as_str()?.to_string(),
            access_token: entry["ygg"]["token"].as_str()?.to_string(),
            expires_at: entry["ygg"]["exp"].as_i64()?,
        },
    })
}

/// Hands freshly refreshed logins to Prism, unless it is open: it keeps its accounts in memory
/// and would write its older ones over them.
pub fn share(path: &Path, accounts: &[Account]) -> Result<()> {
    if !running()? {
        write_logins(path, accounts)?;
    }
    Ok(())
}

/// One write to Prism's file at a time: each reads the file, changes it and writes it back, so two
/// at once (two accounts refreshed together) would lose one's change.
static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Writes these logins into Prism's file where they are newer than Prism's. Prism must not be
/// running. Returns how many were written.
pub fn write_logins(path: &Path, accounts: &[Account]) -> Result<usize> {
    let _one_at_a_time = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let mut root = read(path)?;
    let Some(list) = root["accounts"].as_array_mut() else {
        bail!("{} has no account list", path.display());
    };
    let mut written = 0;
    for entry in list.iter_mut() {
        let Some(theirs) = login(entry) else {
            continue;
        };
        let Some(ours) = accounts.iter().find(|a| a.uuid == theirs.uuid) else {
            continue;
        };
        let AccountKind::Microsoft { refresh_token, access_token, expires_at } = &ours.kind else {
            continue;
        };
        if *expires_at <= theirs.expires_at() {
            continue;
        }
        entry["msa"]["refresh_token"] = refresh_token.as_str().into();
        entry["ygg"]["token"] = access_token.as_str().into();
        entry["ygg"]["exp"] = (*expires_at).into();
        // Minecraft tokens last a day.
        entry["ygg"]["iat"] = (*expires_at - 86_400).into();
        written += 1;
    }
    if written > 0 {
        crate::util::write_atomic(path, &serde_json::to_vec_pretty(&root)?)?;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prism_entry(id: &str, refresh: &str, token: &str, exp: i64) -> Value {
        serde_json::json!({
            "type": "MSA",
            "active": true,
            "msa-client-id": "c36a9fb6-4f2a-41ff-90bd-ae7cc92031eb",
            "msa": { "refresh_token": refresh, "token": "ms", "iat": 1, "exp": 2 },
            "ygg": { "token": token, "iat": exp - 86_400, "exp": exp },
            "profile": { "id": id, "name": id.to_uppercase(), "skin": { "url": "keep me" } }
        })
    }

    #[test]
    fn reads_and_writes_prism_logins() {
        let dir = std::env::temp_dir().join(format!("tx-prism-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.json");
        let file = serde_json::json!({
            "formatVersion": 3,
            "accounts": [
                prism_entry("a", "ra", "ta", 1000),
                prism_entry("b", "rb", "tb", 5000),
                { "type": "Offline", "profile": { "id": "c", "name": "C" } }
            ]
        });
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();

        let found = logins(&path).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].name, "B");
        assert_eq!(found[1].access_token(), "tb");

        let newer_a = Account {
            uuid: "a".into(),
            name: "A".into(),
            kind: AccountKind::Microsoft {
                refresh_token: "ra2".into(),
                access_token: "ta2".into(),
                expires_at: 2000,
            },
        };
        let mut older_b = newer_a.clone();
        older_b.uuid = "b".into();
        assert_eq!(write_logins(&path, &[newer_a, older_b]).unwrap(), 1);

        let after = read(&path).unwrap();
        assert_eq!(after["accounts"][0]["msa"]["refresh_token"], "ra2");
        assert_eq!(after["accounts"][0]["ygg"]["exp"], 2000);
        assert_eq!(after["accounts"][0]["profile"]["skin"]["url"], "keep me");
        assert_eq!(after["accounts"][1]["ygg"]["token"], "tb");
        assert_eq!(after["accounts"][2]["type"], "Offline");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
