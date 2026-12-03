//! Notice history keeps the publisher's identity and IDs when clients switch computers.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use serde::{Deserialize, Serialize};

use kuvo_agents::program_updates::{compare_versions, notices::{Kind, Progress, Served, UpdateNotices}};
use kuvo_protocol::routes::{get_kuvo_notices, get_kuvo_setup_notices_events, types::*};
use kuvo_wire::keys::encode;
use serde_json::Number;

use crate::{kept, reach::Millis, setup_lists::View};

pub type Notice = GetKuvoNoticesStatus200NoticesItem;
pub type History = get_kuvo_notices::Status200;
pub const FEATURE: &str = "line.merged-notices";

/// The resident's live ask book is authoritative, including answers sent by a
/// starting bot, cancelled asks, and restored turns. The notice's display
/// conversation may differ from the actual requester (a native child).
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LiveRequests(pub(crate) BTreeMap<String, BTreeSet<String>>);

impl LiveRequests {
    fn keeps(&self, entry: &Notice) -> bool {
        if !matches!(entry.notice.category.as_str(), "permission" | "question") {
            return true;
        }
        let Some(data) = entry.notice.data.as_ref() else {
            return true;
        };
        let Some(request) = data.get("request") else {
            return true;
        };
        let Some(session) = data.get("requestSession").or_else(|| data.get("session")) else {
            return true;
        };
        self.0
            .get(session)
            .is_some_and(|requests| requests.contains(request))
    }
}

