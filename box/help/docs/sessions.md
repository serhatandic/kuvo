---
title: Sessions
description: Talk to a coding agent in a project, steer it while it works, and review what it changed.
updated: 2026-12-26
---

A session is a conversation with a coding agent. It runs on one of your computers, in a project, and keeps going while the app is closed.

## Start a session

Press ⌘N, or choose **File › New Session**. Above the message field, pick the project, on any of your computers, or **No project** for a plain chat. In the message field:

- **Runs on** picks the computer. It goes with the project you pick.
- The model menu picks the agent and model (⇧⌘M).
- **Local** works in the project's folder. **Worktree** works in a copy on a branch of its own.

To add a project, click **+** at the top of the sidebar, then **New Project…**, or choose **File › New Project…** (⌘O). Name it and add its folders, all on one computer. A new session can start one too: click the project’s name over the message field, then **New Project…**.

## Send, steer and queue

- **Return** sends. While the agent is working, what you send steers it: the agent reads it at its next step, without waiting for the run to end.
- **⌘Return** queues the message for after this run. Queued messages wait above the field. **Send Now** stops the agent's current step and gives it the message.
- **Stop** stops the current step.

After an agent tells or asks you something, the field can suggest what you'd write next, in faint words: **Tab** or **→** puts it in the field to change or send, **Esc** puts it away. It stays until you write or the agent tells you something new, also while the agent works on. It's off until you turn it on: open **Settings › Sessions** and pick a model at **Suggest what to write next**. The model you pick counts on all your computers. Your recent messages go to that model, and each suggestion uses a little of its plan.

Type `@` to mention a bot or session. Drop files on the field, or click **+** (**Attach Files**) in it, to send them along.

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
- **Browser**: the computer's browser. Watch the agent browse, or use the page yourself.
- **Side chat**: a quick question on the side, without interrupting the session.

## Worktrees

Pick **Worktree** before the first message, and the session works in its own copy of the project, on its own branch. Your project folder stays as it is. When it's done, open **Branches** from **Changes** and click **Merge into** your branch. Or click **Create Pull Request…** to push it for review.

Kuvo makes room by itself: a worktree nobody used for 14 days is put away, or sooner when the disk is almost full. Your commits, changes, new files and settings files like `.env` are kept, and all of it comes back when the session goes on. Only installed packages and build output don't. One that's in use is never touched. To see what your worktrees take, put one away yourself or choose where new ones go, open **Settings**, pick the computer, then **Storage**.

## Manage sessions

Right-click a session in the sidebar to rename it (⌘R), pin it, archive it (⌘⌫), delete it (⇧⌘⌫), or **Move to…** another of your computers. Archived sessions leave the list. The search (⌘K) still finds them, marked Archived, and **Archived** at the end of the list opens them all. Open one to read it, bring it back with **Unarchive** (⌘⌫) or delete it. Writing in one brings it back by itself.

Sessions waiting for you stand above your projects, each with what it needs. The others stay in their places.

Sessions your bots start don't fill the list: under a project, one line says how many there are and opens them all. One that waits for you still stands above your projects.

Drag the sidebar's edge to make it wider, or narrow enough to show only faces. ⌘B hides it, and a dot on its button says when something waits for you.
