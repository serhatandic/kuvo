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
pub(crate) struct LiveRequests {
    pub(crate) asks: BTreeMap<String, BTreeSet<String>>,
    /// Why the Vault's requests from before this start couldn't be read, and since when.
    pub(crate) unreadable: Option<(String, Millis)>,
}

/// What the notice saying so has for its request: it stays, as a request's does, while it's so.
const VAULT_UNREADABLE: &str = "vault-requests-unreadable";

impl LiveRequests {
    pub(crate) fn of(requests: &mut kuvo_agents::session_runs::NoticeRequests) -> Self {
        Self { asks: requests.snapshot(), unreadable: requests.unreadable().cloned() }
    }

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
        self.asks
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

    /// What another computer says was decided: one it words as this one doesn't know is left out.
    fn told<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        kuvo_protocol::later::rows(from).map(Self)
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
            Some(Mark::Dismissed) if request_notice(&entry.notice.category, entry.notice.data.as_ref()) => Some(entry),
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
    #[serde(deserialize_with = "Marks::told")]
    pub marks: Marks,
    #[serde(rename = "marksBase", skip_serializing_if = "Option::is_none")]
    pub base: Option<Millis>,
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

type Merged = GetKuvoSetupNoticesEventsStatus200NoticesItem;
pub type BellRow = GetKuvoSetupNoticesEventsStatus200BellItem;
type BellAction = GetKuvoSetupNoticesEventsStatus200BellItemAction;
type BellProgress = GetKuvoSetupNoticesEventsStatus200BellItemProgress;
type UpdateAll = GetKuvoSetupNoticesEventsStatus200UpdateAll;

/// The kinds of bell news a device has set to show nowhere (`hide=needsYou,finished,bots,
/// skillUpdates`, by the names of its Notifications settings): the bell it's served, and its
/// counts, leave them out. Agents' updates and usage warnings are always listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hidden(BTreeSet<String>);

impl Hidden {
    /// From a request's `hide` (comma-separated); names it doesn't know are let be.
    pub fn of(asked: Option<&str>) -> Self {
        Self(asked.into_iter().flat_map(|names| names.split(',')).map(str::trim)
            .filter(|name| matches!(*name, "needsYou" | "finished" | "bots" | "skillUpdates")).map(str::to_owned).collect())
    }

    fn hides(&self, category: &str) -> bool {
        let setting = match category {
            "update" | "usage" | "bot-import" => return false,
            "permission" | "question" => "needsYou",
            "report" | "message" => "bots",
            "skill-updates" => "skillUpdates",
            _ => "finished",
        };
        self.0.contains(setting)
    }
}

fn data<'a>(entry: &'a Merged, key: &str) -> Option<&'a str> {
    entry.notice.data.as_ref()?.get(key).map(String::as_str).filter(|value| !value.is_empty())
}

/// Whether a bell row offers its agent's update to start now: not one at work or over, not one
/// that couldn't, nor one whose computer is away (those offer Try Again). Update All starts these.
fn offers_update(entry: &Merged) -> bool {
    entry.notice.category == "update"
        && data(entry, "action") == Some("update")
        && data(entry, "provider").is_some()
        && !matches!(data(entry, "updateState"), Some("updating" | "updated" | "failed"))
        && data(entry, "awayReason").is_none()
}

