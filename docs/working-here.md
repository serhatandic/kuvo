# Working here

## Reporting and handovers

- Lead with anything blocking the user's goal. Report the commit, what changed, what you
  checked and what remains unverified. At a phase handover, record decisions and open
  work for the next session. Send decisions to the lead together.
- **When the user isn't around:** keep a list of every decision that needs them (design, brand,
  wording, anything needing a prompt or the user at the Mac), with what you recommend and why.
  Build what doesn't depend on the answers, so their choices come last. Never build the
  "recommended side" of a waiting decision when it costs the user anything (an ask, a refusal, an
  extra step, a limit, a change to what they already use): build around it and say it isn't built.
  Hand the whole list over at once, with paths to the mocks.
- **Subagents.** At most two at once, counting workers' own subagents. Follow the
  [review rule](../CLAUDE.md) for data loss or update risk. Check client changes against
  [where new code goes](architecture/how-kuvo-works.md#where-new-code-goes).
- Document routes in the [schema](../box/crates/kuvo_protocol/schema/README.md).
  Only cross-route rules and client decisions belong in the [protocol](../protocol/PROTOCOL.md).

## Designing what people see

- Design the UI with as much care as the internals, in the same task; no sketch to polish later.
- **Drafts first:** before any new screen, control or visible change, draft two or three options
  (light and dark) with your recommendation, and let the user pick, even when one seems obvious.
  Meanwhile build only what doesn't depend on the choice. A bug fix that restores an existing
  design needs none.
- **Look at how good products do it:** say what you borrow, where we differ, and why. Where
  they've settled a behavior (what a mode does, what asks and what's refused, how a common
  control works), match it, showing ours, theirs and what we'll do side by side; doing it
  differently is the user's call.
- Match how the app already draws the same kind of thing (`gpui/kuvo_ui` and the related views in
  `gpui/kuvo`): materials, spacing, wording, states, motion.
- Work through every state: empty, loading, failed, long text, many items, a narrow window, light
  and dark, larger text, VoiceOver. See it yourself in a demo copy where you can; if you couldn't,
  say so.
- When the machinery makes the right UI hard, change the machinery.
- **The right panel is only for common tools** (browser, terminals, files, Changes). A feature's own
  view goes in a popover or sheet on the conversation, or a page in Settings.
- **Brand:** ask before icons, logos and marks, brand or accent colors, taglines and headlines.
  Render options and let the user pick; never apply one "for now".

## GitHub

- Sessions never push, tag or open a PR. Commit finished, tested work to your branch and tell the
  lead it's ready; the lead merges into main and pushes, on the user's word.
- No polling `gh run`, `gh api`, `gh pr` or `git fetch`. No GitHub writes beyond the task (issues,
  labels, releases, tags, settings). One account: never another account or token.
