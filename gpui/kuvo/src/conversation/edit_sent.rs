//! Edit on one of your sent messages (#5273): its bubble becomes a card across the
//! conversation's column, the composer's own card, holding its words, with Cancel and Send at its
//! foot. Esc or Cancel puts the bubble back; Send (Return, as the composer sends) hands the new words
//! to the box of the conversation's own computer (`agents.edit-resend`), which stops a turn under
//! way, puts the files back, takes the message and everything after it out and sends it again with
//! the new words, keeping what else it went with. The conversation then just goes on: nothing says
//! anything was taken out. Which messages can be edited is the box's to say (`canEdit`); what it
//! refuses is said in the card, in its words, with the edited words kept.

use std::time::Duration;

use gpui::{
    actions, AnyElement, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement, IntoElement, KeyBinding, ParentElement, Styled,
    Subscription, Window, div, px,
};
use kuvo_box::messages::{EditResend, Message, UserMessage};
use kuvo_ui::{Button, TextField, TextFieldEvent, theme::space};
use sha2::{Digest as _, Sha256};

use super::ConversationView;
use crate::entries::Entry;
use crate::unsent::{SentEdit, Written};

actions!(edit_sent, [SendEdit]);

const CONTEXT: &str = "EditSent";

/// The card's ⌘Return sends whichever way the composer sends (Return, or ⌘Return).
pub fn bind_keys(cx: &mut gpui::App) {
    cx.bind_keys([KeyBinding::new("cmd-enter", SendEdit, Some(CONTEXT))]);
}

/// How long to guard the old transcript against another edit if a read never arrives.
const AFTER_SEND: Duration = Duration::from_secs(30);

/// Your message being edited.
pub(super) struct EditSent {
    /// Original content, with the latest permission to send an edit.
    source: UserMessage,
    field: Entity<TextField>,
    draft: Option<SentEdit>,
    original: Written,
    /// What was last sent: asked again under the same id while the words are the same (an answer
    /// that was lost), under a new one once they've changed.
    last: Option<EditResend>,
    sending: bool,
    /// Accepted. Hide the editor, guarding against another edit until the new rows arrive.
    sent: bool,
    _events: [Subscription; 2],
}

impl EditSent {
    /// On its way, or taken: it stays as it is until its box's answer, or the read after it.
    fn busy(&self) -> bool {
        self.sending || self.sent
    }

    fn can_send(&self) -> bool {
        !self.busy() && self.source.can_edit
    }
}

fn written(field: &TextField) -> Written {
    Written {
        words: field.text().to_owned(),
        pasted: field.pasted().into_iter().map(|range| (range.start, range.end)).collect(),
        ..Written::default()
    }
}

