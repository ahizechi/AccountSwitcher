//! Each saved account's VALORANT, League of Legends and TFT ranks, read through the Riot and League
//! clients running on this PC.
//!
//! While someone is signed in, the client's local API (its port and password are in its lockfile)
//! hands out that player's tokens and player id (PUUID). With them, Riot's player-data host
//! (`pd.<shard>.a.pvp.net`) gives the competitive history of any player id, so one signed-in
//! account reads the rank of every saved account whose id is known. An account's id is learned
//! the first time it signs in through the app. These are the hosts the game itself uses; Riot
//! doesn't document them for other programs, so a failure here is always quiet.
//!
//! Tokens and the lockfile password stay in memory, are never shown or logged, go only to
//! 127.0.0.1 and Riot's `pd`/`shared` hosts for the player's shard, and are wiped when dropped.
//! What is kept, per account in the registry: the player id, its shard and the VALORANT rank; and
//! apart, its League region and League and TFT ranks.

use std::time::Duration;

use crate::creds::wipe;
use crate::http::{self, Tls};
use crate::{json, prefs, procs, profile, riot};

/// The registry subkey (under the settings key) holding one record per account, named by the
/// account's nickname in lower case.
const KEY: &str = "Ranks";
/// The shards Riot's player data lives on.
const SHARDS: &[&str] = &["na", "eu", "ap", "kr", "pbe"];
/// What the game sends as `X-Riot-ClientPlatform`: base64 of a fixed description of a Windows PC.
const CLIENT_PLATFORM: &str = "ew0KCSJwbGF0Zm9ybVR5cGUiOiAiUEMiLA0KCSJwbGF0Zm9ybU9TIjogIldpbmRvd3MiLA0KCSJwbGF0Zm9ybU9TVmVyc2lvbiI6ICIxMC4wLjE5MDQyLjEuMjU2LjY0Yml0IiwNCgkicGxhdGZvcm1DaGlwc2V0IjogIlVua25vd24iDQp9";
const MAX_ANSWER: u64 = 1024 * 1024;
const MAX_LOG: u64 = 64 * 1024 * 1024;
/// How often the post-switch wait asks whether someone is signed in yet.
const POLL: Duration = Duration::from_secs(5);

/// Competitive tiers by number, as Riot numbers them (1 and 2 are unused).
const TIERS: &[&str] = &[
    "Unranked",
    "",
    "",
    "Iron 1",
    "Iron 2",
    "Iron 3",
    "Bronze 1",
    "Bronze 2",
    "Bronze 3",
    "Silver 1",
    "Silver 2",
    "Silver 3",
    "Gold 1",
    "Gold 2",
    "Gold 3",
    "Platinum 1",
    "Platinum 2",
    "Platinum 3",
    "Diamond 1",
    "Diamond 2",
    "Diamond 3",
    "Ascendant 1",
    "Ascendant 2",
    "Ascendant 3",
    "Immortal 1",
    "Immortal 2",
    "Immortal 3",
    "Radiant",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rank {
    /// Riot's tier number; 0 is unranked.
    pub tier: u32,
    /// Rank rating within the tier.
    pub rr: u32,
}

impl Rank {
    /// "45 RR", shown beside the rank's icon; None when unranked.
    pub fn rr_label(&self) -> Option<String> {
        (self.tier > 0).then(|| format!("{} RR", self.rr))
    }

    /// As a screen reader says it: "Gold 2, 45 RR", or "Unranked". None for a tier this app
    /// doesn't know.
    pub fn spoken(&self) -> Option<String> {
        let name = TIERS.get(self.tier as usize).filter(|n| !n.is_empty())?;
        Some(match self.rr_label() {
            Some(rr) => format!("{name}, {rr}"),
            None => name.to_string(),
        })
    }
}

/// What an account row shows of a rank: an icon (a VALORANT tier, or `LEAGUE_ICONS` plus a League
/// tier), the line under the name, and what a screen reader hears. Unranked has no icon or line,
/// but is still spoken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Badge {
    pub icon: Option<u32>,
    pub label: Option<String>,
    pub spoken: Option<String>,
}

impl Rank {
    pub fn badge(&self) -> Badge {
        Badge { icon: (self.tier > 0).then_some(self.tier), label: self.rr_label(), spoken: self.spoken() }
    }
}

