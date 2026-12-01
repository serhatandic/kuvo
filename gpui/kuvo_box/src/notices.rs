//! What a box told lately (`kuvo/notices`, PROTOCOL.md): its notices as it made them, for a client
//! to show as its own notifications. What's news and how it's said is the box's alone; a client
//! only decides whether this device shows it (Your settings › Notifications).

use std::collections::HashMap;

use serde::Deserialize;

use crate::client::BoxClient;
use crate::follow::{Follow, Followed, follow_lines};

/// The whole setup's recent notices, retaining their owning computer across reconnects.
#[derive(Debug, Clone, Deserialize)]
pub struct SetupTold {
    #[serde(default, rename = "pendingComputers")]
    pub pending_computers: Vec<crate::areas::SetupComputer>,
    pub origins: Vec<NoticeOrigin>,
    pub notices: Vec<SetupNotice>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NoticeComputer {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NoticeOrigin {
    pub computer: NoticeComputer,
    pub telling: bool,
    pub away: bool,
    #[serde(rename = "lastSeen")]
    pub last_seen: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetupNotice {
    pub computer: NoticeComputer,
    #[serde(flatten)]
    pub told: ToldNotice,
}

/// What a box told in the last ten minutes, oldest first, and whether it tells its news now (a
/// machine whose bridge isn't running doesn't: it has no news to show until it runs again).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Told {
    #[serde(default)]
    pub telling: bool,
    #[serde(default)]
    pub notices: Vec<ToldNotice>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ToldNotice {
    pub id: String,
    #[serde(default)]
    pub at: f64,
    pub notice: Notice,
    /// `"agent"`: an agent sent it on purpose (`notify_user`).
    #[serde(default)]
    pub by: Option<String>,
}

/// The kinds of news a box tells, as your notification settings split them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// A session finished (or stopped).
    Finished,
    /// A session asks you something, or for a permission.
    NeedsYou,
    /// A bot's report, or news in a group chat.
    Bots,
    /// Your accounts' limits (set on each computer's Accounts tab).
    Usage,
}

/// A notice as the box words it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Notice {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    /// `permission`, `question`, `ask`, `finished`, `failed`, `report`, `blocked`, `message`,
    /// `update` or `usage`; a client shows one it doesn't know plainly.
    pub category: String,
    #[serde(default)]
    pub thread: Option<String>,
    /// Where it opens (`session`, `group`), and how it's shown (`quiet: "1"`: without a sound;
    /// `bell: "0"`: as a system notification only, never in the bell).
    /// Only the string values are kept.
    #[serde(default, deserialize_with = "strings")]
    pub data: HashMap<String, String>,
}

impl Notice {
    /// Shown without a sound (what a goal needs of you, its digest).
    pub fn quiet(&self) -> bool {
        self.data.get("quiet").is_some_and(|quiet| quiet == "1")
    }

    /// About your accounts' limits (sent by the box's Usage notices), not a session.
    pub fn is_usage(&self) -> bool {
        self.category == "usage"
    }

    /// That one of your coding agents has an update (sent by the box's agent updater), not a
    /// session's news.
    pub fn is_update(&self) -> bool {
        self.category == "update"
    }

    /// Listed in the bell: all but a conversation's news (`bell: "0"`), which the box marks to
    /// show only as a system notification.
    pub fn in_bell(&self) -> bool {
        self.data.get("bell").is_none_or(|bell| bell != "0")
    }

    /// Which kind of news it is, for which of your notification settings it follows. One a
    /// newer box sends that this app doesn't know is a session's news.
    pub fn kind(&self) -> NoticeKind {
        match self.category.as_str() {
            "permission" | "question" => NoticeKind::NeedsYou,
            "report" | "message" => NoticeKind::Bots,
            "usage" => NoticeKind::Usage,
            _ => NoticeKind::Finished,
        }
    }

    /// The session it opens, where it's one's.
    pub fn session(&self) -> Option<&str> {
        self.data.get("session").map(String::as_str)
    }
}

fn strings<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<HashMap<String, String>, D::Error> {
    let values: Option<HashMap<String, serde_json::Value>> = Option::deserialize(deserializer)?;
    Ok(values.unwrap_or_default().into_iter().filter_map(|(key, value)| value.as_str().map(|value| (key, value.to_owned()))).collect())
}

impl BoxClient {
    /// Setup-wide history with the same origin keys on every box.
    pub fn follow_setup_notices(&self) -> Follow<Followed<SetupTold>> {
        follow_lines(self, "kuvo/setup/notices/events".into())
    }

    /// What the box told lately, as it is now.
    pub fn notices(&self) -> crate::Result<Told> {
        self.get("kuvo/notices")
    }

    /// What the box told lately: as it is now, then again each time it changes (over SSH, read
    /// again every few seconds).
    pub fn follow_notices(&self) -> Follow<Followed<Told>> {
        follow_lines(self, "kuvo/notices/events".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notice_reads_as_the_box_words_it_and_keeps_only_strings_in_its_data() {
        let told: Told = serde_json::from_str(r#"{"telling":true,"notices":[{"id":"ntc_1","at":5,"notice":{"title":"Fixer","subtitle":"kuvo-ai","body":"Done.","category":"finished","thread":"ses_1","data":{"session":"ses_1","quiet":"1","n":3}}},{"id":"ntc_2","at":6,"notice":{"category":"usage"},"by":"agent"}]}"#).unwrap();
        assert!(told.telling);
        let first = &told.notices[0].notice;
        assert_eq!((first.session(), first.quiet(), first.data.get("n")), (Some("ses_1"), true, None));
        assert!(told.notices[1].notice.is_usage() && told.notices[1].by.as_deref() == Some("agent"));
        // A box from before `telling` says nothing of it: it isn't telling.
        let older: Told = serde_json::from_str(r#"{"notices":[]}"#).unwrap();
        assert!(!older.telling);
    }
}
