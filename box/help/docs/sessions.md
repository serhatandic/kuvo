---
title: Sessions
description: Talk to a coding agent in a project, steer it while it works, and review what it changed.
updated: 2027-01-01
---

A session is a conversation with a coding agent, with or without a project. It keeps going on the computer you choose while the app is closed.

## Start a session

Press ⌘N (Ctrl+N on Windows and Linux), or choose **File › New Session**. Above the message field, pick the project, on any of your computers, or **No project** for a plain chat. In the message field:

- **Runs on** picks the computer. It goes with the project you pick.
- The model menu picks the agent and model (⇧⌘M).
- **Local** works in the project's folder. **Worktree** works in a copy on a branch of its own.

To add a project, click **+** at the top of the sidebar, then **New Project…**, or choose **File › New Project…** (⌘O). Name it and add its folders, all on one computer. A new session can start one too: click the project’s name over the message field, then **New Project…**.

## Send, steer and queue

By default, Return sends (Enter on Windows and Linux). To change it, open **Settings › General › Send with**.

- While the agent works, **Send** gives it your message at its next step. If the agent can only take messages when it finishes, your message waits until then.
- To queue a message for after this run, press ⌘Return (Ctrl+Enter on Windows and Linux). If you chose ⌘Return or Ctrl+Enter to send, add Shift to queue.
- Queued messages wait above the field. On a waiting message, **Send Now** stops the current step and gives the agent that message.
- **Stop** stops the current step.

After an agent tells or asks you something, the field can suggest what you'd write next, in faint words: **Tab** or **→** puts it in the field to change or send, **Esc** puts it away. It stays until you write or the agent tells you something new, also while the agent works on. It's off until you turn it on: open **Settings › Sessions** and pick a model at **Suggest what to write next**. The model you pick counts on all your computers. Your recent messages go to that model, and each suggestion uses a little of its plan.

Type `@` to mention a bot or session. Drop files on the field, or click **+** (**Attach Files**) in it, to send them along.

## Edit a sent message

Choose **Edit** on your message, change the words and click **Send**. **Cancel** keeps the original. Sending stops any current turn and replaces the message and everything after it. Kuvo restores the project files it kept for that point and the agent continues from the edited message. Check any changes you made while an agent’s command was running. Kuvo can’t always tell them apart from the agent’s.

## Continue with another agent

You can carry on the same conversation with another agent at any time, for example when a plan's limit is reached.

1. Open the model menu in the message field (⇧⌘M).
2. Pick a model from another agent.
3. Send your next message. The new agent goes on in the same conversation and folder. A conversation that waits at a limit goes on by itself once you've picked.

This works between any of the agents Kuvo runs, in either direction, and you can switch back. If you switch while an agent is working, the new one takes over after the current step. Grok Build finishes its turn first.

The new agent gets your messages, the earlier answers, the commands that ran and the file changes. Long command output is cut to its end, and older parts of a long conversation can be shortened. The first agent's own inner state doesn't come along, so if something matters, say it again in your message.

Kuvo doesn't switch by itself. At a limit, the conversation waits until the limit resets or you pick another model. A bot can switch the sessions it started: tell it when, like "when one plan runs low, carry on with another".

<!-- picture: a session with the side panel open on Changes -->

## The side panel

Open it with ⌥⌘0 or the button at the top right. Each session has its own tabs, and **+** opens a new one:

- **Changes** (⌥⌘I): what changed in the project, file by file. Discard a change, or write a message and click **Commit** or **Commit and Push** (⌘Return).
- **Files** (⌥⌘F): the project's files.
- **Terminal**: a shell on the session's computer, in its folder.
- **Browser**: the computer's browser. Watch the agent browse, or use the page yourself. A page too wide for the panel is made smaller until it fits. Zoom with ⌘+, ⌘− and ⌘0, or the percentage beside the address. Kuvo remembers the zoom you choose for each site.
- **Side chat**: a quick question on the side, without interrupting the session.

Click **Expand Panel** beside the × (⌥⌘Return) to give the panel the whole window, and again to bring the session back. A dot on the button means the session has a reply or is waiting on you. Right-click a tab for **Close**, **Close Others** and **Close All**.

## Find files in the Library

Open **⋯** at the foot of the sidebar and choose **Library** (⌃7). It lists files you attached and results agents gave you across your computers. Filter by source or file type. In an item’s menu, **Show in conversation** takes you to its message when available. **Remove from Library** takes it out of the list.

