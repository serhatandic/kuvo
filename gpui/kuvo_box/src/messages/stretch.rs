//! A stretch of a conversation: some of its messages in a row, wherever they are in it, read on from
//! both ways. A client shows one instead of the newest ones once it's gone far back, so it never
//! holds more of a conversation than what's near what's looked at.

use serde::Deserialize;

use super::{Conversation, Location, Message, Page, ReadParts, Where, earlier_route, newest_route};
use crate::client::BoxClient;
use crate::error::{Error, Result};
use crate::paths;

/// How many messages a stretch reads at a time.
const READ: usize = 100;
/// How many messages are kept on either side of those looked at, and how many more there may be
/// before the rest go.
const BESIDE: usize = 250;
const OVER: usize = 100;

/// Where a conversation says some words, as its computer found them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Found {
    /// How often, in the whole conversation, and in how many messages.
    pub matches: usize,
    pub messages: usize,
    /// How many of those messages come before `places`, and the matches in them.
    pub from: usize,
    pub newer: usize,
    /// Newest first: not all of them where there are many ([`Reader::find`] from the next on).
    pub places: Vec<Place>,
}

/// A message the words are in, and how often.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Place {
    pub id: String,
    pub count: usize,
}

/// Which way a stretch is read on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Earlier,
    Later,
}

/// Messages read on from a stretch, oldest first, and where to go on.
#[derive(Debug)]
pub struct Further {
    way: Way,
    messages: Vec<Message>,
    next: Option<String>,
}

/// Reads a conversation where its follow found it, beside that follow: each call is an answer of its
/// own, on the caller's thread.
#[derive(Clone)]
pub struct Reader {
    pub(crate) client: BoxClient,
    pub(crate) location: Location,
    pub(crate) place: Where,
    pub(crate) session: String,
    pub(crate) newest: std::sync::Arc<dyn Fn() -> Conversation + Send + Sync>,
}

impl Reader {
    /// The conversation as its follow has it now.
    pub fn newest(&self) -> Conversation {
        (self.newest)()
    }

    fn page(&self, rest: &str) -> Result<Page> {
        let mut route = newest_route(self.place, &self.session, READ);
        route.truncate(route.find('?').unwrap_or(route.len()));
        let page: Page = self.client.get(&self.location.message_route(&self.session, format!("{route}?{rest}")))?;
        match &page.away {
            Some(away) => Err(Error::Unreachable(format!("{} is offline.", away.computer.name))),
            None => Ok(page),
        }
    }

    /// Where the conversation says `words`, from the `from`th message found on. None: its computer is
    /// from before, and can't say.
    pub fn find(&self, words: &str, by: &str, from: usize) -> Result<Option<Found>> {
        Ok(self.page(&format!("cursor=find&by={}&from={from}&find={}", paths::query_value(by), paths::query_value(words)))?.found)
    }

    /// The stretch round `message`. None: the conversation hasn't it (any more).
    pub fn round(&self, message: &str) -> Result<Option<Conversation>> {
        let page = self.page(&format!("limit={READ}&cursor={}&around={}", paths::query_value(&format!("desc:{message}")), paths::query_value(message)))?;
        let mut stretch = Conversation::new(&self.session, self.place);
        stretch.earlier = page.earlier(READ);
        stretch.messages = page.data;
        stretch.messages.reverse();
        // COMPAT(2027-06-25): A box from before `around` answers only what's before it: the message, and
        // what's after, are read on from there.
        if stretch.has(message) {
            // (Half of it's on either side: one not full can have more before it.)
            (stretch.earlier, stretch.later) = page.cursor.map_or((None, None), |cursor| (cursor.next, cursor.later));
        } else if let Some(before) = stretch.messages.last() {
            let further = self.further(&format!("asc:{}", before.id()), Way::Later)?;
            stretch.take_further(further);
        }
        self.read_parts(&mut stretch.messages);
        Ok(stretch.has(message).then_some(stretch))
    }

    /// What comes before or after a stretch, from the `cursor` it has for that.
    pub fn further(&self, cursor: &str, way: Way) -> Result<Further> {
        let route = earlier_route(self.place, &self.session, cursor, READ);
        let page = self.page(route.split_once('?').map_or("", |(_, query)| query))?;
        let next = page.earlier(READ);
        let mut messages = page.data;
        if way == Way::Earlier {
            messages.reverse();
        }
        self.read_parts(&mut messages);
        Ok(Further { way, messages, next })
    }

    /// (Messages from before their parts were kept: read from their box, as the follow does.)
    fn read_parts(&self, messages: &mut [Message]) {
        let mut parts = ReadParts::default();
        let unread = parts.unread(messages);
        if !unread.is_empty()
            && let Some(owner) = self.client.conversation_owner(&self.location)
            && let Ok(read) = owner.read_parts(&unread)
        {
            parts.take(unread.into_iter().zip(read).collect());
            parts.apply(messages);
        }
    }
}

impl Conversation {
    /// Whether `message` is among those it holds.
    pub fn has(&self, message: &str) -> bool {
        self.messages.iter().any(|each| each.id() == message)
    }

