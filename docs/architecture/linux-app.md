# Kuvo's app on Linux: installing, switching versions, removing

How Kuvo gets onto a Linux computer and off it again, with one command. The layout is [the app's on Windows](windows-app.md), and the same code (`box/crates/kuvo_installed_app`) is the only code that knows it. This computer's own Kuvo (the box) is in `~/.kuvo-code` and isn't part of this: the app sets it up as it first opens, and it updates itself.

```sh
curl -fsSL https://kuvo.run/install.sh | sh                              # the app
curl -fsSL https://kuvo.run/install.sh | sh -s -- --server               # a computer without a screen
curl -fsSL https://kuvo.run/install.sh | sh -s -- --uninstall            # removes Kuvo
```

## The layout

Installed for one account, without root:

```text
~/.local/share/kuvo/
    kuvo                        the launcher (a short sh script): the one path the desktop knows
    current                     the version it opens: one line, v_0.8.0
    previous                    the one before it, while a new version proves itself
    .kuvo-desktop-install       says the folder is Kuvo's, and which data folder its menu entry is under
    versions/v_0.8.0/           a version, whole
        kuvo                    the app
        launcher                the launcher this version came with
        kuvo.png                its picture
        box-release/…           the box's release the app carries (boxes.json, its pack, kuvo-install, kuvo-install-bin)
```

What the desktop knows of it, all naming the launcher, never a version:

| What | Where |
| --- | --- |
| Its menu entry, which also opens `kuvo-code://` links | `$XDG_DATA_HOME/applications/run.kuvo.code.desktop` (`~/.local/share` by default) |
| Its picture | `$XDG_DATA_HOME/icons/hicolor/512x512/apps/run.kuvo.code.png` |
| The `kuvo` command | `~/.local/bin/kuvo`, a link to the launcher. Another program's `kuvo` stays, and the app is opened from its menu |
| The app's device key | the keyring, or `~/.kuvo-code/desktop/identity` where there's none |

**Rules**

- A version's folder is whole or not there: it's copied under another name (`v_0.8.0.new`), written out to the disk, and renamed.
- `current` is replaced in one rename. Nothing else says which version opens.
- The launcher reads `current` each time it's run and becomes that version's program. Where that isn't there, or ended twice without having opened, it's `previous`'s. It decides nothing else, so it rarely changes.
- Nothing Kuvo keeps for a person is in this folder. Deleting it loses no session and no setting.
- One thing at a time changes it: an install, an update, or a removal of Kuvo from its start to its end (`App::lock`: `~/.local/share/run.kuvo.code.changing`, there only meanwhile).

An app from before versions (its program at `~/.local/share/kuvo/kuvo`) is taken over by the next install. Its program is replaced by the launcher last, so it opens as it did until the new version can.

## From a release to the command

A release for Linux is three files, which `scripts/build-desktop-pc.sh` puts in one folder: `Kuvo-linux-x86_64.tar.gz`, `Kuvo-linux-aarch64.tar.gz` and `install.sh`. The script is the release's own: `scripts/linux-installer.py` writes the version, where the archives are, and each one's SHA-256 and size into `gpui/scripts/linux/install.sh`.

1. The archives and the script go on the release's own tag (`v0.8.0-beta.62`), whose files never change.
2. The script alone also goes on the channel's tag (`beta`), last, over the one before.
3. `https://kuvo.run/install.sh` is a redirect to that one (`releases/download/beta/install.sh`; `releases/latest/download/install.sh` once there's a stable release). So a release never needs a change to the website, and there's no moment when the script and its archives are two releases'.

The same script installs on a Mac, from the signed app's zip that Macs update from (`app-<version>-aarch64-apple-darwin.zip`). It checks the zip's SHA-256, then the app's signature, Kuvo's Developer ID and Apple's notarization with `codesign` and `spctl`, and puts it in Applications (`~/Applications` where the account can't write there). A Kuvo that's on the Mac already, whatever its version, is only opened: it updates itself. `--server` and `--uninstall` are for Linux. The release writes the script again once the Mac app is signed, so the one checked on the PC names no Mac app.

What's checked on Linux, in this order:

- The script is one set of functions, and its last line calls them: a script that's cut short runs nothing.
- The archive's size and SHA-256 are the script's, or it's deleted unopened.
- The box's program in it then checks the signature (Ed25519) of the release it carries, and its pack's SHA-256, before anything is put in its place.

The script needs a shell, `curl` or `wget`, `tar`, `gzip` and the basic tools every Linux has. It never asks for root. It works in `~/.kuvo-code-install`, which is gone when it ends; one that was killed is cleared by the next.

## Installing

`kuvo-box install-app <unpacked release>` puts the version there (`kuvo_installed_app::linux::put`) and says in plain words what it did. Run again it updates to its version or repairs the one that's there; the data stays.

1. Libraries the app needs and the system lacks are named, with the command that adds them there. Nothing is installed then, and Kuvo never runs that command itself.
2. The version is copied beside what's installed and renamed into place, then the menu entry is written, then `current`, then the launcher where it's different. Where a step fails, what was there is there still.
3. The app that's open is closed, as agents' work is the box's and goes on. The other versions go, and the new one opens, where there's a screen.

| It ends with | |
| --- | --- |
| 0 | done |
| 1 | not installed; what was there is as it was |
| 2 | asked wrongly |
| 3 | a newer Kuvo is installed (`--older` installs this one all the same) |
| 4 | inside WSL (from an unpacked archive), where the app isn't supported: WSL is added from Kuvo on Windows |
| 130 | stopped (Ctrl-C, or its terminal closed); what was there is as it was |

## A server

`--server` takes only the box's release out of the archive, and joins this computer to the person's others (`kuvo-install join`). The setup code is read from the terminal (`/dev/tty`), never from an argument or a variable, which other people on the computer could see. Compare the six digits in the terminal with Add a Computer and approve there only if the computer and number match. It works over SSH, as an ordinary user or on a server that has only root, and in WSL.

Kuvo starts again after a restart through the account's crontab. Where cron isn't running, the script says so, with the command that turns it on.

After Remove Kuvo, Keep Data it goes on with what was kept: the kept Kuvo is joined with the code and started, and its release isn't put over it either. `status` says what it is to the other computers (`kept`: `alone`, `member` where its removal stopped before it left them, `joining` where adding it wasn't finished).

