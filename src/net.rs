//! HTTP: WinHTTP on Windows, ureq on the Linux development build. Everything here blocks; the
//! UI calls it from job threads (`App::spawn`) so it never waits on a socket.

use anyhow::{Context, Result, bail};
use crate::json::{self, FromJson};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::paths;

#[cfg(not(windows))]
#[path = "net_ureq.rs"]
mod backend;
#[cfg(windows)]
#[path = "net_winhttp.rs"]
mod backend;

/// Download threads; each keeps its own connection busy.
const PARALLEL_DOWNLOADS: usize = 64;
/// Upper bound for JSON/text replies (the biggest, Mojang's version manifest, is ~1 MB).
const MAX_BODY: u64 = 64 * 1024 * 1024;

fn user_agent() -> String {
    format!("Teslicek/{}/{}", paths::APP_NAME, paths::APP_VERSION)
}

/// The HTTP method of a request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
        }
    }
}

/// What the backends are asked to send.
struct Request<'a> {
    method: Method,
    url: &'a str,
    headers: Vec<(&'static str, String)>,
    body: &'a [u8],
}

/// A request that got no HTTP reply.
#[derive(Debug)]
struct TransportError {
    kind: ErrorKind,
    text: String,
    /// A reused connection the server had already closed; a GET can simply be sent again.
    stale: bool,
}

#[derive(Debug, Clone, Copy)]
enum ErrorKind {
    Unreachable,
    Tls,
    Other,
}

/// The parts of an http(s) URL a connection needs.
#[derive(Debug, PartialEq)]
#[cfg_attr(not(windows), allow(dead_code))]
struct Url {
    secure: bool,
    host: String,
    port: u16,
    /// Path and query, starting with '/'.
    path: String,
}

impl Url {
    #[cfg_attr(not(windows), allow(dead_code))]
    fn parse(url: &str) -> Option<Url> {
        let (scheme, rest) = url.split_once("://")?;
        let secure = match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => false,
            _ => return None,
        };
        let rest = rest.split('#').next().unwrap_or(rest);
        let split = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(split);
        // No user:password@ in any URL this launcher uses.
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() && !p.contains(']') => (h, p.parse().ok()?),
            _ => (authority, if secure { 443 } else { 80 }),
        };
        let path = match path {
            "" => "/".to_string(),
            p if p.starts_with('?') => format!("/{p}"),
            p => p.to_string(),
        };
        Some(Url {
            secure,
            host: host.to_string(),
            port,
            path,
        })
    }
}

