# What macOS allows Kuvo Helper

Everything a Mac's box runs asks macOS as Kuvo Helper (`run.kuvo.code.box`), so that's what you allow
in System Settings. Each user's own is in their `~/.kuvo-code`, which only they can read.

**The copy in Kuvo.app** (`Contents/Library/Kuvo Helper.app`, `mac/helper/Sources/KuvoHelperInApp`).
macOS looks a program up by its ID once for the whole Mac and picks one copy: the highest build number,
and of equal ones the last it heard of. Where that is in another user's folder, System Settings can't
read it and leaves Kuvo Helper out of its lists, though its entry is there. So Kuvo.app carries a copy
everyone can read. Kuvo Helper starts it for a moment, to ask macOS silently, before a list opens;
macOS knows a copy only once that copy has asked. What you switch on then holds for your own Kuvo
Helper, as both have one ID and one signature. These never change:

- It keeps no box and never stays, whatever opens it: it has launchd run Kuvo Helper's own job, and ends.
- Its bundle ID, signing identifier, team and entitlements are Kuvo Helper's (`check-desktop-app.sh`).
- Its build number is 1000, above every Helper's there has been. It's no version: nothing reads it as one.
- It's in `Contents/Library`, never `Contents/Helpers`, where a Kuvo from before looks for the box's own.
- It's started only where everyone on the Mac can read it. In a folder of your own, macOS would pick it
  for the others too, and leave Kuvo Helper out of theirs.

**Asking.** macOS adds Kuvo Helper to Screen Recording's list the moment it shows its own question, one
question at a time: one left open, though hidden behind System Settings, keeps the next and its row from
coming. So for Accessibility nothing is asked on macOS 27, which lists a program that only looked. It hears
only a process's first request for Screen Recording, so a new process asks each time.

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