/// League of Legends' and TFT's tiers, as the League client names them (0 is unranked).
const LEAGUE_TIERS: &[&str] = &[
    "Unranked",
    "Iron",
    "Bronze",
    "Silver",
    "Gold",
    "Platinum",
    "Emerald",
    "Diamond",
    "Master",
    "Grandmaster",
    "Challenger",
];
/// The first tier with no divisions.
const MASTER: u32 = 8;
/// League icons are numbered from here, after VALORANT's tiers: `LEAGUE_ICONS + tier`.
pub const LEAGUE_ICONS: u32 = 100;

/// A League of Legends or TFT rank.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ladder {
    /// 1 (Iron) to 10 (Challenger); 0 is unranked.
    pub tier: u32,
    /// 1 (I) to 4 (IV); 0 from Master up.
    pub division: u32,
    /// League points.
    pub lp: u32,
}

impl Ladder {
    const UNRANKED: Ladder = Ladder { tier: 0, division: 0, lp: 0 };

    /// One queue of the League client's ranked stats: `tier` "GOLD", `division` "II",
    /// `leaguePoints` 45. No tier (placements, never played) is unranked.
    fn from_queue(q: &json::Value) -> Option<Ladder> {
        let tier = q.get("tier").and_then(json::Value::str).unwrap_or("");
        if ["", "NONE", "UNRANKED"].iter().any(|u| u.eq_ignore_ascii_case(tier)) {
            return Some(Ladder::UNRANKED);
        }
        let tier = LEAGUE_TIERS.iter().position(|t| t.eq_ignore_ascii_case(tier)).filter(|t| *t > 0)? as u32;
        let division = match q.get("division").and_then(json::Value::str).unwrap_or("") {
            _ if tier >= MASTER => 0,
            "I" => 1,
            "II" => 2,
            "III" => 3,
            "IV" => 4,
            _ => return None,
        };
        let lp = u32::try_from(q.get("leaguePoints")?.u64()?).ok()?;
        Some(Ladder { tier, division, lp })
    }

    /// "II · 45 LP" under the name (the icon shows the tier); "312 LP" from Master up.
    pub fn label(&self) -> Option<String> {
        const ROMAN: [&str; 5] = ["", "I", "II", "III", "IV"];
        match self.tier {
            0 => None,
            t if t >= MASTER => Some(format!("{} LP", self.lp)),
            _ => Some(format!("{} \u{00B7} {} LP", ROMAN.get(self.division as usize)?, self.lp)),
        }
    }

    /// As a screen reader says it: "Gold 2, 45 LP", "Master, 312 LP" or "Unranked".
    pub fn spoken(&self) -> Option<String> {
        let name = LEAGUE_TIERS.get(self.tier as usize)?;
        Some(match (self.tier, self.label()) {
            (0, _) | (_, None) => name.to_string(),
            (t, Some(_)) if t >= MASTER => format!("{name}, {} LP", self.lp),
            _ => format!("{name} {}, {} LP", self.division, self.lp),
        })
    }

    pub fn badge(&self) -> Badge {
        Badge { icon: (self.tier > 0).then_some(LEAGUE_ICONS + self.tier), label: self.label(), spoken: self.spoken() }
    }

    /// "<tier>.<division>.<lp>" as kept.
    fn text(&self) -> String {
        format!("{}.{}.{}", self.tier, self.division, self.lp)
    }

    fn parse(text: &str) -> Option<Ladder> {
        let mut n = text.split('.').map(|p| p.parse::<u32>().ok());
        let l = Ladder { tier: n.next()??, division: n.next()??, lp: n.next()?? };
        (n.next().is_none() && (l.tier as usize) < LEAGUE_TIERS.len() && l.division <= 4).then_some(l)
    }
}

/// What is kept about one account's League of Legends and TFT ranks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeagueRecord {
    /// The League region its player is on ("EUW"): only the League client of that region can read it.
    pub region: String,
    /// Ranked Solo/Duo.
    pub solo: Option<Ladder>,
    /// Ranked TFT.
    pub tft: Option<Ladder>,
}