/// application/x-www-form-urlencoded.
fn form_encode(fields: &[(&str, String)]) -> String {
    fn enc(s: &str, out: &mut String) {
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(b as char)
                }
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
    }
    let mut out = String::new();
    for (i, (k, v)) in fields.iter().enumerate() {
        if i > 0 {
            out.push('&');
        }
        enc(k, &mut out);
        out.push('=');
        enc(v, &mut out);
    }
    out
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
    fn transport(url: &str, e: TransportError) -> Self {
        let kind = match e.kind {
            ErrorKind::Unreachable => HttpErrorKind::Unreachable(e.text),
            ErrorKind::Tls => HttpErrorKind::Tls(e.text),
            ErrorKind::Other => HttpErrorKind::Other(e.text),
        };
        Self {
            url: url.to_string(),
            kind,
        }
    }

    /// The connection broke while the body was being read.
    fn body(url: &str, e: std::io::Error) -> Self {
        Self {
            url: url.to_string(),
            kind: HttpErrorKind::Unreachable(e.to_string()),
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
    Json(json::Value),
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

    pub fn json<T: FromJson>(&self) -> Result<T> {
        json::from_slice(&self.body)
            .with_context(|| format!("unexpected reply from {}", self.url))
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn send_blocking(method: Method, url: &str, bearer: Option<&str>, body: Body) -> Result<Response> {
    let mut headers = Vec::new();
    if let Some(t) = bearer {
        headers.push(("Authorization", format!("Bearer {t}")));
    }
    let bytes: Vec<u8> = match body {
        Body::Empty => Vec::new(),
        Body::Json(v) => {
            headers.push(("Content-Type", "application/json".into()));
            v.to_string().into_bytes()
        }
        Body::Form(fields) => {
            headers.push(("Content-Type", "application/x-www-form-urlencoded".into()));
            form_encode(&fields).into_bytes()
        }
        Body::Raw {
            content_type,
            bytes,
        } => {
            headers.push(("Content-Type", content_type));
            bytes
        }
    };
    let req = Request {
        method,
        url,
        headers,
        body: &bytes,
    };
    // GETs are retried when a kept-alive connection turns out to be closed; the pool can hold
    // several of those after a pause, so up to three tries. Anything that changes something is
    // sent once.
    let mut tries = 0;
    let (status, reader) = loop {
        tries += 1;
        match backend::open(&req) {
            Err(e) if method == Method::Get && tries < 3 && e.stale => continue,
            Err(e) => return Err(HttpError::transport(url, e).into()),
            Ok(r) => break r,
        }
    };
    let mut body = Vec::new();
    reader
        .take(MAX_BODY + 1)
        .read_to_end(&mut body)
        .map_err(|e| HttpError::body(url, e))?;
    if body.len() as u64 > MAX_BODY {
        bail!("{url}: reply is larger than {} MiB", MAX_BODY >> 20);
    }
    Ok(Response {
        status,
        body,
        url: url.to_string(),
    })
}

/// Sends a request on the blocking pool. Non-2xx replies are returned, not treated as errors.
pub fn send(
    method: Method,
    url: impl Into<String>,
    bearer: Option<String>,
    body: Body,
) -> Result<Response> {
    let url = url.into();
    send_blocking(method, &url, bearer.as_deref(), body)
}

pub fn get_json<T: FromJson>(url: &str) -> Result<T> {
    send(Method::Get, url, None, Body::Empty)?
        .error_for_status()?
        .json()
}

pub fn post_json<T: FromJson>(url: &str, value: json::Value) -> Result<T> {
    send(Method::Post, url, None, Body::Json(value))?
        .error_for_status()?
        .json()
}

/// Fetch JSON, saving it to `cache`. Falls back to the cached copy when offline.
pub fn get_json_cached<T: FromJson>(url: &str, cache: &Path) -> Result<T> {
    let fetched = (|| {
        let resp = send(Method::Get, url, None, Body::Empty)?.error_for_status()?;
        let value: T = resp.json()?;
        if let Some(p) = cache.parent() {
            let _ = std::fs::create_dir_all(p);
        }
        let _ = std::fs::write(cache, &resp.body);
        anyhow::Ok(value)
    })();
    match fetched {
        Ok(v) => Ok(v),
        Err(e) => {
            let bytes = std::fs::read(cache).map_err(|_| e)?;
            json::from_slice(&bytes)
        }
    }
}

/// Whether a failed request may well work later: a busy server (429, 5xx) or no connection.
pub fn is_temporary(e: &anyhow::Error) -> bool {
    e.chain().filter_map(|c| c.downcast_ref::<HttpError>()).any(|http| match http.kind {
        HttpErrorKind::Status(code) => code == 429 || code >= 500,
        HttpErrorKind::Unreachable(_) | HttpErrorKind::Other(_) => true,
        HttpErrorKind::Tls(_) => false,
    })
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

/// The downloads whose file is missing or wrong. Checked on several threads: a launch looks at
/// thousands of files, and "Repair" hashes all of them.
fn still_needed(list: Vec<Dl>, verify: bool) -> Vec<Dl> {
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .clamp(2, 16)
        .min(list.len().div_ceil(64).max(1));
    if threads == 1 {
        return list.into_iter().filter(|d| d.needed(verify)).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let flags: Vec<std::sync::atomic::AtomicBool> =
        list.iter().map(|_| Default::default()).collect();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                // Small batches keep threads busy when a few files are much larger than the rest.
                loop {
                    let start = next.fetch_add(16, Ordering::Relaxed);
                    if start >= list.len() {
                        break;
                    }
                    for i in start..(start + 16).min(list.len()) {
                        flags[i].store(list[i].needed(verify), Ordering::Relaxed);
                    }
                }
            });
        }
    });
    list.into_iter()
        .zip(flags)
        .filter_map(|(d, f)| f.into_inner().then_some(d))
        .collect()
}

