//! Updates from this app's GitHub releases.
//!
//! Every 10 minutes the installed copy asks github.com which release is the latest (where the
//! "latest release" page redirects to, which costs nothing against the API's limits). Only when
//! that is newer does it read the release from the API and its `SHA256SUMS.txt`, which must carry a
//! valid signature from the release key built in here. The list may name a minimum version
//! (`signed_minimum`); only a copy older than that installs the release by itself. Clicking the
//! version in Settings installs any newer release. Installing means downloading the executable,
//! checking it against the signed list and the size and digest GitHub reports, checking its
//! version, and swapping it in beside the running copy, which restarts into it once nobody is
//! using it.
//!
//! Only `api.github.com`, `github.com` and GitHub's download hosts are contacted, over HTTPS, with
//! every redirect followed by hand and checked against that list. Nothing about the user is sent.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::Security::Cryptography::{
    BCryptCloseAlgorithmProvider, BCryptDestroyKey, BCryptHash, BCryptImportKeyPair, BCryptOpenAlgorithmProvider,
    BCryptVerifySignature, BCRYPT_ALG_HANDLE, BCRYPT_ECCPUBLIC_BLOB, BCRYPT_ECDSA_P256_ALGORITHM, BCRYPT_FLAGS,
    BCRYPT_KEY_HANDLE, BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS, BCRYPT_SHA256_ALG_HANDLE,
};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, MoveFileExW, VerQueryValueW, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, VS_FIXEDFILEINFO,
};

use crate::{json, profile};

pub const REPOSITORY: &str = "ahizechi/AccountSwitcher";
/// Public keys allowed to sign releases: BCRYPT_ECCPUBLIC_BLOBs (P-256), base64. The private key
/// stays on the maintainer's PC (scripts/new-release-key.ps1). 0.1.0 trusted an earlier key; 0.1.1
/// is the last release signed with it.
const RELEASE_KEYS: &[&str] =
    &["RUNTMSAAAAB5gEHjc8TXM9Nil1+vIRu6Ss7GPkI7qhIdD0dcooGG5G8Vflo5xZtEd3dIzdiIEHtllDJ2eK/YeAoqGcYjmrGl"];
const MAX_EXE: u64 = 32 * 1024 * 1024;
const MAX_SUMS: u64 = 64 * 1024;
const MAX_SIGNATURE: u64 = 1024;
/// How often the installed copy asks which release is the latest: the longest a mandatory release
/// takes to arrive.
pub const CHECK_EVERY: Duration = Duration::from_secs(10 * 60);
/// How a release's `SHA256SUMS.txt` names the version every older copy must update from, followed
/// by that version (`scripts/release.ps1 -Mandatory`). Zeros stand where a hash would be, so copies
/// that predate it still read the list.
pub const MINIMUM_LINE: &str = "0000000000000000000000000000000000000000000000000000000000000000 *minimum-version ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u16, pub u16, pub u16);

impl Version {
    /// `1.2.3` or `v1.2.3`; no leading zeros, nothing after.
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.strip_prefix('v').unwrap_or(text);
        let mut parts = text.split('.');
        let mut part = || -> Option<u16> {
            let p = parts.next()?;
            let plain = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && (p == "0" || !p.starts_with('0'));
            plain.then(|| p.parse().ok()).flatten()
        };
        let v = Version(part()?, part()?, part()?);
        parts.next().is_none().then_some(v)
    }

    pub fn current() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo.toml's version is MAJOR.MINOR.PATCH")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// GitHub's release description was malformed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

/// A newer release with everything needed to install it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    pub page: String,
    exe: Asset,
    sums: Asset,
    signature: Asset,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Asset {
    name: String,
    url: String,
    size: u64,
    /// GitHub's SHA-256 of the file, lower-case hex (the executable only).
    sha256: Option<String>,
}

/// The release file for `version`.
pub fn exe_name(version: Version) -> String {
    format!("AccountSwitcher-{version}.exe")
}

fn hex_digest(text: &str) -> Option<String> {
    let hex = text.strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
}