/// A League region as the League client names it: a few capital letters and digits.
fn plain_region(s: &str) -> bool {
    (2..=6).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

impl LeagueRecord {
    /// "<region> <solo> <tft>", each rank as `Ladder::text` or "-" when not read.
    fn text(&self) -> String {
        let r = |l: &Option<Ladder>| l.map_or("-".to_string(), |l| l.text());
        format!("{} {} {}", self.region, r(&self.solo), r(&self.tft))
    }

    fn parse(text: &str) -> Option<LeagueRecord> {
        let mut parts = text.split(' ');
        let region = parts.next().filter(|r| plain_region(r))?.to_string();
        let rank = |p: Option<&str>| match p? {
            "-" => Some(None),
            p => Ladder::parse(p).map(Some),
        };
        let (solo, tft) = (rank(parts.next())?, rank(parts.next())?);
        parts.next().is_none().then_some(LeagueRecord { region, solo, tft })
    }
}

/// The registry subkey holding each account's League record, named like `KEY`'s.
const LEAGUE_KEY: &str = "LeagueRanks";

/// The saved League record of `nickname`.
pub fn load_league(nickname: &str) -> Option<LeagueRecord> {
    LeagueRecord::parse(&prefs::get_string_in(LEAGUE_KEY, &nickname.to_lowercase())?)
}

pub fn save_league(nickname: &str, record: &LeagueRecord) {
    prefs::set_string_in(LEAGUE_KEY, &nickname.to_lowercase(), &record.text());
}

/// What is kept about one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub puuid: String,
    pub shard: String,
    pub rank: Option<Rank>,
}

