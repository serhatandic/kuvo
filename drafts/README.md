# Activity and pinned usage

| Surface | Built app | Approved draft |
| --- | --- | --- |
| Activity | [Light](activity-built-light.png) · [Dark](activity-built-dark.png) | [Light](a-light.png) · [Dark](a-dark.png) |
| Pinned usage | [Light](pinned-built-light.png) · [Dark](pinned-built-dark.png) | [Light](pinned-light.png) · [Dark](pinned-dark.png) |

The built screens use the Mac app with sample accounts. In Activity, drag the context tick to change the summary limit. Right-click a custom limit to follow Settings again. Opening a failed session clears its red count and keeps it in the history.

Hover over a usage circle to preview it. Click to keep the card open, then drag a tick in 5% steps. The right end turns pausing off. A single account’s plan pin is available in the header. With several accounts, select one before adjusting its limits.

## Compact A1 usage card

- [Light](pinned-light.png) shows the five-hour tick at rest at 80%, snapped to 65% during a drag and dragged to Off.
- [Dark](pinned-dark.png) shows the same sequence. The weekly tick stays at the far right, with pausing off.

The reference keeps the window name on the left and groups the reset time with a stronger percentage on the right. Each label sits close to its own full-width bar. The space between bars separates the two windows without a divider. Kuvo keeps its own type, marks and usage colours.

Refresh and Insights share the account header. The refresh tooltip gives the last update time. Removing the footer brings the card from 173 to 145 points tall. The tradeoff is that checking freshness now takes a hover.

Percentages at rest show usage. Only the moving tick reveals its setting, in 5% steps. The bar continues to show actual usage throughout the drag. The quiet tick at the end means Off.

## Approved Activity design

[A in light](a-light.png) · [A in dark](a-dark.png)

The three Activity cards on the left are approved and unchanged. The pinned card on the right is superseded by the compact card above.

Read the three Activity cards from left to right. Context stays at 246k while the summary limit moves from 250k to 450k. The middle card is 224 points wide, the smallest Activity column after padding. Opening the failed session once changes “60 finished” and the red “1 failed” to “61 finished”. The subagent marks follow the working group until everyone finishes, then show the finished group. Each provider appears once, up to four, as in the current card.

## References

| Kuvo today | Reference | What the drafts borrow |
| --- | --- | --- |
| A tick and a separate Change action | [Apple Charge Limit](https://support.apple.com/en-ie/108055) | Adjust the limit on the track. Apple uses five-point steps. Kuvo also shows actual usage independently of the handle. |
| Separate marks from both groups | [GitHub Primer AvatarStack](https://primer.style/product/components/avatar-stack/) | Uniform overlap and at most four faces. The counts carry the total, so more agents never widen the stack. |
| Hover for usage, click for Insights | [Figma comment previews](https://help.figma.com/hc/en-us/articles/360041547593-View-and-manage-comments) and [VS Code Details](https://code.visualstudio.com/updates/v1_147) | Hover to inspect, then keep the surface open for action. Clicking the circle itself pins it without a separate pin button. |

## Rendering

From `gpui/`, run `../scripts/cargo-locked.sh run --locked --offline -p kuvo --features shots --bin shots -- caps-card rail-card-pinned`. The built screens are written to `gpui/shots/`. The approved gallery drafts above are preserved for comparison.