/// Reads GitHub's description of the latest release. Ok(None) when it is not newer than
/// `current`, is a draft or pre-release, or lacks the signed files; Err when it is malformed.
pub fn parse_release(text: &str, current: Version) -> Result<Option<Release>, Malformed> {
    let root = json::parse(text).ok_or(Malformed)?;
    let tag = root.get("tag_name").and_then(|v| v.str()).ok_or(Malformed)?;
    let draft = root.get("draft").and_then(|v| v.bool()).ok_or(Malformed)?;
    let pre = root.get("prerelease").and_then(|v| v.bool()).ok_or(Malformed)?;
    let page = root.get("html_url").and_then(|v| v.str()).ok_or(Malformed)?;
    let assets = root.get("assets").ok_or(Malformed)?.array();
    let version = Version::parse(tag).ok_or(Malformed)?;
    if page != format!("https://github.com/{REPOSITORY}/releases/tag/{tag}") {
        return Err(Malformed);
    }
    if draft || pre || version <= current {
        return Ok(None);
    }
    let base = format!("https://github.com/{REPOSITORY}/releases/download/{tag}/");
    // Each file must be listed exactly once, uploaded, at its exact address and within its limit.
    let find = |name: &str, limit: u64, digest: bool| -> Option<Asset> {
        let mut found = assets.iter().filter(|a| a.get("name").and_then(|n| n.str()) == Some(name));
        let a = found.next()?;
        if found.next().is_some() || a.get("state")?.str()? != "uploaded" {
            return None;
        }
        let url = a.get("browser_download_url")?.str()?;
        let size = a.get("size")?.u64()?;
        if url != format!("{base}{name}") || size == 0 || size > limit {
            return None;
        }
        let sha256 = if digest { Some(hex_digest(a.get("digest")?.str()?)?) } else { None };
        Some(Asset { name: name.to_string(), url: url.to_string(), size, sha256 })
    };
    let release = (|| {
        Some(Release {
            version,
            page: page.to_string(),
            exe: find(&exe_name(version), MAX_EXE, true)?,
            sums: find("SHA256SUMS.txt", MAX_SUMS, false)?,
            signature: find("SHA256SUMS.txt.sig", MAX_SIGNATURE, false)?,
        })
    })();
    Ok(release)
}

/// The hash `sums` lists for `name`: lines of 64 hex digits, a space, a space or `*`, then the
/// file name. The name must be listed exactly once and every line must be well formed.
pub fn signed_hash(sums: &str, name: &str) -> Option<String> {
    let mut hit = None;
    for line in sums.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.is_empty()) {
        let b = line.as_bytes();
        if b.len() < 67
            || b[64] != b' '
            || !(b[65] == b' ' || b[65] == b'*')
            || !b[..64].iter().all(u8::is_ascii_hexdigit)
        {
            return None;
        }
        if &line[66..] == name {
            if hit.is_some() {
                return None;
            }
            hit = Some(line[..64].to_ascii_lowercase());
        }
    }
    hit
}

/// The minimum version a signed list names, if any. Several, or one that isn't a version, name none.
pub fn signed_minimum(sums: &str) -> Option<Version> {
    let mut named = sums.lines().filter_map(|l| l.trim_end_matches('\r').strip_prefix(MINIMUM_LINE));
    let first = named.next()?;
    if named.next().is_some() {
        return None;
    }
    Version::parse(first)
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let text = text.trim().as_bytes();
    if text.is_empty() || !text.len().is_multiple_of(4) {
        return None;
    }
    let pad = text.iter().rev().take_while(|&&c| c == b'=').count();
    if pad > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 4 * 3);
    let (mut buf, mut bits) = (0u32, 0);
    for &c in &text[..text.len() - pad] {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

pub fn sha256(data: &[u8]) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }.ok().ok()?;
    Some(out)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// True when `signature` (base64 of a 64-byte P1363 ECDSA signature) signs `data` with `key`.
