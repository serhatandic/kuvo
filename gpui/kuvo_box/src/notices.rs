//! What a box told lately (`kuvo/notices`, PROTOCOL.md): its notices as it made them, for a client
//! to show as its own notifications. What's news and how it's said is the box's alone; a client
//! only decides whether this device shows it (Your settings › Notifications).

use std::collections::HashMap;

use serde::Deserialize;

use crate::client::BoxClient;
use crate::follow::{Follow, Followed, follow_lines};

/// The box keeps the bell (`notices.retained`): each frame of `kuvo/setup/notices/events` is
/// the whole bell, with what's seen marked (`data.seen: "1"`) and what's dismissed gone.
pub const RETAINED: &str = "notices.retained";

/// The whole setup's recent notices, retaining their owning computer across reconnects.
#[derive(Debug, Clone, Deserialize)]
pub struct SetupTold {
    #[serde(default, rename = "pendingComputers")]
    pub pending_computers: Vec<crate::areas::SetupComputer>,
    pub origins: Vec<NoticeOrigin>,
    pub notices: Vec<SetupNotice>,
    /// The bell's own rows, newest first, each worded by the box (#5619): listed as given. None
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// from a box from before it.
    #[serde(default)]
    pub bell: Option<Vec<BellRow>>,
    /// How many rows the bell lists, and how many of them aren't seen (the dot), as the box
    /// counts them.
    #[serde(default, rename = "bellCount")]
    pub bell_count: Option<usize>,
    #[serde(default, rename = "unseenCount")]
    pub unseen_count: Option<usize>,
    /// How many rows Clear All takes away (an ask stays until it's answered, an update still at
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// work until it ends). None from a box from before it said so.
    #[serde(default)]
    pub clearable: Option<usize>,
    /// Update All, where two or more of the bell's updates can be started.
    #[serde(default, rename = "updateAll")]
    pub update_all: Option<BellUpdateAll>,
}

/// The bell's Update All, as the box words it: its row's two lines, its button, and the rows it
/// starts, each as if its own Update were clicked.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BellUpdateAll {
    pub title: String,
    #[serde(default)]
    pub detail: String,
    pub button: String,
    pub ids: Vec<String>,
}

/// A row of the bell as the box words it: its two lines, where it opens, whether it's been seen,
/// the coding agent it's about, and its one button or progress.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BellRow {
    pub id: String,
    /// The computer it opens (its key; `here` for the one serving the feed before it said its key).
    pub computer: String,
    #[serde(default)]
    pub session: Option<String>,
    /// Where it opens besides a session (e.g. `"bot-import"`).
    #[serde(default)]
    pub open: Option<String>,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// When it came, in the box's words ("2m ago"); none from a box from before it said them.
    #[serde(default, rename = "atWords")]
    pub at_words: Option<String>,
    #[serde(default)]
    pub seen: bool,
    /// Its agent's mark, by the plan limits' service ids.
    #[serde(default)]
    pub service: Option<String>,
    /// The agent an update button updates.
    #[serde(default)]
    pub provider: Option<String>,
    /// The computer an agent's update is on, by name: what leads why a request from here failed.
    #[serde(default, rename = "computerName")]
    pub computer_name: Option<String>,
    #[serde(default)]
    pub action: Option<BellAction>,
    #[serde(default)]
    pub progress: Option<BellProgress>,
}

/// A bell row's button: `open` (where it's about) or `update` (its agent, on its computer), its
/// words, and for an update the words while it runs (`busy`) and after a request that failed
/// (`again`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BellAction {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub busy: Option<String>,
    #[serde(default)]
    pub again: Option<String>,
}

