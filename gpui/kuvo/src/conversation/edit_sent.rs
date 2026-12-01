//! Edit on one of your sent messages, as Codex has it (#5273): its bubble becomes a card across the
//! conversation's column, the composer's own card, holding its words, with Cancel and Send at its
//! foot. Esc or Cancel puts the bubble back; Send (Return, as the composer sends) hands the words to
//! the box of the conversation's own computer (`agents.edit-resend`), which stops a turn under way,
//! puts the files back, takes the message and everything after it out and sends the words as a new
//! turn. The conversation then just goes on: nothing says anything was taken out. Which messages can
//! be edited is the box's to say (`canEdit`); what it refuses is said in the card, in its words,
//! with the edited words kept.

use std::time::Duration;

use gpui::{
    actions, AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement, IntoElement, KeyBinding, ParentElement, Styled, Subscription,
    Window, div, px,
};
use kuvo_box::messages::{EditResend, Message};
use kuvo_ui::{Button, TextField, TextFieldEvent, theme::space};
use serde_json::Value;

use super::ConversationView;
use crate::entries::Entry;

actions!(edit_sent, [SendEdit]);

const CONTEXT: &str = "EditSent";

/// The card's ⌘Return sends whichever way the composer sends (Return, or ⌘Return).
pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([KeyBinding::new("cmd-enter", SendEdit, Some(CONTEXT))]);
}

/// How long a sent edit's card waits for the conversation to be read without the message before it
/// goes anyway.
const AFTER_SEND: Duration = Duration::from_secs(5);

/// Your message being edited.
pub(super) struct EditSent {
    /// The message's id.
    pub(super) id: String,
    field: Entity<TextField>,
    /// The files it went with, as its box keeps them: they go again with the edited words.
    files: Vec<Value>,
    /// What was last sent: asked again under the same id while the words are the same (an answer
    /// that was lost), under a new one once they've changed.
    last: Option<EditResend>,
    sending: bool,
    /// Its box took it: the card stays until the conversation is read without the message.
    sent: bool,
    _events: Subscription,
}

impl ConversationView {
    /// The message of yours being edited, by id.
    pub fn editing_sent(&self) -> Option<&str> {
        self.edit_sent.as_ref().map(|edit| edit.id.as_str())
    }

    /// The edited words' field (for tests and shots).
    pub fn edit_sent_field(&self) -> Option<Entity<TextField>> {
        self.edit_sent.as_ref().map(|edit| edit.field.clone())
    }

