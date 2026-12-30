//! Going far back in a conversation. What's shown is its newest messages, which its follow keeps up
//! with, or, once the reader is well away from them, a stretch from further back that's read on as
//! they come near either end. Only what's near what they look at is kept, so any message is as far
//! away as any other, and the newest goes on coming in meanwhile.
use super::*;
use std::cell::Cell;
use kuvo_box::messages::{Conversation, Reader, Way};

/// The stretch shown in place of the newest messages.
pub(super) struct Back {
    chat: Conversation,
    /// The conversation as its follow last said it.
    live: Conversation,
    /// More of it on its way.
    reading: Option<Task<()>>,
    /// Which way was read last.
    last: Way,
    /// Why what comes after it couldn't be read.
    pub(super) later_failed: Option<String>,
}

/// What the rows drawn need: the messages before or after the stretch.
#[derive(Default)]
pub(super) struct Wanted {
    earlier: Cell<bool>,
    later: Cell<bool>,
}

/// A message being gone to that isn't among those kept.
pub(super) struct Going {
    message: String,
    _task: Task<()>,
}

/// The first and last message of what `entry` shows.
fn messages_of(entry: &Entry) -> Option<(&str, &str)> {
    match entry {
        Entry::Message(message) => Some((message.id(), message.id())),
        Entry::TurnEnd { id, .. } | Entry::Limit { id, .. } | Entry::Proposed { id, .. } => Some((id, id)),
        Entry::Words { step, .. } | Entry::Sent { step, .. } => Some((&step.id, &step.id)),
        Entry::Steps { items, .. } => Some((&items.first()?.0.id, &items.last()?.0.id)),
        _ => None,
    }
}

/// The row that line `key` was of, for one that stood for others: the files a turn changed, or
/// (`count-`, in a place kept by a version from before 0.8) how many steps it took.
pub(super) fn row_of(key: &str) -> &str {
    ["files-", "count-"].iter().find_map(|line| key.strip_prefix(line)).unwrap_or(key)
}

/// The message row `key` is of ([`Entry::key`]).
pub(super) fn message_of(key: &str) -> &str {
    let key = row_of(key);
    key.split_once('#').map_or(key, |(message, _)| message)
}

impl ConversationView {
    /// Whether what's shown is a stretch from further back, not the newest messages.
    pub fn is_back(&self) -> bool {
        self.back.is_some()
    }

    pub(super) fn reader(&self) -> Option<Reader> {
        self.follow.as_ref()?.reader()
    }

    /// The first and last message in view.
    fn seen(&self) -> Option<(String, String)> {
        let view = self.list.in_view();
        let within = &self.entries[view.start.min(self.entries.len())..view.end.min(self.entries.len())];
        let first = within.iter().find_map(messages_of)?.0.to_owned();
        let last = within.iter().rev().find_map(messages_of)?.1.to_owned();
        Some((first, last))
    }

    /// The conversation as its follow has it now, shown: its newest messages, or beside the stretch
    /// being read.
    pub(super) fn show_conversation(&mut self, conversation: Conversation, cx: &mut Context<Self>) {
        let newest = conversation.messages.last().map(|last| last.id().to_owned());
        // (↑ in the composer goes back through all that's been read: that stays while it does.)
        let lets_go = !self.composer.read(cx).recalling();
        if let Some(back) = &mut self.back {
            let end = |of: &Conversation| of.messages.last().map(|last| (last.id().to_owned(), of.revision(last.id())));
            if end(&conversation) != end(&back.live) {
                self.list.set_unseen(true);
            }
            let joined = conversation.messages.first().zip(back.chat.messages.first()).is_some_and(|(_, first)| conversation.has(first.id()));
            back.live = conversation;
            if joined {
                return self.go_on_with_newest(cx);
            }
            if lets_go && let Some(newest) = &newest && back.live.holds_much(newest, newest) && !back.chat.meets(&back.live) {
                self.keep_from(newest);
            }
            return;
        }
        if let Some(newest) = newest.filter(|_| lets_go) {
            let seen = if self.list.is_following() { None } else { self.seen() };
            match seen {
                None if self.list.is_following() && conversation.holds_much(&newest, &newest) => self.keep_from(&newest),
                Some((first, last)) if conversation.holds_much(&first, &last) => {
                    let mut chat = conversation.at_rest();
                    chat.keep_near(&first, &last);
                    if chat.later.is_some() {
                        self.keep_from(&newest);
                        return self.go_back(chat, conversation, cx);
                    }
                    self.keep_from(&first);
                }
                _ => {}
            }
        }
        self.show_rows_of(conversation, cx);
    }

    fn keep_from(&self, message: &str) {
        if let Some(follow) = &self.follow {
            follow.keep_from(message);
        }
    }

    fn go_back(&mut self, chat: Conversation, live: Conversation, cx: &mut Context<Self>) {
        self.earlier_failed = None;
        self.back = Some(Back { chat, live, reading: None, last: Way::Later, later_failed: None });
        self.list.set_apart(true);
        self.show_stretch(cx);
    }

    fn show_stretch(&mut self, cx: &mut Context<Self>) {
        let Some(back) = &self.back else { return };
        let chat = back.chat.clone();
        self.list.stay();
        self.show_rows_of(chat, cx);
        cx.notify();
    }

    /// The stretch reached the newest messages: those go on from it, the reader where they are.
    fn go_on_with_newest(&mut self, cx: &mut Context<Self>) {
        let Some(back) = self.back.take() else { return };
        self.list.set_apart(false);
        let unseen = self.list.has_unseen();
        self.show_rows_of(back.live, cx);
        self.list.set_unseen(unseen);
        cx.notify();
    }