/// A player id as Riot writes them: 36 characters of hex digits and dashes.
fn plain_puuid(s: &str) -> bool {
    s.len() == 36 && s.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

impl Record {
    /// "<puuid> <shard>", then " <tier> <rr>" once a rank was read.
    fn text(&self) -> String {
        let mut t = format!("{} {}", self.puuid, self.shard);
        if let Some(r) = self.rank {
            t += &format!(" {} {}", r.tier, r.rr);
        }
        t
    }

    fn parse(text: &str) -> Option<Record> {
        let mut parts = text.split(' ');
        let puuid = parts.next().filter(|p| plain_puuid(p))?.to_ascii_lowercase();
        let shard = parts.next().filter(|s| SHARDS.contains(s))?.to_string();
        let rank = match (parts.next(), parts.next()) {
            (Some(t), Some(r)) => Some(Rank { tier: t.parse().ok()?, rr: r.parse().ok()? }),
            (None, None) => None,
            _ => return None,
        };
        parts.next().is_none().then_some(Record { puuid, shard, rank })
    }
}

/// The saved record of `nickname`.
pub fn load(nickname: &str) -> Option<Record> {
    Record::parse(&prefs::get_string_in(KEY, &nickname.to_lowercase())?)
}

pub fn save(nickname: &str, record: &Record) {
    prefs::set_string_in(KEY, &nickname.to_lowercase(), &record.text());
}

/// Forgets `nickname`'s records (the account was removed, or its player id went to another).
pub fn forget(nickname: &str) {
    prefs::delete_in(KEY, &nickname.to_lowercase());
    prefs::delete_in(LEAGUE_KEY, &nickname.to_lowercase());
}

/// Moves `old`'s records to `new` (the account was renamed, or its player id went to `new`).
pub fn rename(old: &str, new: &str) {
    if old.to_lowercase() == new.to_lowercase() {
        return;
    }
    let (record, league) = (load(old), load_league(old));
    forget(new);
    if let Some(r) = record {
        save(new, &r);
    }
    if let Some(l) = league {
        save_league(new, &l);
    }
    forget(old);
}

// ---- The signed-in session -------------------------------------------------------------------

/// A string wiped when dropped.
struct Hidden(String);

impl Drop for Hidden {
    fn drop(&mut self) {
        // SAFETY: zero bytes keep the string valid UTF-8.
        wipe(unsafe { self.0.as_bytes_mut() });
    }
}

/// `parts` end to end, in one buffer of the exact size: one that grew would leave copies of
/// the earlier parts (tokens) behind where they can't be wiped.
fn joined(parts: &[&str]) -> Hidden {
    let mut out = String::with_capacity(parts.iter().map(|p| p.len()).sum());
    parts.iter().for_each(|p| out.push_str(p));
    Hidden(out)
}

fn base64(data: &[u8]) -> Hidden {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    Hidden(out)
}

/// A Riot or League client's local API, from its lockfile (`name:pid:port:password:protocol`). The
/// file counts only while the process it names is that client's, in the client's folder: a client
/// that crashed leaves it behind, and its port may belong to another program by now.
struct Local {
    port: u16,
    /// "Authorization: Basic ..." for the API.
    auth: Hidden,
    tls: Tls,
}

/// The Riot Client is running and its local API can be asked who is signed in.
pub fn client_running() -> bool {
    Local::find().is_some()
}

/// The League client's processes, which run from its install folder; it writes its lockfile there.
const LEAGUE_EXES: &[&str] = &["LeagueClient.exe", "LeagueClientUx.exe"];

impl Local {
    /// The Riot Client's local API.
    fn find() -> Option<Local> {
        let dir = riot::client_path().and_then(|exe| riot::client_dir(&exe))?;
        Local::from_lockfile(&profile::riot_lockfile()?, riot::CLIENT_EXES, &dir)
    }

    /// The League client's local API, while a League client of this Windows session runs.
    fn league() -> Option<Local> {
        let running = procs::scan(|n| LEAGUE_EXES.iter().any(|x| x.eq_ignore_ascii_case(n)));
        running.into_iter().filter(procs::Process::in_this_session).find_map(|p| {
            let dir = p.image.as_deref()?.parent()?;
            Local::from_lockfile(&dir.join("lockfile"), LEAGUE_EXES, dir)
        })
    }

    /// The API a lockfile names, while the process it names is one of `exes` inside `dir`.
    fn from_lockfile(path: &std::path::Path, exes: &[&str], dir: &std::path::Path) -> Option<Local> {
        let text = Hidden(std::fs::read_to_string(path).ok()?);
        let line = text.0.trim();
        let mut fields = line.rsplitn(5, ':');
        let (protocol, password, port, pid) = (fields.next()?, fields.next()?, fields.next()?, fields.next()?);
        let owner = procs::by_pid(pid.parse().ok()?)?;
        if !owner.is(exes) || !owner.inside(dir) {
            return None;
        }
        let tls = match protocol {
            "https" => Tls::Loopback,
            // A test profile's stand-in client answers over plain HTTP.
            "http" if profile::name().is_some() => Tls::Plain,
            _ => return None,
        };
        let port = port.parse().ok().filter(|p| *p != 0)?;
        let pair = joined(&["riot:", password]);
        let auth = joined(&["Authorization: Basic ", &base64(pair.0.as_bytes()).0, "\r\n"]);
        drop((pair, text));
        Some(Local { port, auth, tls })
    }

    fn get(&self, session: &http::Session, path: &str) -> Option<json::Value> {
        let r = http::Request {
            host: "127.0.0.1",
            port: self.port,
            path,
            headers: &self.auth.0,
            tls: self.tls,
            limit: MAX_ANSWER,
        };
        parse(session.get(&r).ok()?)
    }
}

/// The JSON in an answer of 200; the answer's bytes are wiped, as they may hold tokens.
fn parse(mut answer: http::Response) -> Option<json::Value> {
    let value = if answer.status == 200 { std::str::from_utf8(&answer.body).ok().and_then(json::parse) } else { None };
    wipe(&mut answer.body);
    value
}

/// Wipes every string in `v` (an answer that held tokens).
fn scrub(mut v: json::Value) {
    fn walk(v: &mut json::Value) {
        match v {
            // SAFETY: zero bytes keep the string valid UTF-8.
            json::Value::Str(s) | json::Value::Number(s) => wipe(unsafe { s.as_bytes_mut() }),
            json::Value::Array(items) => items.iter_mut().for_each(walk),
            json::Value::Object(fields) => fields.iter_mut().for_each(|(k, v)| {
                wipe(unsafe { k.as_bytes_mut() });
                walk(v)
            }),
            _ => {}
        }
    }
    walk(&mut v);
}

/// The account signed in to the Riot Client right now, and what Riot's hosts need to answer it.
pub struct SignedIn {
    pub puuid: String,
    pub shard: String,
    /// The headers every player-data request carries (tokens included); None when VALORANT's
    /// version can't be told (it never ran on this PC), so its ranks can't be read.
    headers: Option<Hidden>,
    /// The login name the client reports for this player, when it reports one.
    username: Option<String>,
}

/// A Riot region (as the client or League names it) to its VALORANT shard.
fn shard_of_region(region: &str) -> Option<&'static str> {
    let r = region.to_ascii_lowercase();
    let r = r.trim_end_matches(|c: char| c.is_ascii_digit());
    Some(match r {
        "na" | "latam" | "br" | "la" | "lan" | "las" => "na",
        "eu" | "euw" | "eune" | "tr" | "ru" | "me" => "eu",
        "ap" | "oc" | "oce" | "jp" | "sg" | "tw" | "vn" | "ph" | "th" => "ap",
        "kr" => "kr",
        "pbe" => "pbe",
        _ => return None,
    })
}

