---
title: Settings
description: What's in Settings, and Kuvo's keyboard shortcuts.
updated: 2026-12-26
---

Open **Settings** with ⌘, or the button at the foot of the sidebar. The sidebar then lists this app's own settings first, then your computers by name. The search finds settings in both.

<!-- picture: Settings, with Permissions open -->

## Your settings

This app's own, on this computer, with what's the same on all your computers:

- **Kuvo Account**, **General** (light or dark, themes and text size, which key sends, the time zone bots’ schedules go by, the search engine of Kuvo’s browser, and whether you share anonymous usage) and **Notifications** (what you’re told about, and with a sound or not).
- **Updates**: which computers have the newest Kuvo, and how new versions of Kuvo and of your coding agents are installed on all of them.
- **Accounts**: your sign-ins to the coding agents and their providers, each listed once under its agent. A row says which computers the account is on when it isn’t on all of them, and where it’s signed out.
- **Sessions**: one text of instructions for every coding agent, the model new sessions start with, how hard it thinks, how branch names start, the model subagents use, suggestions for what to write next, whether bots are suggested, when old sessions are archived, and your own subagents.
- **Permissions**: how much new sessions ask, on every computer or differently on one, and what’s the same in every session.
- **Vault**: the sign-ins, keys, files and notes your bots can use.

A choice changed on one computer counts on all of them. For a day, its row says which computer changed it and what it was, with **Undo**. Where a computer can't use what's chosen, the row says so and what happens there.

## A computer's settings

Each computer keeps these for itself. Pick the computer in the sidebar, then a tab:

- **Overview**: how much is free, whether it stays awake while agents work, and whether your other computers can start work there. The last two can be changed while it's away: they count once it's back. “Your other computers can start work here” is a preference among computers you trust, so turning it off still allows messages, moves and shared settings.
- **Projects**: **New Projects** (where projects your bots make go).
- **Storage**: how much is free, what Kuvo takes, its worktrees and where new ones go, old sessions and downloads.
- **Advanced**: Kuvo's logs, and anything else.

MCP servers and skills are in **Marketplace**.

## Permissions

In **Settings › Permissions**, choose what new sessions start in: **Ask First**, **Accept Edits** or **Full Access**, which works without asking. It counts on all your computers. With **Different on One Computer…** one of them starts them another way.

A project can bring programs of its own, like tool servers and hooks. Kuvo asks once before they start. In Full Access a project's own programs start without asking, unless you turned them off. **Project Tools**, further down, lists them, with **Turn Off** and **Review**.

A session's own mode menu changes how much that session asks, and nothing else.

**Asked Most This Week** lists what your agents asked you about most, on all your computers together. **Stop Asking** lets them go on without asking from then on, in every session, and **Undo** takes that back. Kuvo keeps only what a rule would name, like `npm test`, with how often and in which project, for eight days and only on your computers.

Under **Always the Same, in Every Session**, add a command, a file or a website and pick **Never ask**, **Always ask** or **Never allow**. Where several are for the same thing, **Never allow** counts first, then **Always ask**; a **Never ask** counts over **Always ask** only where it's for a part of it, like `git push origin *` within `git push *`. That holds whatever a session is set to, in Full Access too, and for every coding agent that asks Kuvo first. Where one of yours doesn't, the row names it.

## Ask an agent to change it

In any chat, ask an agent: “Turn the sound off”, “Make the text larger”, “Use the dark theme” or “Free some space on Lab”, with the name of any of your computers. What's easy to put back is done at once, and a line in the chat says what changed, with **Undo**. Deleting, and anything that gives agents more to do by themselves, waits for you on a card.

How the app looks, sounds and notifies belongs to each computer you use it on. An agent changes it where you are now. If you're at two computers, it asks which one. The app has to be open there.

If the other computer is off, the agent tells you, and nothing is changed later without you. A card that's already open waits until the computer is back. The agent can't change **Permissions** on another computer, or whether that computer takes work from your others.

## Keyboard shortcuts

These are a Mac's. On Windows and Linux, ⌘ and ⌃ are Ctrl, ⌥ is Alt, ⇧ is Shift, Return is Enter and ⌫ is Backspace.

| Shortcut | What it does |
|---|---|
| ⌘N | New session |
| ⌘O | New project |
| Return | Send, or steer while the agent works |
| ⌘Return | Queue for after this run |
| ⇧⌘M | Choose a model |
| ⌘K | Search everything |
| ⌘B | Show or hide the sidebar |
| ⌥⌘0 | Show or hide the side panel |
| ⌥⌘I | Show Changes |
| ⌥⌘F | Show Files |
| ⌘R | Rename a session |
| ⌘⌫ | Archive a session |
| ⇧⌘⌫ | Delete a session |
| ⌃1 to ⌃8 | Bots, Sessions, Work Queue, Computers, Settings, Insights, Library, Marketplace |
| ⌘[ and ⌘] | Back and forward |
| ⌘, | Settings |
| ⇧⌘K | Accounts |
| ⇧⌘L | Switch light and dark |

**Help › Keyboard Shortcuts** lists them all, and you can search it.
