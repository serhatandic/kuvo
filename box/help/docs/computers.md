---
title: Computers
description: Add Macs and Linux servers over SSH, so sessions and bots run there too.
updated: 2026-12-12
---

Every computer you add is yours, and each runs Kuvo on its own: its own sessions, bots and coding agents. Use **Runs on** to choose where to start work.

Open **Computers** to see them all: how each is doing, what's at work there, and which version of Kuvo it runs.

<!-- picture: the Computers area with two computers side by side -->

## Add a computer

You can add a Mac or a Linux server you reach with SSH, like a Mac mini or a VPS.

1. In **Computers**, click **Add a Computer…**
2. Type its **SSH host**, the way you'd type it after `ssh`, or pick one from your SSH config.
3. Click **Add Computer**.

Kuvo installs itself there over SSH and shows each step. Once it's done, the computer appears in **Computers**, and its sessions and bots show in the app too.

## Sandbox

A sandbox is a computer like any other. Rent one from any sandbox company, or use one of your own, and add it with **Add a Computer…** over SSH. Your agents can then work there instead of on this computer.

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
