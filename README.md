# AccountSwitcher

**Switch between your Riot accounts in one click.**

[![Downloads](https://raw.githubusercontent.com/ahizechi/AccountSwitcher/badges/downloads.svg)](https://github.com/ahizechi/AccountSwitcher/releases)

Save your Riot accounts once, then pick one from the taskbar. AccountSwitcher closes the game, reopens the Riot
Client and signs you in, so you don't have to type a username and password again. It can also start VALORANT,
League of Legends or Teamfight Tactics for you once you're in.

https://github.com/user-attachments/assets/82af39c6-5057-4a42-ba62-c2f7ce56bca6

<p>
  <img src="docs/flyout.png" height="300" alt="The AccountSwitcher panel: five saved accounts with the last used one marked by a green dot, each with its username, RR and VALORANT rank icon; Add account; and along the foot Deceive (a tick box), what opens after sign-in (Valorant) and Settings">
  <img src="docs/settings.png" height="300" alt="AccountSwitcher settings: theme, accent colour, check boxes for Glass, Usernames, Ask to close games and Startup, Deceive, the version number and Quit">
  <img src="docs/add.png" height="300" alt="Adding an account: boxes for a nickname, the Riot username and the password, the game tags #VAL, #LOL and #TFT, with Cancel and Save">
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
- **Switch:** click an account. AccountSwitcher signs you in to it, first signing the Riot Client out of any account
  it kept signed in ("Stay signed in"). The green dot shows the account you used last.
- **Ranks:** each account shows its rank for the game picked at the bottom: VALORANT's icon and RR, or League of
  Legends' (Solo/Duo) or Teamfight Tactics' emblem, division and LP. With **Riot Client** picked, it shows the rank
  of the game the account is tagged for. A rank shows once you've signed in to the account through AccountSwitcher.
  VALORANT ranks are read while you're signed in to the Riot Client; League and TFT ranks while League or TFT is
  open (the League client reads only accounts on its own region). Ranks refresh when you open AccountSwitcher.
  If you sign in to a different account by hand while AccountSwitcher is signing you in, a rank can land on the wrong
  row; switching to either account again puts it right.
- **Open a game straight away:** at the bottom, click the game button (it shows **Riot Client** at first) and pick
  **Valorant**, **League of Legends** or **Teamfight Tactics** before you click an account. Pick **Riot Client** to
  stop at the Riot Client.
- **Tags:** tick **#VAL**, **#LOL** or **#TFT** when you add or edit an account. Picking a game at the bottom then
  lists only the accounts tagged for it, plus any account with no tags. **Riot Client** lists them all.
- **Change or remove an account:** point at it and click the pencil that takes the rank's place.
- **Reorder accounts:** point at an account and drag it by the dotted handle at the end of its row. With the keyboard, move to an
  account and press **Alt+Up** or **Alt+Down**. The order is kept.
- **Settings** (the sliders button at the bottom): choose a light or dark look and a colour, then tick or untick:
  - **Glass:** turn the panel into a sheet of glass, with what is behind it showing through.
  - **Usernames:** show each account's Riot username. Untick it to hide them, which is handy when streaming.
  - **Ask to close games:** ask before closing a running game. Unticked, switching closes it straight away.
  - **Startup:** start AccountSwitcher with Windows.
- **Appear offline:** if you use [Deceive](https://github.com/molenzwiebel/Deceive), tick **Deceive** and choose
  `Deceive.exe` the first time. Each switch then starts the Riot Client through Deceive, so you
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

AccountSwitcher updates itself. It checks for a new version every 10 minutes, installs it in the background and restarts
when you're not using it. To check straight away, open **Settings** and click the version number.

## Privacy

Your passwords are kept by Windows on your PC, and AccountSwitcher only ever enters them into the Riot Client. It
doesn't collect anything about you.

To show ranks, AccountSwitcher asks the Riot Client on your PC who is signed in, then asks Riot's VALORANT servers
for your saved accounts' ranks, the same way the game does. League and TFT ranks come from the League client on
your PC while it's open. Riot doesn't document either for other apps. The ranks stay on your PC.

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
font under the [SIL Open Font License](assets/Geist-OFL.txt). The VALORANT rank icons and League of Legends ranked
emblems in [assets/ranks](assets/ranks) belong to Riot Games and aren't covered by the MIT licence.

AccountSwitcher isn't endorsed by Riot Games and doesn't reflect the views or opinions of Riot Games or anyone
officially involved in producing or managing Riot Games properties. Riot Games, and all associated properties are
trademarks or registered trademarks of Riot Games, Inc.