/// What VALORANT's last log says: its version, and the shard its game servers were on (from
/// addresses like `https://glz-eu-1.eu.a.pvp.net`), and whether it names `puuid`.
fn from_log(puuid: &str) -> (Option<String>, Option<&'static str>, bool) {
    let Some(path) = profile::valorant_log() else { return (None, None, false) };
    let Ok(file) = std::fs::File::open(path) else { return (None, None, false) };
    let mut bytes = Vec::new();
    use std::io::Read;
    if file.take(MAX_LOG).read_to_end(&mut bytes).is_err() {
        return (None, None, false);
    }
    let text = String::from_utf8_lossy(&bytes);
    let version = text.find("CI server version: ").and_then(|at| {
        let rest = &text[at + "CI server version: ".len()..];
        let v: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect();
        (!v.is_empty()).then_some(v)
    });
    let shard = text.find("https://glz-").and_then(|at| {
        let host = &text[at + "https://".len()..];
        let host = &host[..host.find(['/', ' ', '"', '\r', '\n']).unwrap_or(host.len())];
        let shard = host.strip_suffix(".a.pvp.net")?.rsplit('.').next()?;
        SHARDS.iter().find(|s| **s == shard).copied()
    });
    (version, shard, text.contains(puuid))
}

/// The login name in the client's account details, if it gives one.
fn username_in(info: &json::Value) -> Option<String> {
    let inner = info.get("userInfo").and_then(|u| json::parse(u.str()?));
    let info = inner.as_ref().unwrap_or(info);
    ["username", "preferred_username"]
        .iter()
        .find_map(|k| info.get(k).or_else(|| info.get("acct")?.get(k))?.str())
        .filter(|u| !u.is_empty())
        .map(str::to_string)
}