/// A bell row as a client draws it (#5619): its two lines, where it opens, whether it's been
/// seen, and its one button or progress, all in the box's words. An agent's update names its
/// computer first on its second line, where a long title can't cut it off; the rest name what
/// they're about after their title.
fn bell_row(entry: &Merged, now: Millis) -> BellRow {
    let notice = &entry.notice;
    // (When it came, in the words every list says times in.)
    let age = entry.at.as_f64().and_then(|at| kuvo_protocol::display_words::age(at, now as f64));
    let update = notice.category == "update";
    let computer_named = update.then(|| data(entry, "computerName").or(notice.subtitle.as_deref().filter(|name| !name.is_empty()))).flatten();
    let title = notice.title.clone().filter(|title| !title.is_empty()).unwrap_or_else(|| "Kuvo".into());
    let title = match notice.subtitle.as_deref().filter(|subtitle| !subtitle.is_empty() && computer_named.is_none()) {
        Some(subtitle) => format!("{title} · {subtitle}"),
        None => title,
    };
    let mut body = notice.body.as_deref().unwrap_or_default();
    // COMPAT(2027-03-11): Older peers put the installed version before any manual update
    // instructions. Drop only that sentence when it matches the version they reported.
    if update && let Some(from) = data(entry, "from") {
        if let Some(rest) = body.strip_prefix("You have ").or_else(|| body.strip_prefix("It was "))
            .and_then(|text| text.strip_prefix(from))
            .and_then(|text| text.strip_prefix('.'))
            .filter(|rest| rest.is_empty() || rest.starts_with(' '))
        {
            body = rest.trim_start();
        }
    }
    // (Its words, after its computer's name.)
    let named = |said: &str| match computer_named {
        Some(name) if said.is_empty() => name.to_owned(),
        Some(name) => format!("{name} · {said}"),
        None => said.to_owned(),
    };
    // (Why it couldn't, after its computer's name unless the words name it already, as a computer
    // that can't be reached says.)
    let why = |said: &str| match computer_named {
        Some(name) if said.starts_with(name) => said.to_owned(),
        _ => named(said),
    };
    let offers = update && data(entry, "action") == Some("update") && data(entry, "provider").is_some();
    let label = data(entry, "updateLabel");
    // (A row's Update is never the bell's main action: only Update All, over them, is.)
    let update_action = |title: &str| BellAction {
        id: "update".into(),
        title: title.into(),
        primary: Some(false),
        busy: Some("Updating…".into()),
        again: Some("Try Again".into()),
    };
    let progress = |state: &str, title: &str| BellProgress { state: state.into(), title: title.into() };
    let (detail, action, progress) = match (update.then(|| data(entry, "updateState")).flatten(), offers) {
        (Some("updating"), _) => (named(body), None, Some(progress("updating", label.unwrap_or("Updating…")))),
        (Some("updated"), _) => (named(body), None, Some(progress("updated", "Updated"))),
        (Some("failed"), true) => (
            why(data(entry, "updateError").unwrap_or("The update could not be installed.")),
            Some(update_action(label.unwrap_or("Try Again"))),
            None,
        ),
        // (Its computer can't be reached now: why, with Try Again, as the setup says.)
        (_, true) if data(entry, "awayReason").is_some() => (
            why(data(entry, "awayReason").unwrap_or_default()),
            Some(update_action("Try Again")),
            None,
        ),
        (_, true) => (named(body), Some(update_action(label.unwrap_or("Update"))), None),
        // (An agent's update there's nothing to do about: it goes once it's over.)
        (_, false) if update && data(entry, "update").is_some() => (named(body), None, None),
        (_, false) if data(entry, "session").is_none() && data(entry, "open").is_none() => (named(body), None, None),
        (_, false) => (
            named(body),
            Some(BellAction { id: "open".into(), title: "Open".into(), primary: None, busy: None, again: None }),
            None,
        ),
    };
    BellRow {
        id: entry.id.clone(),
        at: entry.at.clone(),
        at_words: age.as_ref().map(|age| age.words.clone()),
        at_short: age.map(|age| age.short),
        computer: entry.computer.id.clone(),
        // (A group chat's ask opens the group, where it's answered, not its bot's conversation.)
        session: data(entry, "session").filter(|_| !data(entry, "open").is_some_and(|open| open.starts_with("group:"))).map(str::to_owned),
        open: data(entry, "open").map(str::to_owned),
        title,
        detail,
        seen: data(entry, "seen") == Some("1"),
        service: data(entry, "service").map(str::to_owned),
        provider: data(entry, "provider").map(str::to_owned).filter(|_| update),
        computer_name: computer_named.map(str::to_owned),
        action,
        progress,
    }
}

const NEWS_FOR: Millis = 600_000;