impl ConversationView {
    /// Only the editable words and paste ranges go to disk. Hash the original message
    /// including its parts and carried files so a reused ID cannot recover an older edit.
    fn edit_draft(&self, user: &UserMessage, cx: &gpui::App) -> Option<SentEdit> {
        if !crate::unsent::kept(cx) || self.away.is_some() || self.problem.is_some() || user.is_box_note() || user.is_letter() {
            return None;
        }
        match self.edit_computer.as_deref() {
            None if !self.client.here() => return None,
            Some("") => return None,
            _ => {}
        }
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, &self.edit_identity(user)).ok()?;
        Some(SentEdit::new(&format!("{:x}", hash.finalize())))
    }

    /// Use the same content for reopening and for checking an open card.
    /// Permission and file sizes can change on every read.
    fn edit_identity<'a>(&'a self, user: &'a UserMessage) -> impl serde::Serialize + PartialEq + 'a {
        let attachments = user.attachments.as_ref().map(|files| files.iter().map(|file| {
            (&file.name, file.file, &file.path, &file.uri, file.written)
        }).collect::<Vec<_>>());
        (&self.edit_computer, &self.session, &user.id, user.time.created, user.time.completed,
            &user.text, &user.files, &user.metadata, user.parts(), attachments)
    }

    fn keep_sent_edit(&self, cx: &mut gpui::App) {
        let Some(edit) = self.edit_sent.as_ref().filter(|edit| !edit.busy()) else { return };
        let Some(draft) = &edit.draft else { return };
        let now = written(edit.field.read(cx));
        draft.keep((now != edit.original).then_some(now), cx);
    }

    /// The message of yours being edited, by id.
    pub fn editing_sent(&self) -> Option<&str> {
        self.edit_sent.as_ref().map(|edit| edit.source.id.as_str())
    }

    /// The edited words' field (for tests and shots).
    pub fn edit_sent_field(&self) -> Option<Entity<TextField>> {
        self.edit_sent.as_ref().map(|edit| edit.field.clone())
    }

    /// Opens message `id` to edit, where its box says it can be: its words in the card, the keyboard
    /// in them. Another being edited is let go; not one on its way, which waits for its answer.
    pub fn edit_sent(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_sent.as_ref().is_some_and(EditSent::busy) {
            return;
        }
        let Some(user) = self.entries.iter().find_map(|entry| match entry {
            Entry::Message(message) => match &**message {
                Message::User(user) if user.id == id && user.can_edit => Some((**user).clone()),
                _ => None,
            },
            _ => None,
        }) else {
            return;
        };
        self.close_edit_sent(cx);
        let parts = user.parts();
        // (What's pasted long is marked, as in the composer: what was, and what's pasted here. Its
        // marks are taken only where the field holds its words as they are; else its box moves
        // them itself, nothing being said of them unless something's pasted.)
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).within("the message you’re changing").multi_line(1, 10).bare().submits_on_enter(returns(cx)).marks_pastes(kuvo_box::parts::is_long_paste);
            field.set_text(parts.words.clone(), cx);
            if field.text() == parts.words {
                field.set_pasted(parts.pasted.iter().map(|pasted| pasted.range()));
            }
            field
        });
        let original = written(field.read(cx));
        let draft = self.edit_draft(&user, cx);
        if let Some(saved) = draft.as_ref().and_then(|draft| draft.read(cx)) {
            field.update(cx, |field, cx| {
                field.set_text(saved.words, cx);
                field.set_pasted(saved.pasted.into_iter().map(|(start, end)| start..end));
            });
        }
        let events = cx.subscribe_in(&field, window, |this: &mut ConversationView, _, event: &TextFieldEvent, window, cx| match event {
            TextFieldEvent::Submit(_) => this.send_edit_sent(cx),
            TextFieldEvent::Cancel => this.cancel_edit_sent(window, cx),
            TextFieldEvent::Changed => {
                this.keep_sent_edit(cx);
                this.edited_row_changed(cx);
            }
        });
        // (Return sends, or adds a line, as the setting says now.)
        let setting = cx.observe_global::<crate::yours::Store>(|this: &mut ConversationView, cx| {
            let submits = returns(cx);
            if let Some(edit) = &this.edit_sent {
                edit.field.update(cx, |field, _| field.set_submits_on_enter(submits));
            }
        });
        window.focus(&field.focus_handle(cx), cx);
        self.edit_sent = Some(EditSent { field, source: user, draft, original, last: None, sending: false, sent: false, _events: [events, setting] });
        self.edited_row_changed(cx);
    }

    /// Esc, or Cancel: the bubble back as it was, the keyboard in the composer. (Not once it's on
    /// its way.)
    pub(crate) fn cancel_edit_sent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.edit_sent.as_ref().filter(|edit| !edit.busy()) else { return };
        if let Some(draft) = &edit.draft {
            draft.keep(None, cx);
        }
        self.close_edit_sent(cx);
        self.give_back_keys(window, cx);
    }

    /// Send: the edited words to the box of the conversation's computer, in the message's place.
    pub(crate) fn send_edit_sent(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit_sent.as_mut().filter(|edit| edit.can_send()) else { return };
        let text = edit.field.read(cx).text().to_owned();
        // (All that's marked pasted now, where anything is or was.)
        let pasted: Vec<_> = edit.field.read(cx).pasted().into_iter().map(|range| kuvo_box::parts::Pasted { start: range.start, end: range.end }).collect();
        let pasted = (!pasted.is_empty() || !edit.original.pasted.is_empty()).then_some(pasted);
        let edited = match &edit.last {
            Some(last) if last.text == text && last.pasted == pasted => last.clone(),
            _ => EditResend { id: kuvo_box::BoxClient::new_id(), text, pasted },
        };
        edit.last = Some(edited.clone());
        edit.sending = true;
        edit.field.update(cx, |field, cx| {
            field.set_error(None, cx);
            field.set_disabled(true, cx);
        });
        let (client, session, message) = (self.client.clone(), self.session.clone(), edit.source.id.clone());
        let editing = message.clone();
        let done = move |this: &mut ConversationView, sent: kuvo_box::Result<String>, cx: &mut Context<ConversationView>| {
            let gone = !this.shows_message(&editing);
            let Some(edit) = this.edit_sent.as_mut().filter(|edit| edit.source.id == editing && edit.sending) else { return };
            edit.sending = false;
            match sent {
                Ok(_) => edit.sent = true,
                // Its message already read gone and its answer lost on the way (not turned down):
                // it went.
                Err(ref error) if gone && !matches!(error, kuvo_box::Error::Refused(_)) => edit.sent = true,
                // Refused: said in the card, in its box's words, with what was written kept.
                Err(error) => edit.field.update(cx, |field, cx| {
                    field.set_disabled(false, cx);
                    field.set_error(Some(kuvo_box::accounts::said(&error).into()), cx);
                }),
            }
            if edit.sent {
                if let Some(draft) = &edit.draft {
                    draft.keep(None, cx);
                }
                this.edit_sent_keys = Some(edit.field.focus_handle(cx));
                // (All after it is gone from the conversation: its answer is the newest.)
                if this.is_back() {
                    this.show_newest(cx);
                }
            }
            this.edited_row_changed(cx);
            this.edit_sent_read(cx);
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

    fn shows_message(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| matches!(entry, Entry::Message(message) if message.id() == id))
    }

    /// Release the guard when the old message is gone, or after a missed read.
    fn close_sent_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.edit_sent.as_ref().filter(|edit| edit.sent) else { return };
        let id = edit.source.id.clone();
        if !self.shows_message(&id) {
            self.close_edit_sent(cx);
            return;
        }
        if self.live {
            self.tasks.push(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(AFTER_SEND).await;
                this.update(cx, |this, cx| {
                    if this.edit_sent.as_ref().is_some_and(|edit| edit.sent && edit.source.id == id) {
                        this.close_edit_sent(cx);
                    }
                })
                .ok();
            }));
        }
    }

    /// A confirmed change to the message closes the old editor. While sending, check
    /// again once the reply arrives.
    pub(super) fn edit_sent_read(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = &self.edit_sent else { return };
        if edit.sending {
            return;
        }
        // An edit must never cover a replacement under the same ID. Keep the
        // unfinished words bound to their original if this is a temporary read.
        let current = self.entries.iter().find_map(|entry| {
            let Entry::Message(message) = entry else { return None };
            let Message::User(user) = &**message else { return None };
            (user.id == edit.source.id).then_some(user)
        });
        let Some(user) = current.filter(|user| self.edit_identity(user) == self.edit_identity(&edit.source)) else {
            return self.close_edit_sent(cx);
        };
        if user.can_edit != edit.source.can_edit && let Some(edit) = &mut self.edit_sent {
            edit.source.can_edit = user.can_edit;
            self.edited_row_changed(cx);
        }
    }

    /// The card gone, the bubble (or what's there now) drawn in its place; the keyboard, if it was
    /// in the card, goes to the composer as it's next drawn.
    fn close_edit_sent(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = &self.edit_sent {
            self.edit_sent_keys = Some(edit.field.focus_handle(cx));
            self.edited_row_changed(cx);
            self.edit_sent = None;
        }
    }

    /// The keyboard back in the composer, from a card that had it and is gone.
    pub(super) fn give_back_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(keys) = self.edit_sent_keys.take() else { return };
        if keys.is_focused(window) || window.focused(cx).is_none() {
            window.focus(&self.composer.focus_handle(cx), cx);
        }
    }

    /// The edited row drawn again (and measured again, as its words grow or shrink).
    fn edited_row_changed(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.edit_sent.as_ref().map(|edit| edit.source.id.clone()) else { return };
        if let Some(ix) = self.entries.iter().position(|entry| entry.key() == id) {
            self.list.changed(ix);
        }
        cx.notify();
    }

    /// The card in the message's place: the composer's card across the column, its words at the top,
    /// Cancel and Send at its foot.
    pub(super) fn edit_sent_card(&self, view: &Entity<ConversationView>, cx: &gpui::App) -> Option<AnyElement> {
        let edit = self.edit_sent.as_ref().filter(|edit| !edit.sent)?;
        let busy = edit.busy();
        let (keys, cancel, send) = (view.downgrade(), view.downgrade(), view.downgrade());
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
                        .child(Button::new("edit-sent-send", "Send").primary().disabled(!edit.can_send()).on_click(move |_, _, cx| {
                            send.update(cx, |this, cx| this.send_edit_sent(cx)).ok();
                        })),
                )
                .into_any_element(),
        )
    }
}