pub fn verify_signature(data: &[u8], signature: &str, key: &str) -> bool {
    let (Some(key), Some(sig)) = (base64(key), base64(signature)) else { return false };
    // BCRYPT_ECCKEY_BLOB: "ECS1" (P-256 public), key length 32, then X and Y.
    if key.len() != 72 || key[..8] != [0x45, 0x43, 0x53, 0x31, 32, 0, 0, 0] || sig.len() != 64 {
        return false;
    }
    let Some(digest) = sha256(data) else { return false };
    unsafe {
        let mut alg = BCRYPT_ALG_HANDLE::default();
        if BCryptOpenAlgorithmProvider(
            &mut alg,
            BCRYPT_ECDSA_P256_ALGORITHM,
            None,
            BCRYPT_OPEN_ALGORITHM_PROVIDER_FLAGS(0),
        )
        .is_err()
        {
            return false;
        }
        let mut handle = BCRYPT_KEY_HANDLE::default();
        let ok = BCryptImportKeyPair(alg, None, BCRYPT_ECCPUBLIC_BLOB, &mut handle, &key, 0).is_ok()
            && BCryptVerifySignature(handle, None, &digest, &sig, BCRYPT_FLAGS(0)).is_ok();
        if !handle.is_invalid() {
            let _ = BCryptDestroyKey(handle);
        }
        let _ = BCryptCloseAlgorithmProvider(alg, 0);
        ok
    }
}

fn trusted_keys() -> Vec<String> {
    let mut keys: Vec<String> = RELEASE_KEYS.iter().map(|k| k.to_string()).collect();
    keys.extend(profile::update_test_key());
    keys
}

// ---- HTTPS -----------------------------------------------------------------------------------

/// Hosts a request may go to. A URL must start with one of these exactly.
const ALLOWED: &[&str] = &[
    "https://api.github.com/",
    "https://github.com/",
    "https://release-assets.githubusercontent.com/",
    "https://objects.githubusercontent.com/",
];

