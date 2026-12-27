# Changelog

What changed in each version of AccountSwitcher, newest first.

## [Unreleased]

## [0.4.0] - 2026-12-27

### Added

- **Glass**, a new look you can tick in Settings: the panel becomes a sheet of glass that blurs and bends what is
  behind it. It's off unless you choose it.

### Fixed

- Opening AccountSwitcher again while an update was waiting to finish could take several seconds to show the panel.
- Emoji in account names are now shown in colour.

### Changed

- Every update now installs by itself in the background, not only important ones. AccountSwitcher still waits until
  you're not using it before it restarts.

## [0.3.0] - 2026-12-23

### Fixed

- A half-filled account form is no longer lost when you finish choosing Deceive from Settings.
- An account whose saved password is blank now says so before anything closes, instead of failing partway through.

## [0.2.14] - 2026-12-23

### Changed

- A tidier panel: names line up with everything else on the left, with the green dot beside the last used
  account's name. Settings, tags and messages have fewer lines and boxes, and all icons are drawn at the same
  weight.

### Fixed

- Pressing Stop while a game is closing now leaves the game open if it hasn't closed yet.
- Stop now works right up to the moment sign-in is pressed, even when the Riot Client is slow.
- Double-clicking a menu item, or beside an open menu, no longer signs in to the account underneath, and
  double-clicking Stop no longer opens the account's edit page.
- A quick click just after opening a page is no longer ignored.
- Signing in no longer fails when another program holds the Riot Client's settings file for a moment.
- If AccountSwitcher can't restart after an update, it now tells you when you open it.

## [0.2.13] - 2026-12-19

An important update, so it installs by itself in the background.

### Added

- A sign-in that is taking too long can now be stopped: press Stop at the end of the account's row. Quit
  also works while an account is signing in.

### Fixed

- AccountSwitcher no longer waits forever on a Riot Client that has stopped responding.
- The account being signed in stays in the list, with its Stop button, even when you pick a game it isn't
  tagged for.
- Settings says "Update ready" while an update waits for a sign-in to finish, instead of "Checking…".
- While the window for choosing Deceive is open, the panel says so instead of ignoring clicks on Deceive.
- When the Riot Client doesn't show its sign-in screen in time, the message now also says what to do if the
  client was updating.

## [0.2.12] - 2026-12-13

An important update, so it installs by itself in the background.

### Fixed

