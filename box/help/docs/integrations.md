---
title: Integrations
description: Connect apps, add MCP servers and skills, and let agents browse in each computer's own browser.
updated: 2026-12-08
---

## Apps

Open **Marketplace › Integrations** (⌃8) to connect the services you use, like your code host, issue tracker, mail or calendar. Pick one and click **Connect**. Once it's connected, your agents and bots can use it as tools.

Browse ready-made bots in **Marketplace › Bots** and skills in **Marketplace › Skills**. Both are free on all your computers.

<!-- picture: Marketplace › Integrations with one app's Connect sheet open -->

## MCP servers

An MCP server is a program or a web service that gives agents more tools. To add one yourself, open **Marketplace › Integrations › Add Integration**, paste its link or the command that starts it, and click **Add**. A link is added on all your computers; a command runs on the computer you pick.

For a server that takes a key, open **Advanced** in the same sheet: a link gets **Headers**, a command **Environment Variables**. An Authorization header names an environment variable rather than holding the key, like `Bearer {env:NAME}`.

## Skills

A skill is a set of instructions, and sometimes scripts, that an agent loads when a task calls for it. Add, change or remove them in **Marketplace › Skills**.

## The built-in browser

Each computer has a browser of its own. Agents open pages in it, read them, click and type. To watch, open **Browser** in the side panel: you can use the page yourself too, with Back, Forward, Reload and its address bar.

The browser starts when an agent first browses.

## Sign-ins

When a page needs you to sign in, the agent asks you in the conversation. Type the sign-in in that card. Kuvo fills it in on the page, and the agent never sees it.

Kuvo can save what you type for next time, in the computer's **Vault**. Sign-ins and keys in the vault are used by agents without their ever seeing them.

**Settings › Browser** sets the browser's search engine, whether Kuvo offers to save sign-ins, and the sites you told it never to offer for. **Settings › Vault** lists what's saved.
