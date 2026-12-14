# Activity and account limits

**I recommend A.** The tick still looks like a boundary when usage almost touches it. The number stays in one place as you drag. The pinned card takes 32 more points than B, but each slider gets nearly twice the travel.

- [A in light](a-light.png) shows the vertical tick, a fixed “Limit 450k” readout and full-width pause sliders.
- [A in dark](a-dark.png) shows the same tick against the amber fill, during the drag and after release.
- [B in light](b-light.png) puts the value over a round handle and fits each usage window into two lines.
- [B in dark](b-dark.png) shows the compact layout with the weekly handle at the far right for Off.

## How to read the shots

Read the three Activity cards from left to right. Context stays at 246k while the summary limit moves from 250k to 450k. The middle card is 224 points wide, the smallest Activity column after padding. Opening the failed session once changes “60 finished” and the red “1 failed” to “61 finished”. The subagent marks follow the working group until everyone finishes, then show the finished group. Each provider appears once, up to four, as in the current card.

The two views on the right show the same account. Hover previews the remaining allowance. Clicking the circle pins that same card. The green bars, figures and reset times stay the same. Each row gains a pause slider underneath it, and Insights appears at the foot. The five-hour cap is 80% used. The weekly cap is Off at the far right.

## Question for Serhat

Should both views keep **58% left** alongside **Pause at 80% used**, as shown, or should both views switch to **42% used**?

I recommend **used in both views**. You can compare 42% directly with 80% and see how much room remains before the pause. With “left”, the green bar shrinks as you approach the cap, and you have to convert 80% used to 20% left.

## References

| Kuvo today | Reference | What the drafts borrow |
| --- | --- | --- |
| A tick and a separate Change action | [Apple Charge Limit](https://support.apple.com/en-ie/108055) | Adjust the limit on the track. Apple uses five-point steps. Kuvo also shows actual usage independently of the handle. |
| Separate marks from both groups | [GitHub Primer AvatarStack](https://primer.style/product/components/avatar-stack/) | Uniform overlap and at most four faces. The counts carry the total, so more agents never widen the stack. |
| Hover for usage, click for Insights | [Figma comment previews](https://help.figma.com/hc/en-us/articles/360041547593-View-and-manage-comments) and [VS Code Details](https://code.visualstudio.com/updates/v1_147) | Hover to inspect, then keep the surface open for action. Clicking the circle itself pins it without a separate pin button. |

## Rendering

From `gpui/`, run `../scripts/cargo-locked.sh run --locked --offline -p kuvo_gallery --features shots --bin shots -- activity`.

These are GPUI gallery scenes with sample data. The reusable slider strip, drag readout, provider stack and pause controls live in `kuvo_ui/src/limits.rs`. The strip reserves 24 points for a 3-point track. The gallery supplies the drag and open states. Live gestures, snapping, saving, session reads and accessibility bindings belong to the implementation after selection.