- When the Riot Client is set to run as administrator, Windows won't let AccountSwitcher start it. Switching
  now says so and how to fix it (untick "Run this program as an administrator" in the client's Properties)
  instead of showing Windows' error code.

## [0.2.11] - 2026-12-13

An important update, so it installs by itself in the background.

### Added

- League of Legends and Teamfight Tactics ranks. With League or TFT picked at the bottom of the panel, each account
  shows its Solo/Duo or TFT emblem, division and LP (like "II · 45 LP"). With Riot Client picked, each account
  shows the rank of the game it's tagged for. League and TFT ranks are read while League or TFT is open.

### Changed

- Ticked boxes and the tick in menus now use your accent colour instead of green.

### Fixed

- Ranks can now show on a PC without VALORANT installed.

## [0.2.10] - 2026-12-13

An important update, so it installs by itself in the background.

### Added

- Tags: tick #VAL, #LOL or #TFT when you add or edit an account. Picking a game at the bottom of the panel then
  lists only the accounts tagged for it, plus any account with no tags. Riot Client lists them all.
- If no account fits the game you picked, the panel says so ("No #TFT accounts").
- Accounts fade back in when picking a game brings them back to the list.

## [0.2.9] - 2026-12-13

An important update, so it installs by itself in the background.

### Added

- AccountSwitcher is now in the Start menu, so you can find it in Windows search after quitting it. Opening it
  from there shows the panel.

## [0.2.8] - 2026-12-12

An important update, so it installs by itself in the background.

### Changed

- Menus fade in as they open.
- Unranked accounts no longer show an icon; only real ranks do.
- The second blue accent colour is now teal. If you had picked Blue, the panel uses your Windows accent colour.
- Shorter messages when Deceive isn't official or is already running.
- The arrow beside the game at the bottom is easier to see, and the accent colour you're on with the keyboard is
  easier to tell apart from the one chosen.

## [0.2.7] - 2026-12-11

An important update, so it installs by itself in the background.

### Changed

- A cleaner footer on every screen: no shaded strip or raised buttons, just a thin line above plain text that
  lights up under the pointer. The game you open after sign-in shows as plain text with a small arrow.
- Games are written as "Valorant", not "VALORANT".

## [0.2.6] - 2026-12-11

An important update, so it installs by itself in the background.

### Changed

- The panel is a little wider, and each rank icon now lines up with the drag handle and the Settings button.
- Dragging an account shows a closed hand.

### Fixed

- If a rank landed on the wrong account (someone signed in to another account by hand while AccountSwitcher was
  signing in), switching to either account again now puts it right. Before, it stayed on the wrong row.

## [0.2.5] - 2026-12-11

An important update, so it installs by itself in the background.

### Added

- **Ranks.** Each account shows its VALORANT rank icon and RR. They're read from Riot through the signed-in Riot
  Client, so an account's rank appears once you've switched to it; nothing goes anywhere but Riot.

### Changed

- **A new look.** A narrower panel with plain rows: the rank sits at the end of each row, and the pencil and drag
  handle appear when you point at an account. What opens after sign-in is chosen from one button in the footer,
  and the theme from a menu in Settings.

### Fixed

- Switching away from an account the Riot Client kept signed in ("Stay signed in") now signs it out first, so the
  sign-in screen appears for the new account.

## [0.2.4] - 2026-12-07

### Changed

- **A simpler panel.** The "Accounts" and "Actions" headings are gone; a thin line now separates your accounts from
  the actions. What opens after sign-in is chosen across the bottom: **Client**, **VAL**, **LOL** or **TFT**.
- The question before closing a game is just "Close VALORANT?", with **Cancel** and **Close and sign in**.
- Updates no longer use GitHub's API, so GitHub's limits can't hold one up, and their files download together.
- Choosing Deceive is quicker: GitHub's list of official releases downloads while your file is checked.

## [0.2.3] - 2026-12-07

### Changed

- Cleanup. The download no longer contains the folder paths of the PC it was built on.

## [0.2.2] - 2026-12-07

### Added

- **Reorder your accounts.** Drag an account by the dotted handle at the end of its row, or move to it and press
  **Alt+Up** or **Alt+Down**. The order is kept, also when you rename an account; new accounts go at the end.

### Changed

- **Appear offline with Deceive** is now a box called **Deceive** under **Actions** on the main panel, so it's one
  click to switch offline or online. Deceive is remembered: you choose `Deceive.exe` once, not every time you
  tick the box. To use a newer Deceive, choose it under **Deceive** in Settings.

- Settings has shorter names and check boxes in place of switches: **Usernames**, **Ask to close games** and
  **Startup**.

## [0.2.1] - 2026-12-07

### Changed

- An important update, so it installs by itself in the background: every copy gets **Appear offline with
  Deceive** from 0.2.0. Nothing else changed.

## [0.2.0] - 2026-12-07

### Added

- **Appear offline with Deceive** in Settings. If you use [Deceive](https://github.com/molenzwiebel/Deceive) to
  appear offline in Riot's chat, turn this on and choose `Deceive.exe`: every switch then starts the Riot Client
  through Deceive, with your game, so you stay offline after switching. Only an official Deceive release is
  accepted: it's checked against Deceive's GitHub releases when you choose it, and AccountSwitcher keeps its own
  copy, checked again before every switch, so no other program can be started in its place. A copy of Deceive left
  running from an earlier switch is closed first. If you start Deceive yourself without turning this on, switching
  stops and says so instead of signing you in online. Deceive is a separate program; AccountSwitcher doesn't
  include or download it.

## [0.1.5] - 2026-12-05

### Fixed

- Windows could lose a saved account, or keep one you removed, when two copies of AccountSwitcher used the Windows
  Credential Manager at the same moment. They now take turns.

## [0.1.4] - 2026-12-05

### Changed

- AccountSwitcher no longer moves you to every new version by itself. Only an important update installs in the
  background (within about 10 minutes of its release); for anything else, click the version in Settings to update.

## [0.1.3] - 2026-12-05

### Changed

- AccountSwitcher now updates itself. It looks for a new version every half hour, installs it in the background and
  restarts into it when you're not using it. The **Update to …** button is gone; clicking the version in Settings
  still checks straight away. If you're on 0.1.2, install this one from Settings as before; later updates arrive
  by themselves.
- Simpler instructions on the download page.

## [0.1.2] - 2026-12-05

### Changed

- Updates are now signed with AccountSwitcher's own key. If you're on 0.1.1, this update installs as usual; if you're
  still on 0.1.0, download this version from the Releases page.

## [0.1.1] - 2026-12-05

### Fixed

- The app now starts on PCs that don't have Microsoft's Visual C++ runtime installed.

### Security

- Files sitting next to the downloaded app, such as in your Downloads folder, can no longer be loaded by it.
- Other programs can no longer crash the app by sending it fake messages.

## [0.1.0] - 2026-12-05

### Added

- A taskbar panel listing your saved Riot accounts. Clicking one closes running Riot games and the Riot Client,
  starts the client and signs in to that account.
- Open VALORANT, League of Legends or Teamfight Tactics after signing in.
- Add, edit and remove accounts. Passwords are kept in Windows Credential Manager.
- Settings: theme, accent colour, showing usernames, asking before closing a game, and starting with Windows.
- The app installs itself, and updates itself when you choose to.

[Unreleased]: https://github.com/ahizechi/AccountSwitcher/compare/v0.3.0...HEAD
[0.3.0]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.14...v0.3.0
[0.2.14]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.13...v0.2.14
[0.2.13]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.12...v0.2.13
[0.2.12]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.11...v0.2.12
[0.2.11]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.10...v0.2.11
[0.2.10]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.9...v0.2.10
[0.2.9]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.8...v0.2.9
[0.2.8]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.7...v0.2.8
[0.2.7]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.6...v0.2.7
[0.2.6]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.5...v0.2.6
[0.2.5]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.4...v0.2.5
[0.2.4]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/ahizechi/AccountSwitcher/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/ahizechi/AccountSwitcher/compare/v0.1.5...v0.2.0
[0.1.5]: https://github.com/ahizechi/AccountSwitcher/compare/v0.1.4...v0.1.5
[0.1.4]: https://github.com/ahizechi/AccountSwitcher/compare/v0.1.3...v0.1.4
[0.1.3]: https://github.com/ahizechi/AccountSwitcher/compare/v0.1.2...v0.1.3
[0.1.2]: https://github.com/ahizechi/AccountSwitcher/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/ahizechi/AccountSwitcher/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/ahizechi/AccountSwitcher/releases/tag/v0.1.0
