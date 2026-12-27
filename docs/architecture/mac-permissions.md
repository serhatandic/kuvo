# What macOS allows Kuvo Helper

Everything a Mac's box runs asks macOS as Kuvo Helper (`run.kuvo.code.box`), so that's what you allow
in System Settings. Each user's own is in their `~/.kuvo-code`, which only they can read.

**The copy in Kuvo.app** (`Contents/Library/Kuvo Helper.app`, `mac/helper/Sources/KuvoHelperInApp`).
macOS looks a program up by its ID once for the whole Mac and picks one copy: the highest build number,
and of equal ones the last it heard of. That settles it only between copies with one signature (below).
Where that is in another user's folder, System Settings can't read it and leaves Kuvo Helper out of its lists, though its entry is there. So Kuvo.app carries a copy
everyone can read. Kuvo Helper starts it for a moment, to ask macOS silently, before a list opens;
macOS knows a copy only once that copy has asked. What you switch on then holds for your own Kuvo
Helper, as both have one ID and one signature. These never change:

- It keeps no box and never stays, whatever opens it: it has launchd run Kuvo Helper's own job, and ends.
- Its bundle ID, signing identifier, team and entitlements are Kuvo Helper's (`check-desktop-app.sh`).
- Its build number is 1000, above every Helper's there has been. It's no version: nothing reads it as one.
- It's in `Contents/Library`, never `Contents/Helpers`, where a Kuvo from before looks for the box's own.
- It's started only where everyone on the Mac can read it. In a folder of your own, macOS would pick it
  for the others too, and leave Kuvo Helper out of theirs.

Before every ask the app tells its box where it is (`kuvo/box/app`, `ThisApp::register`), as after a move
from 0.7 the permissions come before the app's window does. Kuvo Helper waits until its copy has asked and
ended, then asks itself. What kept the copy from asking is `copy` in `kuvo/box/permissions`, and in the box's
log.

**One ID, one signature.** macOS keeps one entry for each permission and ID on the whole Mac, with the
signature (the designated requirement) a program must meet to use it. A program with the same ID and another
signature doesn't meet it, and is refused whatever the switch says. Seen on macOS 27.2 with two test programs
of one ID, for Accessibility:

- The first one that looks writes the entry, with its own signature. It doesn't matter which copy macOS picks
  for the ID, nor which has the higher build number.
- The other one looking changes nothing: "Failed to match existing code requirement" in `tccd`'s log, each time.
- Taking the first one off the Mac changes nothing either. The entry has to go: whoever looks next then
  writes it.

The same on a MacBook with 27.0.1, where Accessibility's entry had the signature of an early beta, made with
Kuvo's development certificate. While that beta's Helper was in the other user's folder, System Settings showed
no row, and a drop was allowed and refused again within 81 ms. With it deleted the row showed and could be
switched on, but kept the old signature: a switch changes only the entry's value, and macOS went on refusing.
Taken out of the list with −, asked for again (Open Again) and switched on, it was allowed: seen on a real Mac
(Dec 26).

So nothing but a release may ever have Kuvo Helper's ID:

- A build someone makes has IDs of its own (`run.kuvo.code.dev`, `run.kuvo.code.dev.box`), and
  `scripts/build-helper.sh` signs the released ID with no certificate but the releases' (`helper-requirement.sh`).
- The released ID and requirement never change: every Mac's permissions and Keychain items go by them.
- The Helper early betas left at `~/.kuvo-code/helper` goes once this version has started and has the keys
  (`old_helper.rs`): that one path, in the account Kuvo runs in, only where Kuvo's team signed it, nothing
  runs it and no kept release leads to it. Without that, nobody else on the Mac sees the row. It doesn't mend
  the entry.
- Kuvo never resets a permission or queries the macOS privacy database. To check Full Disk Access,
  Kuvo Helper tries to read one byte of the protected database file and discards it. Only whether
  the read succeeded matters. Nothing tells Kuvo that an entry is another build’s, so after 20
  seconds the row explains how to ask again if the switch is already on. Remove Kuvo Helper
  from the list with − and press Open Again.

To see whose signature an entry goes by, without changing anything:
`log show --last 10m --info --debug --predicate 'process == "tccd" AND eventMessage CONTAINS "run.kuvo.code.box"'`.

**Asking.** macOS adds Kuvo Helper to Screen Recording's list the moment it shows its own question, one
question at a time: one left open, though hidden behind System Settings, keeps the next and its row from
coming. So for Accessibility nothing is asked on macOS 27, which lists a program that only looked. It hears
only a process's first request for Screen Recording, so a new process asks each time.

## When an agent needs a permission

Every coding agent gets the same short hint in Kuvo’s tool guide on a Mac. It can look up
`mac_ask` and give one permission (`screen`, `accessibility` or `files`) and what it needs to
do (`why`). A blank picture or a failed command is a reason to check. Kuvo never watches command
output for this. A folder prompt alone doesn’t mean Full Disk Access is needed.

The Mac running the conversation checks Kuvo Helper’s observation, including in Full Access.
It answers directly if the permission is already allowed, doesn’t apply or can’t be confirmed.
Only a confirmed missing permission opens a conversation card. Skipping permissions after
joining doesn’t suppress the first request from an agent.

The first conversation waiting on a switch owns the ordinary posted permission card. Other
agents join the same wait. Only the app or a paired device can answer. Open System Settings
asks the Helper and opens that switch’s pane on the named Mac, with the same checks of who
is at its screen as Settings. Only a subsequent observation can confirm access. Not Now lets
all the waiting agents work without it and quiets that switch for a day or until observed on.

One local check every 15 seconds covers all active cards. For ten minutes after Open System
Settings or Open Again opens the pane, Kuvo checks once a second while that account is at the
screen and the switch is still needed. Checks end when the last request is gone. Send Now
replaces the running turn and keeps its card. The usual asks stream conveys changes. No
other computer follows the Helper. A missing observation during Quit & Reopen keeps the
request open. On restart the resident loads the waiters from `run/mac-asks`. It saves the
decision before delivering each answer through `WakeEngine::tell_answer` with a stable id.
If a conversation is unreachable, Kuvo retries for up to a day without checking the Helper
again. A paused conversation keeps its answer in the queue until it resumes. Stopping,
archiving, deleting or moving a conversation off the Mac withdraws just its request. The
next conversation waiting for that switch gets the card. A Stop for an earlier turn
leaves the current turn's card alone.

## Other Mac behavior

**Other apps.** An agent's command that controls another app is Kuvo Helper's to ask about too, not the
shell's or `kuvo-box`'s. macOS asks once for each app, and only where the Helper is signed with
`com.apple.security.automation.apple-events` and says why in `NSAppleEventsUsageDescription`: without the
entitlement it refuses at once (not `osascript`, which Apple lets ask anyway). `scripts/check-helper.sh` checks
each built Helper for these and the others. Where the keeper runs outside Kuvo Helper (a machine's home on a
Mac that launchd started), `kuvo-box` itself is responsible. It has neither, so there macOS still refuses.

**Quit & Reopen.** System Settings quits Kuvo Helper after some switches and opens it again, and macOS may
open the copy. That quit gives logging out as its reason: who sent it tells the two apart. Kuvo comes back
to the front only after it (`reopens`), as over that question the next list wouldn't open. Kuvo Helper tells
its `serve` that it comes back, so running agents are handed over as in an update, and exits so that launchd
starts it again whatever macOS does.

**Where the list still lacks it** (no Kuvo.app everyone can read), the row says so once it has waited 20
seconds, and shows Kuvo Helper in the Finder to drag in.
