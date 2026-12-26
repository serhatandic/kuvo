# Kuvo's app on Windows: installing, switching versions, removing

How the app gets onto a Windows 11 PC and off it again. This PC's own Kuvo (the box) is in `%USERPROFILE%\.kuvo-code` and isn't part of this: the app sets it up as it first opens, and it updates itself.

## The layout

Installed for one account, with no administrator:

```text
%LOCALAPPDATA%\Programs\Kuvo\
    Kuvo.exe                    the launcher: the one path Windows knows
    current                     the version it opens: one line, v_0.8.0
    previous                    the one before it, while a new version proves itself
    versions\v_0.8.0\           a version, whole
        kuvo.exe                the app
        launcher.exe            the launcher this version came with
        box-release\…           the box's release the app carries (boxes.json, kuvo-box.exe, its pack)
```

What Windows knows of it, all in the account's own part of the registry and Start menu, and all naming `Kuvo.exe`, never a version:

| What | Where |
| --- | --- |
| Start menu | `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Kuvo.lnk`, with the app's ID (`run.kuvo.code`), so its taskbar button and notifications are the same app's |
| Installed apps | `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\run.kuvo.code` |
| `kuvo-code://` links | `HKCU\Software\Classes\kuvo-code` (`kuvo --register-links`) |
| The app's device key | Credential Manager, `run.kuvo.code.desktop:<Kuvo's folder>/link-identity` |

`box/crates/kuvo_installed_app` is the only code that knows this layout, which is [Linux's](linux-app.md) too. The setup, the launcher, the app and the box all use it.

**Rules**

- A version's folder is whole or not there: it's unpacked under another name (`v_0.8.0.new`) and renamed.
- `current` is replaced in one rename. Nothing else says which version opens.
- The launcher reads `current` each time it's run, starts that version's `kuvo.exe` with the arguments it was given, and ends. If that version's program isn't there or won't start, or ended twice without having opened, it starts `previous`. While a setup or a removal is changing the app, it waits a moment and then says so. It decides nothing else, so it rarely changes.
- Opened for a link, the launcher and the app take the link alone, never an argument after it: a link comes from anywhere.
- Nothing Kuvo keeps for a person is in this folder. Deleting it loses no session and no setting.

## The setup

`KuvoSetup-x64.exe` and `KuvoSetup-arm64.exe` (`gpui/windows_setup`) are one small program with a version's folder packed inside. It shows one small window, asks nothing, and opens Kuvo. Run again it updates to its version or repairs the one that's there, and reopens Kuvo.

1. Windows 11 only: on anything older it says so and stops.
2. It unpacks beside what's installed. Until here it can be cancelled.
3. It closes the app if it's open, as its close button does. Agents' work is the box's and goes on.
4. It renames the version into place, replaces the launcher if this one is different, writes `current`, registers the links, and writes the Start menu and Installed apps entries. Then the other versions go.

Every change is noted before it's made, and undone in reverse if a later one fails. If something can't be put back, the setup says so, and there's still a whole version to open. A setup that was killed (the power went) is tidied by the next one: a version under its own name is always whole.

It never goes back to an older version unasked: its window says so and offers it.

| Option | |
| --- | --- |
| `--quiet` | No window. Kuvo isn't opened, unless it was open. It says what happened in the terminal, or where its output is sent, and ends with 0 (installed), 1 (not), 2 (asked wrongly), 3 (a newer Kuvo is installed) or 4 (not Windows 11) |
| `--older` | Installs this version even over a newer one |

In PowerShell, wait for a windowed program like this one with `Start-Process -Wait -PassThru`, or by sending its output somewhere.

### From a terminal

```powershell
irm https://kuvo.run/install.ps1 | iex
```

`install.ps1` downloads the setup and opens it; everything else is the setup's. Each release publishes its own: `scripts/windows-installer.py` writes the version, the setups' address on the release's own tag, and their SHA-256 and sizes into `gpui/scripts/windows/install.ps1`. It goes on the version's tag and, just before `install.sh`, on the channel's (`beta`), where the website's address leads, as [on Linux](linux-app.md#from-a-release-to-the-command).

- It picks x64 or ARM64 by the PC's own processor, from the registry: an x64 PowerShell on an ARM64 PC is told it's on x64.
- The download gets an `.exe` name only once its SHA-256 is right. Its folder in the account's temporary folder goes when the setup ends.
- It changes no security setting or execution policy, takes no mark off a file and never asks for an administrator. Where Windows won't open the setup (Smart App Control may refuse an unsigned one), it says what Windows said.
- All of it is one block, so a script that's cut short runs nothing, and nothing of it stays in the window. It never calls `exit`, which would close that window: `$LASTEXITCODE` is 0 once the setup was opened and has ended, whatever its window said, and 1 where it wasn't opened.

## Switching versions

An update needs no setup: the PC's updater makes the app's new version ready, switches to it, and goes back if it doesn't open ([how](updates-unstoppable.md#the-installed-app)). On Windows:

- What's downloaded is `kuvo.exe` and `launcher.exe`. They're unpacked as `versions\v_<new>.next` and renamed to `versions\v_<new>`. If a virus scanner holds a file at that moment, the rename is tried again for a while.
- `DisplayVersion` in Installed apps says the version that opens now, also after going back.
- `Kuvo.exe` is replaced only once the new version has proved itself, and only if its `launcher.exe` is different.
- A version's folder can't go while something in it is open, so the old one goes once the old app has closed. Then one version is left, or two while the next is ready.
- What restarts the app is the old version's own program (`kuvo.exe --bring-back <process>`). It waits until the app is gone and runs `Kuvo.exe`. It goes by the versions' programs that run, never the launcher's own process, and opens the app again (five times at most, itself at last) until one runs or the person closed it. Where a setup or a removal holds the app for more than three seconds it goes, as its program is in their way, with the launcher waiting for them.

Kuvo takes `App::lock` while it changes which version opens, so a setup or a removal never runs at the same time. A setup run over a prepared update wins: what it installed is what opens, and only a newer release replaces that.

## Quitting

The tray's menu ends with Quit Kuvo, on Linux too (`box_at_work/tray.rs`). It asks first where something on this computer would stop: a session at work, work in the background, or a wake-up that's due later. Then:

1. The app closes as its close button closes it.
2. Kuvo stops as `kuvo/box/stop` stops it (`kuvo_keeper::pause`): `run/paused` says so, and the keeper stops the agents and the rest, and goes itself.
3. The rescue job and the sign-in task's minute rounds see the mark and leave Kuvo stopped.

It's over when the app is opened (its installer's `status` says `new` for a computer that was quit, and `new` starts what's there), and at the next sign-in. Windows runs one task for a sign-in and for each minute after it, so there the mark names the sign-in it was made in. On Linux cron's `@reboot` starts it.

Where Kuvo stopped without being quit and its sign-in task doesn't bring it back within the minute (it's gone, turned off, or its start failed), `status` says `new` too, and the open app offers Start Kuvo. `new` makes the task again where it's gone, turns it on and runs it, as the person's own task needs no administrator. A start that fails leaves the task and everything else as they are. Two that ask at once take turns by `updates/.install-media.lock`, so one starts.

A tray icon that's hidden in Settings has no Quit Kuvo. Kuvo in WSL is a computer of its own, which this doesn't stop.

## Removing

Installed apps runs `Kuvo.exe --uninstall`. That's Remove Kuvo's own sheet, in a window of its own, with the same two choices and the same words, described and carried out by the box:

- Where this PC's Kuvo runs, it's asked (`kuvo/removal`), as the app asks it.
- Where it doesn't, the box's program the app carries answers the same (`kuvo-box.exe uninstall-windows describe|keep|all <root>`), and the same worker does it. With no Kuvo set up, only the app goes.

The worker (`kuvo-box remove-kuvo`, `kuvo_setup::leaving`) runs from a copy outside every folder it removes. It stops Kuvo, keeps or erases `.kuvo-code`, removes its sign-in tasks, forgets Kuvo's own entries in Credential Manager, and then takes the app away (`App::remove`): its links and its Start menu entry, then, once its windows are closed, its folder in one step and its entry in Installed apps. The copy deletes itself once the worker has ended.

Windows moves a folder only while nothing in it is open, so All Data starts with that one move of `.kuvo-code`. If another program holds it (a terminal in a worktree, an editor), none of it has gone: Kuvo starts again and the window says what to close. (A PC in a setup with other computers has left it by then, and the window says that too.) Once it's moved the removal is decided, and what's left of one that's cut short after that goes when Kuvo is uninstalled again, installed again or started. Whoever asks from this PC learns how it ended from `uninstall-windows ended <root> keep|all`, as Kuvo itself has stopped by then.

Remove Kuvo in the app, and from another computer, is the same removal. What works without Kuvo stays, as everywhere: coding agents' programs and their sign-ins, projects, git and WSL.

After Keep Data, installing again goes on with the kept sessions and settings.

| Option | |
| --- | --- |
| `--uninstall --quiet` | No window; keeps Kuvo's data. Ends with 0 once Kuvo is being removed (the app's own folder goes seconds later), 1 where it isn't, saying why |
| `--uninstall --quiet --all-data` | Erases it too. Refused while a worktree of Kuvo's has changes that aren't committed |

## Building and testing

`scripts/build-desktop-pc.sh --box-release <folder> windows-x64` (or `windows-arm64`) builds the app, the launcher and the setup on the Windows build host. Signing goes in one place, `scripts/desktop-pc/sign.ps1`, which is called on the app's programs before they're packed and on the setup once it's built. With `KUVO_WIN_CERT_SHA1` configured, the same script signs the native programs and runtime before their pack is hashed. See [release setup](../releases.md#one-time-setup).

`scripts/desktop-pc/test-windows-setup.sh KuvoSetup-x64.exe [a newer KuvoSetup-x64.exe]` tests a built setup from start to finish in a Windows account of its own. Run it before each release.