## Worktrees

Pick **Worktree** before the first message, and the session works in its own copy of the project, on its own branch. Your project folder stays as it is. When it's done, open **Branches** from **Changes** and click **Merge into** your branch. Or click **Create Pull Request…** to push it for review.

Kuvo makes room by itself: a worktree nobody used for 14 days is put away, or sooner when the disk is almost full. Your commits, changes, new files and settings files like `.env` are kept, and all of it comes back when the session goes on. Only installed packages and build output don't. One that's in use is never touched. To see what your worktrees take, put one away yourself or choose where new ones go, open **Settings**, pick the computer, then **Storage**.

## Take a session to another computer

A session in a project can go on while your laptop is closed. Under the message field, pick another of your computers in **Runs on**, then click **Take Along**. It works between any two of them, also while the agent is working.

- **What goes:** the conversation with its side chats, the messages that wait, and the project’s files as they are, with your uncommitted changes. Installed packages and build output stay, and the agent installs what it needs there. Settings files like `.env` go only if you tick them.
- **Other sessions:** if more of them are working in the same folder, you can take them along too.
- **When you can leave:** the agent finishes its current step first. Keep the computer open until Kuvo says you can close it. If the agent isn’t signed in on the other computer, you sign in before anything goes.

While it’s away, the session stays where it was in the sidebar, with the computer’s name beside it. Your files at home stay as you left them. A session never comes home by itself.

To bring it home, pick your own computer in **Runs on**. Kuvo brings the files back and advances the original branch when it can do so safely. If you both committed on that branch, your branch stays where it is and the changes come back uncommitted. If you both changed the same lines, the session’s agent combines them. **Review Changes** shows what came home, and **Undo** takes the changes out again for a week.

With Kuvo 0.8.1 on both computers, run `git branch --list 'kuvo/visit/*'` in your project to find commits from other branches, detached commits, tags, stashes and commits that couldn't go on your branch. Each name ends in the first 12 characters of the commit ID. You can inspect one with `git show` and its branch name, or use `git stash apply` with a saved stash branch. Your existing branches, tags and stash list stay as they were when Kuvo saves these extra commits. If any commits stay behind, the session shows which folder to open on the other computer.

If you staged a file and edited it again while away, Kuvo may be unable to put the staged version back in Git without disturbing your changes at home. In that case the session shows where Kuvo saved it under `~/.kuvo-code/box/kept-files/` on your home computer. It stays there after the week for Undo ends.

Both computers need Git and Kuvo 0.8.0 or newer. Projects with submodules or Git LFS can’t go yet: Kuvo says so before anything leaves.

## Move a chat or bot to another computer

You can move a chat you started with **No project**, or a bot with a folder of its own. A bot working in a project stays there. A session in a project [takes the project’s files along](/docs/sessions/#take-a-session-to-another-computer).

Both computers need to be connected for the move. If you choose a rented computer on standby, Kuvo wakes it first and waits for it to connect.

1. Wait for background commands and subagents to finish or stop them, including any in side chats.
2. Right-click the chat or bot in the sidebar, choose **Move to…** and pick the computer.
3. Check what will move. To take a bot's sessions along, tick **Also take its sessions**. Then click **Move**.

The conversation, its side chats and wake-ups go together. A bot takes its files and memory too. New messages and wake-ups wait during the move.

Vault items, integrations, browser sign-ins and unanswered questions stay on the original computer. So do sessions the chat or bot started, unless you take a bot's along. The agent can still reach the ones that stay.

## Manage sessions

Right-click a session in the sidebar to rename it (⌘R), pin it, archive it (⌘⌫) or delete it (⇧⌘⌫). Archived sessions leave the list. The search (⌘K) still finds them, marked Archived, and **Archived** at the end of the list opens them all. Open one to read it, bring it back with **Unarchive** (⌘⌫) or delete it. Writing in one brings it back by itself.

In **Settings › Sessions**, **Archive sessions nobody used** sets how long Kuvo waits, or choose **Never**. With a time set, a session can be archived sooner when its pull request is merged.

Sessions waiting for you stand above your projects. Click the arrow beside a session to see its subagents, side chats and sessions it started. With the session selected in the sidebar, → expands it and ← folds it.

Sessions your bots start don't fill the list: under a project, one line says how many there are and opens them all. One that waits for you still stands above your projects.

Drag the sidebar's edge to make it wider, or narrow enough to show only faces. ⌘B hides it, and a dot on its button says when something waits for you.