/// Where an agent's update is, as its computer says it: `updating` or `updated`, with its words.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct BellProgress {
    pub state: String,
    pub title: String,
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
    /// `bell: "0"`: as a system notification only, never in the bell; `system: "0"`: in the bell
    /// only). An update's names its agent (`provider`), its mark (`service`), and whether it offers
    /// Update (`action`).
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

    /// Posted as a system notification: all but what the box keeps to the bell (`system: "0"`,
    /// an agent that updated itself).
    pub fn posts(&self) -> bool {
        self.data.get("system").is_none_or(|system| system != "0")
    }

    /// The coding agent it's about (`provider`, its sign-in's id), where it's one's: its mark, and
    /// the route that updates it.
    pub fn provider(&self) -> Option<&str> {
        self.data.get("provider").map(String::as_str).filter(|provider| !provider.is_empty())
    }

    /// Its mark, by the plan limits' service ids (`claude`, `codex`…), as the box names it.
    pub fn service(&self) -> Option<&str> {
        self.data.get("service").map(String::as_str).filter(|service| !service.is_empty())
    }

    /// An agent's update: `available` (a version is out) or `updated` (it updated itself); none
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// from a box from before it said so.
    pub fn update_kind(&self) -> Option<&str> {
        self.is_update().then(|| self.data.get("update").map(String::as_str)).flatten()
    }

    /// Where an agent's update has got to, as its computer says it (`updateState`): `available`,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// `updating`, `updated` or `failed`; none from a box from before it said so. It's the row's
    /// state, whichever client started the update.
    pub fn update_state(&self) -> Option<&str> {
        self.is_update().then(|| self.data.get("updateState").map(String::as_str)).flatten().filter(|state| !state.is_empty())
    }

    /// Why an agent's update didn't go through, in its computer's words (`updateError`).
    pub fn update_error(&self) -> Option<&str> {
        self.data.get("updateError").map(String::as_str).filter(|error| !error.is_empty())
    }

    /// The words of an agent's update's button or progress, as its computer says them
    /// (`updateLabel`: "Update", "Updating…", "Updated", "Try Again").
    pub fn update_label(&self) -> Option<&str> {
        self.data.get("updateLabel").map(String::as_str).filter(|label| !label.is_empty())
    }

    /// Why its computer can't be reached now (`awayReason`), as the setup says it.
    pub fn away_reason(&self) -> Option<&str> {
        self.data.get("awayReason").map(String::as_str).filter(|reason| !reason.is_empty())
    }

    /// An agent's update a client may start (`action: "update"`), with the agent it updates.
    pub fn offers_update(&self) -> Option<&str> {
        (self.is_update() && self.data.get("action").is_some_and(|action| action == "update")).then(|| self.provider()).flatten()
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

    /// An agent's update its computer keeps until it's seen (`pending: "1"`): shown even on a
    /// first read, then acknowledged ([`BoxClient::acknowledge_update`]).
    pub fn pending(&self) -> bool {
        self.is_update() && self.data.get("pending").is_some_and(|pending| pending == "1")
    }

    /// The update notice's own id on its computer (`notice`), to acknowledge it by.
    pub fn update_notice(&self) -> Option<&str> {
        self.data.get("notice").map(String::as_str).filter(|notice| !notice.is_empty())
    }

    /// The computer it's about, by name, as its box says it (`computerName`, or its `subtitle`).
    pub fn computer_name(&self) -> Option<&str> {
        self.data.get("computerName").or(self.subtitle.as_ref()).map(String::as_str).filter(|name| !name.is_empty())
    }

    /// Seen already, as the setup keeps it ([`RETAINED`]): listed, but no longer new.
    pub fn seen(&self) -> bool {
        self.data.get("seen").is_some_and(|seen| seen == "1")
    }

    /// The session it opens, where it's one's.
    pub fn session(&self) -> Option<&str> {
        self.data.get("session").map(String::as_str)
    }

    /// A non-session view it opens (e.g. `"bot-import"`).
    pub fn open_target(&self) -> Option<&str> {
        self.data.get("open").map(String::as_str).filter(|open| !open.is_empty())
    }
}

fn strings<'de, D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<HashMap<String, String>, D::Error> {
    let values: Option<HashMap<String, serde_json::Value>> = Option::deserialize(deserializer)?;
    Ok(values.unwrap_or_default().into_iter().filter_map(|(key, value)| value.as_str().map(|value| (key, value.to_owned()))).collect())
}

impl BoxClient {
    /// Setup-wide history with the same origin keys on every box.
    pub fn follow_setup_notices(&self) -> Follow<Followed<SetupTold>> {
        self.follow_setup_notices_hiding(&[])
    }

