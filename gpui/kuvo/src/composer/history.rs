//! ↑ and ↓ through the messages you sent before in this conversation, as a terminal's history
//! (#838). ↑ on the field's first line (an empty field's too) puts the one before in the composer,
//! its words and the files it went with that can still be read; ↓ on its last line goes forward,
//! and past the newest puts back what you were writing. Esc puts that back at once. In between,
//! ↑ and ↓ move the caret as they always do: a message brought back going back has the caret at
//! its start, one going forward at its end, so the next press steps on.
//!
//! What's stepped through is the conversation's own, as its box says it: yours on their way from
//! here, then yours waiting in its queue, newest first, then those it has, newest first (past the
//! oldest it has read, the page before is asked for, as scrolling back does). Changes to one shown
//! stay with it while you step on. Sent, one brought back goes as a new message, changed or not,
//! the one it came from stays as it was, and what you were writing before comes back.

use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;

use gpui::{App, Context, SharedString};
use kuvo_box::parts::File;
use kuvo_box::quoting::Quote;
use kuvo_box::recall::Recalled;
use kuvo_ui::text_field::PastEdge;

use super::{Composer, Note};
use crate::unsent::Written;

/// Its conversation's messages, as its box says them.
#[derive(Clone)]
pub struct Sent {
    /// Yours, newest first: those waiting in its queue, then those it has read.
    pub read: Rc<dyn Fn(&App) -> (Vec<Recalled>, Vec<Recalled>)>,
    /// Asks for the page before those it has read, where there is one (as scrolling back does):
    /// ↑ past the oldest goes on to them once they're read.
    pub more: Rc<dyn Fn(&App)>,
}

/// One to bring back: its words, what was pasted in them, and its files: kept by its box (read
/// again from there), or on this computer, sent from here.
struct Earlier {
    id: String,
    words: String,
    pasted: Vec<Range<usize>>,
    files: Vec<File>,
    here: Vec<PathBuf>,
    names: Vec<(PathBuf, String)>,
    /// The agents it named with "@", as its words write each, and their sessions.
    named: Vec<(String, String)>,
}

impl From<Recalled> for Earlier {
    fn from(recalled: Recalled) -> Earlier {
        let pasted = recalled.pasted.into_iter().map(|each| each.range()).collect();
        Earlier { id: recalled.id, words: recalled.words, pasted, files: recalled.files, here: Vec::new(), names: Vec::new(), named: recalled.named }
    }
}

/// Stepping through them: which is shown, the list as it was when ↑ was first pressed (what
/// arrives meanwhile doesn't move it), and what was being written.
pub(super) struct Browsing {
    at: usize,
    list: Vec<Earlier>,
    kept: Kept,
}

impl Browsing {
    /// What was being written before, and whether the message shown, now `words`, is as it was sent.
    pub(super) fn before(&self, words: &str) -> (Written, bool) {
        let Kept { text, pasted, attached, quotes, names, .. } = &self.kept;
        let before = Written {
            words: text.clone(),
            pasted: pasted.iter().map(|part| (part.start, part.end)).collect(),
            files: attached.clone(),
            names: names.clone(),
            quotes: quotes.iter().map(|quote| (quote.text.clone(), quote.response.clone())).collect(),
        };
        (before, self.list.get(self.at).is_some_and(|shown| shown.words == words))
    }
}

pub(super) struct Kept {
    text: String,
    pasted: Vec<Range<usize>>,
    attached: Vec<PathBuf>,
    quotes: Vec<Quote>,
    names: Vec<(PathBuf, String)>,
    named: Vec<(String, String)>,
    /// What was said under it (why it couldn't go, a note): said again as it comes back.
    error: Option<SharedString>,
    note: Option<Note>,
}

impl Composer {
    /// Where its conversation's messages are read from as ↑ steps back through them.
    pub fn set_history(&mut self, sent: Sent) {
        self.history = Some(sent);
    }

    /// ↑ or ↓ at the field's edge: the one before or after, or what was being written.
    pub(super) fn step_history(&mut self, edge: PastEdge, cx: &mut Context<Self>) {
        // (A waiting message being edited keeps the composer; a description or a conversation
        // that takes no messages has no history.)
        if self.editing.is_some() || self.item_editor || self.read_only {
            return;
        }
        // (What's been changed in the one shown stays with it while you step on, as a terminal's
        // line does until it's sent; and its files, once they're back, aren't read again.)
        self.keep_changes(cx);
        match edge {
            PastEdge::Up => {
                if self.browsing.as_ref().is_some_and(|browsing| browsing.at + 1 >= browsing.list.len()) && !self.read_further(cx) {
                    return;
                }
                let at = match &self.browsing {
                    Some(browsing) => browsing.at + 1,
                    None => {
                        let list = self.earlier(cx);
                        if list.is_empty() {
                            return;
                        }
                        let kept = self.keep_draft(cx);
                        self.browsing = Some(Browsing { at: 0, list, kept });
                        0
                    }
                };
                self.show_earlier(at, true, cx);
            }
            PastEdge::Down => match &self.browsing {
                Some(browsing) if browsing.at > 0 => {
                    let at = browsing.at - 1;
                    self.show_earlier(at, false, cx);
                }
                Some(_) => self.leave_history(cx),
                None => {}
            },
        }
    }

    /// Esc, ↓ past the newest, or Edit on a waiting message: what was being written back as it was.
    pub(super) fn leave_history(&mut self, cx: &mut Context<Self>) {
        if let Some(browsing) = self.browsing.take() {
            self.put_kept(browsing.kept, cx);
        }
    }