    /// Back to the newest messages, following them.
    pub(super) fn show_newest(&mut self, cx: &mut Context<Self>) {
        self.going = None;
        self.going_failed = None;
        self.list.jump_to_latest();
        let Some(back) = self.back.take() else { return };
        self.earlier_failed = None;
        self.asked_earlier.take();
        self.show_rows_of(back.live, cx);
        cx.notify();
    }

    /// The newest messages while a stretch is shown.
    pub(super) fn beside(&self) -> Option<&Conversation> {
        self.back.as_ref().map(|back| &back.live)
    }

    pub(super) fn want(&self, way: Way) {
        match way {
            Way::Earlier => self.wanted.earlier.set(true),
            Way::Later => self.wanted.later.set(true),
        }
    }

    /// Reads the stretch on, as the rows just drawn asked.
    pub(super) fn read_on(&mut self, cx: &mut Context<Self>) {
        let (earlier, later) = (self.wanted.earlier.take(), self.wanted.later.take());
        let reader = self.reader();
        let Some(back) = self.back.as_mut().filter(|back| back.reading.is_none()) else { return };
        let earlier = earlier && self.earlier_failed.is_none() && back.chat.earlier.is_some();
        let later = later && back.later_failed.is_none();
        if later && back.chat.meets(&back.live) {
            if let Some(follow) = &self.follow {
                follow.join(back.chat.clone());
            }
            return;
        }
        // (Both ends in view: one, then the other.)
        let way = match (earlier, later) {
            (true, true) if back.last == Way::Later => Way::Earlier,
            (_, true) => Way::Later,
            (true, false) => Way::Earlier,
            (false, false) => return,
        };
        let cursor = if way == Way::Earlier { back.chat.earlier.clone() } else { back.chat.later.clone() };
        let (Some(cursor), Some(reader)) = (cursor, reader) else {
            // It ends here, and not in the newest messages: it isn't part of the conversation any
            // more (one of its messages was changed and sent again).
            if way == Way::Later && !self.cached && self.away.is_none() && self.problem.is_none() {
                self.show_newest(cx);
            }
            return;
        };
        back.last = way;
        back.reading = Some(cx.spawn(async move |this, cx| {
            let further = cx.background_executor().spawn(async move { reader.further(&cursor, way) }).await;
            this.update(cx, |this, cx| {
                let Some(back) = &mut this.back else { return };
                back.reading = None;
                match further {
                    Ok(further) => {
                        back.chat.take_further(further);
                        this.list.stay();
                        if let Some((first, last)) = this.seen() && let Some(back) = &mut this.back {
                            back.chat.keep_near(&first, &last);
                        }
                        this.show_stretch(cx);
                    }
                    Err(error) => {
                        match way {
                            Way::Earlier => this.earlier_failed = Some(error.to_string()),
                            Way::Later => back.later_failed = Some(error.to_string()),
                        }
                        this.start_changed();
                        cx.notify();
                    }
                }
            }).ok();
        }));
    }

    /// Reads what couldn't be read again, where that's of the stretch.
    pub(super) fn try_stretch_again(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(back) = &mut self.back else { return false };
        back.later_failed = None;
        self.earlier_failed = None;
        self.start_changed();
        cx.notify();
        true
    }

    /// Goes to `message`, asked for and not among those shown: with the newest, or read with what's
    /// round it. What's shown stays until it's here; scrolled meanwhile, it's let go.
    pub(super) fn go_to(&mut self, message: String, cx: &mut Context<Self>) {
        if self.beside().is_some_and(|live| live.has(&message)) {
            let asked = self.list.pending_reveal();
            self.show_newest(cx);
            if let Some((row, offset)) = asked {
                self.list.request_reveal(row, offset);
                self.reveal_now(cx);
            }
            return;
        }
        if self.going.as_ref().is_some_and(|going| going.message == message) {
            return;
        }
        // (Not opened yet, or its computer away: gone to once it's there.)
        let Some(reader) = self.reader().filter(|_| self.read && !self.cached) else { return };
        let wanted = message.clone();
        let task = cx.spawn(async move |this, cx| {
            let round = cx.background_executor().spawn(async move { reader.round(&wanted).map(|round| round.map(|chat| (chat, reader.newest()))) }).await;
            this.update(cx, |this, cx| {
                this.going = None;
                // (Something else was gone to, or the reader scrolled on.)
                if this.list.pending_reveal().is_none() {
                    return;
                }
                match round {
                    Ok(Some((chat, newest))) => {
                        this.going_failed = None;
                        let live = this.back.take().map_or(newest, |back| back.live);
                        this.go_back(chat, live, cx);
                        // (What came since that copy was made.)
                        if let Some(follow) = &this.follow {
                            follow.say_again();
                        }
                    }
                    Ok(None) => this.list.forget_reveal(),
                    Err(error) => this.going_failed = Some(error.to_string()),
                }
                cx.notify();
            }).ok();
        });
        self.going = Some(Going { message, _task: task });
    }

    /// The row after the last, while there are later messages: they're read as it comes near.
    pub(super) fn later_row(&self, view: &Entity<ConversationView>) -> AnyElement {
        if let Some(error) = self.back.as_ref().and_then(|back| back.later_failed.clone()) {
            let view = view.clone();
            return kuvo_ui::CouldntLoad::new("later-failed", "Later messages couldn’t be read.")
                .then(error)
                .on_retry(move |_, _, cx| view.update(cx, |this, cx| { this.try_stretch_again(cx); }))
                .into_any_element();
        }
        self.want(Way::Later);
        kuvo_ui::LoadingLabel::new("later", "Loading later messages…").compact().into_any_element()
    }
}