pub fn load(run: &Path) -> History {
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
    // (This computer always tells its notices; `telling` is false only for one that's away.)
    History { notices, telling: true }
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

fn request_notice(category: &str, data: Option<&BTreeMap<String, String>>) -> bool {
    matches!(category, "question" | "permission")
        && data.is_some_and(|data| data.get("request").is_some_and(|id| !id.is_empty())
            && data.get("requestSession").or_else(|| data.get("session")).is_some_and(|id| !id.is_empty()))
}

/// Whether Clear All takes it away: an ask stays until it's answered, and an agent's update still
/// at work until it ends; the rest is finished or only news.
fn clears(entry: &Merged) -> bool {
    !request_notice(&entry.notice.category, entry.notice.data.as_ref())
        && !(entry.notice.category == "update" && data(entry, "updateState") == Some("updating"))
}

/// "On mini-local", "On mini-local and lokum", "On mini-local, lokum and This Mac".
fn on_computers(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => format!("On {one}"),
        [rest @ .., last] => format!("On {} and {last}", rest.join(", ")),
    }
}

/// Update All, where two or more of the bell's rows offer Update (not one that couldn't, nor one
/// whose computer is away, which offer Try Again): the rows it starts, and the computers they're on.
fn update_all(listed: &[&Merged], rows: &[BellRow]) -> Option<UpdateAll> {
    let offered: Vec<&BellRow> = listed.iter().zip(rows).filter(|(entry, _)| offers_update(entry)).map(|(_, row)| row).collect();
    if offered.len() < 2 {
        return None;
    }
    let mut computers: Vec<&str> = Vec::new();
    for name in offered.iter().filter_map(|row| row.computer_name.as_deref()) {
        if !computers.contains(&name) {
            computers.push(name);
        }
    }
    Some(UpdateAll {
        title: format!("{} updates available", offered.len()),
        detail: on_computers(&computers),
        button: "Update All".into(),
        ids: offered.iter().map(|row| row.id.clone()).collect(),
    })
}

/// When the bell's time words change next (at once where a frame's are behind).
pub(crate) fn bell_words_change(frame: &get_kuvo_setup_notices_events::Status200, now: Millis) -> Option<Millis> {
    frame.bell.iter().flatten().filter_map(|row| {
        let age = kuvo_protocol::display_words::age(row.at.as_f64()?, now as f64)?;
        if row.at_short.as_deref() != Some(age.short.as_str()) { Some(now) } else { age.changes_at }
    }).min()
}

fn sign_in_wait(category: &str, data: Option<&BTreeMap<String, String>>) -> bool {
    category == "blocked" && data.is_some_and(|data| data.contains_key("signInWait"))
}

