//! HTTP on top of ureq (blocking, one shared connection pool). Calls run on tokio's blocking
//! thread pool so the async callers and the UI never wait on a socket.

use anyhow::{Context, Result, bail};
use serde::de::DeserializeOwned;
use sha1::{Digest, Sha1};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::paths;

/// HTTP/1.1 does one request per connection at a time, so parallelism comes from connections.
const PARALLEL_DOWNLOADS: usize = 64;
/// Upper bound for JSON/text replies (the biggest, Mojang's version manifest, is ~1 MB).
const MAX_BODY: u64 = 64 * 1024 * 1024;

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        let config = ureq::Agent::config_builder()
            .user_agent(format!(
                "Teslicek/{}/{}",
                paths::APP_NAME,
                paths::APP_VERSION
            ))
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(300)))
            // Status codes are handled by the callers, which need the body of error replies.
            .http_status_as_error(false)
            .max_idle_connections(PARALLEL_DOWNLOADS)
            .max_idle_connections_per_host(PARALLEL_DOWNLOADS);
        // Windows: SChannel with the system certificate store, like browsers use, so antivirus
        // HTTPS scanning and company proxies keep working.
        #[cfg(windows)]
        let config = config.tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        );
        config.build().into()
    })
}

/// A failed request, kept separate so `describe` can explain it in plain words.
#[derive(Debug)]
pub struct HttpError {
    pub url: String,
    pub kind: HttpErrorKind,
}

#[derive(Debug)]
pub enum HttpErrorKind {
    Status(u16),
    Unreachable(String),
    /// TLS handshake failed: wrong clock, antivirus HTTPS scanning, or an intercepting proxy.
    Tls(String),
    Other(String),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            HttpErrorKind::Status(code) => write!(f, "{} answered HTTP {code}", self.url),
            HttpErrorKind::Unreachable(e) | HttpErrorKind::Tls(e) | HttpErrorKind::Other(e) => {
                write!(f, "{}: {e}", self.url)
            }
        }
    }
}

impl std::error::Error for HttpError {}

impl HttpError {
    fn from_ureq(url: &str, e: ureq::Error) -> Self {
        let text = e.to_string();
        let kind = match e {
            ureq::Error::StatusCode(code) => HttpErrorKind::Status(code),
            ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::Timeout(_)
            | ureq::Error::Io(_)
            | ureq::Error::BodyStalled
            | ureq::Error::ConnectProxyFailed(_) => HttpErrorKind::Unreachable(text),
            ureq::Error::Tls(_) => HttpErrorKind::Tls(text),
            #[cfg(not(windows))]
            ureq::Error::Rustls(_) => HttpErrorKind::Tls(text),
            // SChannel failures come through as generic errors; recognise them by their text.
            _ if ["certificate", "tls", "ssl", "schannel"]
                .iter()
                .any(|w| text.to_lowercase().contains(w)) =>
            {
                HttpErrorKind::Tls(text)
            }
            _ => HttpErrorKind::Other(text),
        };
        Self {
            url: url.to_string(),
            kind,
        }
    }

    fn host(&self) -> &str {
        let rest = self
            .url
            .split_once("://")
            .map_or(self.url.as_str(), |(_, r)| r);
        rest.split(['/', '?', ':']).next().unwrap_or(rest)
    }
}

