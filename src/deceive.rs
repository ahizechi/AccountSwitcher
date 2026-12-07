//! Deceive, the separate program that starts the Riot Client with its chat pointed at a proxy that
//! shows the player as offline.
//!
//! AccountSwitcher only ever starts a copy it checked itself. When the player chooses Deceive, the
//! file must name Deceive as its product and match, byte for byte, a `Deceive.exe` that Deceive's
//! own GitHub releases list (by the SHA-256 digest GitHub reports for each file). Those bytes are
//! then copied into the app's own folder in the user's profile, which other Windows accounts can't
//! change, and that copy is what runs. Every switch checks the copy again, holding it open so it
//! can't be changed or replaced until Deceive has started.

use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use windows::core::HSTRING;
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, FILE_SHARE_READ,
};

use crate::{json, profile, update};

/// Deceive's release list on GitHub (it has far fewer than 100 releases).
const RELEASES: &str = "https://api.github.com/repos/molenzwiebel/Deceive/releases?per_page=100";
/// The most the release list may be (it is about 130 KB).
const MAX_RELEASES: u64 = 2 * 1024 * 1024;
/// The most a Deceive program may be (1.18.0 is 1.8 MB).
const MAX_EXE: u64 = 64 * 1024 * 1024;

pub const NOT_DECEIVE: &str = "That isn't Deceive. Choose Deceive.exe.";
pub const NOT_OFFICIAL: &str =
    "That isn't an official Deceive release, or it's too old to check. Download the latest Deceive from its GitHub \
    page and choose that.";
pub const OFFLINE: &str = "Couldn't check Deceive with GitHub. Check your internet connection, or try again later.";
pub const NOT_SAVED: &str = "Couldn't keep a copy of Deceive. Try again.";

/// Deceive as the player chose it: AccountSwitcher's own copy and its SHA-256, lower-case hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub exe: PathBuf,
    pub sha256: String,
}

/// Why the copy can't be started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unusable {
    Missing,
    Changed,
}

/// The copy, held open so nobody can change, replace or delete it until it has been started.
pub struct Held(#[allow(dead_code)] File);

/// Checks the program the player chose and keeps a copy of it. Asks GitHub, so it runs on a
/// worker thread; GitHub's list downloads while the file is read and hashed.
pub fn adopt(chosen: &Path) -> Result<Chosen, String> {
    let (local, official) = std::thread::scope(|s| {
        let official = s.spawn(official_digests);
        (read_deceive(chosen), official.join().unwrap_or_else(|_| Err(OFFLINE.into())))
    });
    let (name, bytes, sha256) = local.ok_or(NOT_DECEIVE)?;
    if !official?.contains(&sha256) {
        return Err(NOT_OFFICIAL.into());
    }
    // The bytes just checked are the ones copied, so nothing can change in between.
    let home = profile::data_dir().ok_or(NOT_SAVED)?.join("Deceive");
    let folder = home.join(&sha256[..16]);
    let exe = folder.join(name);
    if verify(&exe, &sha256).is_err() {
        std::fs::create_dir_all(&folder).map_err(|_| NOT_SAVED)?;
        let part = folder.join("Deceive.exe.part");
        let written = File::create(&part).and_then(|mut f| f.write_all(&bytes).and_then(|_| f.sync_all()));
        if written.is_err() || std::fs::rename(&part, &exe).is_err() {
            let _ = std::fs::remove_file(&part);
            return Err(NOT_SAVED.into());
        }
        verify(&exe, &sha256).map_err(|_| NOT_SAVED)?;
    }
    // Copies of other versions go; one still running stays until next time.
    if let Ok(entries) = std::fs::read_dir(&home) {
        for e in entries.flatten() {
            if e.path() != folder {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }
    let exe = exe.to_str().ok_or(NOT_SAVED)?.into();
    Ok(Chosen { exe, sha256 })
}

/// Opens AccountSwitcher's copy of Deceive so it can't be changed, and checks it is still the
/// program that was chosen. Keep the result until Deceive has started.
pub fn verify(exe: &Path, sha256: &str) -> Result<Held, Unusable> {
    // Others may read the file (Windows does, to start it) but not write, rename or delete it.
    let mut file = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(exe).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Unusable::Missing
        } else {
            Unusable::Changed
        }
    })?;
    let mut bytes = Vec::new();
    let size = file.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
    if size > MAX_EXE || file.read_to_end(&mut bytes).is_err() {
        return Err(Unusable::Changed);
    }
    let found = update::sha256(&bytes).map(|h| update::hex(&h));
    if found.as_deref() != Some(sha256) {
        return Err(Unusable::Changed);
    }
    Ok(Held(file))
}