fn recent(entry: &Notice, now: Millis) -> bool {
    if pending_update(entry) || request_notice(&entry.notice.category, entry.notice.data.as_ref()) {
        return true;
    }
    let at = entry.at.as_f64().unwrap_or_default();
    let wait = sign_in_wait(&entry.notice.category, entry.notice.data.as_ref());
    let keep = if wait { kuvo_protocol::notices::SIGN_IN_WAIT_MS } else { NEWS_FOR };
    (now as f64) - at < keep as f64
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

    /// The Vault's requests from before this start couldn't be read: the bell says so, so it never
    /// passes for one with nothing waiting. In the bell only, with nothing of the requests.
    fn vault_unreadable(&self) -> Option<Notice> {
        let (why, at) = self.live_requests.as_ref()?.unreadable.as_ref()?;
        let data = [("request", VAULT_UNREADABLE), ("requestSession", "vault"), ("system", "0")];
        Some(Notice {
            id: format!("ntc_vault_requests_{}", self.roster.local().id),
            at: Number::from(*at),
            by: None,
            notice: GetKuvoSetupNoticesEventsStatus200NoticesItemNotice {
                category: "question".into(),
                title: Some("Vault".into()),
                body: Some(why.clone()),
                subtitle: None,
                thread: None,
                data: Some(data.map(|(key, value)| (key.to_owned(), value.to_owned())).into()),
            },
        })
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
            .chain(self.vault_unreadable())
            .filter_map(|entry| self.bell_marks.apply(entry))
            .collect();
        history.notices.sort_by(|a, b| a.at.as_f64().unwrap_or_default().total_cmp(&b.at.as_f64().unwrap_or_default()));
        history
    }

    /// COMPAT(2027-03-11): The legacy updater's unread-only view observes the same marks as the bell.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub fn update_acknowledged(&self, id: &str) -> bool {
        self.bell_marks
            .0
            .contains_key(&update_id(&self.roster.local().id, id))
    }

    pub(crate) fn marked(&self, action: Action, now: Millis) -> Marks {
        let clear = matches!(action, Action::Clear);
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
            let request = request_notice(&entry.notice.category, entry.notice.data.as_ref());
            if (request && mark == Mark::Dismissed) || (clear && !clears(entry)) {
                continue;
            }
            if ids.as_ref().is_none_or(|ids| ids.contains(&entry.id)) {
                let expires = (!request && entry.notice.category != "update").then(|| {
                    let wait = sign_in_wait(&entry.notice.category, entry.notice.data.as_ref());
                    let keep = if wait { kuvo_protocol::notices::SIGN_IN_WAIT_MS } else { 24 * 60 * 60_000 };
                    now.max(entry.at.as_i64().unwrap_or(now)).saturating_add(keep)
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
        self.merged_notices_hiding(now, &Hidden::default())
    }

    /// The setup's notices, and the bell as a device that hides `hidden` lists and counts it.
    pub fn merged_notices_hiding(&self, now: Millis, hidden: &Hidden) -> get_kuvo_setup_notices_events::Status200 {
        let here = GetKuvoSetupNoticesEventsStatus200OriginsItem {
            computer: self.roster.local(),
            away: false,
            telling: self.notices.telling && !self.awaiting_live_requests,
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
                    .chain(local.then(|| self.vault_unreadable()).flatten())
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
        // The bell's own rows, newest first; its counts are of those.
        let listed: Vec<&Merged> = notices
            .iter()
            .rev()
            .filter(|entry| in_bell(entry) && !hidden.hides(&entry.notice.category))
            .collect();
        let clearable = listed.iter().filter(|entry| clears(entry)).count();
        let bell: Vec<BellRow> = listed.iter().map(|entry| bell_row(entry, now)).collect();
        let unseen_count = bell.iter().filter(|row| !row.seen).count();
        get_kuvo_setup_notices_events::Status200 {
            update_all: update_all(&listed, &bell),
            clearable: Some(Number::from(clearable)),
            bell_count: Some(Number::from(bell.len())),
            unseen_count: Some(Number::from(unseen_count)),
            bell: Some(bell),
            pending_computers: Some(
                self.pending(FEATURE, |key| self.notice_copies.contains_key(key)),
            ),
            origins,
            notices,
        }
    }
}

#[cfg(test)]
mod bell_tests {
    use super::*;

    #[test]
    fn sign_in_end_keeps_one_blocked_notice_overnight() {
        let mut history: Vec<Notice> = (0..4000).map(|i| serde_json::from_value(serde_json::json!({
            "id": format!("ntc_{i}"), "at": 1, "notice": {
                "category": "blocked", "data": {"session": format!("ses_{i}")}
            }
        })).unwrap()).collect();
        let before = serde_json::to_vec(&history).unwrap();
        history[2000].notice.data.as_mut().unwrap().insert("signInWait".into(), "claude-code".into());
        let after = serde_json::to_vec(&history).unwrap();
        assert_eq!(after.len() - before.len(), 27);
        let delta = crate::copy_delta::between(&before, &after).unwrap();
        assert!(serde_json::to_vec(&delta).unwrap().len() < 256);
        let morning = 12 * 60 * 60_000;
        assert_eq!(history.iter().filter(|entry| recent(entry, morning)).count(), 1);
        assert!(!recent(&history[2000], 1 + kuvo_protocol::notices::SIGN_IN_WAIT_MS));
    }

    #[test]
    fn waiting_request_is_news_until_the_owner_says_it_has_closed() {
        let notice: Notice = serde_json::from_value(serde_json::json!({
            "id": "ntc_long", "at": 1, "notice": {
                "category": "question", "data": {"session": "ses_scout", "request": "q_long"}
            }
        })).unwrap();
        let now = 24 * 60 * 60_000;
        assert!(recent(&notice, now));
        let mut live = LiveRequests::default();
        live.asks.insert("ses_scout".into(), BTreeSet::from(["q_long".into()]));
        assert!(live.keeps(&notice));
        live.asks.clear();
        assert!(!live.keeps(&notice));
    }

    fn update(data: &[(&str, &str)], body: &str) -> Merged {
        let mut fields: BTreeMap<String, String> = [("service", "codex"), ("provider", "codex-cli"), ("computerName", "Office")]
            .into_iter().chain(data.iter().copied()).map(|(key, value)| (key.to_owned(), value.to_owned())).collect();
        fields.insert("update".into(), fields.get("update").cloned().unwrap_or_else(|| "available".into()));
        serde_json::from_value(serde_json::json!({
            "id": "ntc_1", "at": 1, "computer": {"id": "key_office", "name": "Office"}, "away": false,
            "notice": {"category": "update", "title": "Codex 2.0 is available", "body": body, "subtitle": "Office", "data": fields},
        })).unwrap()
    }

    fn drawn(row: &BellRow) -> (String, Option<(String, bool)>, Option<String>) {
        (row.detail.clone(), row.action.as_ref().map(|action| (action.title.clone(), action.primary == Some(true))), row.progress.as_ref().map(|progress| progress.title.clone()))
    }

    /// Each state of an agent's update, worded as the app worded it before the box did (#5619).
    #[test]
    fn an_updates_row_is_worded_in_each_state_as_the_app_worded_it() {
        let cases: [(&[(&str, &str)], &str, (&str, Option<(&str, bool)>, Option<&str>)); 12] = [
            // An older sender includes its installed version, sometimes before manual instructions.
            (&[("from", "1.0"), ("action", "update")], "You have 1.0.", ("Office", Some(("Update", false)), None)),
            (&[("from", "1.0"), ("updateState", "updating")], "You have 1.0.", ("Office", None, Some("Updating…"))),
            (&[("from", "1.0"), ("update", "updated"), ("updateState", "updated")], "It was 1.0.", ("Office", None, Some("Updated"))),
            (&[("from", "1.0")], "You have 1.0. Update it with “brew upgrade codex”.", ("Office · Update it with “brew upgrade codex”.", None, None)),
            (&[("action", "update"), ("updateState", "available"), ("updateLabel", "Update")], "", ("Office", Some(("Update", false)), None)),
            (&[("action", "update"), ("updateState", "updating"), ("updateLabel", "Updating…")], "", ("Office", None, Some("Updating…"))),
            (&[("updateState", "updated"), ("updateLabel", "Updated")], "", ("Office", None, Some("Updated"))),
            (&[("update", "updated"), ("updateState", "updated")], "", ("Office", None, Some("Updated"))),
            (&[("action", "update"), ("updateState", "failed"), ("updateError", "spawn npm ENOENT"), ("updateLabel", "Try Again")], "", ("Office · spawn npm ENOENT", Some(("Try Again", false)), None)),
            (&[("updateState", "failed"), ("updateError", "Update it with “npm i -g codex”.")], "Update it with “npm i -g codex”.", ("Office · Update it with “npm i -g codex”.", None, None)),
            (&[("action", "update"), ("updateState", "available"), ("awayReason", "It may be asleep or offline."), ("updateLabel", "Try Again")], "", ("Office · It may be asleep or offline.", Some(("Try Again", false)), None)),
            (&[("action", "update"), ("updateState", "failed"), ("updateError", "Office can’t be reached.")], "", ("Office can’t be reached.", Some(("Try Again", false)), None)),
        ];
        for (data, body, (detail, action, progress)) in cases {
            let row = bell_row(&update(data, body), 1);
            assert_eq!(drawn(&row), (detail.to_owned(), action.map(|(title, primary)| (title.to_owned(), primary)), progress.map(str::to_owned)), "{data:?}");
            assert_eq!(row.title, "Codex 2.0 is available", "its computer is on its second line, not after its title");
            assert_eq!(row.computer_name.as_deref(), Some("Office"));
        }
        // COMPAT(2027-03-11): An older box's update, without an action or a destination.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        let older: Merged = serde_json::from_value(serde_json::json!({
            "id": "ntc_2", "at": 1, "computer": {"id": "key_office", "name": "Office"}, "away": false,
            "notice": {"category": "update", "title": "Grok 1.1 is available", "data": {}},
        })).unwrap();
        assert!(bell_row(&older, 1).action.is_none());
    }
}