/// (host, path with query) for an allowed URL.
fn split_url(url: &str) -> Option<(&str, &str)> {
    if url.bytes().any(|b| b <= b' ' || b == b'#' || b == b'\\' || b >= 0x7F) {
        return None;
    }
    let prefix = ALLOWED.iter().find(|p| url.starts_with(**p))?;
    let host = &prefix["https://".len()..prefix.len() - 1];
    Some((host, &url[prefix.len() - 1..]))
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

enum Got {
    Body(Vec<u8>),
    Status(u32),
    /// Where a redirect points (only when asked not to follow it).
    Redirect(String),
}

/// GET `url` and up to `limit` bytes of its body, following up to five redirects, each one
/// checked against the allowed hosts.
fn https_get(url: &str, limit: u64, accept_json: bool, follow: bool) -> Result<Got, String> {
    let offline = || "Couldn't reach GitHub. Check your internet connection and try again.".to_string();
    let deadline = Instant::now() + Duration::from_secs(60);
    let agent = HSTRING::from(format!("AccountSwitcher/{}", Version::current()));
    let session =
        Handle(unsafe { WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0) });
    if session.0.is_null() {
        return Err(offline());
    }
    unsafe { WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 15_000) }.map_err(|_| offline())?;
    let mut url = url.to_string();
    for _ in 0..=5 {
        let (host, path) = split_url(&url).ok_or("The update address isn't one AccountSwitcher trusts.")?;
        let conn = Handle(unsafe { WinHttpConnect(session.0, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0) });
        if conn.0.is_null() {
            return Err(offline());
        }
        let req = Handle(unsafe {
            WinHttpOpenRequest(
                conn.0,
                &HSTRING::from("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        });
        if req.0.is_null() {
            return Err(offline());
        }
        let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_le_bytes();
        unsafe { WinHttpSetOption(Some(req.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&never)) }
            .map_err(|_| offline())?;
        let headers: Vec<u16> = if accept_json {
            "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n".encode_utf16().collect()
        } else {
            Vec::new()
        };
        unsafe {
            WinHttpSendRequest(req.0, (!headers.is_empty()).then_some(&headers[..]), None, 0, 0, 0)
                .and_then(|_| WinHttpReceiveResponse(req.0, std::ptr::null_mut()))
        }
        .map_err(|_| offline())?;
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
        .map_err(|_| offline())?;
        match status {
            301 | 302 | 303 | 307 | 308 => {
                url = header(&req, WINHTTP_QUERY_LOCATION).ok_or_else(offline)?;
                if !follow {
                    return Ok(Got::Redirect(url));
                }
                continue;
            }
            200 => {}
            other => return Ok(Got::Status(other)),
        }
        let mut body = Vec::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if Instant::now() > deadline {
                return Err("The download took too long. Try again later.".into());
            }
            let mut read = 0u32;
            unsafe { WinHttpReadData(req.0, buf.as_mut_ptr() as *mut _, buf.len() as u32, &mut read) }
                .map_err(|_| offline())?;
            if read == 0 {
                return Ok(Got::Body(body));
            }
            if body.len() as u64 + read as u64 > limit {
                return Err("GitHub sent more than expected, so the update was stopped.".into());
            }
            body.extend_from_slice(&buf[..read as usize]);
        }
    }
    Err("GitHub redirected too many times. Try again later.".into())
}

/// A test feed stands in for GitHub: `latest.json` for the release description and the files
/// themselves, by name.
fn feed_get(feed: &Path, url: &str, limit: u64) -> Result<Got, String> {
    if url == format!("https://github.com/{REPOSITORY}/releases/latest") {
        let Ok(text) = std::fs::read_to_string(feed.join("latest.json")) else { return Ok(Got::Status(404)) };
        let tag = json::parse(&text).and_then(|r| r.get("tag_name")?.str().map(str::to_string));
        let tag = tag.ok_or("The test feed's latest.json has no tag_name.")?;
        return Ok(Got::Redirect(format!("https://github.com/{REPOSITORY}/releases/tag/{tag}")));
    }
    let name = if url == format!("https://api.github.com/repos/{REPOSITORY}/releases/latest") {
        "latest.json".to_string()
    } else {
        let base = format!("https://github.com/{REPOSITORY}/releases/download/");
        let rest = url.strip_prefix(&base).ok_or("not a release file")?;
        rest.rsplit('/').next().unwrap_or_default().to_string()
    };
    match std::fs::read(feed.join(&name)) {
        Ok(b) if b.len() as u64 <= limit => Ok(Got::Body(b)),
        Ok(_) => Err("GitHub sent more than expected, so the update was stopped.".into()),
        Err(_) => Ok(Got::Status(404)),
    }
}

fn get(url: &str, limit: u64, accept_json: bool) -> Result<Got, String> {
    match profile::update_feed() {
        Some(feed) => feed_get(&feed, url, limit),
        None => https_get(url, limit, accept_json, true),
    }
}

/// GET a GitHub API address and up to `limit` bytes of its answer, by the same checked route as
/// updates. Err with nothing to show the user when it can't be read.
pub(crate) fn github_api(url: &str, limit: u64) -> Result<Vec<u8>, ()> {
    match https_get(url, limit, true, true) {
        Ok(Got::Body(b)) => Ok(b),
        _ => Err(()),
    }
}

/// The latest release's version, from where GitHub's "latest release" page redirects. This asks
/// github.com, not the API, whose limit for anonymous callers (60 requests an hour per internet
/// address, even for unchanged answers) regular checks from several PCs on one connection would use up.
/// None when there is no release yet.
pub fn latest_version() -> Result<Option<Version>, String> {
    let url = format!("https://github.com/{REPOSITORY}/releases/latest");
    let got = match profile::update_feed() {
        Some(feed) => feed_get(&feed, &url, 0)?,
        None => https_get(&url, 0, false, false)?,
    };
    match got {
        Got::Redirect(to) => {
            let tag = to.strip_prefix(&format!("https://github.com/{REPOSITORY}/releases/tag/"));
            Ok(tag.and_then(Version::parse))
        }
        Got::Status(404) => Ok(None),
        _ => Err("GitHub couldn't say whether there's an update. Try again later.".into()),
    }
}

/// Asks GitHub for the latest release. Ok(None) when there is nothing newer to install.
pub fn check(after: Version) -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPOSITORY}/releases/latest");
    match get(&url, 1024 * 1024, true)? {
        Got::Status(404) => Ok(None),
        Got::Status(403 | 429) => Err("GitHub is limiting update checks just now. Try again later.".into()),
        Got::Status(_) | Got::Redirect(_) => {
            Err("GitHub couldn't say whether there's an update. Try again later.".into())
        }
        Got::Body(b) => {
            let text = String::from_utf8(b).map_err(|_| Malformed).and_then(|t| parse_release(&t, after));
            text.map_err(|_| "GitHub's update information couldn't be read. Try again later.".into())
        }
    }
}

