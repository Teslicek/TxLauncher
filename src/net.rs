use anyhow::{Context, Result, bail};
use futures::StreamExt;
use serde::de::DeserializeOwned;
use sha1::{Digest, Sha1};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;

use crate::paths;

const PARALLEL_DOWNLOADS: usize = 64;

pub fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent(format!(
                "Teslicek/{}/{}",
                paths::APP_NAME,
                paths::APP_VERSION
            ))
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(PARALLEL_DOWNLOADS)
            .build()
            .expect("http client")
    })
}

pub async fn get_json<T: DeserializeOwned>(url: &str) -> Result<T> {
    let resp = client().get(url).send().await?.error_for_status()?;
    resp.json().await.with_context(|| format!("parsing {url}"))
}

/// Fetch JSON, saving it to `cache`. Falls back to the cached copy when offline.
pub async fn get_json_cached<T: DeserializeOwned>(url: &str, cache: &Path) -> Result<T> {
    let fetched = async {
        let bytes = client()
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        let v: T = serde_json::from_slice(&bytes)?;
        if let Some(p) = cache.parent() {
            let _ = tokio::fs::create_dir_all(p).await;
        }
        let _ = tokio::fs::write(cache, &bytes).await;
        anyhow::Ok(v)
    }
    .await;
    match fetched {
        Ok(v) => Ok(v),
        Err(e) => {
            let bytes = tokio::fs::read(cache).await.map_err(|_| e)?;
            Ok(serde_json::from_slice(&bytes)?)
        }
    }
}

/// Error text for the user. Network failures are reworded ("can't reach host") instead of
/// showing reqwest's internals; everything else is the normal context chain.
pub fn describe(e: &anyhow::Error) -> String {
    let Some(re) = e.chain().find_map(|c| c.downcast_ref::<reqwest::Error>()) else {
        return format!("{e:#}");
    };
    let host = re
        .url()
        .and_then(|u| u.host_str())
        .unwrap_or("the server")
        .to_string();
    // Context added above the reqwest error, e.g. "Couldn't load Minecraft 1.21.1 (Vanilla)".
    let context: Vec<String> = e
        .chain()
        .take_while(|c| c.downcast_ref::<reqwest::Error>().is_none())
        .map(|c| c.to_string())
        .collect();
    let reason = if re.is_connect() || re.is_timeout() || re.is_request() {
        format!("can't reach {host}. Check your internet connection, firewall or proxy")
    } else if let Some(status) = re.status() {
        match status.as_u16() {
            404 => format!("{host} doesn't have it (404 Not Found)"),
            429 => format!("{host} is rate-limiting requests; try again in a minute"),
            500..=599 => format!("{host} has a problem right now ({status}); try again later"),
            _ => format!("{host} answered {status}"),
        }
    } else if re.is_decode() {
        format!("{host} sent a reply that couldn't be read")
    } else {
        re.to_string()
    };
    let text = if context.is_empty() {
        reason
    } else {
        format!("{}: {reason}", context.join(": "))
    };
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// Shared progress counter read by the UI.
#[derive(Default)]
pub struct Progress {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub stage: Mutex<String>,
}

impl Progress {
    pub fn stage(&self, s: impl Into<String>) {
        *self.stage.lock().unwrap() = s.into();
        self.done.store(0, Ordering::Relaxed);
        self.total.store(0, Ordering::Relaxed);
    }
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total.load(Ordering::Relaxed);
        (total > 0).then(|| self.done.load(Ordering::Relaxed) as f32 / total as f32)
    }
    pub fn label(&self) -> String {
        let stage = self.stage.lock().unwrap().clone();
        let total = self.total.load(Ordering::Relaxed);
        if total > 0 {
            format!("{stage} ({}/{total})", self.done.load(Ordering::Relaxed))
        } else {
            stage
        }
    }
}

#[derive(Clone, Debug)]
pub struct Dl {
    pub url: String,
    pub path: PathBuf,
    pub sha1: Option<String>,
    pub size: Option<u64>,
}

impl Dl {
    pub fn new(
        url: impl Into<String>,
        path: PathBuf,
        sha1: Option<String>,
        size: Option<u64>,
    ) -> Self {
        Self {
            url: url.into(),
            path,
            sha1,
            size,
        }
    }

    /// Without `verify`, an existing file with the right size is trusted. That keeps repeat
    /// launches to a stat() per file instead of hashing a few thousand assets.
    fn needed(&self, verify: bool) -> bool {
        let Ok(meta) = std::fs::metadata(&self.path) else {
            return true;
        };
        if let Some(size) = self.size
            && size > 0
            && meta.len() != size
        {
            return true;
        }
        if verify && let Some(sha1) = &self.sha1 {
            return crate::util::sha1_file(&self.path)
                .map(|h| !h.eq_ignore_ascii_case(sha1))
                .unwrap_or(true);
        }
        false
    }
}

pub async fn download_many(mut list: Vec<Dl>, progress: &Progress, verify: bool) -> Result<()> {
    list.sort_by(|a, b| a.path.cmp(&b.path));
    list.dedup_by(|a, b| a.path == b.path);
    let needed: Vec<Dl> = if verify {
        tokio::task::spawn_blocking(move || list.into_iter().filter(|d| d.needed(true)).collect())
            .await?
    } else {
        list.into_iter().filter(|d| d.needed(false)).collect()
    };
    progress.done.store(0, Ordering::Relaxed);
    progress.total.store(needed.len() as u64, Ordering::Relaxed);
    if needed.is_empty() {
        return Ok(());
    }

    let mut errors = Vec::new();
    let mut stream = futures::stream::iter(needed)
        .map(|d| async move {
            let r = download_one(&d).await;
            (d, r)
        })
        .buffer_unordered(PARALLEL_DOWNLOADS);
    while let Some((d, r)) = stream.next().await {
        progress.done.fetch_add(1, Ordering::Relaxed);
        if let Err(e) = r {
            errors.push(format!("{}: {e:#}", d.url));
        }
    }
    if !errors.is_empty() {
        bail!(
            "{} downloads failed:\n{}",
            errors.len(),
            errors
                .iter()
                .take(10)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    Ok(())
}

pub async fn download_one(d: &Dl) -> Result<()> {
    let mut last = None;
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(500 * attempt)).await;
        }
        match try_download(d).await {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap())
}

async fn try_download(d: &Dl) -> Result<()> {
    if let Some(parent) = d.path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let mut tmp = d.path.clone().into_os_string();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);

    let mut resp = client().get(&d.url).send().await?.error_for_status()?;
    let mut file = tokio::fs::File::create(&tmp).await?;
    let mut hasher = Sha1::new();
    while let Some(chunk) = resp.chunk().await? {
        hasher.update(&chunk);
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    drop(file);

    if let Some(expected) = &d.sha1 {
        let got = hex::encode(hasher.finalize());
        if !got.eq_ignore_ascii_case(expected) {
            let _ = tokio::fs::remove_file(&tmp).await;
            bail!("sha1 mismatch (expected {expected}, got {got})");
        }
    }
    tokio::fs::rename(&tmp, &d.path).await?;
    Ok(())
}
