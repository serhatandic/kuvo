---
title: Privacy
description: What Kuvo keeps, where it keeps it, and what leaves your computers.
updated: 2026-12-26
---

You don't need an account to use Kuvo, and no server of ours keeps your work.

## What Kuvo keeps, and where

Each computer keeps its own work, in the `.kuvo-code` folder in your home folder: its sessions, bots and their memory, group chats, projects, Work Queue items, settings and logs. A session or a bot lives on the computer it runs on, and is kept only there unless you move it.

The app keeps its own settings on the computer you use it on, in `~/.kuvo-code/desktop`.

Sign-ins and keys you save in the **Vault** are kept in the Keychain on a Mac, and in encrypted files on other computers. Coding agents keep their own sign-ins where they always do.

Logs stay on the computer that wrote them. A few lines leave it only if you send them yourself, in a [bug report](/docs/troubleshooting/#send-a-bug-report) whose text you see first.

## Between your computers

Your computers reach each other through Kuvo's relay. What they send is end-to-end encrypted, so the relay passes it on without being able to read it. The relay also keeps which of your computers is the main one, and the highest Work Queue number given out, so two computers never use the same one.

## What leaves your computers

- **To the coding agents' makers and model providers**: what you send an agent, and what it needs to answer, like the files it reads and what its commands print. This goes where the agent you picked sends it.
- **Plan usage**: to show your usage circles, Kuvo asks each agent's maker how much of your plan is used, with your own sign-in.
- **Downloads**: Kuvo's updates from its releases on GitHub, or from `updates.kuvo.run` if they can't be had there; the browser (Chrome for Testing) from Google's storage, and on Linux the libraries it needs from Rocky Linux; coding agents from their makers' installers; and public lists of model prices, for Insights. Kuvo checks `api.kuvo.run` for the Marketplace list daily and when you open Marketplace.
- **Kuvo's own services**: when a computer calls them (your account, rented computers, passing on messages, anonymous usage), it says which version of Kuvo it runs, so older versions keep working. The Marketplace check says nothing about you or your Kuvo.
- **Apps and MCP servers you connect** get what your agents send them.

## Anonymous usage

Kuvo shares anonymous usage counts: which features are used and how well they work, crash and failure counts (never their messages), and how many pages Kuvo's browser opens in a day, never which pages or sites. They're tagged only with random IDs for each computer and your setup. Never your prompts, code, files, paths or names, and nothing from other tools' files. Our server sees the address a computer sends from, cuts off its last part, uses that for the country and roughly the region, keeps it with the events for 30 days, and never stores the whole address.

Nothing is sent until Kuvo has shown you a short note about it, once, at the bottom right of the window. **Turn Off** there, or **Share anonymous usage** in **Settings › General** at any time, stops it on all your computers. Debug builds, `DO_NOT_TRACK=1` and CI send nothing. The full list of what's sent is on [kuvo.run/privacy](https://kuvo.run/privacy#usage-data).
