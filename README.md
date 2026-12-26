<p align="center"><img src="docs/images/icon.png" alt="Kuvo" width="96" height="96"></p>

<h1 align="center">All your agents.<br>All your machines.<br>One app.</h1>

<p align="center">
  Kuvo runs coding agents and bots on every computer you own, and brings them together in one desktop app.<br>
  Use the plans you already pay for, an API key, or free models without an account.
</p>

<p align="center">
  <a href="#get-kuvo"><strong>Get Kuvo</strong></a> ·
  <a href="https://www.kuvo.run">Website</a> ·
  <a href="https://www.kuvo.run/docs/">Docs</a> ·
  <a href="https://github.com/serhatandic/kuvo/issues/new/choose">Report a bug</a>
</p>

<p align="center">
  <a href="https://github.com/serhatandic/kuvo/releases/latest"><img src="https://img.shields.io/github/v/release/serhatandic/kuvo?label=stable" alt="Newest stable release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-PolyForm%20Noncommercial-blue" alt="License: PolyForm Noncommercial 1.0.0"></a>
</p>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/screenshot-dark.webp">
  <img src="docs/images/screenshot-light.webp" alt="Kuvo: bots, group chats and projects from three computers in the sidebar, a chat with the bot that leads a plant shop's code, and beside it the three sessions it has at work on three different agents" width="100%">
</picture>

## What you get

- **Bots with one job each.** A bot keeps the build green or answers the support mail. It remembers what it learns, wakes itself up on a schedule, and tells you when it needs you.
- **Group chats.** Put bots and sessions in one chat, each on its own agent and computer. They argue it out, and one of them brings you the result.
- **The agents you already use.** Claude Code, Codex, Grok Build, Antigravity and OpenCode, as their makers built them. Pick the agent and model for each session, and see how much of each plan is left.
- **All your computers in one app.** Your Mac, your Windows PC, your Linux server. You add one with a code and approve it, and its work goes on while the others sleep.
- **One Work Queue.** You and your agents keep what's to do in one list, and you hand an item to a bot or a session.
- **Everything beside the chat.** Changes to review and commit, files, terminals, and a browser the agent uses while you watch.
- **A Vault for sign-ins and keys.** You choose which bot may use what. Website passwords and SSH keys can be used without the bot ever seeing them.
- **A Marketplace.** Connect the services you work with, and add skills and ready-made bots.

## Get Kuvo

What you see above is Kuvo 0.8. It's in beta on Mac, Windows and Linux, and you can use it today. The newest stable version is 0.7.2, for Mac only.

| Your computer | Beta (0.8) | Stable (0.7.2) |
| --- | --- | --- |
| **Mac** with Apple silicon, macOS 26 or later | [Download](https://github.com/serhatandic/kuvo/releases/download/beta/KuvoCode.dmg) | [Download](https://github.com/serhatandic/kuvo/releases/latest/download/KuvoCode.dmg) |
| **Windows 11** | [Intel or AMD](https://github.com/serhatandic/kuvo/releases/download/beta/KuvoSetup-x64.exe) · [Arm](https://github.com/serhatandic/kuvo/releases/download/beta/KuvoSetup-arm64.exe) | |
| **Linux** on x86-64 or Arm64 | [install.sh](https://github.com/serhatandic/kuvo/releases/download/beta/install.sh) | |

On Linux, run `sh install.sh` in the folder you saved it in, without `sudo`. On a server without a screen, run `sh install.sh --server`.

Then:

1. Open Kuvo and sign in to an agent you use, or skip that and start with a free model.
2. Tell your first bot what to do, or open a project folder and start a session.
3. To add another computer, choose **Settings › Add a Computer…** and type the code it shows on the other one.

[Get started](https://www.kuvo.run/docs/get-started/) has the details.

## How it works

Every computer runs its own Kuvo in the background. It runs the agents installed there, keeps their conversations, and goes on when the app is closed. The app shows you all of them.

Your computers reach each other through Kuvo's relay. What they send is end-to-end encrypted, so the relay can't read it. Kuvo keeps its files in `~/.kuvo-code` on each computer.

[How Kuvo works](docs/architecture/how-kuvo-works.md) explains the parts, and [docs/architecture](docs/architecture) goes into each one. Both the app and what runs behind it are written in Rust.

## Build on Kuvo

Four things are meant for others to use: [skills](docs/architecture/skills.md) (a folder with a `SKILL.md`), the [bot import file](docs/architecture/bot-import.md) (`kuvo-import.json`), `kuvo-code://` links that open a session, and the `kuvo-wake` command that wakes an agent later. Everything else, the [protocol](protocol/PROTOCOL.md) included, is internal and changes without notice.

## Build from source

On a Mac with Apple silicon, Xcode 27 or later and Rust:

```sh
git clone https://github.com/serhatandic/kuvo.git
cd kuvo/gpui
../scripts/cargo-locked.sh run -p kuvo
```

[gpui/README.md](gpui/README.md) covers Rust setup, Windows and Linux, and [box/README.md](box/README.md) the part that runs in the background.

## Contributing and security

Bug reports and ideas are welcome as [issues](https://github.com/serhatandic/kuvo/issues). Kuvo doesn't accept outside pull requests or code contributions. Report vulnerabilities privately, as the [security policy](SECURITY.md) describes.

## License

Kuvo is source-available under the [PolyForm Noncommercial License 1.0.0](LICENSE). You may use, study, modify and redistribute it for permitted noncommercial purposes. Commercial use, including monetizing a fork or derivative, requires a separate written license from the copyright holder: write to [info@kuvo.run](mailto:info@kuvo.run). See [NOTICE](NOTICE) for the required copyright notice and [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt) for the licenses of included dependencies.

Kuvo is an independent project. It isn't affiliated with the companies and projects whose agents, models and tools it works with.
