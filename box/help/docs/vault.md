---
title: Vault
description: Keep sign-ins, API keys, SSH keys, files and notes for your bots, choose who can use each one, and bring items in or take them out.
updated: 2026-12-27
---

The Vault keeps what your bots need to get into things: website sign-ins, API keys, SSH keys, files and secret notes. You choose which bots can use each one. By default, Kuvo sends each saved value encrypted to your other computers. Choose **Only on** to keep the value on one computer.

Open **Settings › Vault** to see your items.

<!-- picture: the Vault with a few items and one request under Waiting for You -->

## Add an item

Click **Add…** and pick what it is:

- **Sign-in**: a website's username and password. A bot signs in with it in Kuvo's browser, which fills it in on the page. Keep **Only for Signing In** on and the bot never sees the password.
- **API Key**: a key or a token. A bot gets it in the one command it runs with it.
- **SSH Key**: paste a private key, or make a new one. Bots sign with it through Kuvo's SSH agent and never see the private key. Click **Copy Public Key** to add it where it's needed.
- **File**: a file a bot needs, like a service account's key, up to about 700 KB.
- **Note**: secret text, like recovery codes or a server's details.

Under **Who can use it**, pick **My Bots**, **Only Some**, or **Nobody for Now**.

To change who can use an item later, click it. Under **Who Can Use It**, click **Add a Bot or Project…**, pick one, and choose **Without asking** or **Ask each time**. Then click **Add** and **Save**. To stop everyone from using that one item for a while, click **Add a Bot or Project…**, then **Back**. Tick **Pause access for all agents** and click **Save**.

When Kuvo's browser sees you type a sign-in, it offers to save it to the Vault.

## When a bot asks for something

A bot that needs a sign-in, a key, a file or a note it can't use asks you for it. Its request shows:

- in its conversation, as a card;
- in the group chat, when it asks while it answers there;
- in the bell, with a notification, like the other things that need you;
- on the Vault page, under **Waiting for You**.

Each says which bot asks, what for, and why. Open it and pick the item to give, once or from now on, or click **Don't Allow**. If what it needs isn't in the Vault yet, click **Give…** to add it: only that bot gets it. Answer it in one place and it's answered everywhere, on all your computers. A bot may go on with other work while it waits, but its request stays here, even when the computer restarts. Answer it later and the bot is told what you chose. The request goes only when you answer it, the bot takes it back, or the bot is deleted.

A notice and a notification name the bot and the item, never a value.

## Pause bots

To stop every bot from using the Vault at once, open the **…** menu beside **Add…** and choose **Pause Agents' Use**. A computer that's away stops when it reconnects. The page then says the Vault is paused: click **Let Them Go On** to end it.

A single bot that's paused shows under **Waiting for You**: click **Let Go On** to let it use the Vault again.

**Activity** lists what each bot used, and when, on every computer.

## Import from a password manager

Open the **…** menu beside **Add…** and choose **Import from a Password Manager…**. While your Vault is empty, click **Import…** instead. Kuvo reads an unencrypted export from 1Password (.1pux, .csv), Bitwarden or Vaultwarden (.json, .csv) and Proton Pass (.zip, .json, .csv):

1. Drop the export file in the sheet, or choose it.
2. Pick the items to add. Ones already in your Vault are marked, and what can't come over is listed.
3. Choose who can use them, and add them.

The file is read only on this computer and isn't kept. Delete it afterwards: Kuvo offers to move it to the Trash.

## Export your items

In the same **…** menu, choose **Export…** to save your sign-ins, API keys, SSH keys and notes to a file in Bitwarden's format. Other password managers and Kuvo's own import can read it. Files in the Vault and integration tokens aren't included.

The file isn't encrypted, so anyone who has it can read your passwords and keys. Keep it somewhere safe, and delete it once you're done with it.

Import and export from the app on the computer itself.

## What the Vault protects, and what it doesn't

- Values are sealed on each computer's disk, with a key that never leaves that computer.
- Between your computers, a value goes only sealed to the one computer it's for. The relay can't read it.
- To show a saved value, Kuvo uses your Mac’s identity check or Windows Hello where set up. Approval lasts five minutes and ends sooner if you lock the screen or quit the app. On Linux or without a system check, the app shows the value without asking.
- A bot never sees a sign-in kept for signing in only, or an SSH private key. It can read an API key, a file or a note it may use, so give those only to bots you trust with them.
- A program running as you on a computer, a coding agent in **Full Access** among them, can do what you can there, read the Vault's files too. The Vault keeps values from bots and from other people, not from your own account.
