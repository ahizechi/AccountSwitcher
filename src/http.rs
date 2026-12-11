//! One HTTP GET through WinHTTP, shared by updates (GitHub) and ranks (the Riot Client and Riot).
//! Callers keep their own list of hosts they may contact and their own wording; this only sends
//! the request and reads the answer. Redirects are never followed here.

use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;

/// How the connection is secured.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tls {
    /// HTTPS with the certificate checked as usual.
    Checked,
    /// HTTPS to 127.0.0.1, whose certificate the Riot Client signs itself. Never for another host.
    Loopback,
    /// Plain HTTP: only for a test profile's stand-in servers.
    Plain,
}

pub struct Request<'a> {
    pub host: &'a str,
    pub port: u16,
    /// The path with its query.
    pub path: &'a str,
    /// Extra headers, each ending in "\r\n".
    pub headers: &'a str,
    pub tls: Tls,
    /// The most body bytes accepted.
    pub limit: u64,
}

pub struct Response {
    pub status: u32,
    /// Where a redirect points.
    pub location: Option<String>,
    /// The body, read only for 200.
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The request couldn't be sent or answered.
    Offline,
    /// The body was larger than `limit`.
    TooBig,
    /// The body took longer than `BODY_TIME`.
    TooSlow,
}

/// The longest one answer's body may take to arrive.
const BODY_TIME: Duration = Duration::from_secs(60);

/// A buffer that may hold a token or a password, wiped however the request ends.
struct Wiped<T: Copy + Default>(Vec<T>);

impl<T: Copy + Default> Drop for Wiped<T> {
    fn drop(&mut self) {
        crate::creds::wipe(&mut self.0);
    }
}

/// Appends `bytes` to `body` without leaving a copy behind when the body moves to a bigger
/// allocation.
fn append(body: &mut Wiped<u8>, bytes: &[u8]) {
    if body.0.capacity() - body.0.len() < bytes.len() {
        let mut bigger = Vec::with_capacity((body.0.len() + bytes.len()).max(body.0.capacity() * 2));
        bigger.extend_from_slice(&body.0);
        drop(std::mem::replace(body, Wiped(bigger)));
    }
    body.0.extend_from_slice(bytes);
}

struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// A WinHTTP session: one per task, reused for each of its requests.
pub struct Session {
    handle: Handle,
}

impl Session {
    /// `agent` names the app; `proxy` uses Windows' proxy settings (off for the PC itself).
    pub fn new(agent: &str, proxy: bool) -> Result<Session, Error> {
        let access = if proxy { WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY } else { WINHTTP_ACCESS_TYPE_NO_PROXY };
        let handle = Handle(unsafe { WinHttpOpen(&HSTRING::from(agent), access, PCWSTR::null(), PCWSTR::null(), 0) });
        if handle.0.is_null() {
            return Err(Error::Offline);
        }
        unsafe { WinHttpSetTimeouts(handle.0, 10_000, 10_000, 15_000, 15_000) }.map_err(|_| Error::Offline)?;
        Ok(Session { handle })
    }

    pub fn get(&self, r: &Request) -> Result<Response, Error> {
        let conn = Handle(unsafe { WinHttpConnect(self.handle.0, &HSTRING::from(r.host), r.port, 0) });
        if conn.0.is_null() {
            return Err(Error::Offline);
        }
        let flags = if r.tls == Tls::Plain { WINHTTP_OPEN_REQUEST_FLAGS(0) } else { WINHTTP_FLAG_SECURE };
        let req = Handle(unsafe {
            WinHttpOpenRequest(
                conn.0,
                &HSTRING::from("GET"),
                &HSTRING::from(r.path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            )
        });
        if req.0.is_null() {
            return Err(Error::Offline);
        }
        let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_le_bytes();
        unsafe { WinHttpSetOption(Some(req.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&never)) }
            .map_err(|_| Error::Offline)?;
        if r.tls == Tls::Loopback {
            if r.host != "127.0.0.1" {
                return Err(Error::Offline);
            }
            let ignore = (SECURITY_FLAG_IGNORE_UNKNOWN_CA
                | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE)
                .to_le_bytes();
            unsafe { WinHttpSetOption(Some(req.0), WINHTTP_OPTION_SECURITY_FLAGS, Some(&ignore)) }
                .map_err(|_| Error::Offline)?;
        }
        // Sized up front (UTF-16 never needs more units than UTF-8 has bytes), so the token in
        // them is never left behind in a smaller buffer that was outgrown.
        let mut headers = Wiped(Vec::with_capacity(r.headers.len()));
        headers.0.extend(r.headers.encode_utf16());
        unsafe {
            WinHttpSendRequest(req.0, (!headers.0.is_empty()).then_some(&headers.0[..]), None, 0, 0, 0)
                .and_then(|_| WinHttpReceiveResponse(req.0, std::ptr::null_mut()))
        }
        .map_err(|_| Error::Offline)?;
        let mut status = 0u32;
        let mut len = 4u32;
        unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut _),
                &mut len,
                std::ptr::null_mut(),
            )
        }
        .map_err(|_| Error::Offline)?;
        let location = header(&req, WINHTTP_QUERY_LOCATION);
        if status != 200 {
            return Ok(Response { status, location, body: Vec::new() });
        }
        drop(headers);
        let deadline = Instant::now() + BODY_TIME;
        let mut body = Wiped(Vec::new());
        let mut buf = Wiped(vec![0u8; 64 * 1024]);
        loop {
            if Instant::now() > deadline {
                return Err(Error::TooSlow);
            }
            let mut read = 0u32;
            unsafe { WinHttpReadData(req.0, buf.0.as_mut_ptr() as *mut _, buf.0.len() as u32, &mut read) }
                .map_err(|_| Error::Offline)?;
            if read == 0 {
                return Ok(Response { status, location, body: std::mem::take(&mut body.0) });
            }
            if body.0.len() as u64 + read as u64 > r.limit {
                return Err(Error::TooBig);
            }
            append(&mut body, &buf.0[..read as usize]);
        }
    }
}

fn header(req: &Handle, kind: u32) -> Option<String> {
    let mut buf = [0u16; 2048];
    let mut len = (buf.len() * 2) as u32;
    unsafe {
        WinHttpQueryHeaders(
            req.0,
            kind,
            PCWSTR::null(),
            Some(buf.as_mut_ptr() as *mut _),
            &mut len,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    Some(String::from_utf16_lossy(&buf[..len as usize / 2]))
}
