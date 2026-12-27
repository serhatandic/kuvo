# What Kuvo leaves on people's computers

Keep Kuvo's data in its own folders. [What Kuvo keeps](architecture/kept-files.md) lists
the files, their limits and when they go. This page covers the places a change can miss,
especially outside `~/.kuvo-code`. Check the home folder and temporary directory after
install, update, removal and an interrupted run.

## On every computer

The box keeps its state, agents' runtimes, browser, helpers, trash and updates under
`~/.kuvo-code`. Give child processes their own working directory and home there, including
the engine's XDG folders and Chrome's profile, temporary folder and home. Bring the
browser's libraries and fonts along. Leave system packages, shell profiles and
`/usr/local` alone.

- The [keeper](architecture/updates-unstoppable.md) stages signed releases locally. Allow
  for the release in use, a newer one and a transfer or repair in progress. A release
  here can also repair or update another computer. Never treat it as a disposable download.
- Startup belongs to the account. Check the keeper **and** the [rescue jobs](architecture/updates-unstoppable.md#rescue-launch-jobs)
  when removing Kuvo. These use launchd on a Mac, tagged crontab entries on Linux and
  scheduled tasks on Windows. Leave unrelated entries intact.
- SSH host keys go in `ssh/known_hosts`. An SSH upgrade can reserve the account with
  `~/.kuvo-code-adding` and its lock. On Unix the Vault's agent sockets use
  `run/ssh-agents`. When the Mac socket path is too long, `kuvo_store::vault_ssh`
  uses a folder per installation under `/private/tmp/kuvo-ssh-<uid>`. Include that
  directory and the old `~/.kuvo-ssh` and `~/.kuvo-ssh-ctl` in removal checks.

## Desktop files

The app keeps its settings and computer list in `~/.kuvo-code/desktop`. The connection
log, `link.log`, rotates to `link.log.1` (`gpui/kuvo_box/src/link/log.rs`). Check
`gpui/kuvo/src/keeper.rs` for device identities and `open_shown.rs` for copies of files
opened from another computer.

| System | What to check outside the box |
| --- | --- |
| Mac | The app where the person installed it, usually `/Applications/Kuvo.app`, its Keychain items, preferences, WebKit and HTTP storage, caches and old logs. See `Places::mac_folders` in `kuvo_setup/src/leaving.rs`. The move from 0.7 reads `~/Library/Application Support/run.kuvo.code`. The app keeps new work in Kuvo's current folders. |
| [Windows](architecture/windows-app.md) | The per-user install under `%LOCALAPPDATA%\Programs\Kuvo`, Start menu, Installed apps, notification and link registrations and the Credential Manager entry. A named pipe handles a second launch. Copies of opened files stay in `desktop/shown-files`. |
| [Linux](architecture/linux-app.md) | The install in `~/.local/share/kuvo`, desktop entry, icon, links and `~/.local/bin/kuvo` if Kuvo owns it. Opened files use `run.kuvo.code/shown-files` in the user's cache. The launch socket and lock stay in `desktop`. |

On Linux, the device key can be in the keyring or in `desktop/identity`. A machine
that used the keyring has an `identity-keyring` marker. If the service is unavailable,
don't replace an unreadable key with a new file. The [Vault](architecture/vault-08.md)
has its own storage rules.

On a Mac, macOS can record Chrome for Testing's last run in Preferences even with
`CFFIXED_USER_HOME` set. Remove only the entry that names Kuvo's browser.
Installation and removal coordinate through `~/.kuvo-code-changing`. Check for
interrupted installer files under `~/.kuvo-code-install` and for a staged update
beside the app. [Mac updates](architecture/updates-unstoppable.md#the-mac) explain
`.kuvo-update` and why another account's old bundle can remain after uninstall.

## What belongs to the person

- **Agents.** Installing an agent can put its program in the user's own folders.
  Updates can run automatically when enabled. [Agent accounts](architecture/agent-accounts.md)
  covers the installer, account folders and update settings. Removing an agent in Kuvo
  hides it in Accounts and the model picker. Its conversations stay readable. Leave its
  standalone program and sign-in alone, even if Kuvo installed it. Kuvo's own staged
  programs and packages live under `run/agents/programs` and `agents/runtime`.
- **Projects.** Leave project folders and their branches alone. To place a project on a
  computer, `kuvo_work::work::placements` stages it beside the destination in
  `.kuvo-placing-<id>` so it can rename the whole folder on the same disk. Deletion of
  staging data can leave a sibling `.kuvo-removing-<random>/tree` after an interruption.
- **Git.** On a Mac, where the person's settings enable Git's built-in watcher,
  `kuvo_services/src/git/safe.rs` lets Git use it. Git's daemon and socket can remain
  after Kuvo quits. Never run a watcher program named by a repository.

## Removal

[Unlink](architecture/membership-lifecycle.md#removal-and-recovery) leaves local work.
Wiping needs separate approval. For a rented sandbox, offer export and cancellation
from its page in Computers.

For **Remove Kuvo**, follow `kuvo_setup/src/leaving.rs`. Leave the setup first. A
worker outside Kuvo's folder stops the keeper and removes startup entries. Both choices
remove Kuvo's saved credentials for accounts it added, including external keyring
entries, and remove the installed app. On a Mac the bundle goes to the Trash.
Deleting the bundle by hand leaves the data in place.
A removal that can't go on starts Kuvo again, and choosing Remove again finishes it.

- **Keep Data** leaves `~/.kuvo-code` for a reinstall.
- **All Data** moves the folder aside into `~/.kuvo-code-removal-receipts` and removes
  the data, remaining Kuvo keys and owned files beside it. Verify any backup point an
  earlier version recorded before moving the folder. On Windows leave the startup
  entries in place until the move succeeds. An open file can prevent it.
  Report what could not be removed. Keep the information needed to finish after
  interruption. Check the wipe lock, receipts and any `erase-removal-…` folder before assuming cleanup finished.

Encrypted deposits earlier versions left in `~/.kuvo-backups` and its `relay`
subdirectory survive ordinary unlink and data wipe. Check the [uninstall instructions](../box/help/docs/get-started.md#uninstall)
and [privacy text](../box/help/docs/privacy.md) after changing what stays.

## Tests and demos

Use a [separate home](testing.md#isolate-each-run) and an explicit demo root
(`KUVO_DEMO_MACHINE_ROOT`) for a demo app. Changing HOME alone leaves the account's
crontab and launchd accessible. Put stand-ins first on PATH and check that the real
entries are unchanged. Remove only the test's files.