/// The chosen file's name, bytes and SHA-256 (lower-case hex), when it is a Deceive program.
fn read_deceive(chosen: &Path) -> Option<(&std::ffi::OsStr, Vec<u8>, String)> {
    let is_program = chosen.is_absolute()
        && chosen.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        && chosen.is_file()
        && is_deceive_product(chosen);
    let name = chosen.file_name().filter(|_| is_program)?;
    let bytes = read_limited(chosen)?;
    let sha256 = update::hex(&update::sha256(&bytes)?);
    Some((name, bytes, sha256))
}

fn read_limited(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_EXE + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_EXE).then_some(bytes)
}

/// The SHA-256 of every `Deceive.exe` in Deceive's published releases, lower-case hex. Releases
/// from before GitHub recorded digests aren't included.
pub fn official_digests() -> Result<Vec<String>, String> {
    let body = match profile::deceive_releases() {
        Some(file) => std::fs::read(file).map_err(|_| OFFLINE)?,
        None => update::github_api(RELEASES, MAX_RELEASES).map_err(|_| OFFLINE)?,
    };
    let text = String::from_utf8(body).map_err(|_| OFFLINE)?;
    let releases = json::parse(&text).ok_or(OFFLINE)?;
    let mut out = Vec::new();
    for r in releases.array() {
        let published = r.get("draft").and_then(|v| v.bool()) == Some(false)
            && r.get("prerelease").and_then(|v| v.bool()) == Some(false);
        if !published {
            continue;
        }
        for a in r.get("assets").map(|a| a.array()).unwrap_or_default() {
            let named = a.get("name").and_then(|v| v.str()).is_some_and(|n| n.eq_ignore_ascii_case("Deceive.exe"));
            let uploaded = a.get("state").and_then(|v| v.str()) == Some("uploaded");
            let digest = a.get("digest").and_then(|v| v.str()).and_then(|d| d.strip_prefix("sha256:"));
            if let Some(hex) = digest.filter(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())) {
                if named && uploaded {
                    out.push(hex.to_ascii_lowercase());
                }
            }
        }
    }
    if releases.array().is_empty() {
        return Err(OFFLINE.into());
    }
    Ok(out)
}

/// The program's version information gives "Deceive" as its product name, in any of its languages.
fn is_deceive_product(exe: &Path) -> bool {
    let path = HSTRING::from(exe.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 || size > 1024 * 1024 {
            return false;
        }
        // u32s keep the block aligned for the u16 text read from it.
        let mut data = vec![0u32; (size as usize).div_ceil(4)];
        if GetFileVersionInfoW(&path, None, size, data.as_mut_ptr() as *mut _).is_err() {
            return false;
        }
        let block = data.as_ptr() as *const std::ffi::c_void;
        // `units` turns the length Windows reports into u16s: bytes for the translation table,
        // characters (counting the NUL) for text.
        let query = |key: &str, units: fn(u32) -> usize| -> Option<&[u16]> {
            let mut value: *mut u16 = std::ptr::null_mut();
            let mut len = 0u32;
            let found = VerQueryValueW(block, &HSTRING::from(key), &mut value as *mut _ as *mut _, &mut len);
            (found.as_bool() && !value.is_null()).then(|| std::slice::from_raw_parts(value, units(len)))
        };
        // Language and code page pairs, then each one's product name.
        let Some(table) = query("\\VarFileInfo\\Translation", |bytes| bytes as usize / 2) else { return false };
        table.as_chunks::<2>().0.iter().any(|[language, code_page]| {
            let key = format!("\\StringFileInfo\\{language:04x}{code_page:04x}\\ProductName");
            query(&key, |chars| chars as usize).is_some_and(|name| {
                String::from_utf16_lossy(name).trim_end_matches('\0').trim().eq_ignore_ascii_case("Deceive")
            })
        })
    }
}
