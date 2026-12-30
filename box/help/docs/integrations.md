---
title: Integrations
description: Connect apps, add MCP servers and skills, and let agents browse in each computer's own browser.
updated: 2026-12-29
---

## Apps

Open **Marketplace › Browse** (⌃8) to connect the services you use, like your code host, issue tracker, mail or calendar. Pick one and click **Connect**. Once it's connected, your agents and bots can use it as tools. **Marketplace › Yours** has everything you added, and what needs you to sign in comes first.

Click an integration to see its sign-in, its address and which computers have it. If its sign-in has expired, choose **Reconnect** where offered. **Try It** opens a session with a draft message.

To sign out on one computer, open **…** beside that computer and choose **Sign Out**. If there’s no list of computers, look for **Sign Out** in the integration’s **…** menu. Some integrations don’t offer sign-out.

To remove the integration, choose **Remove…** in the integration’s **…** menu. If Kuvo asks where to remove it, choose **This computer only** or **All computers**.

You can also ask any agent: “Connect Linear” or “Remove Notion”. It shows you a card in the chat, and nothing is added or removed before you say yes. **Connect** and **Sign In** on that card open Marketplace, where you sign in. The agent never sees your sign-in or key.

<!-- picture: Marketplace › Yours with a few integrations and skills -->

## MCP servers

An MCP server is a program or a web service that gives agents more tools. Open **Marketplace › Add › Integration…** to add one yourself. You can also paste its link or start command at the top of Marketplace. A link is added on all your computers; a command runs on the computer you pick.

Or give an agent the server's link or its instructions and ask it to add the server. Its card shows the whole command or address before you choose **Add**. An agent can turn a server off for you at once, with **Undo** in the chat, and in a chat with Full Access also on. Removing one waits for your answer.

If a link needs a key, paste it into **Key** as you add it. Kuvo keeps it in your Vault. If it needs headers of its own instead, leave **Key** empty and add them under **Advanced**, at **Headers**. For a command, **Advanced** has **Environment variables**.

## Skills

A skill is a set of instructions, and sometimes scripts, that an agent loads when a task calls for it. To add one, copy the link you have and paste it into the field at the top of **Marketplace**: a repository on GitHub, a person's page there, a website that offers a skill, or a line that starts with `npx skills add`. Kuvo shows what it is and what's inside before anything is added. Where there are several, you choose. A folder or a ZIP works too: drop it on the page, or use **Marketplace › Add › Folder or ZIP…**. The skills of your other coding agents are under **Marketplace › Add › From Your Other Agents…**.

To write one yourself, use **Marketplace › Add › New Skill**. A new session opens with “Write a skill for” typed: finish the sentence, and the agent shows you the skill before you add it. To change one, open it and use **Change…**. A chat opens with the skill as it is, for you to edit and save, or to tell an agent what should be different.

An agent does all of this too when you ask: “Add the skills from this repository”, “Turn off the release skill here” or “Update my skills”. New skills and updates come on a card with their text and scripts, for you to add or not. Restoring one asks on a card too. Turning one off and deleting it happen at once, with **Undo** in the chat. In a chat with Full Access, so do turning one on again and saving one that's only text.

Turn a skill off or open it in **Marketplace › Yours**. Its page shows its files and where it came from, with **Check for an Update** and **Remove…** in the **…** menu. A skill you removed stays under **Recently Deleted**, at the foot of **Yours**, for 30 days. Kuvo's own are in **Marketplace › Browse**, and under them collections by others, which Kuvo hasn't checked.

When GitHub takes no more requests from your computer for a while, your link stays at the top of the skills in **Marketplace › Yours** with the time Kuvo looks again. You can leave the page. Kuvo tells you what it found and adds nothing by itself. **Stop** ends it.

## The built-in browser

Each computer has a browser of its own. Agents open pages in it, read them, click and type. To watch, open **Browser** in the side panel: you can use the page yourself too, with Back, Forward, Reload and its address bar.

The browser starts when an agent first browses.

## Sign-ins

When a page needs you to sign in, the agent asks you in the conversation. Type the sign-in in that card. Kuvo fills it in on the page, and the agent never sees it.

Kuvo can save the sign-in in your [Vault](/docs/vault/). Leave **Only for Signing In** on to keep the password out of commands. Agents can read API keys you allow them to use in commands.

**Settings › Vault** lists what's saved. Once you’ve saved an item, you can turn **Offer to save sign-ins** on or off there. If you chose **Never** for any sites, you can see them there too. The browser's **Search engine** is in **Settings › General**.