    /// What was being written before ↑, back as it was.
    pub(super) fn put_kept(&mut self, kept: Kept, cx: &mut Context<Self>) {
        let Kept { text, pasted, attached, quotes, names, named, error, note } = kept;
        self.clear_attachments(cx);
        self.attach_as(attached, names, cx);
        self.set_quotes(quotes, cx);
        self.named = named;
        self.put_text(text, pasted, false, cx);
        self.field.update(cx, |field, cx| field.set_error(error, cx));
        if let Some(note) = note {
            self.set_note(note, cx);
        }
        cx.notify();
    }

    /// Whether a message sent before is in the composer, brought back with ↑.
    pub fn recalling(&self) -> bool {
        self.browsing.is_some()
    }

    /// Sent: the one brought back is let go; what was being written before ↑, to put back.
    pub(super) fn sent_from_history(&mut self) -> Option<Kept> {
        self.browsing.take().map(|browsing| browsing.kept)
    }

    fn keep_changes(&mut self, cx: &App) {
        let files_back = !self.files_still_coming();
        let names = self.sent_names(&self.attached);
        let field = self.field.read(cx);
        let (words, pasted) = (field.text().to_owned(), field.pasted());
        let Some(shown) = self.browsing.as_mut().and_then(|browsing| browsing.list.get_mut(browsing.at)) else { return };
        shown.words = words;
        shown.pasted = pasted;
        if files_back {
            shown.here = self.attached.clone();
            shown.names = names;
            shown.files.clear();
        }
    }

    /// At the oldest one brought back: those older that its conversation has read since, after
    /// it in the list; else the page before asked for. Whether there's one more now.
    fn read_further(&mut self, cx: &App) -> bool {
        let now = self.earlier(cx);
        let Some(browsing) = self.browsing.as_mut() else { return false };
        let Some(after) = browsing.list.last().and_then(|oldest| now.iter().position(|earlier| earlier.id == oldest.id)) else { return false };
        let had: std::collections::HashSet<String> = browsing.list.iter().map(|earlier| earlier.id.clone()).collect();
        browsing.list.extend(now.into_iter().skip(after + 1).filter(|earlier| !had.contains(&earlier.id)));
        let more = browsing.at + 1 < browsing.list.len();
        if !more && let Some(sent) = &self.history {
            (sent.more)(cx);
        }
        more
    }

    fn earlier(&self, cx: &App) -> Vec<Earlier> {
        let Some(sent) = &self.history else { return Vec::new() };
        let (waiting, had) = (sent.read)(cx);
        let mut seen = std::collections::HashSet::new();
        let mut list = Vec::new();
        // (Yours on their way from here first, newest first: its box hasn't them yet.)
        for outgoing in self.outgoing.iter().rev().filter(|outgoing| !outgoing.arrived) {
            if seen.insert(outgoing.id.clone()) {
                list.push(Earlier {
                    id: outgoing.id.clone(),
                    words: outgoing.draft.text.clone(),
                    pasted: outgoing.draft.pasted.iter().map(|each| each.range()).collect(),
                    files: Vec::new(),
                    here: outgoing.files.clone(),
                    names: outgoing.names.clone(),
                    named: self.named.iter().filter(|(_, session)| outgoing.draft.named.contains(session)).cloned().collect(),
                });
            }
        }
        for recalled in waiting {
            if seen.insert(recalled.id.clone()) {
                list.push(Earlier::from(recalled));
            }
        }
        for recalled in had {
            if seen.insert(recalled.id.clone()) {
                list.push(Earlier::from(recalled));
            }
        }
        list
    }

    fn keep_draft(&mut self, cx: &mut Context<Self>) -> Kept {
        let names = self.sent_names(&self.attached);
        let field = self.field.read(cx);
        let (text, pasted, error) = (field.text().to_owned(), field.pasted(), field.error().cloned());
        let note = self.note.clone();
        Kept { text, pasted, attached: std::mem::take(&mut self.attached), quotes: std::mem::take(&mut self.quotes), names, named: std::mem::take(&mut self.named), error, note }
    }

    /// The one at `at` in the composer, in place of what's there: the caret at its start going
    /// back, at its end going forward. Its files that can't be read any more stay behind, said by
    /// name, as a waiting message's taken back to edit are.
    fn show_earlier(&mut self, at: usize, back: bool, cx: &mut Context<Self>) {
        let Some(earlier) = self.browsing.as_ref().and_then(|browsing| browsing.list.get(at)) else { return };
        let (words, pasted, files, here, names) = (earlier.words.clone(), earlier.pasted.clone(), earlier.files.clone(), earlier.here.clone(), earlier.names.clone());
        self.named = earlier.named.clone();
        if let Some(browsing) = self.browsing.as_mut() {
            browsing.at = at;
        }
        self.clear_attachments(cx);
        self.set_quotes(Vec::new(), cx);
        self.put_text(words, pasted, back, cx);
        self.attach_as(here.into_iter().filter(|path| path.exists()), names, cx);
        self.bring_back(&files, cx);
        cx.notify();
    }

    /// `text` in the field, with what was pasted in it marked (where the field holds it as it is);
    /// the mention list a word in it would open stays shut until it changes.
    pub(super) fn put_text(&mut self, text: String, pasted: Vec<Range<usize>>, at_start: bool, cx: &mut Context<Self>) {
        self.list_dismissed = Some(text.clone());
        self.field.update(cx, |field, cx| {
            if at_start { field.set_text_at_start(text.clone(), cx) } else { field.set_text(text.clone(), cx) }
            if field.text() == text {
                field.set_pasted(pasted);
            }
            field.set_error(None::<SharedString>, cx);
        });
    }
}