Run again where Kuvo is set up (`kuvo-install again`), it puts Kuvo's files right and starts it where it doesn't answer, and has it look for an update. It never puts its own release over it: the computers of a setup update together.

## Quitting

Quit Kuvo in the tray is [Windows' own](windows-app.md#quitting). The shell keeper does it (`kuvo-start pause`), and Kuvo starts again when the app is opened or the computer restarts. WSL and a rented computer are started and stopped from outside, so they have none.

Nothing starts the shell keeper again if it ends before the next restart. The open app then offers Start Kuvo, and opening the app starts it too: the installer's `new` runs `kuvo-start box`, as cron does at a restart ([the same rules](windows-app.md#quitting)).

## Switching versions

As on Windows, an update needs no script: the computer's updater makes the app's new version ready, switches to it, and goes back if it doesn't open ([how](updates-unstoppable.md#the-installed-app)). On Linux:

- What's downloaded is `kuvo`, `launcher`, `kuvo.png` and `kuvo-install` (which goes in the version's `box-release`). They're unpacked as `versions/v_<new>.next` and renamed to `versions/v_<new>`.
- The new program is run before the switch, so one that needs a library this computer lacks is found then. The app stays as it is, and Settings › Updates names the library.
- The launcher is replaced in one rename, once the new version has proved itself. The menu entry names no version, so nothing else changes.

Kuvo takes `App::lock` while it changes which version opens.

## Removing

`--uninstall` is Remove Kuvo's own sheet in the terminal, with the same two choices and the same words, described and carried out by the box (`kuvo-box uninstall-linux`): it asks this computer's Kuvo where it runs (`kuvo/removal`), and otherwise does the same from the program that's installed. One that runs is always the one asked, as only it can leave your setup so your other computers know: it has as long as it needs while it answers at all, and where it says nothing for a minute, nothing is removed. `--uninstall --keep-data` and `--uninstall --all-data` ask nothing. All Data is still refused while a worktree of Kuvo's has changes that aren't committed, unless a person says yes to that.

The removal takes the app away on either choice, whoever asks: the script, Remove Kuvo in the app, or another computer. What works without Kuvo stays: coding agents' programs and their sign-ins, projects and git. An app that's open as Kuvo is removed has two minutes to be closed, then it's ended. Where something couldn't be taken away, the script names it and ends with 1, and running it again goes on with Kuvo's files, as the next install does. (The app's key in a keyring that's locked, or that no one is signed in to, is the person's to delete.) After Keep Data, installing again goes on with the kept sessions and settings.

## Building and testing

`scripts/build-desktop-pc.sh --box-release <folder> linux-x64`, then `linux-arm64`, with the same `--out`, makes the three files. `<folder>` is the signed box release for that processor.

`scripts/desktop-pc/test-linux-release.sh` makes a release signed with a test key, and `scripts/desktop-pc/test-install.sh <release> <newer release>` tests two of them on Linux from start to finish, with a web server on that computer in place of GitHub and a home folder of its own.
