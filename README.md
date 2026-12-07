# AccountSwitcher

**Switch between your Riot accounts in one click.**

[![Downloads](https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2Fahizechi%2FAccountSwitcher%2Fbadges%2Fdownloads.json)](https://github.com/ahizechi/AccountSwitcher/releases)

Save your Riot accounts once, then pick one from the taskbar. AccountSwitcher closes the game, reopens the Riot
Client and signs you in, so you don't have to type a username and password again. It can also start VALORANT,
League of Legends or Teamfight Tactics for you once you're in.

<p>
  <img src="docs/flyout.png" height="376" alt="The AccountSwitcher panel: a list of saved accounts with the last used one marked, each with an edit pencil and a drag handle; Add account, Deceive (a tick box), Settings, and a choice of game to open: None, VAL, LOL or TFT">
  <img src="docs/settings.png" height="376" alt="AccountSwitcher settings: theme, accent colour, check boxes for Usernames, Ask to close games and Startup, Deceive, the version number and Quit">
</p>

## Download

You need Windows 10 or 11 and the Riot Client.

1. Download the `.exe` from the [latest release](https://github.com/ahizechi/AccountSwitcher/releases/latest).
2. Open it. If Windows shows **Windows protected your PC**, click **More info**, then **Run anyway**. Windows shows
   this for apps from small developers that haven't paid for a code-signing certificate.
3. That's it. AccountSwitcher installs itself, starts, and adds its icon to the taskbar, next to the clock. You can
   delete the file you downloaded.

## How to use it

Click the AccountSwitcher icon on the taskbar to open it. If you can't see the icon, click the small arrow next to
the clock.

- **Add an account:** click **Add account**, give it a nickname you'll recognise (like "Main" or "Smurf"), then
  enter its Riot username and password.
- **Switch:** click an account. AccountSwitcher signs you in to it. The green dot shows the account you used last.
- **Open a game straight away:** under **Open**, pick **VAL**, **LOL** or **TFT** before you click an account.
  Pick **None** to stop at the Riot Client.
- **Change or remove an account:** click the pencil next to it.
- **Reorder accounts:** drag an account by the dotted handle at the end of its row. With the keyboard, move to an
  account and press **Alt+Up** or **Alt+Down**. The order is kept.
- **Settings:** choose a light or dark look and a colour, then tick or untick:
  - **Usernames:** show each account's Riot username. Untick it to hide them, which is handy when streaming.
  - **Ask to close games:** ask before closing a running game. Unticked, switching closes it straight away.
  - **Startup:** start AccountSwitcher with Windows.
- **Appear offline:** if you use [Deceive](https://github.com/molenzwiebel/Deceive), tick **Deceive** under
  **Actions** and choose `Deceive.exe` the first time. Each switch then starts the Riot Client through Deceive, so you
  stay offline. Untick it to switch online.
  - You only choose Deceive once; AccountSwitcher remembers it. After you update Deceive, choose the new one under
    **Deceive** in Settings.
  - Only an official Deceive is accepted. When you choose it, it's checked against Deceive's releases on GitHub
    (this needs an internet connection), and AccountSwitcher keeps its own copy, checked again before every switch.
  - If Deceive is running but the box is unticked, switching stops and tells you, so you aren't signed in online.
  - Deceive is a separate program that you download yourself, and it shows its own messages.

Good to know:

- Switching closes any Riot game that's running, without asking, unless **Ask to close games** is ticked.
- If Riot asks for anything after your password, such as a captcha or a verification code, you complete it yourself.
- **Stay signed in** is always left unticked, so the next person to open the Riot Client isn't signed in as you.

## Updates

AccountSwitcher never moves you to a new version on its own, except for an important update, which installs in the
background. To get the newest version any time, open **Settings** and click the version number.

## Privacy

Your passwords are kept by Windows on your PC, and AccountSwitcher only ever enters them into the Riot Client. It
doesn't collect anything about you.

## Uninstall

1. Open AccountSwitcher, go to **Settings**, untick **Startup**, then click **Quit**.
2. Press **Win + R**, paste `%LOCALAPPDATA%\Programs\AccountSwitcher`, press Enter, and delete the folder that opens.
   If you used Deceive with it, do the same for `%LOCALAPPDATA%\AccountSwitcher`, which holds its copy of Deceive.
3. To remove your saved accounts too: open **Credential Manager** from the Start menu, choose **Windows
   Credentials**, and remove the entries starting with `AccountSwitcher:`.
4. To remove its settings: press **Win + R**, type `regedit`, press Enter, go to
   `HKEY_CURRENT_USER\Software\AccountSwitcher` and delete that key.

## Questions and problems

Something not working? [Report it here](https://github.com/ahizechi/AccountSwitcher/issues). If you've found a
security problem, please follow [SECURITY.md](SECURITY.md) instead of posting it publicly.

Developers: see [building from source](docs/building.md).

## Licence

AccountSwitcher is free and open source under the [MIT licence](LICENSE). It uses the [Geist](https://vercel.com/font)
font under the [SIL Open Font License](assets/Geist-OFL.txt).

AccountSwitcher isn't made or endorsed by Riot Games. Riot Games, VALORANT, League of Legends and Teamfight Tactics are
trademarks of Riot Games, Inc.
