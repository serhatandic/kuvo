---
title: Computers
description: Add your Macs and Linux servers, so sessions and bots run there too.
updated: 2026-11-27
---

Every computer you add is yours, and each runs Kuvo on its own: its own sessions, bots and coding agents. The app shows one computer at a time. To switch, pick the computer's name in the computer menu at the top of the window.

Open **Computers** (⌃4) to see them all: how each is doing, what's at work there, and which version of Kuvo it runs.

<!-- picture: the Computers area with two computers side by side -->

## Add a computer

You can add a Mac or a Linux server you reach with SSH, like a Mac mini or a VPS.

1. In **Computers**, click **Add a Computer…**
2. Type its **SSH host**, the way you'd type it after `ssh`, or pick one from your SSH config.
3. Click **Add Computer**.

Kuvo installs itself there over SSH and shows each step. Once it's done, the computer appears beside **This Mac**, and its sessions and bots show in the app too.

## Sandbox

A sandbox is a computer like any other. Rent one from any sandbox company, or use one of your own, and add it with **Add a Computer…** over SSH. Your agents can then work there instead of on your Mac.

## The main computer

One of your computers is the **main computer**. It approves new devices, keeps the list of your computers, and coordinates updates. To hand that role to another computer, click **Make Main** at the foot of its page in **Computers**, then **Hand Over Main Computer**.

## While a computer is off

Each computer runs its own work. When one is off or can't be reached, its sessions and bots wait, and your other computers keep working. Changes you make to its bots reach it once it's back.

A bot on a server that's always on keeps working while your Mac sleeps or is off.

## Updates

Kuvo updates itself on every computer.

## Remove a computer

Open the computer's page in **Computers**, and click **Unlink…** (or **Remove…** for an older setup) at the foot of the page:

- **Unlink** takes it out of your setup.
- **Unlink + wipe** also erases Kuvo there, with its sessions and bots. Confirm with **Unlink & Wipe** (or **Unlink & Queue Wipe** if the computer is off, to wipe it the next time it comes online).

Your last computer offers **Wipe…** instead, with **Wipe This Computer** in its confirmation sheet.