pub fn download_many(list: Vec<Dl>, progress: &Progress, verify: bool) -> Result<()> {
    let mut needed = list;
    needed.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    needed.dedup_by(|a, b| a.path == b.path);
    let needed = still_needed(needed, verify);
    progress.done.store(0, Ordering::Relaxed);
    progress.total.store(needed.len() as u64, Ordering::Relaxed);
    if needed.is_empty() {
        return Ok(());
    }

    // A fixed set of worker threads pulling from one queue.
    let workers = needed.len().min(PARALLEL_DOWNLOADS);
    let queue = Mutex::new(needed);
    let failures = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let Some(d) = queue.lock().unwrap().pop() else {
                        break;
                    };
                    let result = download_blocking(&d);
                    progress.done.fetch_add(1, Ordering::Relaxed);
                    if let Err(e) = result {
                        failures.lock().unwrap().push(describe(&e));
                    }
                }
            });
        }
    });
    let errors = failures.into_inner().unwrap();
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

pub fn download_one(d: &Dl) -> Result<()> {
    download_blocking(d)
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

    let get = Request {
        method: Method::Get,
        url: &d.url,
        headers: Vec::new(),
        body: &[],
    };
    let (status, mut reader) = backend::open(&get).map_err(|e| HttpError::transport(&d.url, e))?;
    if !(200..300).contains(&status) {
        return Err(HttpError {
            url: d.url.clone(),
            kind: HttpErrorKind::Status(status),
        }
        .into());
    }
    let mut file = std::io::BufWriter::with_capacity(
        64 * 1024,
        std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?,
    );
    let mut hasher = crate::hash::Sha1::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| HttpError::body(&d.url, e))?;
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
        let got = crate::util::hex(&hasher.finish());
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
    use std::io::BufRead;
    use std::net::TcpListener;

    #[test]
    fn parses_urls() {
        let u = |s| Url::parse(s);
        assert_eq!(
            u("https://api.modrinth.com/v2/search?q=a b#x"),
            Some(Url {
                secure: true,
                host: "api.modrinth.com".into(),
                port: 443,
                path: "/v2/search?q=a b".into()
            })
        );
        assert_eq!(u("http://127.0.0.1:8080").unwrap().path, "/");
        assert_eq!(u("http://127.0.0.1:8080").unwrap().port, 8080);
        assert_eq!(u("HTTP://h?x=1").unwrap().path, "/?x=1");
        assert_eq!(u("ftp://h/"), None);
        assert_eq!(u("https://user:pw@h/"), None);
        assert_eq!(u("https://h:notaport/"), None);
        assert_eq!(u("https:///x"), None);
    }

    #[test]
    fn encodes_forms() {
        assert_eq!(
            form_encode(&[
                ("client_id", "a b".into()),
                ("scope", "XboxLive.signin offline_access&x=1".into())
            ]),
            "client_id=a%20b&scope=XboxLive.signin%20offline_access%26x%3D1"
        );
    }

    /// A tiny HTTP/1.1 server for the transport tests: one request per connection.
    fn server() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut r = std::io::BufReader::new(stream.try_clone().unwrap());
                    let mut line = String::new();
                    r.read_line(&mut line).unwrap();
                    let path = line.split(' ').nth(1).unwrap_or("/").to_string();
                    let mut headers = Vec::new();
                    loop {
                        let mut h = String::new();
                        r.read_line(&mut h).unwrap();
                        if h.trim().is_empty() {
                            break;
                        }
                        let (k, v) = h.split_once(':').unwrap();
                        headers.push((k.trim().to_lowercase(), v.trim().to_string()));
                    }
                    let header = |n: &str| {
                        headers
                            .iter()
                            .find(|(k, _)| k == n)
                            .map(|(_, v)| v.clone())
                            .unwrap_or_default()
                    };
                    let len: usize = header("content-length").parse().unwrap_or(0);
                    let mut body = vec![0; len];
                    r.read_exact(&mut body).unwrap();
                    let (status, extra, reply): (&str, String, Vec<u8>) = match path.as_str() {
                        "/json" => ("200 OK", String::new(), br#"{"a":1}"#.to_vec()),
                        "/missing" => ("404 Not Found", String::new(), b"nope".to_vec()),
                        "/redirect" => ("302 Found", "Location: /json\r\n".into(), Vec::new()),
                        "/echo" => (
                            "200 OK",
                            String::new(),
                            json::object([
                                ("type", header("content-type").into()),
                                ("auth", header("authorization").into()),
                                ("agent", header("user-agent").into()),
                                ("body", String::from_utf8_lossy(&body).as_ref().into()),
                            ])
                            .to_string()
                            .into_bytes(),
                        ),
                        "/gzip" if header("accept-encoding").contains("gzip") => {
                            let mut gz = flate2::write::GzEncoder::new(
                                Vec::new(),
                                flate2::Compression::fast(),
                            );
                            gz.write_all(b"compressed text").unwrap();
                            (
                                "200 OK",
                                "Content-Encoding: gzip\r\n".into(),
                                gz.finish().unwrap(),
                            )
                        }
                        "/gzip" => ("200 OK", String::new(), b"compressed text".to_vec()),
                        "/big" => ("200 OK", String::new(), big()),
                        _ => ("500 Internal Server Error", String::new(), Vec::new()),
                    };
                    let mut s = stream;
                    let _ = write!(
                        s,
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
                        reply.len()
                    );
                    let _ = s.write_all(&reply);
                });
            }
        });
        format!("http://{addr}")
    }

    fn big() -> Vec<u8> {
        (0..3_000_000u32)
            .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
            .collect()
    }

    #[test]
    fn transport() {
        let base = server();
        let v: json::Value = get_json(&format!("{base}/json")).unwrap();
        assert_eq!(v.get("a"), Some(&json::Value::Uint(1)));
        let v: json::Value = get_json(&format!("{base}/redirect")).unwrap();
        assert_eq!(v.get("a"), Some(&json::Value::Uint(1)), "redirects are followed");

        let r = send(Method::Get, format!("{base}/missing"), None, Body::Empty).unwrap();
        assert_eq!((r.status, r.text().as_str()), (404, "nope"));
        let e = get_json::<json::Value>(&format!("{base}/missing")).unwrap_err();
        assert!(describe(&e).contains("404"), "{}", describe(&e));

        let r = send(
            Method::Post,
            format!("{base}/echo"),
            Some("tok".into()),
            Body::Form(vec![("a", "x y".into()), ("b", "1&2".into())]),
        )
        .unwrap();
        let text = |v: &json::Value, name: &str| v.get(name).and_then(json::Value::as_str).unwrap().to_string();
        let v: json::Value = r.json().unwrap();
        assert_eq!(text(&v, "type"), "application/x-www-form-urlencoded");
        assert_eq!(text(&v, "auth"), "Bearer tok");
        assert_eq!(text(&v, "body"), "a=x%20y&b=1%262");
        assert!(text(&v, "agent").starts_with("Teslicek/"));
        let v: json::Value =
            post_json(&format!("{base}/echo"), json::object([("k", "v".into())])).unwrap();
        assert_eq!(text(&v, "type"), "application/json");
        assert_eq!(text(&v, "body"), r#"{"k":"v"}"#);

        let r = send(Method::Get, format!("{base}/gzip"), None, Body::Empty).unwrap();
        assert_eq!(r.text(), "compressed text");

        let dir = std::env::temp_dir().join(format!("tx-net-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let data = big();
        let sha1 = crate::util::hex(&{
            let mut h = crate::hash::Sha1::new();
            h.update(&data);
            h.finish()
        });
        let file = dir.join("a/big.bin");
        download_one(&Dl::new(
            format!("{base}/big"),
            file.clone(),
            Some(sha1),
            None,
        ))
        .unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), data);
        let bad = Dl::new(
            format!("{base}/big"),
            dir.join("bad.bin"),
            Some("00".repeat(20)),
            None,
        );
        let e = download_one(&bad).unwrap_err();
        assert!(format!("{e:#}").contains("corrupted"));
        assert!(!dir.join("bad.bin").exists() && !dir.join("bad.bin.part").exists());
        let e = download_one(&Dl::new(
            format!("{base}/missing"),
            dir.join("m"),
            None,
            None,
        ))
        .unwrap_err();
        assert!(describe(&e).contains("404"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unreachable_is_explained() {
        // Bind and drop to get a port nothing listens on.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let e = get_json::<json::Value>(&format!("http://127.0.0.1:{port}/")).unwrap_err();
        assert!(
            describe(&e).starts_with("Can't reach 127.0.0.1."),
            "{}",
            describe(&e)
        );
    }

    #[test]
    fn checks_existing_files() {
        let dir = std::env::temp_dir().join(format!("tx-need-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut list = Vec::new();
        for i in 0..300u32 {
            let data = i.to_le_bytes().repeat(i as usize % 7 + 1);
            let path = dir.join(format!("{i}"));
            let sha1 = crate::util::hex(&crate::hash::sha1(&data));
            // Every 3rd file is missing, every 5th has the wrong content (same size).
            if i % 3 != 0 {
                let mut written = data.clone();
                if i % 5 == 0 {
                    written[0] ^= 1;
                }
                std::fs::write(&path, written).unwrap();
            }
            list.push(Dl::new(
                "http://x",
                path,
                Some(sha1),
                Some(data.len() as u64),
            ));
        }
        let expect = |verify: bool| -> Vec<PathBuf> {
            list.iter()
                .filter(|d| d.needed(verify))
                .map(|d| d.path.clone())
                .collect()
        };
        for verify in [false, true] {
            let got: Vec<PathBuf> = still_needed(list.clone(), verify)
                .into_iter()
                .map(|d| d.path)
                .collect();
            assert_eq!(got, expect(verify), "verify={verify}");
        }
        assert_eq!(still_needed(list.clone(), false).len(), 100);
        // 100 missing, plus the 40 wrong ones that exist (multiples of 5 but not of 3).
        assert_eq!(still_needed(list, true).len(), 140);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Time for the launch check over asset-like files, one thread vs several.
    /// cargo test --release launch_check_speed -- --ignored --nocapture
    #[test]
    #[ignore]
    fn launch_check_speed() {
        let dir = std::env::temp_dir().join(format!("tx-needspeed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let data = vec![7u8; 150_000];
        let sha1 = crate::util::hex(&crate::hash::sha1(&data));
        let list: Vec<Dl> = (0..4000)
            .map(|i| {
                let path = dir.join(format!("{i}"));
                std::fs::write(&path, &data).unwrap();
                Dl::new(
                    "http://x",
                    path,
                    Some(sha1.clone()),
                    Some(data.len() as u64),
                )
            })
            .collect();
        for verify in [false, true] {
            let t = std::time::Instant::now();
            let serial = list.iter().filter(|d| d.needed(verify)).count();
            let one = t.elapsed();
            let t = std::time::Instant::now();
            let parallel = still_needed(list.clone(), verify).len();
            let many = t.elapsed();
            assert_eq!((serial, parallel), (0, 0));
            println!("verify={verify}: one thread {one:?}, parallel {many:?}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Needs internet access; run with --ignored.
    #[test]
    #[ignore]
    fn real_https() {
        let r = send(
            Method::Get,
            "https://raw.githubusercontent.com/rust-lang/rust/master/README.md",
            None,
            Body::Empty,
        )
        .unwrap();
        assert_eq!(r.status, 200);
        assert!(r.text().contains("Rust"));
    }

    #[test]
    fn temporary_failures() {
        let http = |kind| anyhow::Error::from(HttpError { url: "https://api.minecraftservices.com/x".into(), kind });
        assert!(is_temporary(&http(HttpErrorKind::Status(429)).context("Minecraft login failed")));
        assert!(is_temporary(&http(HttpErrorKind::Status(503))));
        assert!(is_temporary(&http(HttpErrorKind::Unreachable("x".into()))));
        assert!(!is_temporary(&http(HttpErrorKind::Status(401))));
        assert!(!is_temporary(&anyhow::anyhow!("Microsoft no longer accepts the saved login")));
    }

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
