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

`box/crates/kuvo_windows_app` is the only code that knows this layout. The setup, the launcher, the app and the box all use it.

**Rules**

- A version's folder is whole or not there: it's unpacked under another name (`v_0.8.0.new`) and renamed.
- `current` is replaced in one rename. Nothing else says which version opens.
- The launcher reads `current` each time it's run, starts that version's `kuvo.exe` with the arguments it was given, and ends. If that version isn't whole, it starts `previous`. It decides nothing else, so it rarely changes.
- Nothing Kuvo keeps for a person is in this folder. Deleting it loses no session and no setting.

## The setup

`KuvoSetup-x64.exe` and `KuvoSetup-arm64.exe` (`gpui/windows_setup`) are one small program with a version's folder packed inside. It shows one small window, asks nothing, and opens Kuvo. Run again it updates to its version or repairs the one that's there, and reopens Kuvo.

1. Windows 11 only: on anything older it says so and stops.
2. It unpacks beside what's installed. Until here it can be cancelled.
3. It closes the app if it's open, as its close button does. Agents' work is the box's and goes on.
4. It renames the version into place, replaces the launcher if this one is different, writes `current`, registers the links, and writes the Start menu and Installed apps entries. Then the other versions go.

Every change is noted before it's made, and undone in reverse if a later one fails. A setup that was killed (the power went) is tidied by the next one.

It never goes back to an older version unasked: its window says so and offers it.

| Option | |
| --- | --- |
| `--quiet` | No window. Kuvo isn't opened, unless it was open. It prints what happened and ends with 0 (installed), 1 (not), 2 (asked wrongly), 3 (a newer Kuvo is installed) or 4 (not Windows 11) |
| `--older` | Installs this version even over a newer one |

## Switching versions

An update needs no setup. The box of a PC that has the app installed (`App::of_this_account()`):

1. unpacks the app's new version as `versions\v_<new>.new`, checks it, runs its self-test there, and renames it to `versions\v_<new>`;
2. at the switch, calls `App::select("<new>", Some("<old>"))`. That writes `previous` and then `current`. The app that's open goes on running its own version until it restarts through the launcher;
3. updates `DisplayVersion` in the Installed apps entry (`Entry`), and the launcher if the new version's `launcher.exe` is different (rename it over `Kuvo.exe`);
4. once the new version has proved itself, removes `previous` and the old folder. To go back, it selects the old version again.

It takes `App::lock` while it changes any of this, so a setup or a removal never runs at the same time.

## Removing

Installed apps runs `Kuvo.exe --uninstall`. That's Remove Kuvo's own sheet, in a window of its own, with the same two choices and the same words, described and carried out by the box:

- Where this PC's Kuvo runs, it's asked (`kuvo/removal`), as the app asks it.
- Where it doesn't, the box's program the app carries answers the same (`kuvo-box.exe uninstall-windows describe|keep|all <root>`), and the same worker does it. With no Kuvo set up, only the app goes.

The worker (`kuvo-box remove-kuvo`, `kuvo_setup::leaving`) runs from a copy outside every folder it removes. It stops Kuvo, removes its sign-in tasks, keeps or erases `.kuvo-code`, forgets Kuvo's own entries in Credential Manager, and then takes the app away (`App::remove`): its links, its Start menu entry and pins, its folder, and last its entry in Installed apps. A removal that's cut short can be asked again from there. The copy deletes itself once the worker has ended.

Windows moves a folder only while nothing in it is open. So with All Data the worker first waits until `.kuvo-code` is free, before anything goes. If another program holds it (a terminal in a worktree, an editor), nothing is removed, Kuvo can start again, and the window says what to close. Whoever asks from this PC learns how it ended from `uninstall-windows ended <root> keep|all`, as Kuvo itself has stopped by then.

Remove Kuvo in the app, and from another computer, is the same removal. What works without Kuvo stays, as everywhere: coding agents' programs and their sign-ins, projects, git and WSL.

After Keep Data, installing again goes on with the kept sessions and settings.

| Option | |
| --- | --- |
| `--uninstall --quiet` | No window; keeps Kuvo's data. Ends with 0 once Kuvo is being removed (the app's own folder goes seconds later), 1 where it isn't, saying why |
| `--uninstall --quiet --all-data` | Erases it too. Refused while a worktree of Kuvo's has changes that aren't committed |

## Building and testing

`scripts/build-desktop-pc.sh --box-release <folder> windows-x64` (or `windows-arm64`) builds the app, the launcher and the setup on the Windows build host. Signing goes in one place, `scripts/desktop-pc/sign.ps1`, which is called on the app's programs before they're packed and on the setup once it's built. They're unsigned for now.

`scripts/desktop-pc/test-windows-setup.sh KuvoSetup-x64.exe [a newer KuvoSetup-x64.exe]` tests a built setup from start to finish in a Windows account of its own. Run it before each release.