    /// Opens message `id` to edit, where its box says it can be: its words in the card, the keyboard
    /// in them. Another being edited is let go.
    pub fn edit_sent(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(user) = self.entries.iter().find_map(|entry| match entry {
            Entry::Message(message) => match &**message {
                Message::User(user) if user.id == id && user.can_edit => Some(user.clone()),
                _ => None,
            },
            _ => None,
        }) else {
            return;
        };
        self.close_edit_sent(cx);
        let returns = crate::yours::now(cx).general.send_with == crate::yours::SendWith::Return;
        let words = user.parts().words;
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).multi_line(1, 10).bare().submits_on_enter(returns);
            field.set_text(words, cx);
            field
        });
        let events = cx.subscribe_in(&field, window, |this: &mut ConversationView, _, event: &TextFieldEvent, window, cx| match event {
            TextFieldEvent::Submit(_) => this.send_edit_sent(cx),
            TextFieldEvent::Cancel => this.cancel_edit_sent(window, cx),
            TextFieldEvent::Changed => this.edited_row_changed(cx),
        });
        window.focus(&field.focus_handle(cx), cx);
        self.edit_sent = Some(EditSent { id: id.to_owned(), field, files: user.files.clone(), last: None, sending: false, sent: false, _events: events });
        self.edited_row_changed(cx);
    }

    /// Esc, or Cancel: the bubble back as it was, the keyboard in the composer. (Not once it's on
    /// its way.)
    pub fn cancel_edit_sent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_sent.as_ref().is_none_or(|edit| edit.sending || edit.sent) {
            return;
        }
        let had_keys = self.edit_sent.as_ref().is_some_and(|edit| edit.field.focus_handle(cx).is_focused(window));
        self.close_edit_sent(cx);
        if had_keys {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
    }

    /// Send: the edited words to the box of the conversation's computer, in the message's place.
    pub fn send_edit_sent(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit_sent.as_mut().filter(|edit| !edit.sending && !edit.sent) else { return };
        let text = edit.field.read(cx).text().to_owned();
        let edited = match &edit.last {
            Some(last) if last.text == text => last.clone(),
            _ => EditResend { id: kuvo_box::BoxClient::new_id(), text, files: edit.files.clone() },
        };
        edit.last = Some(edited.clone());
        edit.sending = true;
        edit.field.update(cx, |field, cx| {
            field.set_error(None, cx);
            field.set_disabled(true, cx);
        });
        let (client, session, message) = (self.client.clone(), self.session.clone(), edit.id.clone());
        let editing = message.clone();
        let done = move |this: &mut ConversationView, sent: kuvo_box::Result<String>, cx: &mut Context<ConversationView>| {
            let Some(edit) = this.edit_sent.as_mut().filter(|edit| edit.id == editing && edit.sending) else { return };
            edit.sending = false;
            match sent {
                Ok(_) => edit.sent = true,
                // Refused: said in the card, in its box's words, with what was written kept.
                Err(error) => edit.field.update(cx, |field, cx| {
                    field.set_disabled(false, cx);
                    field.set_error(Some(kuvo_box::accounts::said(&error).into()), cx);
                }),
            }
            this.edited_row_changed(cx);
            this.close_sent_edit(cx);
        };
        self.edited_row_changed(cx);
        if !self.live {
            let sent = client.edit_resend(&session, &message, &edited);
            return done(self, sent, cx);
        }
        self.tasks.push(cx.spawn(async move |this, cx| {
            let sent = cx.background_executor().spawn(async move { client.edit_resend(&session, &message, &edited) }).await;
            this.update(cx, |this, cx| done(this, sent, cx)).ok();
        }));
    }

    /// A sent edit's card, once the conversation's read no longer has its message (or, live, after a
    /// while whatever it says): gone, the new turn in its place.
    fn close_sent_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit_sent.as_ref().filter(|edit| edit.sent) else { return };
        let id = edit.id.clone();
        let shown = self.entries.iter().any(|entry| matches!(entry, Entry::Message(message) if message.id() == id));
        if !shown {
            self.close_edit_sent(cx);
            return;
        }
        if self.live {
            self.tasks.push(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(AFTER_SEND).await;
                this.update(cx, |this, cx| {
                    if this.edit_sent.as_ref().is_some_and(|edit| edit.sent && edit.id == id) {
                        this.close_edit_sent(cx);
                    }
                })
                .ok();
            }));
        }
    }

    /// After a read: a card whose message isn't in the conversation any more goes.
    pub(super) fn edit_sent_read(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &self.edit_sent else { return };
        let id = edit.id.clone();
        let shown = self.entries.iter().any(|entry| matches!(entry, Entry::Message(message) if message.id() == id));
        if !shown && !edit.sending {
            self.close_edit_sent(cx);
        }
    }

    fn close_edit_sent(&mut self, cx: &mut Context<Self>) {
        if self.edit_sent.is_some() {
            self.edited_row_changed(cx);
            self.edit_sent = None;
        }
    }

    /// The edited row drawn again (and measured again, as its words grow or shrink).
    fn edited_row_changed(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.edit_sent.as_ref().map(|edit| edit.id.clone()) else { return };
        if let Some(ix) = self.entries.iter().position(|entry| entry.key() == id) {
            self.list.changed(ix);
        }
        cx.notify();
    }

    /// The card in the message's place: the composer's card across the column, its words at the top,
    /// Cancel and Send at its foot.
    pub(super) fn edit_sent_card(&self, view: &Entity<ConversationView>, cx: &gpui::App) -> Option<AnyElement> {
        let edit = self.edit_sent.as_ref()?;
        let busy = edit.sending || edit.sent;
        let (cancel, keys) = (view.downgrade(), view.downgrade());
        Some(
            crate::composer::card(cx)
                .debug_selector(|| "edit-sent-card".into())
                .key_context(CONTEXT)
                .on_action(move |_: &SendEdit, _, cx| {
                    keys.update(cx, |this, cx| this.send_edit_sent(cx)).ok();
                })
                .w_full()
                .min_h(px(100.))
                .justify_between()
                .child(crate::composer::field_room(edit.field.clone()))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(space::S1_5)
                        .child(Button::new("edit-sent-cancel", "Cancel").disabled(busy).on_click(move |_, window, cx| {
                            cancel.update(cx, |this, cx| this.cancel_edit_sent(window, cx)).ok();
                        }))
                        .child({
                            let send = view.downgrade();
                            Button::new("edit-sent-send", "Send").primary().disabled(busy).on_click(move |_, _, cx| {
                                send.update(cx, |this, cx| this.send_edit_sent(cx)).ok();
                            })
                        }),
                )
                .into_any_element(),
        )
    }
}

