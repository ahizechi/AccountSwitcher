//! Where the Riot Client and the Riot games are installed, and which processes belong to them.

use std::path::{Path, PathBuf};

use crate::creds::wipe;
use crate::{json, profile};

/// Written by the Riot installer; `rc_default` is the client every product uses. Riot's records
/// live in Windows' ProgramData folder; the client and games can be on any drive.
pub fn installs_json() -> PathBuf {
    profile::riot_data().join("RiotClientInstalls.json")
}

/// One folder per installed product and patchline (`valorant.live`, `league_of_legends.live`…),
/// each with a `*.product_settings.yaml` naming its install folder and shortcut.
fn metadata_dir() -> PathBuf {
    profile::riot_data().join("Metadata")
}

/// Executable names of the Riot Client (current Electron UI plus the older CEF UI names).
pub const CLIENT_EXES: &[&str] =
    &["RiotClientServices.exe", "Riot Client.exe", "RiotClientUx.exe", "RiotClientUxRender.exe"];
/// The UI process that owns the sign-in window.
pub const CLIENT_UI_EXES: &[&str] = &["Riot Client.exe", "RiotClientUx.exe"];
/// Game executables recognised even when Riot's records don't list the game's folder.
pub const KNOWN_GAME_EXES: &[(&str, &str)] = &[
    ("VALORANT-Win64-Shipping.exe", "Valorant"),
    ("VALORANT.exe", "Valorant"),
    ("LeagueClient.exe", "League of Legends"),
    ("LeagueClientUx.exe", "League of Legends"),
    ("LeagueClientUxRender.exe", "League of Legends"),
    ("League of Legends.exe", "League of Legends"),
    ("LoR.exe", "Legends of Runeterra"),
];

/// An installed Riot game: its name and the folder every one of its processes runs from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub name: String,
    pub dir: PathBuf,
}

/// Games the client can open after sign-in: (short label, name, product id). VALORANT's id is
/// from its desktop shortcut (5 Dec 2026); League's and TFT's follow Riot's naming but haven't been
/// checked against a shortcut.
pub const LAUNCH_TARGETS: &[(&str, &str, &str)] = &[
    ("VAL", "Valorant", "valorant.live"),
    ("LOL", "League of Legends", "league_of_legends.live"),
    ("TFT", "Teamfight Tactics", "teamfighttactics.live"),
];

/// The Riot Client arguments that open the game `id` (`valorant.live`) once someone is signed in,
/// as the game's own desktop shortcut passes them. None for an id that isn't `product.patchline`
/// in plain lowercase letters, digits, `_` and `-`.
pub fn launch_args(id: &str) -> Option<[String; 2]> {
    let (product, patchline) = id.rsplit_once('.')?;
    let plain = |s: &str| {
        !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
    };
    (plain(product) && plain(patchline))
        .then(|| [format!("--launch-product={product}"), format!("--launch-patchline={patchline}")])
}

/// Deceive's names for the games it can open (its `LaunchGame` values, v1.18.0), by Riot product.
const DECEIVE_GAMES: &[(&str, &str)] =
    &[("valorant", "VALORANT"), ("league_of_legends", "LoL"), ("teamfighttactics", "TeamfightTactics")];

/// The arguments that make Deceive start the Riot Client and then open the game `launch`
/// (`valorant.live`), or the client alone for None. None for a game Deceive can't open.
pub fn deceive_args(launch: Option<&str>) -> Option<Vec<String>> {
    let Some(id) = launch else { return Some(vec!["RiotClient".into()]) };
    launch_args(id)?;
    let (product, patchline) = id.rsplit_once('.')?;
    let game = DECEIVE_GAMES.iter().find(|(p, _)| *p == product)?.1;
    Some(vec![game.into(), "--game-patchline".into(), patchline.into()])
}