impl SignedIn {
    /// The account signed in to the Riot Client, or None when nobody is or it can't be read.
    pub fn now(session: &http::Session) -> Option<SignedIn> {
        let local = Local::find()?;
        let tokens = local.get(session, "/entitlements/v1/token")?;
        let field = |k: &str| tokens.get(k)?.str().filter(|v| !v.is_empty()).map(|v| Hidden(v.to_string()));
        let (access, entitlement) = (field("accessToken")?, field("token")?);
        let puuid =
            tokens.get("subject").and_then(json::Value::str).filter(|p| plain_puuid(p)).map(str::to_ascii_lowercase);
        scrub(tokens);
        let puuid = puuid?;
        let region = local.get(session, "/riotclient/region-locale");
        let region = region.as_ref().and_then(|r| shard_of_region(r.get("region")?.str()?));
        let sessions = local.get(session, "/product-session/v1/external-sessions");
        let running = sessions.as_ref().and_then(|s| match s {
            json::Value::Object(all) => all.iter().find_map(|(_, v)| {
                (v.get("productId")?.str()? == "valorant").then(|| v.get("version")?.str().map(str::to_string))?
            }),
            _ => None,
        });
        let (logged, log_shard, log_names_player) = from_log(&puuid);
        let shard = match (region, log_shard) {
            (_, Some(s)) if log_names_player => s,
            (Some(r), _) => r,
            (None, s) => s?,
        };
        let version =
            running.or(logged).filter(|v| v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'));
        let username = local.get(session, "/rso-auth/v1/authorization/userinfo").as_ref().and_then(username_in);
        let headers = version.map(|version| {
            joined(&[
                "Authorization: Bearer ",
                &access.0,
                "\r\nX-Riot-Entitlements-JWT: ",
                &entitlement.0,
                "\r\nX-Riot-ClientPlatform: ",
                CLIENT_PLATFORM,
                "\r\nX-Riot-ClientVersion: ",
                &version,
                "\r\n",
            ])
        });
        Some(SignedIn { puuid, shard: shard.to_string(), headers, username })
    }

    /// True unless the client names a login other than `username` for this player.
    pub fn could_be(&self, username: &str) -> bool {
        self.username.as_deref().is_none_or(|u| u.eq_ignore_ascii_case(username.trim()))
    }

    /// GET `path` from Riot's `kind` host (`pd` or `shared`) for `shard`.
    fn riot(&self, session: &http::Session, kind: &str, shard: &str, path: &str) -> Option<json::Value> {
        let headers = self.headers.as_ref()?;
        if !SHARDS.contains(&shard) || !["pd", "shared"].contains(&kind) {
            return None;
        }
        let host = format!("{kind}.{shard}.a.pvp.net");
        let (host, port, tls) = match profile::player_data_port() {
            Some(port) => ("127.0.0.1".to_string(), port, Tls::Plain),
            None => (host, 443, Tls::Checked),
        };
        let r = http::Request { host: &host, port, path, headers: &headers.0, tls, limit: MAX_ANSWER };
        parse(session.get(&r).ok()?)
    }

    /// The id of the act being played now on this player's shard.
    pub fn current_act(&self, session: &http::Session) -> Option<String> {
        let content = self.riot(session, "shared", &self.shard, "/content-service/v3/content")?;
        let act = content.get("Seasons")?.array().iter().find(|s| {
            s.get("Type").and_then(json::Value::str) == Some("act")
                && s.get("IsActive").and_then(json::Value::bool) == Some(true)
        })?;
        act.get("ID")?.str().map(str::to_ascii_lowercase)
    }

    /// The rank of the player `puuid` on `shard`: their latest competitive match's, or unranked
    /// when that match was in an earlier act than `act`.
    pub fn rank_of(&self, session: &http::Session, puuid: &str, shard: &str, act: Option<&str>) -> Option<Rank> {
        if !plain_puuid(puuid) {
            return None;
        }
        let path = format!("/mmr/v1/players/{puuid}/competitiveupdates?startIndex=0&endIndex=10&queue=competitive");
        let history = self.riot(session, "pd", shard, &path)?;
        let matches = history.get("Matches")?.array();
        let latest = matches.iter().max_by_key(|m| m.get("MatchStartTime").and_then(json::Value::u64).unwrap_or(0));
        let Some(latest) = latest else { return Some(Rank { tier: 0, rr: 0 }) };
        let season = latest.get("SeasonID").and_then(json::Value::str).map(str::to_ascii_lowercase);
        if act.is_some() && season.as_deref() != act {
            return Some(Rank { tier: 0, rr: 0 });
        }
        let tier = u32::try_from(latest.get("TierAfterUpdate")?.u64()?).ok()?;
        let rr = u32::try_from(latest.get("RankedRatingAfterUpdate")?.u64()?).ok()?;
        TIERS.get(tier as usize).filter(|n| !n.is_empty())?;
        Some(Rank { tier, rr })
    }
}

/// The League client while someone is signed in to it.
struct LeagueIn {
    local: Local,
    /// The player signed in.
    puuid: String,
    /// The region it plays on, whose players it can read.
    region: String,
}

impl LeagueIn {
    fn now(session: &http::Session) -> Option<LeagueIn> {
        let local = Local::league()?;
        let me = local.get(session, "/lol-summoner/v1/current-summoner")?;
        let puuid = me.get("puuid")?.str().filter(|p| plain_puuid(p))?.to_ascii_lowercase();
        let place = local.get(session, "/riotclient/region-locale")?;
        let region = place.get("region")?.str()?.to_ascii_uppercase();
        plain_region(&region).then_some(LeagueIn { local, puuid, region })
    }

    /// The Solo/Duo and TFT ranks of the player `puuid` (on this client's region). A queue the
    /// answer leaves out was never played: unranked.
    fn ranks_of(&self, session: &http::Session, puuid: &str) -> Option<(Ladder, Ladder)> {
        if !plain_puuid(puuid) {
            return None;
        }
        let stats = self.local.get(session, &format!("/lol-ranked/v1/ranked-stats/{puuid}"))?;
        let (queues, map) = (stats.get("queues"), stats.get("queueMap"));
        if queues.is_none() && map.is_none() {
            return None;
        }
        let queue = |name: &str| {
            let listed = queues
                .map(json::Value::array)
                .unwrap_or_default()
                .iter()
                .find(|q| q.get("queueType").and_then(json::Value::str) == Some(name));
            match listed.or_else(|| map?.get(name)) {
                Some(q) => Ladder::from_queue(q),
                None => Some(Ladder::UNRANKED),
            }
        };
        Some((queue("RANKED_SOLO_5x5")?, queue("RANKED_TFT")?))
    }
}

/// A player whose rank was looked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub puuid: String,
    pub shard: String,
    /// None when Riot didn't answer.
    pub rank: Option<Rank>,
}

