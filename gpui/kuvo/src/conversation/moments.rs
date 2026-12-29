//! What a bot's face acts as its chat goes on: your message lands, you press Stop, it's done, you
//! write to it. Each means one thing, and follows from what the chat shows; nothing is played for
//! what happened before it was opened, or while its computer couldn't be heard.

use std::time::Duration;

use gpui::{Context, Task};
use kuvo_ui::{MessageFace, bot::{Attention, Moment}};

use super::ConversationView;
use crate::entries::Entry;

/// A turn this long ends with more than a smile.
const LONG: f64 = 5. * 60_000.;
/// It listens from so many letters on, and for this long after the last.
const LETTERS: usize = 3;
const LISTENS: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Moments {
    /// What's written in the composer, as it was last seen.
    written: String,
    /// It listens until this is done.
    listens: Option<Task<()>>,
}

/// How a chat stood before it was read again.
pub(super) struct Before {
    /// It was read as it is now, so what's different since has just happened.
    pub(super) known: bool,
    pub(super) began: Option<Option<f64>>,
    pub(super) unsure: bool,
}

impl ConversationView {
    /// Its rows' line, when it began.
    fn line_began(&self) -> Option<Option<f64>> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::Working(live) => Some(live.began),
            _ => None,
        })
    }

    pub(super) fn before(&self) -> Before {
        Before { known: self.read && !self.cached && self.problem.is_none(), began: self.line_began(), unsure: self.is_unsure() }
    }

    fn is_unsure(&self) -> bool {
        self.entries.iter().any(|entry| matches!(entry, Entry::Working(live) if live.failing))
    }

    /// It's read again: `lands` where a message of yours came to it with that, `ran` where a turn was
    /// under way: whether it has ended well, if it has ended.
    pub(super) fn act_since(&mut self, before: Before, ran: Option<bool>, lands: bool, cx: &mut Context<Self>) {
        if self.bot.is_none() {
            return;
        }
        let stage = self.stage.clone();
        if before.known && !self.cached {
            match () {
                () if ran.is_some() && !self.running => {
                    if ran == Some(true) {
                        self.act_ended(before.began.flatten(), cx);
                    }
                }
                () if lands => stage.play(Moment::Heard, cx),
                () if self.is_unsure() && !before.unsure => stage.play(Moment::Failed, cx),
                () => {}
            }
        }
        self.look_after(cx);
    }

    fn act_ended(&mut self, began: Option<f64>, cx: &mut Context<Self>) {
        // (Stopped, or it says what came between: nothing to smile at.)
        if self.entries.iter().rev().take_while(|entry| !matches!(entry, Entry::Message(_))).any(|entry| matches!(entry, Entry::TurnEnd { .. } | Entry::Limit { .. })) {
            return;
        }
        let long = began.is_some_and(|began| self.now() - began > LONG);
        self.stage.faces().play(MessageFace::LAST, if long { Moment::DoneAtLast } else { Moment::Done }, cx);
    }

    /// You pressed Stop.
    pub(super) fn act_stopped(&mut self, cx: &mut Context<Self>) {
        self.stage.play(Moment::Stopped, cx);
    }

    /// Something was written in the composer, or it's something else about it that changed.
    pub(super) fn act_written(&mut self, cx: &mut Context<Self>) {
        if self.bot.is_none() {
            return;
        }
        let text = self.composer.read(cx).text(cx);
        if text == self.moments.written {
            return;
        }
        let writes = text.trim().chars().count() >= LETTERS;
        self.moments.written = text;
        self.moments.listens = writes.then(|| cx.spawn(async move |this, cx| {
            cx.background_executor().timer(LISTENS).await;
            this.update(cx, |this, cx| {
                this.moments.listens = None;
                this.look_after(cx);
            })
            .ok();
        }));
        self.look_after(cx);
    }

    /// What its last message's face has its eyes on, while it isn't at work: you, as you write to it, or
    /// what went wrong, until you send something or it tries again.
    pub(super) fn look_after(&mut self, cx: &mut Context<Self>) {
        let went_wrong = matches!(self.entries.last(), Some(Entry::TurnEnd { danger: true, .. }));
        let attention = match () {
            () if self.running => None,
            () if self.moments.listens.is_some() => Some(Attention::Listen),
            () => went_wrong.then_some(Attention::Worry),
        };
        self.stage.faces().attend(MessageFace::LAST, attention, cx);
    }
}