/// Every installed Riot game, from Riot's product records. The Riot Client itself is not a game.
pub fn installed_games() -> Vec<Game> {
    let mut games: Vec<Game> = Vec::new();
    let Ok(products) = std::fs::read_dir(metadata_dir()) else { return games };
    let protected: Vec<PathBuf> =
        ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "USERPROFILE", "LOCALAPPDATA", "APPDATA"]
            .iter()
            .filter_map(|v| std::env::var_os(v).map(PathBuf::from))
            .collect();
    for product in products.flatten() {
        let id = product.file_name().to_string_lossy().to_string();
        let Ok(files) = std::fs::read_dir(product.path()) else { continue };
        for f in files.flatten() {
            if !f.file_name().to_string_lossy().ends_with(".product_settings.yaml") {
                continue;
            }
            let Ok(yaml) = std::fs::read_to_string(f.path()) else { continue };
            if let Some(g) = parse_product_settings(&yaml, &id) {
                // A game folder must never contain the Riot Client, or closing the game would
                // close the client too.
                if is_game_folder(&g.dir, &protected)
                    && !games.iter().any(|e| e.dir == g.dir)
                    && !g.dir.join("RiotClientServices.exe").exists()
                {
                    games.push(g);
                }
            }
        }
    }
    games
}

/// Every process inside a game's folder counts as that game and is closed when switching, so the
/// folder must be specific: at least two folders below a drive (`C:\Riot Games\VALORANT`), and
/// never one that is or holds Windows, Program Files or the user's profile.
fn is_game_folder(dir: &Path, protected: &[PathBuf]) -> bool {
    let depth = dir.components().filter(|c| matches!(c, std::path::Component::Normal(_))).count();
    let lower = |p: &Path| p.to_string_lossy().trim_end_matches('\\').to_lowercase();
    let d = lower(dir);
    depth >= 2
        && !protected.iter().any(|p| {
            let p = lower(p);
            p == d || p.starts_with(&format!("{d}\\"))
        })
}

/// Reads `product_install_full_path` and `shortcut_name` from a product_settings.yaml found in the
/// Metadata folder `id`. The game's name is the shortcut name without `.lnk`, or else the install
/// folder's name (skipping a patchline folder such as `live`); a PBE install says so.
fn parse_product_settings(yaml: &str, id: &str) -> Option<Game> {
    let value = |key: &str| {
        yaml.lines().find_map(|l| {
            let rest = l.trim_start().strip_prefix(key)?.trim_start().strip_prefix(':')?.trim();
            if rest.starts_with('"') { json::string_at(rest) } else { Some(rest.to_string()) }.filter(|v| !v.is_empty())
        })
    };
    let dir = value("product_install_full_path")?.replace('/', "\\");
    let dir = PathBuf::from(dir.trim_end_matches('\\'));
    let name = value("shortcut_name")
        .map(|s| s.trim_end_matches(".lnk").to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| folder_name(&dir))?;
    // Written as the panel writes it, not in Riot's capitals.
    let name = name.replacen("VALORANT", "Valorant", 1);
    let name =
        if id.to_ascii_lowercase().ends_with(".pbe") && !name.contains("PBE") { format!("{name} PBE") } else { name };
    Some(Game { name, dir })
}

fn folder_name(dir: &Path) -> Option<String> {
    dir.components()
        .rev()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .find(|c| !["live", "pbe"].contains(&c.to_ascii_lowercase().as_str()) && !c.ends_with(':') && c != "\\")
}

/// `RiotClientServices.exe` from RiotClientInstalls.json (`rc_default`, else `rc_live`), or None
/// if the file is missing or malformed, has no client entry or names a file that doesn't exist.
pub fn client_path() -> Option<PathBuf> {
    let doc = json::parse(&std::fs::read_to_string(installs_json()).ok()?)?;
    let path = ["rc_default", "rc_live"].iter().find_map(|k| doc.get(k)?.str().filter(|s| !s.is_empty()))?;
    let p = PathBuf::from(path.replace('/', "\\"));
    p.is_file().then_some(p)
}