    /// The same, the bell's rows and counts leaving out the kinds this device shows nowhere
    /// (`needsYou`, `finished`, `bots`: its Notifications settings), as the box leaves them out.
    pub fn follow_setup_notices_hiding(&self, hidden: &[&str]) -> Follow<Followed<SetupTold>> {
        if hidden.is_empty() {
            return follow_lines(self, "kuvo/setup/notices/events".into());
        }
        follow_lines(self, format!("kuvo/setup/notices/events?hide={}", hidden.join(",")))
    }

    /// The bell's notices seen, by the merged rows' ids ([`RETAINED`]): no dot or system
    /// notification for them any more, but still listed. Told to the computer serving the feed,
    /// which shares it with the others.
    pub fn notices_seen(&self, ids: &[String]) -> crate::Result<()> {
        self.done(&crate::transport::Request::post("kuvo/setup/notices/seen", serde_json::json!({ "ids": ids })))
    }

    /// The bell's notices dismissed, by the merged rows' ids ([`RETAINED`]), on every computer.
    pub fn dismiss_notices(&self, ids: &[String]) -> crate::Result<()> {
        self.done(&crate::transport::Request::post("kuvo/setup/notices/dismiss", serde_json::json!({ "ids": ids })))
    }

    /// Clear All ([`RETAINED`]): every notice in the bell this computer knows of dismissed, those
    /// of computers that are off too.
    pub fn clear_notices(&self) -> crate::Result<()> {
        self.done(&crate::transport::Request::post("kuvo/setup/notices/clear", serde_json::json!({})))
    }

    /// An agent's update notice seen ([`Notice::pending`]), told to the computer it's about by its
    /// id there ([`Notice::update_notice`]): it isn't listed again.
    pub fn acknowledge_update(&self, notice: &str) -> crate::Result<()> {
        let _: serde_json::Value = self.value(&crate::transport::Request::delete(format!("kuvo/agents/api/kuvo/updates/notices/{}", crate::paths::segment(notice))))?;
        Ok(())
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
    fn an_agents_update_names_its_agent_and_where_it_goes() {
        let told: Told = serde_json::from_str(r#"{"telling":true,"notices":[{"id":"ntc_1","at":1,"notice":{"title":"Codex 2.0.0 is available","category":"update","data":{"notice":"codex-available-2.0.0","service":"codex","provider":"codex-cli","update":"available","action":"update"}}},{"id":"ntc_2","at":2,"notice":{"title":"Codex updated to 2.0.0","category":"update","data":{"service":"codex","provider":"codex-cli","update":"updated","system":"0"}}},{"id":"ntc_3","at":3,"notice":{"category":"permission","data":{"action":"update","provider":"x"}}}]}"#).unwrap();
        let [out, itself, asks] = [&told.notices[0].notice, &told.notices[1].notice, &told.notices[2].notice];
        assert_eq!((out.service(), out.offers_update(), out.posts(), out.in_bell()), (Some("codex"), Some("codex-cli"), true, true));
        assert_eq!((itself.offers_update(), itself.posts(), itself.in_bell()), (None, false, true));
        // Only an update offers Update.
        assert_eq!(asks.offers_update(), None);
    }

    #[test]
    fn a_notice_reads_as_the_box_words_it_and_keeps_only_strings_in_its_data() {
        let told: Told = serde_json::from_str(r#"{"telling":true,"notices":[{"id":"ntc_1","at":5,"notice":{"title":"Fixer","subtitle":"kuvo-ai","body":"Done.","category":"finished","thread":"ses_1","data":{"session":"ses_1","quiet":"1","n":3}}},{"id":"ntc_2","at":6,"notice":{"category":"usage"},"by":"agent"}]}"#).unwrap();
        assert!(told.telling);
        let first = &told.notices[0].notice;
        assert_eq!((first.session(), first.quiet(), first.data.get("n")), (Some("ses_1"), true, None));
        assert!(told.notices[1].notice.is_usage() && told.notices[1].by.as_deref() == Some("agent"));
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // A box from before `telling` says nothing of it: it isn't telling.
        let older: Told = serde_json::from_str(r#"{"notices":[]}"#).unwrap();
        assert!(!older.telling);
    }
}
