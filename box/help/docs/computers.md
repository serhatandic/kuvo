---
title: Computers
description: Add your Macs, Windows PCs and Linux computers, so sessions and bots run there too.
updated: 2026-12-12
---

Every computer you add is yours, and each runs Kuvo on its own: its own sessions, bots and coding agents. Use **Runs on** to choose where to start work.

Open **Settings** to see them all: how each is doing, what's at work there, and which version of Kuvo it runs.

<!-- picture: the Computers area with two computers side by side -->

## Add a computer

You can add your own Mac, Windows PC or Linux computer, or a server. There are two ways: a setup code, or SSH.

### With a setup code

This works for any computer, and is the way to add a Windows PC.

1. On the computer you use now, open **Settings** and click **Add a Computer…**. If Kuvo asks which computer to add, click **Continue** beside **Add another computer**. If it also offers a computer from Kuvo, click **Connect Your Computer**.
2. Stay on **With a setup code**. Kuvo shows a code of 12 letters and numbers. It works once and lasts 15 minutes.
3. On the new computer, [install Kuvo](/docs/get-started/) and open it. On the welcome screen click **Join your setup**. If Kuvo is already set up there, open **Settings**, click **Add a Computer…**, then **Enter a code**.
4. Type the code and click **Request approval**.
5. Back on the first computer, check that both show the same number, then click **Approve**.

On a server without the app, run the command shown under the code there, and enter the code when it asks.

### Over SSH

For a Mac or Linux computer you reach with SSH, like a Mac mini or a VPS.

1. Open **Settings** and click **Add a Computer…**
2. Choose **SSH host**, then type it the way you'd type it after `ssh`, or pick one from your SSH config.
3. Click **Add Computer**.

Kuvo installs itself there and shows each step.

Once a computer has joined, it appears in **Settings**, and its sessions and bots show in the app too.

## Sandbox

A sandbox is a computer like any other. Rent one from any sandbox company, or use one of your own, and add it with **Add a Computer…**, over SSH or with a setup code. Your agents can then work there instead of on this computer.

## The main computer

One of your computers is the **main computer**. It approves new devices, keeps the list of your computers and shares settings. Kuvo picks it by itself, and another one takes over while it's away.

## While a computer is off

Each computer runs its own work. When one is off, its sessions and bots wait. Your other computers keep working. Changes you make to its bots reach it once it's back.

A bot on a server that's always on keeps working while this computer sleeps or is off.

## Updates

Kuvo updates itself on every computer. **Settings › Updates** shows which ones have the newest version, and says why where one couldn't get it, with **Try Again**. **Check Now** looks for new versions at once. There you also choose whether Kuvo's betas are installed too, and whether your coding agents update by themselves, get early versions too, or wait until you click **Update**.

## Remove a computer

Open the computer's page in **Settings** and choose **Remove…** from the **…** menu beside its name. Then choose whether what Kuvo has there stays or goes; the [uninstall steps](/docs/get-started/#uninstall) say what that is. A computer that isn't answering can leave now, and its files stay there. Remove Kuvo on it once it's back.

If you see **Unlink**, that leaves Kuvo running separately with its sessions and bots. Where offered, **Unlink + wipe** also erases Kuvo there, including its sessions and bots.

On your last computer, **Remove…** and then **Wipe This Computer** erases Kuvo's data there and ends the setup.