fn fetch(asset: &Asset) -> Result<Vec<u8>, String> {
    match get(&asset.url, asset.size, false)? {
        Got::Body(b) if b.len() as u64 == asset.size => Ok(b),
        Got::Body(_) => Err("The update download was incomplete. Try again.".into()),
        Got::Status(_) | Got::Redirect(_) => Err("GitHub couldn't provide the update. Try again later.".into()),
    }
}

fn unverified() -> String {
    "The update couldn't be verified, so it wasn't installed.".to_string()
}

/// The release's `SHA256SUMS.txt`, once its signature matches a trusted key.
pub fn signed_sums(release: &Release) -> Result<String, String> {
    let sums = fetch(&release.sums)?;
    let signature = String::from_utf8(fetch(&release.signature)?).map_err(|_| unverified())?;
    if !trusted_keys().iter().any(|k| verify_signature(&sums, &signature, k)) {
        return Err(unverified());
    }
    String::from_utf8(sums).map_err(|_| unverified())
}

/// Downloads the release's executable and returns it once it matches `sums` (from `signed_sums`)
/// and GitHub's digest.
pub fn download(release: &Release, sums: &str) -> Result<Vec<u8>, String> {
    let listed = signed_hash(sums, &release.exe.name).ok_or_else(unverified)?;
    if release.exe.sha256.as_deref() != Some(listed.as_str()) {
        return Err(unverified());
    }
    let exe = fetch(&release.exe)?;
    if sha256(&exe).map(|h| hex(&h)).as_deref() != Some(listed.as_str()) {
        return Err(unverified());
    }
    Ok(exe)
}

/// The file version in an executable's version resource.
pub fn file_version(path: &Path) -> Option<Version> {
    let path = HSTRING::from(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 || size > 1024 * 1024 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr() as *mut _).ok()?;
        let mut info: *mut VS_FIXEDFILEINFO = std::ptr::null_mut();
        let mut len = 0u32;
        let found =
            VerQueryValueW(data.as_ptr() as *const _, &HSTRING::from("\\"), &mut info as *mut _ as *mut _, &mut len);
        if !found.as_bool() || info.is_null() || (len as usize) < std::mem::size_of::<VS_FIXEDFILEINFO>() {
            return None;
        }
        let i = &*info;
        Some(Version((i.dwFileVersionMS >> 16) as u16, i.dwFileVersionMS as u16, (i.dwFileVersionLS >> 16) as u16))
    }
}

fn rename(from: &Path, to: &Path) -> bool {
    unsafe {
        MoveFileExW(
            &HSTRING::from(from.as_os_str()),
            &HSTRING::from(to.as_os_str()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .is_ok()
}

/// The names used beside `exe` while replacing it.
pub fn side_files(exe: &Path) -> (PathBuf, PathBuf) {
    (exe.with_extension("exe.new"), exe.with_extension("exe.old"))
}

/// Puts `bytes` (a verified release of `version`) in place of `exe`. The running copy is renamed
/// aside, since Windows lets a running program be renamed but not replaced; the next start
/// removes it. On any failure `exe` is left as it was.
pub fn replace(exe: &Path, bytes: &[u8], version: Version) -> Result<(), String> {
    let failed = || "The update couldn't be installed. Your current version was kept.".to_string();
    let (new, old) = side_files(exe);
    let _ = std::fs::remove_file(&new);
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&new).map_err(|_| failed())?;
        f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|_| failed())?;
    }
    if file_version(&new) != Some(version) {
        let _ = std::fs::remove_file(&new);
        return Err("The update didn't contain the expected version, so it wasn't installed.".into());
    }
    // A first install has nothing to set aside.
    if exe.exists() && !rename(exe, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(failed());
    }
    if !rename(&new, exe) {
        rename(&old, exe);
        let _ = std::fs::remove_file(&new);
        return Err(failed());
    }
    Ok(())
}