/// Whether Return sends (else ⌘Return does, and Return adds a line), as the composer has it.
fn returns(cx: &gpui::App) -> bool {
    crate::yours::now(cx).general.send_with == crate::yours::SendWith::Return
}

/// (The keyboard's place, kept as the card goes.)
pub(super) type Keys = Option<FocusHandle>;

#[cfg(all(test, feature = "stand-in"))]
mod tests {
    use super::*;
    use crate::composer::{Composer, Target};
    use crate::stand_in::{Replies, StandIn};
    use gpui::{TestAppContext, VisualTestContext};
    use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where};
    use kuvo_ui::{Appearance, Theme};
    use serde_json::json;

    const SESSION: &str = "ses_recipes";
    const ROUTE: &str = "kuvo/agents/api/session/ses_recipes/edit-resend";

    fn read(can_edit: bool, size: u64) -> ConversationUpdate {
        let mut conversation = Conversation::new(SESSION, Where::Engine);
        let user: UserMessage = serde_json::from_value(json!({
            "id": "msg_edit", "text": "Original", "time": { "created": 1000 },
            "canEdit": can_edit, "attachments": [{ "name": "notes.txt", "size": size }]
        })).unwrap();
        conversation.messages.push(Message::User(user.into()));
        ConversationUpdate::Conversation(conversation)
    }

    fn editing(cx: &mut TestAppContext) -> (StandIn, Entity<ConversationView>, &mut VisualTestContext) {
        cx.update(|cx| {
            Theme::init(Appearance::Light, cx);
            crate::bind_keys(cx);
        });
        let computer = StandIn::at(Replies::Never, 1_794_650_000_000.);
        let client = BoxClient::new(computer.clone());
        let window = cx.add_window(move |_, cx| {
            let target = Target::Session { id: SESSION.into(), place: Where::Engine };
            let composer = cx.new(|cx| Composer::new(client.clone(), target, false, cx));
            ConversationView::new(client.clone(), &client, None, SESSION.into(), composer, false, cx)
        });
        let view = window.root(cx).unwrap();
        let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
        view.update_in(cx, |view, window, cx| {
            view.take(read(true, 12), cx);
            view.edit_sent("msg_edit", window, cx);
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("secondary-a");
        cx.simulate_input("Draft");
        cx.run_until_parked();
        (computer, view, cx)
    }

    fn check_card(view: &Entity<ConversationView>, cx: &mut VisualTestContext, words: &str, error: Option<&str>) {
        let field = view.read_with(cx, |view, _| view.edit_sent_field()).expect("the edit stays open");
        cx.update(|window, cx| {
            assert!(field.focus_handle(cx).is_focused(window));
            assert_eq!(field.read(cx).text(), words);
            assert_eq!(field.read(cx).error().map(|why| why.as_str()), error);
            assert!(view.read(cx).composer().read(cx).field().read(cx).text().is_empty());
        });
    }

    #[gpui::test]
    fn a_sent_edit_keeps_focus_when_compaction_withdraws_editing(cx: &mut TestAppContext) {
        let (computer, view, cx) = editing(cx);
        check_card(&view, cx, "Draft", None);
        view.update(cx, |view, cx| view.take(read(false, 12), cx));
        cx.run_until_parked();
        check_card(&view, cx, "Draft", None);
        cx.simulate_input(" continued");
        cx.simulate_keystrokes("enter secondary-enter");
        cx.run_until_parked();
        check_card(&view, cx, "Draft continued", None);
        assert!(computer.seen_at("POST", ROUTE).is_empty());
        view.update(cx, |view, cx| view.take(read(true, 12), cx));
        view.update(cx, |view, cx| view.take(read(true, 24), cx));
        cx.run_until_parked();
        check_card(&view, cx, "Draft continued", None);
        assert!(computer.seen_at("POST", ROUTE).is_empty());
    }

    #[gpui::test]
    fn a_sent_edit_keeps_the_refusal_when_permission_changes_during_send(cx: &mut TestAppContext) {
        let (computer, view, cx) = editing(cx);
        let refusal = "The files from before that message aren’t kept any more.";
        computer.refuse_edits(Some(refusal));
        view.update(cx, |view, cx| {
            // Use the asynchronous send, handing in the read before its reply can run.
            view.live = true;
            view.send_edit_sent(cx);
            view.live = false;
            view.take(read(false, 12), cx);
        });
        cx.run_until_parked();
        assert_eq!(computer.seen_at("POST", ROUTE).len(), 1);
        check_card(&view, cx, "Draft", Some(refusal));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(computer.seen_at("POST", ROUTE).len(), 1);
        check_card(&view, cx, "Draft", Some(refusal));
    }
}
