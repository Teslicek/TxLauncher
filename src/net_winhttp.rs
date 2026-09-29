//! HTTP through WinHTTP, the HTTP stack built into Windows. It brings the system's TLS and
//! certificate store, proxy settings (including PAC scripts), connection pooling, HTTP/2 and gzip,
//! so the launcher carries none of that itself.

use std::ffi::c_void;
use std::io::Read;
use std::sync::OnceLock;

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::*;

use super::{ErrorKind, Request, TransportError, Url};

/// A WinHTTP handle. Handles are thread-safe in synchronous mode.
struct Handle(*mut c_void);
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error() -> TransportError {
    let code = unsafe { GetLastError() };
    let (kind, name, stale) = match code {
        12002 => (ErrorKind::Unreachable, "timed out", false),
        12007 => (ErrorKind::Unreachable, "host name not found", false),
        12029 => (ErrorKind::Unreachable, "can't connect", false),
        // A pooled connection the server had already closed shows up as one of these.
        12030 => (ErrorKind::Unreachable, "connection lost", true),
        12152 => (ErrorKind::Unreachable, "invalid server response", true),
        12166 | 12167 | 12180 => (ErrorKind::Unreachable, "proxy configuration failed", false),
        12037 => (
            ErrorKind::Tls,
            "certificate has expired or isn't valid yet",
            false,
        ),
        12038 => (ErrorKind::Tls, "certificate is for another host", false),
        12044 => (
            ErrorKind::Tls,
            "server asks for a client certificate",
            false,
        ),
        12045 => (ErrorKind::Tls, "certificate authority isn't trusted", false),
        12057 => (ErrorKind::Tls, "certificate revocation check failed", false),
        12169 => (ErrorKind::Tls, "invalid certificate", false),
        12175 => (ErrorKind::Tls, "secure connection failed", false),
        12005 => (ErrorKind::Other, "invalid URL", false),
        12006 => (ErrorKind::Other, "unsupported URL scheme", false),
        _ => (ErrorKind::Other, "request failed", false),
    };
    TransportError {
        kind,
        text: format!("{name} (WinHTTP error {code})"),
        stale,
    }
}

fn set_u32(h: *mut c_void, option: u32, value: u32) -> bool {
    unsafe {
        WinHttpSetOption(
            h,
            option,
            (&value as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        ) != 0
    }
}

fn session() -> Result<&'static Handle, TransportError> {
    static SESSION: OnceLock<Option<Handle>> = OnceLock::new();
    SESSION
        .get_or_init(|| {
            let agent = wide(&super::user_agent());
            // Automatic proxy (Windows 8.1+) follows the system proxy settings and PAC scripts;
            // older systems and Wine fall back to the WinHTTP default.
            let h = [
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            ]
            .into_iter()
            .map(|access| unsafe {
                WinHttpOpen(
                    agent.as_ptr(),
                    access,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                )
            })
            .find(|h| !h.is_null())?;
            unsafe { WinHttpSetTimeouts(h, 0, 10_000, 30_000, 30_000) };
            // Optional features: an older Windows without them still works, just slower.
            // WINHTTP_DECOMPRESSION_FLAG_ALL (gzip | deflate).
            set_u32(h, WINHTTP_OPTION_DECOMPRESSION, 3);
            set_u32(
                h,
                WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL,
                WINHTTP_PROTOCOL_FLAG_HTTP2,
            );
            set_u32(
                h,
                WINHTTP_OPTION_MAX_CONNS_PER_SERVER,
                super::PARALLEL_DOWNLOADS as u32,
            );
            Some(Handle(h))
        })
        .as_ref()
        .ok_or_else(|| TransportError {
            kind: ErrorKind::Other,
            text: "WinHTTP isn't available".into(),
            stale: false,
        })
}

/// The response body, read straight from WinHTTP. Closing it returns the connection to the pool.
pub struct Body {
    request: Handle,
    _connect: Handle,
}

impl Read for Body {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut n = 0u32;
        let want = buf.len().min(u32::MAX as usize) as u32;
        let ok = unsafe { WinHttpReadData(self.request.0, buf.as_mut_ptr().cast(), want, &mut n) };
        if ok == 0 {
            return Err(std::io::Error::other(last_error().text));
        }
        Ok(n as usize)
    }
}

pub fn open(req: &Request) -> Result<(u16, Body), TransportError> {
    let url = Url::parse(req.url).ok_or_else(|| TransportError {
        kind: ErrorKind::Other,
        text: "invalid URL".into(),
        stale: false,
    })?;
    let session = session()?;
    let host = wide(&url.host);
    let connect = unsafe { WinHttpConnect(session.0, host.as_ptr(), url.port, 0) };
    if connect.is_null() {
        return Err(last_error());
    }
    let connect = Handle(connect);
    let verb = wide(if req.post { "POST" } else { "GET" });
    let path = wide(&url.path);
    let flags = if url.secure { WINHTTP_FLAG_SECURE } else { 0 };
    let request = unsafe {
        WinHttpOpenRequest(
            connect.0,
            verb.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            flags,
        )
    };
    if request.is_null() {
        return Err(last_error());
    }
    let request = Handle(request);

    let headers: String = req
        .headers
        .iter()
        .map(|(k, v)| format!("{k}: {v}\r\n"))
        .collect();
    let headers = wide(&headers);
    let body_len = u32::try_from(req.body.len()).map_err(|_| TransportError {
        kind: ErrorKind::Other,
        text: "request body too large".into(),
        stale: false,
    })?;
    let sent = unsafe {
        WinHttpSendRequest(
            request.0,
            if req.headers.is_empty() {
                std::ptr::null()
            } else {
                headers.as_ptr()
            },
            // -1: the header string is NUL-terminated.
            u32::MAX,
            if req.body.is_empty() {
                std::ptr::null()
            } else {
                req.body.as_ptr().cast()
            },
            body_len,
            body_len,
            0,
        ) != 0
            && WinHttpReceiveResponse(request.0, std::ptr::null_mut()) != 0
    };
    if !sent {
        return Err(last_error());
    }

    let mut status = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            std::ptr::null(),
            (&mut status as *mut u32).cast(),
            &mut len,
            std::ptr::null_mut(),
        ) != 0
    };
    if !ok {
        return Err(last_error());
    }
    Ok((
        status as u16,
        Body {
            request,
            _connect: connect,
        },
    ))
}