/// What one look at the Riot Client found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reading {
    /// The player signed in.
    pub signed_in: Found,
    /// Whether that player could be the account `username` given to `read`.
    pub matches_username: bool,
    /// The other players asked about.
    pub others: Vec<Found>,
    /// What the League client said, when one was signed in.
    pub league: Option<LeagueReading>,
}

/// What one look at the League client found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeagueReading {
    /// The player signed in to it.
    pub puuid: String,
    /// Its region.
    pub region: String,
    /// The players it answered for, the signed-in one included: (puuid, Solo/Duo, TFT).
    pub ranks: Vec<(String, Ladder, Ladder)>,
}

/// A saved player whose ranks can be read.
pub struct Known {
    pub puuid: String,
    /// Its VALORANT shard.
    pub shard: String,
    /// Its League region, once it was signed in to the League client.
    pub region: Option<String>,
}

/// Reads the ranks of the player signed in to the Riot Client and of `known` players, and from
/// the League client too when one is signed in. `wait`ing, it asks every few seconds until someone
/// is signed in to the Riot Client or the time is up, then up to `league_wait` more for the League
/// client (a switch that opens League or TFT), while `still_wanted` holds. `username` is the login
/// a switch just used.
pub fn read(
    known: &[Known],
    username: Option<&str>,
    wait: Duration,
    league_wait: Duration,
    still_wanted: impl Fn() -> bool,
) -> Option<Reading> {
    let session = http::Session::new("AccountSwitcher", false).ok()?;
    // Riot's own hosts go through the PC's proxy, like the game's requests.
    let riot = http::Session::new("AccountSwitcher", true).ok()?;
    let me = until(wait, &still_wanted, || SignedIn::now(&session))?;
    if !still_wanted() {
        return None;
    }
    let act = me.current_act(&riot);
    let act = act.as_deref();
    let signed_in =
        Found { puuid: me.puuid.clone(), shard: me.shard.clone(), rank: me.rank_of(&riot, &me.puuid, &me.shard, act) };
    let others = known
        .iter()
        .filter(|k| k.puuid != me.puuid)
        .map(|k| Found {
            puuid: k.puuid.clone(),
            shard: k.shard.clone(),
            rank: me.rank_of(&riot, &k.puuid, &k.shard, act),
        })
        .collect();
    // After a switch, the League client signs in a while after the Riot Client: wait for it to
    // hold the same player.
    let league = match league_wait.is_zero() {
        true => LeagueIn::now(&session),
        false => until(league_wait, &still_wanted, || LeagueIn::now(&session).filter(|l| l.puuid == me.puuid)),
    };
    if !still_wanted() {
        return None;
    }
    let league = league.map(|l| {
        let same_region = known.iter().filter(|k| k.puuid != l.puuid && k.region.as_deref() == Some(&l.region));
        let ranks = std::iter::once(l.puuid.as_str())
            .chain(same_region.map(|k| k.puuid.as_str()))
            .filter_map(|p| l.ranks_of(&session, p).map(|(solo, tft)| (p.to_string(), solo, tft)))
            .collect();
        LeagueReading { puuid: l.puuid.clone(), region: l.region.clone(), ranks }
    });
    Some(Reading { matches_username: username.is_none_or(|u| me.could_be(u)), signed_in, others, league })
}

/// `look`'s first answer, asking every few seconds for up to `wait` while `still_wanted` holds.
fn until<T>(wait: Duration, still_wanted: &impl Fn() -> bool, look: impl Fn() -> Option<T>) -> Option<T> {
    let end = std::time::Instant::now() + wait;
    loop {
        if !still_wanted() {
            return None;
        }
        if let Some(found) = look() {
            return Some(found);
        }
        if std::time::Instant::now() + POLL > end {
            return None;
        }
        std::thread::sleep(POLL);
    }
}
