# Security

## Reporting a problem

If you think you've found a security problem, please tell us privately rather than opening a public issue: go to
this repository's **Security** tab and click **Report a vulnerability**.

The things that matter most:

- **Saved passwords:** anything that could let a saved password end up anywhere other than the Riot Client's own
  password box.
- **Updates:** anything that could make AccountSwitcher install a file that isn't a genuine, signed release.
- **Closing programs:** anything that could make AccountSwitcher close a program that isn't the Riot Client or a
  Riot game.

## How AccountSwitcher protects you

- **Passwords** are stored in Windows Credential Manager for your Windows account, on your PC only. The app clears
  them from its memory after use and never shows them in messages, files or logs.
- **Signing in:** the app fills in the Riot Client's sign-in screen through Windows UI Automation (the interface
  screen readers use). It only types into a password box that hides what's typed, never sends keystrokes, and doesn't
  fill anything in while a Riot game is running.
- **Closing programs:** the app only closes the Riot Client from the folder Riot's install records name, and Riot
  games from Riot's game folders or by the exact names of Riot's game programs. If **Ask to close games** is ticked,
  it asks first.
- **Updates:** the app only downloads from this repository's releases on GitHub, and only installs a file whose
  checksum list carries a valid digital signature from the key built into the app and whose checksum matches.
- It needs no administrator rights and installs no service or driver. It collects nothing about you.

## For reviewers

Relevant code: passwords in `src/creds.rs`, `src/signin.rs` and `src/form.rs`; updates in `src/update.rs`,
`src/install.rs` and `scripts/release.ps1`; closing programs in `src/procs.rs`, `src/switch.rs` and `src/riot.rs`.
The update signature is ECDSA P-256 over `SHA256SUMS.txt`; the file's SHA-256 must match that list and GitHub's
digest, and every address, including redirects, must be GitHub's.
