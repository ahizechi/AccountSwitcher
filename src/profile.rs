//! Where this copy of the app keeps its data. Release builds always use the real places. Debug
//! builds started with `ACCOUNTSWITCHER_PROFILE=<name>` (letters, digits and `-`) use their own
//! credential prefix, registry key, startup entry and single-instance name, and may read Riot's
//! records, the update feed and the install folder from test folders. The end-to-end tests run
//! that way, so they never see or change the user's accounts and settings.

use std::path::PathBuf;

/// The test profile's name, or None for the real app.
pub fn name() -> Option<String> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let name = std::env::var("ACCOUNTSWITCHER_PROFILE").ok()?;
    let plain = (1..=40).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    plain.then_some(name)
}

/// A test folder given in `var`, only under a test profile.
fn test_dir(var: &str) -> Option<PathBuf> {
    name()?;
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute())
}

/// Every saved account is a generic credential named `<prefix><nickname>`.
pub fn credential_prefix() -> String {
    match name() {
        Some(n) => format!("AccountSwitcherTest-{n}:"),
        None => "AccountSwitcher:".into(),
    }
}

/// The settings key under HKCU.
pub fn registry_key() -> String {
    match name() {
        Some(n) => format!(r"Software\AccountSwitcherTest\{n}"),
        None => r"Software\AccountSwitcher".into(),
    }
}

/// The key and value of the "Start with Windows" entry under HKCU. A test profile keeps its own
/// inside its settings key, so Windows never starts a test copy.
pub fn run_entry() -> (String, String) {
    match name() {
        Some(_) => (format!(r"{}\Run", registry_key()), "AccountSwitcher".into()),
        None => (r"Software\Microsoft\Windows\CurrentVersion\Run".into(), "AccountSwitcher".into()),
    }
}

/// The single-instance mutex.
pub fn instance_name() -> String {
    match name() {
        Some(n) => format!(r"Local\AccountSwitcherTest-{n}"),
        None => r"Local\AccountSwitcherTray".into(),
    }
}

/// Riot's records: `%ProgramData%\Riot Games`, or a test folder.
pub fn riot_data() -> PathBuf {
    test_dir("ACCOUNTSWITCHER_RIOT_DATA").unwrap_or_else(|| {
        std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
            .join("Riot Games")
    })
}

/// The file the Riot Client writes while it runs, naming its local API's port and password:
/// `%LOCALAPPDATA%\Riot Games\Riot Client\Config\lockfile`, or a test file.
pub fn riot_lockfile() -> Option<PathBuf> {
    if name().is_some() {
        return test_dir("ACCOUNTSWITCHER_RIOT_LOCKFILE");
    }
    std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join(r"Riot Games\Riot Client\Config\lockfile"))
}

/// The Riot Client's private settings, where "Stay signed in" keeps the signed-in session:
/// `%LOCALAPPDATA%\Riot Games\Riot Client\Data\RiotGamesPrivateSettings.yaml`, or a test file.
pub fn riot_private_settings() -> Option<PathBuf> {
    if name().is_some() {
        return test_dir("ACCOUNTSWITCHER_RIOT_SETTINGS");
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|l| PathBuf::from(l).join(r"Riot Games\Riot Client\Data\RiotGamesPrivateSettings.yaml"))
}

/// VALORANT's log from its last start, which names its version and server shard:
/// `%LOCALAPPDATA%\VALORANT\Saved\Logs\ShooterGame.log`, or a test file.
pub fn valorant_log() -> Option<PathBuf> {
    if name().is_some() {
        return test_dir("ACCOUNTSWITCHER_VALORANT_LOG");
    }
    std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join(r"VALORANT\Saved\Logs\ShooterGame.log"))
}

/// The port of a plain-HTTP stand-in for Riot's player-data hosts (tests only).
pub fn player_data_port() -> Option<u16> {
    name()?;
    std::env::var("ACCOUNTSWITCHER_RIOT_PD").ok()?.parse().ok()
}

/// Where the app installs itself: `%LOCALAPPDATA%\Programs\AccountSwitcher`. A test profile has
/// only its own test folder, or none.
pub fn install_dir() -> Option<PathBuf> {
    if name().is_some() {
        return test_dir("ACCOUNTSWITCHER_INSTALL_DIR");
    }
    std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("Programs").join("AccountSwitcher"))
}

/// The Start menu's programs folder: `%APPDATA%\Microsoft\Windows\Start Menu\Programs`. A test
/// profile has only its own test folder, or none.
pub fn start_menu_dir() -> Option<PathBuf> {
    if name().is_some() {
        return test_dir("ACCOUNTSWITCHER_START_MENU");
    }
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join(r"Microsoft\Windows\Start Menu\Programs"))
}

/// The app's own files: `%LOCALAPPDATA%\AccountSwitcher`, which only the user (and the PC's
/// administrators) can change. A test profile has only its own test folder, or none.
pub fn data_dir() -> Option<PathBuf> {
    if name().is_some() {
        return test_dir("ACCOUNTSWITCHER_DATA_DIR");
    }
    std::env::var_os("LOCALAPPDATA").map(|l| PathBuf::from(l).join("AccountSwitcher"))
}

/// A file holding Deceive's release list as GitHub's API gives it, read instead of GitHub (tests
/// only).
pub fn deceive_releases() -> Option<PathBuf> {
    test_dir("ACCOUNTSWITCHER_DECEIVE_RELEASES")
}

/// A folder holding `latest.json` and the release files, read instead of GitHub (tests only).
pub fn update_feed() -> Option<PathBuf> {
    test_dir("ACCOUNTSWITCHER_UPDATE_FEED")
}

/// How often a test copy looks for a new release, in milliseconds: every second unless the test says
/// otherwise. None for the real app.
pub fn update_check_ms() -> Option<u32> {
    name()?;
    Some(std::env::var("ACCOUNTSWITCHER_UPDATE_CHECK_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(1000))
}

/// An extra release key to trust, as base64 (tests only).
pub fn update_test_key() -> Option<String> {
    name()?;
    std::env::var("ACCOUNTSWITCHER_UPDATE_KEY").ok()
}