pub enum Body {
    Empty,
    Json(serde_json::Value),
    Form(Vec<(&'static str, String)>),
    Raw {
        content_type: String,
        bytes: Vec<u8>,
    },
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    url: String,
}

impl Response {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn error_for_status(self) -> Result<Self> {
        if self.is_success() {
            Ok(self)
        } else {
            Err(HttpError {
                url: self.url,
                kind: HttpErrorKind::Status(self.status),
            }
            .into())
        }
    }

    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body)
            .with_context(|| format!("unexpected reply from {}", self.url))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// True for errors from reusing a pooled connection the server had already closed.
fn stale_connection(e: &ureq::Error) -> bool {
    match e {
        ureq::Error::Io(io) => {
            matches!(
                io.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionAborted
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
            ) || io.to_string().contains("Peer disconnected")
        }
        _ => false,
    }
}

fn send_blocking(post: bool, url: &str, bearer: Option<&str>, body: Body) -> Result<Response> {
    // GETs are retried when a kept-alive connection turns out to be closed; the pool can hold
    // several of those after a pause, so up to three tries. POSTs are sent once.
    let mut tries = 0;
    loop {
        tries += 1;
        match send_once(post, url, bearer, &body) {
            Err(e) if !post && tries < 3 && stale_connection(&e) => continue,
            Err(e) => return Err(HttpError::from_ureq(url, e).into()),
            Ok((status, body)) => {
                return Ok(Response {
                    status,
                    body,
                    url: url.to_string(),
                });
            }
        }
    }
}

fn send_once(
    post: bool,
    url: &str,
    bearer: Option<&str>,
    body: &Body,
) -> Result<(u16, Vec<u8>), ureq::Error> {
    let auth = bearer.map(|t| format!("Bearer {t}"));
    let result = if post {
        let mut req = agent().post(url);
        if let Some(a) = &auth {
            req = req.header("Authorization", a);
        }
        match body {
            Body::Json(v) => req
                .header("Content-Type", "application/json")
                .send(v.to_string().as_bytes()),
            Body::Form(fields) => req.send_form(fields.iter().map(|(k, v)| (*k, v.as_str()))),
            Body::Raw {
                content_type,
                bytes,
            } => req.header("Content-Type", content_type).send(&bytes[..]),
            Body::Empty => req.send_empty(),
        }
    } else {
        let mut req = agent().get(url);
        if let Some(a) = &auth {
            req = req.header("Authorization", a);
        }
        req.call()
    };
    let mut resp = result?;
    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .with_config()
        .limit(MAX_BODY)
        .read_to_vec()?;
    Ok((status, body))
}

/// Sends a request on the blocking pool. Non-2xx replies are returned, not treated as errors.
pub async fn send(
    post: bool,
    url: impl Into<String>,
    bearer: Option<String>,
    body: Body,
) -> Result<Response> {
    let url = url.into();
    tokio::task::spawn_blocking(move || send_blocking(post, &url, bearer.as_deref(), body)).await?
}

pub async fn get_json<T: DeserializeOwned>(url: &str) -> Result<T> {
    send(false, url, None, Body::Empty)
        .await?
        .error_for_status()?
        .json()
}

pub async fn post_json<T: DeserializeOwned>(url: &str, value: serde_json::Value) -> Result<T> {
    send(true, url, None, Body::Json(value))
        .await?
        .error_for_status()?
        .json()
}

/// Fetch JSON, saving it to `cache`. Falls back to the cached copy when offline.
pub async fn get_json_cached<T: DeserializeOwned>(url: &str, cache: &Path) -> Result<T> {
    let fetched = async {
        let resp = send(false, url, None, Body::Empty)
            .await?
            .error_for_status()?;
        let value: T = resp.json()?;
        if let Some(p) = cache.parent() {
            let _ = tokio::fs::create_dir_all(p).await;
        }
        let _ = tokio::fs::write(cache, &resp.body).await;
        anyhow::Ok(value)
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
/// showing HTTP internals; everything else is the normal context chain.
pub fn describe(e: &anyhow::Error) -> String {
    let text = match e.chain().find_map(|c| c.downcast_ref::<HttpError>()) {
        None => format!("{e:#}"),
        Some(http) => {
            let host = http.host();
            let reason = match &http.kind {
                HttpErrorKind::Unreachable(_) => {
                    format!("can't reach {host}. Check your internet connection, firewall or proxy")
                }
                HttpErrorKind::Tls(_) => format!(
                    "couldn't make a secure connection to {host}. Check the PC's date and time, and any antivirus HTTPS scanning or proxy"
                ),
                HttpErrorKind::Status(404) => format!("{host} doesn't have it (404 Not Found)"),
                HttpErrorKind::Status(429) => {
                    format!("{host} is rate-limiting requests; try again in a minute")
                }
                HttpErrorKind::Status(code @ 500..=599) => {
                    format!("{host} has a problem right now (HTTP {code}); try again later")
                }
                HttpErrorKind::Status(code) => format!("{host} answered HTTP {code}"),
                HttpErrorKind::Other(msg) => format!("request to {host} failed: {msg}"),
            };
            // Context added above the HTTP error, e.g. "Couldn't load Minecraft 1.21.1 (Vanilla)".
            let context: Vec<String> = e
                .chain()
                .take_while(|c| c.downcast_ref::<HttpError>().is_none())
                .map(|c| c.to_string())
                .collect();
            if context.is_empty() {
                reason
            } else {
                format!("{}: {reason}", context.join(": "))
            }
        }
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
    /// Shared with the download workers.
    pub done: Arc<AtomicU64>,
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

pub async fn download_many(list: Vec<Dl>, progress: &Progress, verify: bool) -> Result<()> {
    // Deduping and the existence check touch the disk once per file, so they run off the
    // async threads too.
    let needed = tokio::task::spawn_blocking(move || {
        let mut list = list;
        list.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        list.dedup_by(|a, b| a.path == b.path);
        list.retain(|d| d.needed(verify));
        list
    })
    .await?;
    progress.done.store(0, Ordering::Relaxed);
    progress.total.store(needed.len() as u64, Ordering::Relaxed);
    if needed.is_empty() {
        return Ok(());
    }

    // A fixed pool of blocking workers pulling from one queue.
    let workers = needed.len().min(PARALLEL_DOWNLOADS);
    let queue = Arc::new(Mutex::new(needed));
    let failures = Arc::new(Mutex::new(Vec::new()));
    let mut pool = tokio::task::JoinSet::new();
    for _ in 0..workers {
        let (queue, failures, done) = (queue.clone(), failures.clone(), progress.done.clone());
        pool.spawn_blocking(move || {
            loop {
                let Some(d) = queue.lock().unwrap().pop() else {
                    break;
                };
                let result = download_blocking(&d);
                done.fetch_add(1, Ordering::Relaxed);
                if let Err(e) = result {
                    failures.lock().unwrap().push(describe(&e));
                }
            }
        });
    }
    while pool.join_next().await.is_some() {}
    let errors = std::mem::take(&mut *failures.lock().unwrap());
    if !errors.is_empty() {
        let shown: Vec<&str> = errors.iter().take(5).map(String::as_str).collect();
        bail!(
            "{} of {} downloads failed:\n{}",
            errors.len(),
            progress.total.load(Ordering::Relaxed),
            shown.join("\n")
        );
    }
    Ok(())
}

pub async fn download_one(d: &Dl) -> Result<()> {
    let d = d.clone();
    tokio::task::spawn_blocking(move || download_blocking(&d)).await?
}

fn download_blocking(d: &Dl) -> Result<()> {
    let mut last = None;
    for attempt in 0..3u64 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(500 * attempt));
        }
        match try_download(d) {
            Ok(()) => return Ok(()),
            // A missing file won't appear on retry.
            Err(e)
                if matches!(
                    e.downcast_ref::<HttpError>(),
                    Some(HttpError {
                        kind: HttpErrorKind::Status(404),
                        ..
                    })
                ) =>
            {
                return Err(e);
            }
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap())
}

fn try_download(d: &Dl) -> Result<()> {
    if let Some(parent) = d.path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    let mut tmp = d.path.clone().into_os_string();
    tmp.push(".part");
    let tmp = PathBuf::from(tmp);

    let mut resp = agent()
        .get(&d.url)
        .call()
        .map_err(|e| HttpError::from_ureq(&d.url, e))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(HttpError {
            url: d.url.clone(),
            kind: HttpErrorKind::Status(status),
        }
        .into());
    }
    let mut reader = resp.body_mut().as_reader();
    let mut file = std::io::BufWriter::with_capacity(
        64 * 1024,
        std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?,
    );
    let mut hasher = Sha1::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| HttpError {
            url: d.url.clone(),
            kind: HttpErrorKind::Unreachable(e.to_string()),
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n])
            .with_context(|| format!("writing {}", tmp.display()))?;
    }
    file.flush()?;
    drop(file);

    if let Some(expected) = &d.sha1 {
        let got = crate::util::hex(&hasher.finalize());
        if !got.eq_ignore_ascii_case(expected) {
            let _ = std::fs::remove_file(&tmp);
            bail!(
                "{}: download was corrupted (sha1 {got}, expected {expected})",
                d.url
            );
        }
    }
    std::fs::rename(&tmp, &d.path).with_context(|| format!("saving {}", d.path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_http_errors() {
        let e: anyhow::Error = HttpError {
            url: "https://api.modrinth.com/v2/x".into(),
            kind: HttpErrorKind::Status(404),
        }
        .into();
        let e = e.context("Couldn't load mods");
        assert_eq!(
            describe(&e),
            "Couldn't load mods: api.modrinth.com doesn't have it (404 Not Found)"
        );
        let e: anyhow::Error = HttpError {
            url: "https://piston-meta.mojang.com:443/a".into(),
            kind: HttpErrorKind::Unreachable("x".into()),
        }
        .into();
        assert!(describe(&e).starts_with("Can't reach piston-meta.mojang.com."));
    }
}
