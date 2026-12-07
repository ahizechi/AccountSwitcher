# Building from source

You need [Rust](https://rustup.rs) (stable, MSVC) and Visual Studio Build Tools with **Desktop development with C++**.
In PowerShell, from the project folder:

```powershell
. .\scripts\env.ps1
Invoke-ReleaseBuild
```

`Invoke-ReleaseBuild` (from `env.ps1`) is `cargo build --release` with your own folders (cargo's crate cache, your
user profile) replaced by short names in the paths Rust stores in the exe.

`target\release\accountswitcher.exe` installs itself to `%LOCALAPPDATA%\Programs\AccountSwitcher` when run. Start it
with `--portable` to run it where it is instead (a portable copy doesn't update itself).

## Tests

```powershell
cargo test
```

The tests run the app on hidden desktops against a stand-in Riot Client, with throwaway accounts, settings and update
feeds, so they never touch your own and nothing appears on screen. They never contact Riot.

## How it works

- Passwords are Windows Credential Manager generic credentials named `AccountSwitcher:<nickname>`; settings live under
  `HKEY_CURRENT_USER\Software\AccountSwitcher`.
- The Riot Client's location comes from Riot's install records in `%ProgramData%\Riot Games`. Sign-in uses Windows UI
  Automation (the interface screen readers use); no keystrokes are sent.
- Updates come from this repository's latest GitHub release, without GitHub's API. Every 10 minutes the app reads
  where `github.com/<repo>/releases/latest` redirects; only when that tag is newer does it download the release's
  `SHA256SUMS.txt` and `SHA256SUMS.txt.sig` together. The list must carry a valid ECDSA P-256 signature from a key
  built into the app. The app installs the release by itself only when that signed list names a minimum version
  above the one running (`release.ps1 -Mandatory` sets it, and later releases keep it); clicking the version in
  Settings installs any newer release, downloading the executable alongside the list. The executable must match its
  SHA-256 in the list. The new file is swapped in at once and the app restarts into it when its panel is closed and
  it isn't signing in.

## Releases

Releases are built, signed and published from the maintainer's PC with `scripts\release.ps1`.
It uploads to a draft release, checks the draft and only then publishes it, so a failed run leaves
nothing public. Run it again to finish: a tag already on this commit is kept (with its minimum
version) and the draft is filled again. A published release is never changed.