/// The Riot Client folder, which every Riot Client process lives under.
pub fn client_dir(exe: &Path) -> Option<PathBuf> {
    exe.parent().map(Path::to_path_buf)
}

/// The session the Riot Client saved for "Stay signed in" could not be removed.
#[derive(Debug)]
pub struct SavedSessionStuck;

/// Removes the session the Riot Client saved for "Stay signed in", so its next start shows the
/// sign-in screen instead of signing straight back in to the last account. Only call it while the
/// client is closed: a running client keeps the session in memory and writes it back.
///
/// Client v144 (checked 11 Dec 2026) keeps it under `psl:` → `authorization:` in its private
/// settings, and restores it on start even after being ended. Only that entry goes; the rest,
/// such as the device id Riot uses to recognise this PC, is kept byte for byte. Ok(false) when
/// there was no saved session (or no file); a file that is there but can't be read is stuck.
pub fn forget_saved_session() -> Result<bool, SavedSessionStuck> {
    let Some(path) = profile::riot_private_settings() else { return Ok(false) };
    // The file holds sign-in tokens: both copies are wiped however this ends.
    let mut text = match std::fs::read(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(SavedSessionStuck),
    };
    let kept = without_saved_session(&text);
    wipe(&mut text);
    let Some(mut kept) = kept else { return Ok(false) };
    let written = replace_file(&path, &kept);
    wipe(&mut kept);
    written.map(|_| true).map_err(|_| SavedSessionStuck)
}

/// Writes `bytes` beside `path`, then moves them over it, so the client never finds half a file.
fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut temp = path.as_os_str().to_owned();
    temp.push(".accountswitcher");
    let temp = PathBuf::from(temp);
    let done = std::fs::File::create(&temp)
        .and_then(|mut f| f.write_all(bytes).and_then(|_| f.sync_all()))
        .and_then(|_| std::fs::rename(&temp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

/// `yaml` without `psl:` → `authorization:` (and without `psl:` itself if nothing else is left
/// under it), or None when there is no such entry. The client writes block-style YAML: a key at
/// column 0, its children indented below it.
fn without_saved_session(yaml: &[u8]) -> Option<Vec<u8>> {
    // A byte-order mark, if any, is kept but not read as part of the first key.
    let bom = if yaml.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    let lines: Vec<&[u8]> = yaml[bom..].split_inclusive(|b| *b == b'\n').collect();
    let blank = |l: &[u8]| l.iter().all(u8::is_ascii_whitespace);
    let indent = |l: &[u8]| l.iter().take_while(|b| **b == b' ').count();
    let key = |l: &[u8], name: &[u8]| {
        let t = l.trim_ascii();
        t.strip_prefix(name).is_some_and(|rest| rest.first() == Some(&b':'))
    };
    let psl = lines.iter().position(|l| indent(l) == 0 && key(l, b"psl"))?;
    let end = (psl + 1..lines.len()).find(|&i| !blank(lines[i]) && indent(lines[i]) == 0).unwrap_or(lines.len());
    let child = (psl + 1..end).find(|&i| !blank(lines[i])).map(|i| indent(lines[i]))?;
    let auth = (psl + 1..end).find(|&i| indent(lines[i]) == child && key(lines[i], b"authorization"))?;
    let auth_end = (auth + 1..end).find(|&i| !blank(lines[i]) && indent(lines[i]) <= child).unwrap_or(end);
    let others = (psl + 1..end).any(|i| !(auth..auth_end).contains(&i) && !blank(lines[i]));
    let gone = if others { auth..auth_end } else { psl..end };
    // Sized once, so no partial copy of the file is left behind unwiped by a reallocation.
    let mut kept = Vec::with_capacity(yaml.len());
    kept.extend_from_slice(&yaml[..bom]);
    for (_, l) in lines.iter().enumerate().filter(|(i, _)| !gone.contains(i)) {
        kept.extend_from_slice(l);
    }
    Some(kept)
}
