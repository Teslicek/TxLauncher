//! HTTP through ureq with rustls. Only Linux development builds use this; Windows uses WinHTTP.

use std::sync::OnceLock;
use std::time::Duration;

use super::{ErrorKind, Request, TransportError};

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .user_agent(super::user_agent())
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(300)))
            // Status codes are handled by the callers, which need the body of error replies.
            .http_status_as_error(false)
            .max_idle_connections(super::PARALLEL_DOWNLOADS)
            .max_idle_connections_per_host(super::PARALLEL_DOWNLOADS)
            .build()
            .into()
    })
}

pub type Body = ureq::BodyReader<'static>;

pub fn open(req: &Request) -> Result<(u16, Body), TransportError> {
    macro_rules! with_headers {
        ($r:expr) => {{
            let mut r = $r;
            for (k, v) in &req.headers {
                r = r.header(*k, v);
            }
            r
        }};
    }
    let result = match req.method {
        super::Method::Get => with_headers!(agent().get(req.url)).call(),
        super::Method::Delete => with_headers!(agent().delete(req.url)).call(),
        super::Method::Post => with_headers!(agent().post(req.url)).send(req.body),
        super::Method::Put => with_headers!(agent().put(req.url)).send(req.body),
    };
    let resp = result.map_err(convert)?;
    let status = resp.status().as_u16();
    Ok((status, resp.into_body().into_reader()))
}

fn convert(e: ureq::Error) -> TransportError {
    let text = e.to_string();
    let stale = matches!(&e, ureq::Error::Io(io) if matches!(
        io.kind(),
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::UnexpectedEof
    ) || io.to_string().contains("Peer disconnected"));
    let kind = match e {
        ureq::Error::HostNotFound
        | ureq::Error::ConnectionFailed
        | ureq::Error::Timeout(_)
        | ureq::Error::Io(_)
        | ureq::Error::BodyStalled
        | ureq::Error::ConnectProxyFailed(_) => ErrorKind::Unreachable,
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => ErrorKind::Tls,
        _ => ErrorKind::Other,
    };
    TransportError { kind, text, stale }
}
