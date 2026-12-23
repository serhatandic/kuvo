---
title: Get started
description: Download Kuvo, sign in to your coding agents, and start your first session.
updated: 2026-12-12
---

## Supported platforms and how to install Kuvo

Kuvo runs on macOS, Windows and Linux. On the [Kuvo releases page](https://github.com/serhatandic/kuvo/releases), check which installers your version includes. Download the one for your computer.

- **macOS 26 or later on Apple silicon** — Open `KuvoCode.dmg`, drag **Kuvo** to Applications, then open it.
- **Windows 11** — Run `KuvoSetup-x64.exe` for Intel or AMD, or `KuvoSetup-arm64.exe` for Arm. You can open Kuvo from the Start menu.
- **Linux on x86-64 or Arm64** — Download `install.sh`. In the folder where you saved it, run `sh install.sh` as your usual user, without `sudo`. On a server without a desktop, run `sh install.sh --server` instead and follow the prompts to join your setup.

## First launch

When you first open the app, Kuvo sets itself up on this computer. On a Mac with sessions from an earlier version, Kuvo moves them over first.

On the welcome screen, choose **Sign in** next to the account you use. Kuvo installs what it needs, then opens the sign-in page. Choose **More** to see other accounts or **Use an API key** to enter a key.

Once you’re signed in, choose **Continue**. You can choose **Skip for now** at any time and sign in later. Free models need no account.

If macOS needs to allow something first, Kuvo shows it next, with a button that opens System Settings.

To change sign-ins later, open **Settings**, pick the computer, then **Accounts**. See [Agents](/docs/agents/).

## Meet Chief

After setup, Kuvo opens your conversation with Chief. You can use bots without a project. To work in a folder later, open [Sessions](/docs/sessions/).

## Add your other computers

Open **Settings** and click **Add a Computer…** to add a Mac, a Windows PC or a Linux computer, with a setup code or over SSH. Its sessions and bots keep running there while this computer is off. See [Computers](/docs/computers/).

## Uninstall

Open **Settings** and pick the computer. Choose **Remove…** from the **…** menu beside its name. On Windows you can also uninstall Kuvo from **Installed apps**. On Linux you can run `sh install.sh --uninstall` from the folder where you saved the installer.

Choose **Keep what Kuvo has there** to keep Kuvo's folder for a reinstall, or **Delete it too** to erase it, including sessions, bots, the Vault and worktrees Kuvo made. Check the choice before you confirm. Your own project folders, coding agents and their sign-ins stay. On a Mac, quit Kuvo and move it from Applications to the Trash.

To remove another computer, see [Computers](/docs/computers/). For a rented sandbox, use **Cancel Sandbox…** on its page.
