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

On the welcome screen, find the coding agent you use. If it says **Not installed**, click **Install** when offered. If it says **Signed out**, click **Sign In**. Once an agent says **Ready**, click **Continue**. If none is ready, you can **Skip for now**.

## Sign in to your coding agents

**Agents and plans** lists the coding agents Kuvo can run. Sign in to the ones you use, with the plans you already have. If a row offers **Install**, you can install that agent here.

- **Use an API Key Instead…** adds a key for a provider rather than a plan.
- **Free models** need no account.

If macOS needs to allow something first, Kuvo shows it next, with a button that opens System Settings.

To change sign-ins later, open **Settings**, pick the computer, then **Accounts**. See [Agents](/docs/agents/).

## Pick where to work

**Where to work** asks for a computer and a folder on it. Pick one of the projects Kuvo found, **Choose a Folder…**, or **No project** to chat without a folder. Click **Continue** to start your first session. See [Sessions](/docs/sessions/).

## Add your other computers

Open **Computers** and click **Add a Computer…** to add a Mac or Linux server you reach with SSH. Its sessions and bots keep running there while this computer is off. See [Computers](/docs/computers/).

## Uninstall

Open **Settings**, pick the computer, then **Advanced**. Click **Remove Kuvo…**. On Windows you can also uninstall Kuvo from **Installed apps**. On Linux you can run `sh install.sh --uninstall` from the folder where you saved the installer.

Choose **Remove Kuvo, Keep Data** to keep Kuvo's folder for a reinstall, or **Remove Kuvo & All Data** to erase it, including sessions, bots, the Vault and worktrees Kuvo made. Check the choice before you confirm. Your own project folders, coding agents and their sign-ins stay. On a Mac, quit Kuvo and move it from Applications to the Trash.

To remove another computer, see [Computers](/docs/computers/). For a rented sandbox, use **Cancel Sandbox…** on its page.
