# Pinned usage card

[Compare in light](pinned-light.png) · [Compare in dark](pinned-dark.png)

**I recommend A1.** Usage is what you check most often. A1 keeps that number visible at rest and shows the exact pause setting when you move the tick, just like the approved Context bar.

- **A1 · Show usage.** The current percentage gives way to “Pause at 65% used” during the drag. The reset time stays beside the window name.
- **A2 · Show the pause setting.** Shared column headings line up reset times and exact caps. The green fill alone shows current usage.

Each window has one full-width bar. The green fill stays put as the tick moves. Read across from the five-hour cap set at 80%, through a drag snapped to 65%, to Off at the right edge. The weekly cap stays Off. Both versions use the agreed **5% steps** and keep the account header and Insights link.

**Units for Serhat to confirm.** Both new samples use a single scale increasing from left to right. The green fill shows 42% used, equivalent to 58% left. Should the hover preview also show **used**? I recommend the same scale on hover and click so the bar stays still when pinned. Only the pinned card is redrawn here.

## Approved Activity design

[A in light](a-light.png) · [A in dark](a-dark.png)

The three Activity cards on the left are approved and unchanged. The pinned card on the right is superseded by the comparisons above.

Read the three Activity cards from left to right. Context stays at 246k while the summary limit moves from 250k to 450k. The middle card is 224 points wide, the smallest Activity column after padding. Opening the failed session once changes “60 finished” and the red “1 failed” to “61 finished”. The subagent marks follow the working group until everyone finishes, then show the finished group. Each provider appears once, up to four, as in the current card.

## References

| Kuvo today | Reference | What the drafts borrow |
| --- | --- | --- |
| A tick and a separate Change action | [Apple Charge Limit](https://support.apple.com/en-ie/108055) | Adjust the limit on the track. Apple uses five-point steps. Kuvo also shows actual usage independently of the handle. |
| Separate marks from both groups | [GitHub Primer AvatarStack](https://primer.style/product/components/avatar-stack/) | Uniform overlap and at most four faces. The counts carry the total, so more agents never widen the stack. |
| Hover for usage, click for Insights | [Figma comment previews](https://help.figma.com/hc/en-us/articles/360041547593-View-and-manage-comments) and [VS Code Details](https://code.visualstudio.com/updates/v1_147) | Hover to inspect, then keep the surface open for action. Clicking the circle itself pins it without a separate pin button. |

## Rendering

From `gpui/`, run `../scripts/cargo-locked.sh run --locked --offline -p kuvo_gallery --features shots --bin shots -- pinned`.

These are GPUI gallery scenes with sample data. The reusable slider strip, drag readout, provider stack and pause controls live in `kuvo_ui/src/limits.rs`. The strip reserves 24 points for a 3-point track. The gallery supplies the drag and open states. The samples show snapped positions. Live gestures, saving, session reads and accessibility bindings belong to the implementation after selection.
