//! The next prompt, suggested: while what an agent told you last has no answer, also while it goes
//! on working, the conversation's box may suggest what you'd write next
//! (`kuvo_box::suggestion`), shown faintly where you'd write it. Tab, → or its key beside Send writes it in the box, to change or send; Escape puts it away for that answer; what
//! you write yourself takes its place. It never sends anything, and never shows over a draft, an
//! attachment, a list or a question. The box decides whether there's one; this only shows it.

use gpui::{AnyElement, App, Context, Focusable as _, InteractiveElement as _, IntoElement as _, KeyBinding, ParentElement as _, Styled as _, Task, Window, actions, div, prelude::FluentBuilder as _};
use kuvo_box::follow::{Follow, Followed};
use kuvo_box::suggestion::{Now, Suggestion};

use super::{Composer, Target};

actions!(composer, [TakeSuggestion, DismissSuggestion]);

/// The composer's context while a suggestion shows: its keys are the suggestion's only then.
pub(super) const CONTEXT: &str = "Suggestion";

pub(super) fn bind_keys(cx: &mut App) {
    let context = format!("{CONTEXT} > {}", kuvo_ui::text_field::CONTEXT);
    let context = Some(context.as_str());
    cx.bind_keys([
        KeyBinding::new("tab", TakeSuggestion, context),
        KeyBinding::new("right", TakeSuggestion, context),
        KeyBinding::new("escape", DismissSuggestion, context),
    ]);
}

#[derive(Default)]
pub(super) struct Suggested {
    now: Option<Suggestion>,
    /// The answer whose suggestion is over: put away, or something was sent after it.
    over: Option<String>,
    /// It was written in the box: its key keeps its room until the box is empty again, so the words
    /// wrap where they did.
    taken: bool,
    /// A question or request is waiting beside the box: that comes first.
    asking: bool,
    follow: Option<(Follow<Followed<Now>>, Task<()>)>,
}

impl Suggested {
    pub(super) fn unfollow(&mut self) {
        self.follow = None;
        self.now = None;
    }
}

impl Composer {
    /// A dismissal belongs to the answer even if the idle editor is rebuilt.
    pub(crate) fn dismissed_suggestion(&self) -> Option<&str> {
        self.suggested.over.as_deref()
    }

    pub(crate) fn restore_dismissal(&mut self, answer: Option<String>) {
        self.suggested.over = answer;
    }

    /// Follows it while the conversation is on screen: the box makes one only for who has it open.
    pub(super) fn follow_suggestion(&mut self, cx: &mut Context<Self>) {
        let Target::Session { id, .. } = &self.target else { return };
        if !self.live || !self.shown || self.suggested.follow.is_some() {
            return;
        }
        let follow = self.delivery_box.follow_suggestion(id);
        let updates = follow.updates().clone();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(update) = updates.recv().await {
                // (A computer that can't say, an older one too, suggests nothing: no words for it.)
                let now = match update {
                    Followed::Now(now) => now.suggestion,
                    Followed::Failed(_) => None,
                };
                if this.update(cx, |this, cx| this.set_suggestion(now, cx)).is_err() {
                    break;
                }
            }
        });
        self.suggested.follow = Some((follow, task));
    }

    pub(super) fn leave_suggestion(&mut self, cx: &mut Context<Self>) {
        self.suggested.unfollow();
        cx.notify();
    }

    /// What its box suggests now.
    pub fn set_suggestion(&mut self, now: Option<Suggestion>, cx: &mut Context<Self>) {
        if self.suggested.now != now {
            self.suggested.now = now;
            cx.notify();
        }
    }

    /// Something waits on you beside the box, or no longer does.
    pub(crate) fn set_asking(&mut self, asking: bool, cx: &mut Context<Self>) {
        if self.suggested.asking != asking {
            self.suggested.asking = asking;
            cx.notify();
        }
    }

    /// The suggestion, where it can show: nothing written, attached, quoted, edited or
    /// on its way.
    pub fn suggestion(&self, cx: &App) -> Option<&Suggestion> {
        let now = self.suggested.now.as_ref().filter(|now| self.suggested.over.as_ref() != Some(&now.id))?;
        let free = matches!(self.target, Target::Session { .. })
            && !self.sending
            && !self.read_only
            && !self.suggested.asking
            && !self.client.gate().is_held()
            && self.outgoing.is_empty()
            && self.attached.is_empty()
            && self.quotes.is_empty()
            && self.reply.is_none()
            && self.editing.is_none()
            && self.browsing.is_none()
            && !self.files_still_coming()
            && self.field.read(cx).text().is_empty();
        free.then_some(now)
    }

    /// Hands the field what to show, as it's drawn: whether that's a suggestion.
    pub(super) fn show_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        let words = self.suggestion(cx).map(|now| now.text.clone().into());
        let shows = words.is_some();
        if self.suggested.taken && self.field.read(cx).text().is_empty() {
            self.suggested.taken = false;
        }
        self.field.update(cx, |field, cx| field.set_offer(words, cx));
        shows
    }

    /// Its key, beside Send.
    pub(super) fn suggestion_key(&self, shows: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        (shows || self.suggested.taken).then(|| {
            let key = kuvo_ui::KeyButton::new("take-suggestion", "Tab", "Use this suggestion")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.take_suggestion(window, cx);
                }));
            div().debug_selector(|| "suggestion-key".into()).flex_none().when(!shows, |d| d.invisible()).child(key).into_any_element()
        })
    }

    /// Writes it in the box, the caret after it. False: none shows (a key pressed as it went).
    pub fn take_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(words) = self.suggestion(cx).map(|now| now.text.clone()) else { return false };
        self.suggested.taken = true;
        window.focus(&self.focus_handle(cx), cx);
        // (An edit like any other: undone, the box is empty and it shows again.)
        self.field.update(cx, |field, cx| field.replace_selection(&words, cx));
        cx.notify();
        true
    }

    /// Puts it away until the next answer's.
    pub fn dismiss_suggestion(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.suggestion(cx).map(|now| now.id.clone()) else { return false };
        self.suggested.over = Some(id);
        cx.notify();
        true
    }

    /// Something is sent: the answer it was for isn't the last any more.
    pub(super) fn spend_suggestion(&mut self, cx: &mut Context<Self>) {
        self.suggested.taken = false;
        if let Some(now) = &self.suggested.now {
            self.suggested.over = Some(now.id.clone());
            cx.notify();
        }
    }
}
