//! A rented computer being woken, said where the user opened it (#5065): over a conversation's
//! composer, and in the panel's tabs that work there: over what one shows, or in its place while it
//! has nothing to show yet. One piece for all of them:
//! the box's words ("Waking Sandbox…", "Taking longer than usual…"), a small spinner while it
//! wakes, and, once the box gives up, its Try Again, asked of this computer's box.

use gpui::{AnyElement, App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString, Styled as _, Task, div};
use kuvo_box::BoxClient;
use kuvo_box::messages::RentalWake;
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, IconSize, Said, Tone, small::spinner};

/// The rented computer a conversation is on, being woken: as its box last said it.
pub struct Waking {
    /// This computer's box, which asks for the wake again.
    nearest: BoxClient,
    /// The computer being woken, by its key.
    computer: Option<String>,
    wake: Option<RentalWake>,
    /// Try Again under way.
    again: Option<Task<()>>,
}

impl Waking {
    pub fn new(nearest: BoxClient) -> Waking {
        Waking { nearest, computer: None, wake: None, again: None }
    }

    /// What its box says now (none: it isn't being woken).
    pub fn set(&mut self, computer: Option<String>, wake: Option<RentalWake>, cx: &mut Context<Self>) {
        let wake = wake.filter(|_| computer.is_some());
        if self.computer != computer || self.wake != wake {
            self.computer = computer;
            self.wake = wake;
            cx.notify();
        }
    }

    pub fn wake(&self) -> Option<&RentalWake> {
        self.wake.as_ref()
    }

    /// Whether it's waking now: what can't be read or started there is only waited for.
    pub(crate) fn is_coming(&self) -> bool {
        self.wake.as_ref().is_some_and(|wake| wake.retry.is_none())
    }

    /// Whether its box says it's up.
    pub(crate) fn is_up(&self) -> bool {
        self.computer.is_none()
    }

    /// Try Again: this computer's box asks for the wake again; the words follow as it says them.
    pub fn again(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.computer.clone() else { return };
        if self.again.is_some() {
            return;
        }
        let client = self.nearest.clone();
        self.again = Some(cx.spawn(async move |this, cx| {
            // (The one wake, with whatever else is asked of it meanwhile.)
            let there = client.peer_for_owner(&key, "");
            if there.asleep() {
                let _ = there.wake().await;
            } else {
                let _ = cx.background_executor().spawn(async move { client.connect_computer(&key) }).await;
            }
            this.update(cx, |this, cx| {
                this.again = None;
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }
}

/// Its line, found as `id` (its Try Again as `{id}-again`): calm while it wakes, with a small
/// spinner; a warning with Try Again once its box gives up. None while nothing wakes.
pub fn said(waking: &Entity<Waking>, id: &str, cx: &App) -> Option<Said> {
    let shown = waking.read(cx);
    let wake = shown.wake.clone()?;
    let said = Said::new(SharedString::from(id.to_owned()), if wake.retry.is_some() { Tone::Warning } else { Tone::Info }, wake.message.clone());
    Some(match wake.retry {
        Some(label) => {
            let busy = shown.again.is_some();
            let waking = waking.downgrade();
            let again = format!("{id}-again");
            said.trailing(
                div().debug_selector({
                    let again = again.clone();
                    move || again
                })
                .flex_none()
                .child(Button::new(SharedString::from(again), label).ghost().size(ButtonSize::Small).disabled(busy).loading(busy).on_click(move |_, _, cx| {
                    waking.update(cx, |waking, cx| waking.again(cx)).ok();
                })),
            )
        }
        None => said.leading(spinner(SharedString::from(format!("{id}-spinner")), IconSize::Nav, cx.theme().colors.text_muted)),
    })
}

/// The same in the place of what can't show before it's up (a tab of the panel): that it wakes, or
/// that it couldn't be woken, with Try Again (`{id}-retry`).
pub(crate) fn page(waking: &Entity<Waking>, id: &'static str, cx: &App) -> Option<AnyElement> {
    let shown = waking.read(cx);
    let wake = shown.wake.clone()?;
    Some(match wake.retry {
        Some(label) => {
            let waking = waking.downgrade();
            kuvo_ui::CouldntLoad::new(id, wake.message)
                .on_retry(move |_, _, cx| {
                    waking.update(cx, |waking, cx| waking.again(cx)).ok();
                })
                .retry_label(label)
                .retrying(shown.again.is_some())
                .quiet()
                .into_any_element()
        }
        None => kuvo_ui::small::LoadingLabel::new(id, wake.message).fill().into_any_element(),
    })
}

/// What a control says while `client`'s computer is woken for what it was pressed for (none: that
/// doesn't sleep).
pub(crate) fn words(client: &BoxClient) -> Option<String> {
    client.asleep().then(|| format!("Waking {}…", client.describe()))
}

/// A new one, for a conversation's view.
pub fn new(nearest: BoxClient, cx: &mut App) -> Entity<Waking> {
    cx.new(|_| Waking::new(nearest))
}