/// Bell decisions are monotonic per globally named notice: dismissal wins over seen.
/// Exchanging the joined state with each notice copy handles offline computers,
/// simultaneous clicks, and a restart without replaying a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mark {
    Seen,
    Dismissed,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct Marks(BTreeMap<String, Decision>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct Decision {
    state: Mark,
    // Non-update news has a short lifetime. Keep its marks for a day to allow clock skew.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    expires: Option<Millis>,
}

impl Marks {
    fn path(run: &Path) -> std::path::PathBuf {
        run.join("notices/bell-state.json")
    }

    pub(crate) fn load(run: &Path) -> io::Result<Self> {
        match std::fs::read(Self::path(run)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error),
        }
    }

    pub(crate) fn save(&self, run: &Path) -> io::Result<()> {
        // A damaged file must not silently lose its saved decisions.
        Self::load(run)?;
        kept::write_durable(&Self::path(run), self)
    }

    fn mark(&mut self, id: String, decision: Decision) {
        self.0
            .entry(id)
            .and_modify(|before| {
                before.state = before.state.max(decision.state);
                before.expires = before.expires.zip(decision.expires).map(|(a, b)| a.max(b));
            })
            .or_insert(decision);
    }

    pub(crate) fn merge(&mut self, given: &Self, now: Millis) {
        for (id, decision) in &given.0 {
            self.mark(id.clone(), *decision);
        }
        self.expire(now);
    }

    pub(crate) fn expire(&mut self, now: Millis) {
        self.0
            .retain(|_, decision| decision.expires.is_none_or(|at| at > now));
    }

    fn apply(&self, mut entry: Notice) -> Option<Notice> {
        match self.0.get(&entry.id).map(|decision| decision.state) {
            Some(Mark::Dismissed) => None,
            Some(Mark::Seen) => {
                let data = entry.notice.data.get_or_insert_with(Default::default);
                data.insert("seen".into(), "1".into());
                // Older apps understand system:0 even though they don't know seen.
                data.insert("system".into(), "0".into());
                Some(entry)
            }
            None => Some(entry),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct MarkPublication {
    pub marks: Marks,
}

pub(crate) enum Action {
    Seen(Vec<String>),
    Dismiss(Vec<String>),
    Clear,
}

fn in_bell(entry: &GetKuvoSetupNoticesEventsStatus200NoticesItem) -> bool {
    entry
        .notice
        .data
        .as_ref()
        .and_then(|data| data.get("bell"))
        .is_none_or(|bell| bell != "0")
}

const NEWS_FOR: Millis = 600_000;

pub fn load(run: &Path, telling: bool) -> History {
    let mut notices: Vec<Notice> =
        kept::read::<Vec<serde_json::Value>>(&run.join("notices/told.json"))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|entry| serde_json::from_value(entry).ok())
            .filter(|entry: &Notice| entry.notice.category != "update")
            .map(destination)
            .collect();
    // Unlike transient news, the updater's active list is the durable source of truth.
    // Keep its seen notices; the setup's marks are projected onto these rows below.
    if let Some(home) = run.parent() {
        notices.extend(
            UpdateNotices::new(&home.join("agents"))
                .bell_list()
                .into_iter()
                .map(update),
        );
    }
    notices.sort_by(|a, b| {
        a.at.as_f64()
            .unwrap_or_default()
            .total_cmp(&b.at.as_f64().unwrap_or_default())
    });
    History { notices, telling }
}

fn update(given: Served) -> Notice {
    let kind = match given.kind {
        Kind::Available => "available",
        Kind::Updated => "updated",
    };
    let mut data = std::collections::BTreeMap::from([
        ("notice".to_owned(), given.id.clone()),
        ("pending".to_owned(), "1".to_owned()),
        ("service".to_owned(), given.program.clone()),
        ("version".to_owned(), given.version),
        ("provider".to_owned(), given.provider),
        ("update".to_owned(), kind.into()),
    ]);
    if given.seen {
        data.insert("seen".into(), "1".into());
    }
    if let Some(from) = given.from {
        data.insert("from".into(), from);
    }
    if given.action.is_some() {
        data.insert("action".into(), "update".into());
    }
    let state = match &given.progress {
        Some(Progress::Updating) => "updating",
        Some(Progress::Updated) => "updated",
        Some(Progress::Failed { message }) => {
            data.insert("updateError".into(), message.clone());
            "failed"
        }
        Some(Progress::Interrupted) => {
            data.insert("updateError".into(), "The update was interrupted. Try again.".into());
            "failed"
        }
        None => kind,
    };
    data.insert("updateState".into(), state.into());
    // Keep the existing row's words with the state, so clients don't word progress.
    let label = match state {
        "updating" => Some("Updating…"),
        "updated" if given.progress == Some(Progress::Updated) => Some("Updated"),
        "failed" if given.action.is_some() => Some("Try Again"),
        "available" if given.action.is_some() => Some("Update"),
        _ => None,
    };
    if let Some(label) = label {
        data.insert("updateLabel".into(), label.into());
    }
    if given.kind == Kind::Updated || given.seen {
        data.insert("system".into(), "0".into());
    }
    Notice {
        id: given.id,
        at: Number::from(given.at),
        by: None,
        notice: GetKuvoSetupNoticesEventsStatus200NoticesItemNotice {
            category: "update".into(),
            title: Some(given.title),
            body: Some(given.body),
            subtitle: None,
            thread: Some(format!("update:{}", given.program)),
            data: Some(data),
        },
    }
}

fn pending_update(entry: &Notice) -> bool {
    entry.notice.category == "update"
        && entry
            .notice
            .data
            .as_ref()
            .and_then(|data| data.get("pending"))
            .is_some_and(|v| v == "1")
}

fn update_id(computer: &str, id: &str) -> String {
    format!("ntc_update_{computer}_{id}")
}

// Names and IDs are the owner's as known to the accepted roster, even on another computer.
// The same update of the same agent on two computers is two distinct notices.
fn with_computer(
    mut entry: Notice,
    computer: &GetKuvoSetupOutputsStatus200PendingComputersItem,
    away: bool,
) -> Notice {
    let pending = pending_update(&entry);
    if entry.notice.category == "update" {
        let data = entry.notice.data.get_or_insert_with(Default::default);
        if pending && let Some(id) = data.get("notice") {
            entry.id = update_id(&computer.id, id);
        }
        entry.notice.subtitle = Some(computer.name.clone());
        data.insert("computerID".into(), computer.id.clone());
        data.insert("computerName".into(), computer.name.clone());
        if away {
            data.insert("awayReason".into(), "It may be asleep or offline.".into());
            if data.get("action").is_some_and(|action| action == "update") {
                data.insert("updateLabel".into(), "Try Again".into());
            }
        } else {
            data.remove("awayReason");
        }
    }
    entry
}

// A pre-upgrade peer can still publish duplicate or superseded update rows. Choose the newest
// version of each program within that owner's publication before applying the bell's marks.
fn latest_updates(entries: impl Iterator<Item = Notice>) -> Vec<Notice> {
    fn key(entry: &Notice) -> Option<(&str, &str)> {
        if entry.notice.category != "update" { return None; }
        let data = entry.notice.data.as_ref()?;
        Some((data.get("service")?, data.get("version")?))
    }
    fn updated(entry: &Notice) -> bool {
        entry.notice.data.as_ref().and_then(|data| data.get("update")).is_some_and(|kind| kind == "updated")
    }
    let mut updates = BTreeMap::<String, Notice>::new();
    let mut other = Vec::new();
    for entry in entries {
        let Some((program, version)) = key(&entry) else {
            other.push(entry);
            continue;
        };
        if updates.get(program).is_none_or(|before| {
            let (_, was) = key(before).expect("an update with version");
            compare_versions(version, was)
                .then(updated(&entry).cmp(&updated(before)))
                .then(entry.at.as_f64().unwrap_or_default().total_cmp(&before.at.as_f64().unwrap_or_default()))
                .is_gt()
        }) {
            updates.insert(program.to_owned(), entry);
        }
    }
    other.extend(updates.into_values());
    other
}

// Also classify old computers' copies, and local history from before destinations were marked.
// The category stays unchanged for clients posting system notifications.
fn destination(mut entry: Notice) -> Notice {
    if kuvo_protocol::notices::system_only(&entry.notice.category) {
        entry
            .notice
            .data
            .get_or_insert_with(Default::default)
            .insert("bell".into(), "0".into());
    }
    entry
}

fn recent(entry: &Notice, now: Millis) -> bool {
    if pending_update(entry) {
        return true;
    }
    let at = entry.at.as_f64().unwrap_or_default();
    (now as f64) - at < NEWS_FOR as f64
        && (entry.notice.category != "usage"
            || entry
                .notice
                .data
                .as_ref()
                .and_then(|data| data.get("expires"))
                .is_none_or(|expires| {
                    expires.is_empty() || expires.parse::<Millis>().is_ok_and(|at| at > now)
                }))
}

impl View {
    fn keeps_local_ask(&self, entry: &Notice) -> bool {
        self.live_requests
            .as_ref()
            .is_none_or(|live| live.keeps(entry))
    }

    pub fn notices(&self, now: Millis) -> History {
        let mut history = (*self.notices).clone();
        history
            .notices
            .retain(|entry| recent(entry, now) && self.keeps_local_ask(entry));
        let computer = self.roster.local();
        history.notices = latest_updates(history.notices.into_iter())
            .into_iter()
            .map(|entry| with_computer(entry, &computer, false))
            .filter_map(|entry| self.bell_marks.apply(entry))
            .collect();
        history.notices.sort_by(|a, b| a.at.as_f64().unwrap_or_default().total_cmp(&b.at.as_f64().unwrap_or_default()));
        history
    }

    /// The legacy updater's unread-only view observes the same marks as the bell.
    pub fn update_acknowledged(&self, id: &str) -> bool {
        self.bell_marks
            .0
            .contains_key(&update_id(&self.roster.local().id, id))
    }

    pub(crate) fn marked(&self, action: Action, now: Millis) -> Marks {
        let (mark, ids) = match action {
            Action::Seen(ids) => (Mark::Seen, Some(ids.into_iter().collect::<BTreeSet<_>>())),
            Action::Dismiss(ids) => (Mark::Dismissed, Some(ids.into_iter().collect())),
            Action::Clear => (Mark::Dismissed, None),
        };
        let mut marks = (*self.bell_marks).clone();
        marks.expire(now);
        for entry in self
            .merged_notices(now)
            .notices
            .iter()
            .filter(|entry| in_bell(entry))
        {
            if ids.as_ref().is_none_or(|ids| ids.contains(&entry.id)) {
                let expires = (entry.notice.category != "update").then(|| {
                    now.max(entry.at.as_i64().unwrap_or(now))
                        .saturating_add(24 * 60 * 60_000)
                });
                marks.mark(
                    entry.id.clone(),
                    Decision {
                        state: mark,
                        expires,
                    },
                );
            }
        }
        marks
    }

    pub fn merged_notices(&self, now: Millis) -> get_kuvo_setup_notices_events::Status200 {
        let here = GetKuvoSetupNoticesEventsStatus200OriginsItem {
            computer: self.roster.local(),
            away: false,
            telling: self.notices.telling,
            last_seen: None,
        };
        let local_id = here.computer.id.clone();
        let peers = self.roster.members.iter().filter_map(|peer| {
            let copy = self.notice_copies.get(&peer.key)?;
            let key = encode(&peer.key);
            let release = self.announced.get(&key).and_then(|entry| entry.release());
            let heard = self.notice_heard(&key, copy.seen);
            let standing = self.reach.standing_of(
                &key, self.reach.peer_is_away(&key, Some(heard), now), Some(heard), release, now,
            );
            let origin = GetKuvoSetupNoticesEventsStatus200OriginsItem {
                computer: peer.computer(),
                away: standing.away(),
                last_seen: standing.last_seen().map(Number::from),
                telling: !standing.away() && copy.value.telling,
            };
            Some((origin, &copy.value))
        });
        let mut origins = vec![];
        let mut notices = vec![];
        for (origin, copy) in std::iter::once((here, self.notices.as_ref())).chain(peers) {
            let local = origin.computer.id == local_id;
            notices.extend(
                latest_updates(copy.notices
                    .iter()
                    .filter(|entry| recent(entry, now) && (!local || self.keeps_local_ask(entry)))
                    .cloned())
                    .into_iter()
                    .map(destination)
                    .map(|entry| with_computer(entry, &origin.computer, origin.away))
                    .filter_map(|entry| self.bell_marks.apply(entry))
                    .map(|entry| GetKuvoSetupNoticesEventsStatus200NoticesItem {
                        id: entry.id,
                        at: entry.at,
                        by: entry.by,
                        notice: entry.notice,
                        computer: origin.computer.clone(),
                        away: origin.away,
                        last_seen: origin.last_seen.clone(),
                    }),
            );
            origins.push(origin);
        }
        notices.sort_by(|a, b| {
            a.at.as_f64()
                .unwrap_or_default()
                .total_cmp(&b.at.as_f64().unwrap_or_default())
                .then(a.computer.id.cmp(&b.computer.id))
                .then(a.id.cmp(&b.id))
        });
        let bell_count = notices.iter().filter(|entry| in_bell(entry)).count();
        let unseen_count = notices
            .iter()
            .filter(|entry| {
                in_bell(entry)
                    && entry
                        .notice
                        .data
                        .as_ref()
                        .and_then(|data| data.get("seen"))
                        .is_none_or(|seen| seen != "1")
            })
            .count();
        get_kuvo_setup_notices_events::Status200 {
            bell_count: Some(Number::from(bell_count)),
            unseen_count: Some(Number::from(unseen_count)),
            pending_computers: Some(
                self.pending(FEATURE, |key| self.notice_copies.contains_key(key)),
            ),
            origins,
            notices,
        }
    }
}
