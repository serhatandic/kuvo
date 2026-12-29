//! When "How did you hear about Kuvo?" shows over this window, and what ends it (`heard_note`).

use kuvo_ui::{TextField, TextFieldEvent};

use super::*;
use crate::heard_note::{Act, Bought, HeardNote, MOST, OTHER, Stage, TICK, card};

impl Workspace {
    /// What was just bought is on screen: whoever bought it is asked in a moment.
    pub(super) fn ask_heard(&mut self, bought: &Bought, window: &mut Window, cx: &mut Context<Self>) {
        let field = cx.new(|cx| TextField::new(cx).in_frame().placeholder("A podcast, a newsletter, an event…"));
        cx.subscribe_in(&field, window, |this, field, event: &TextFieldEvent, window, cx| match event {
            TextFieldEvent::Changed => {
                let text = field.read(cx).text();
                if text.chars().count() > MOST {
                    let kept: String = text.chars().take(MOST).collect();
                    field.update(cx, |field, cx| field.set_text(kept, cx));
                }
            }
            TextFieldEvent::Submit(_) => this.heard_act(Act::Send, window, cx),
            // (Taken back: the answers again.)
            TextFieldEvent::Cancel => {
                this.leave_heard_field(window, cx);
                if let Some(note) = &mut this.heard {
                    note.turn(Stage::Asking);
                }
                cx.notify();
            }
        })
        .detach();
        let clock = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if !this.update_in(cx, |this, window, cx| this.heard_tick(window, cx)).unwrap_or(false) {
                    return;
                }
            }
        });
        self.heard = Some(HeardNote::new(bought.clone(), field, clock));
    }

    /// Whether the page of what was bought is still the one in view.
    fn bought_in_view(&self, bought: &Bought, cx: &App) -> bool {
        let Some(settings) = self.area_view(Area::Settings).filter(|_| self.area == Area::Settings).map(|view| view.read(cx)) else { return false };
        match &bought.sandbox {
            Some(id) => settings.computers_page().is_some_and(|page| page.read(cx).shows_sandbox(id)),
            None => settings.selected() == Some(crate::settings::KUVO_ACCOUNT),
        }
    }

    /// A moment of its time: whether it goes on.
    fn heard_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(note) = &self.heard else { return false };
        if !self.bought_in_view(&note.bought, cx) {
            self.end_heard(window, cx);
            return false;
        }
        let covered = self.noted || crate::restart::card(false, cx).is_some();
        let Some(note) = &mut self.heard else { return false };
        if covered {
            note.hovered = false;
        }
        let answered = matches!(note.stage, Stage::Answered { .. });
        let typing = note.stage == Stage::Typing && note.field.focus_handle(cx).is_focused(window);
        if covered || !window.is_window_active() || !answered && (note.hovered || typing) {
            return true;
        }
        note.left = note.left.saturating_sub(TICK);
        if !note.left.is_zero() {
            return true;
        }
        if note.stage == Stage::Waiting {
            note.turn(Stage::Asking);
            cx.notify();
            return true;
        }
        self.end_heard(window, cx);
        false
    }

    /// It goes. "Somewhere else…" opened and nothing sent counts as that; what was typed isn't sent.
    fn end_heard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_heard_field(window, cx);
        if let Some(note) = self.heard.take() && note.stage == Stage::Typing {
            self.send_heard(note.bought.checkout, OTHER, None, cx);
        }
        cx.notify();
    }

    /// The keyboard goes back to the window from a field that's leaving.
    fn leave_heard_field(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.heard.as_ref().is_some_and(|note| note.field.focus_handle(cx).is_focused(window)) {
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn heard_act(&mut self, act: Act, window: &mut Window, cx: &mut Context<Self>) {
        let Some(note) = &mut self.heard else { return };
        let (answer, words) = match act {
            Act::Hover(hovered) => {
                note.hovered = hovered;
                return;
            }
            Act::Close => return self.end_heard(window, cx),
            Act::Elsewhere => {
                note.turn(Stage::Typing);
                window.focus(&note.field.focus_handle(cx), cx);
                return cx.notify();
            }
            Act::Answer(answer) => (answer, None),
            Act::Send => (OTHER, Some(note.field.read(cx).text().trim().to_owned()).filter(|words| !words.is_empty())),
        };
        let checkout = note.bought.checkout.clone();
        self.leave_heard_field(window, cx);
        if let Some(note) = &mut self.heard {
            note.turn(Stage::Answered { answer, words: words.clone() });
        }
        self.send_heard(checkout, answer, words, cx);
        cx.notify();
    }

    /// Tells the box, which sees that it's counted: they see the same whether it could be or not.
    fn send_heard(&self, checkout: String, answer: &'static str, words: Option<String>, cx: &mut Context<Self>) {
        let account = self.account.read(cx);
        let (client, live) = (account.client().clone(), account.live());
        let send = move || drop(client.heard(&checkout, answer, words.as_deref()));
        if live {
            cx.background_spawn(async move { send() }).detach();
        } else {
            send();
        }
    }

    /// What someone does with the card (shots): an answer, else words typed for somewhere else.
    #[cfg(feature = "stand-in")]
    pub fn answers_heard(&mut self, answer: Option<&'static str>, typed: &str, window: &mut Window, cx: &mut Context<Self>) {
        match answer {
            Some(OTHER) => self.heard_act(Act::Send, window, cx),
            Some(answer) => self.heard_act(Act::Answer(answer), window, cx),
            None => {
                self.heard_act(Act::Elsewhere, window, cx);
                if let Some(note) = &self.heard {
                    note.field.clone().update(cx, |field, cx| field.set_text(typed, cx));
                }
            }
        }
    }

    pub(super) fn heard_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let this = cx.entity().downgrade();
        // (Gone with its page at once; the clock then ends it.)
        let note = self.heard.as_ref().filter(|note| self.bought_in_view(&note.bought, cx))?;
        card(note, move |act, window, cx| drop(this.update(cx, |this, cx| this.heard_act(act, window, cx))), cx)
    }
}
