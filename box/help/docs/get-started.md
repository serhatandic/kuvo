---
title: Get started
description: Download Kuvo, sign in to your coding agents, and start your first session.
updated: 2026-12-27
---

## Supported platforms and how to install Kuvo

Kuvo runs on macOS, Windows and Linux. It's free for personal use. [Download it](https://www.kuvo.run/download/) for your computer:

- **macOS 26 or later on Apple silicon** — Open `Kuvo.dmg`, drag **Kuvo** to Applications, then open it.
- **Windows 11** — Run `KuvoSetup-x64.exe` for Intel or AMD, or `KuvoSetup-arm64.exe` for Arm, or use the PowerShell line below. You can open Kuvo from the Start menu.
- **Linux on x86-64 or Arm64** — Run the line below in a terminal, as your usual user, without `sudo`.

### From the terminal

On a Mac or on Linux, one line downloads Kuvo, checks it and installs it for you:

```sh
curl -fsSL https://kuvo.run/install.sh | sh
```

On a Mac it goes in Applications and opens. If Kuvo is already there, the line only opens it. On Linux, run the line again to update or repair Kuvo.

On Windows, run this in PowerShell. It picks the setup for your PC, downloads it, checks it and opens it:

```powershell
irm https://kuvo.run/install.ps1 | iex
```

On a Linux server without a desktop, get a code from **Settings › Add a Computer…** on your first computer. Run this on the server and enter the code when asked.

```sh
curl -fsSL https://kuvo.run/install.sh | sh -s -- --server
```

If Kuvo warns that cron isn’t running, it won’t start by itself after a reboot. Follow the instructions to start cron and run the server command again.

## First launch

Already using Kuvo elsewhere? Follow [Add a computer](/docs/computers/#add-a-computer) to join it.

When you first open the app, Kuvo sets itself up on this computer. On a Mac with sessions from an earlier version, Kuvo moves them over first.

When Chief shows the plans, click yours to sign in. Kuvo installs the agent if needed. If your plan comes with an API key, pick its provider under the plans. Without a plan, choose **Use a Free Model** when offered.

Click **Start** when a plan is ready. **Go On** lets you continue while an agent installs. To sign in later, choose **Skip for Now**, then open **Settings › Accounts** when you’re ready.

On a Mac, you can start without giving Kuvo access to your screen or files. When an agent needs a macOS permission, it can ask in the conversation and say why.

Choose **Open System Settings** on the card. On the Mac named there, switch on **Kuvo Helper** for that permission. If macOS offers **Quit & Reopen**, choose it. Kuvo checks again and the agents waiting for that permission carry on automatically.

**Screen Recording** lets agents see your screen. **Accessibility** lets them click and type in other apps. **Full Disk Access** lets them read and change protected files across the Mac.

Choose **Not Now** to have the agents go on without that permission. You can change it later in **Settings**: pick the Mac, then **Overview**.

## Meet Chief

After setup, Kuvo opens your conversation with Chief. Pick one of the jobs Chief suggests or write your own request. You can use bots without a project. To work in a folder later, open [Sessions](/docs/sessions/).

## Add your other computers

Open **Settings** and click **Add a Computer…** to add a Mac, a Windows PC or a Linux computer. Its sessions and bots keep running there while this computer is off. See [Computers](/docs/computers/).

## Uninstall

Open **Settings**, pick the computer, then **Overview**. Click **Remove…** at the foot of the page. On Windows you can also uninstall Kuvo from **Installed apps**. On Linux you can also run `curl -fsSL https://kuvo.run/install.sh | sh -s -- --uninstall`.

Choose **Keep my sessions and bots** to have them back when you install Kuvo again, or **Delete everything** to erase them for good, with your settings, the Vault and the worktrees Kuvo made. Check the choice before you confirm. Your own project folders, coding agents and their sign-ins stay. Kuvo stops there and no longer starts by itself, and the app goes too: on a Mac, to the Trash.

On a Mac you can also just move the app to the Trash: Kuvo stops there about a minute later and keeps everything, and opening it again after a reinstall brings it all back.

To remove another computer, see [Computers](/docs/computers/).
