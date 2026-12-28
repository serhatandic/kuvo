//! A conversation's side chats (PROTOCOL.md, "Side chats", `sessions.side`): sessions of their
//! own, kept beside it and listed only with it, as its box lists them. One starts like any new
//! session, with `StartIn::Side`.

use serde::Deserialize;

use crate::Result;
use crate::follow::{Followed, follow_lines_saying_unready};
use crate::paths;
use crate::{BoxClient, Follow};

pub const SIDE_CHATS: &str = "sessions.side";

/// A side chat: its session, its title as its box words it, and whether it's at work.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct SideChat {
    pub session: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub created: f64,
    #[serde(default)]
    pub running: bool,
    /// Put away (its tab closed): its tab doesn't come back by itself.
    #[serde(default)]
    pub archived: bool,
}

/// A conversation's side chats, the latest first.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct SideChats {
    #[serde(default)]
    pub sides: Vec<SideChat>,
}

fn route(session: &str) -> String {
    format!("kuvo/sessions/{}/sides", paths::segment(session))
}

impl BoxClient {
    /// `session`'s side chats now.
    pub fn side_chats(&self, session: &str) -> Result<SideChats> {
        self.get(&route(session))
    }

    /// `session`'s side chats, now and as they change.
    pub fn follow_side_chats(&self, session: &str) -> Follow<Followed<SideChats>> {
        follow_lines_saying_unready(self, format!("{}/events", route(session)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_chats_read_as_their_box_lists_them() {
        let read: SideChats = serde_json::from_str(r#"{"sides":[{"session":"ses_b","title":"Why 23505?","created":3,"running":true},{"session":"ses_a","title":"Side chat","created":1,"running":false}]}"#).unwrap();
        assert_eq!(read.sides.iter().map(|side| side.session.as_str()).collect::<Vec<_>>(), ["ses_b", "ses_a"]);
        assert!(read.sides[0].running);
        assert_eq!(route("ses_1"), "kuvo/sessions/ses_1/sides");
    }
}