    /// Whether it holds a message of `other`'s.
    pub fn meets(&self, other: &Conversation) -> bool {
        let ids: std::collections::HashSet<_> = other.messages.iter().map(Message::id).collect();
        self.messages.iter().any(|message| ids.contains(message.id()))
    }

    /// Puts what was read on from it at its end.
    pub fn take_further(&mut self, further: Further) {
        let Further { way, mut messages, next } = further;
        messages.retain(|message| !self.has(message.id()));
        match way {
            Way::Earlier => {
                self.earlier = next.filter(|next| !messages.is_empty() || self.earlier.as_ref() != Some(next));
                messages.append(&mut self.messages);
                self.messages = messages;
            }
            Way::Later => {
                self.later = next.filter(|next| !messages.is_empty() || self.later.as_ref() != Some(next));
                self.messages.append(&mut messages);
            }
        }
    }

    /// Whether it holds more than it needs to show its messages `first` to `last`.
    pub fn holds_much(&self, first: &str, last: &str) -> bool {
        self.near(first, last).is_some()
    }

    /// Lets go of what's far from its messages `first` to `last`, to be read again if it's gone to.
    /// Whether anything went.
    pub fn keep_near(&mut self, first: &str, last: &str) -> bool {
        let Some(near) = self.near(first, last) else { return false };
        if near.end < self.messages.len() {
            self.messages.truncate(near.end);
            self.later = self.messages.last().map(|last| format!("asc:{}", last.id()));
        }
        if near.start > 0 {
            self.messages.drain(..near.start);
            self.earlier = self.messages.first().map(|first| format!("desc:{}", first.id()));
            self.paged = true;
        }
        let kept: std::collections::HashSet<&str> = self.messages.iter().map(Message::id).collect();
        self.revisions.retain(|id, _| kept.contains(id.as_str()));
        true
    }

    fn near(&self, first: &str, last: &str) -> Option<std::ops::Range<usize>> {
        // (OpenCode's own cursors aren't made here.)
        if self.place != Where::Agents {
            return None;
        }
        let at = |id: &str| self.messages.iter().position(|message| message.id() == id);
        let (first, last) = (at(first)?, at(last)?);
        let near = first.min(last).saturating_sub(BESIDE)..(first.max(last) + 1 + BESIDE).min(self.messages.len());
        (self.messages.len() > near.len() + OVER).then_some(near)
    }

    /// What it shows once it's no longer the newest: as it is now, with nothing under way.
    pub fn at_rest(&self) -> Conversation {
        let mut rest = self.clone();
        (rest.running, rest.turn, rest.activity, rest.working_title) = (false, None, None, None);
        rest
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn messages(range: std::ops::Range<usize>) -> Vec<Message> {
        serde_json::from_value(range.map(|n| json!({ "type": "user", "id": format!("m{n}"), "text": "x", "time": { "created": n } })).collect()).unwrap()
    }

    fn stretch(range: std::ops::Range<usize>) -> Conversation {
        let mut stretch = Conversation::new("ses_a", Where::Agents);
        stretch.messages = messages(range);
        stretch
    }

    fn ids(stretch: &Conversation) -> (&str, &str, usize) {
        (stretch.messages[0].id(), stretch.messages.last().unwrap().id(), stretch.messages.len())
    }

    #[test]
    fn a_stretch_keeps_whats_near_whats_looked_at_and_the_way_back_to_the_rest() {
        let mut held = stretch(0..1000);
        assert!(held.keep_near("m500", "m510"));
        assert_eq!(ids(&held), ("m250", "m760", 511));
        assert_eq!((held.earlier.as_deref(), held.later.as_deref()), (Some("desc:m250"), Some("asc:m760")));
        assert!(!held.keep_near("m500", "m510"), "nothing more to let go");
        // A page read on goes in before anything does.
        held.take_further(Further { way: Way::Later, messages: messages(755..861), next: Some("asc:m860".into()) });
        assert_eq!(ids(&held), ("m250", "m860", 611));
        assert!(!held.holds_much("m520", "m530"));
        assert!(held.keep_near("m700", "m710"));
        assert_eq!((ids(&held), held.later.as_deref()), (("m450", "m860", 411), Some("asc:m860")));
        // All of it in view (a turn of a thousand steps on one line): nothing goes.
        let mut line = stretch(0..1000);
        assert!(!line.keep_near("m0", "m999"));
        // At its very start there's nothing before.
        line.keep_near("m0", "m10");
        assert_eq!((line.earlier.as_deref(), line.later.as_deref()), (None, Some("asc:m260")));
    }

    #[test]
    fn the_end_of_a_conversation_is_where_nothing_more_comes() {
        let mut held = stretch(10..20);
        (held.earlier, held.later) = (Some("desc:m10".into()), Some("asc:m19".into()));
        held.take_further(Further { way: Way::Later, messages: Vec::new(), next: Some("asc:m19".into()) });
        held.take_further(Further { way: Way::Earlier, messages: messages(0..10), next: None });
        assert_eq!((ids(&held), held.earlier.clone(), held.later.clone()), (("m0", "m19", 20), None, None));
        assert!(held.meets(&stretch(19..30)) && !held.meets(&stretch(20..30)));
    }
}
