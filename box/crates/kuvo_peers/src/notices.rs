//! Notice history keeps the publisher's identity and IDs when clients switch computers.

use std::path::Path;

use kuvo_agents::program_updates::notices::{Kind, Served, UpdateNotices};
use kuvo_protocol::routes::{get_kuvo_notices, get_kuvo_setup_notices_events, types::*};
use kuvo_wire::keys::encode;
use serde_json::Number;

use crate::{kept, reach::Millis, setup_lists::View};

pub type Notice = GetKuvoNoticesStatus200NoticesItem;
pub type History = get_kuvo_notices::Status200;
pub const FEATURE: &str = "line.merged-notices";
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
    // Unlike transient news, the updater's pending list is the durable source of truth.
    // No second copy to expire, replay, or acknowledge separately from Accounts.
    if let Some(home) = run.parent() {
        notices.extend(
            UpdateNotices::new(&home.join("agents"))
                .list()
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
    if given.action.is_some() {
        data.insert("action".into(), "update".into());
    }
    if given.kind == Kind::Updated {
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

// Names and IDs are the owner's as known to the accepted roster, even on another computer.
// The same update of the same agent on two computers is two distinct notices.
fn with_computer(
    mut entry: Notice,
    computer: &GetKuvoSetupOutputsStatus200PendingComputersItem,
) -> Notice {
    let pending = pending_update(&entry);
    if entry.notice.category == "update" {
        let data = entry.notice.data.get_or_insert_with(Default::default);
        if pending && let Some(id) = data.get("notice") {
            entry.id = format!("ntc_update_{}_{id}", computer.id);
        }
        entry.notice.subtitle = Some(computer.name.clone());
        data.insert("computerID".into(), computer.id.clone());
        data.insert("computerName".into(), computer.name.clone());
    }
    entry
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
    pub fn notices(&self, now: Millis) -> History {
        let mut history = (*self.notices).clone();
        history.notices.retain(|entry| recent(entry, now));
        let computer = self.roster.local();
        history.notices = history
            .notices
            .into_iter()
            .map(|entry| with_computer(entry, &computer))
            .collect();
        history
    }

    pub fn merged_notices(&self, now: Millis) -> get_kuvo_setup_notices_events::Status200 {
        let here = GetKuvoSetupNoticesEventsStatus200OriginsItem {
            computer: self.roster.local(),
            away: false,
            telling: self.notices.telling,
            last_seen: None,
        };
        let peers = self.roster.members.iter().filter_map(|peer| {
            let copy = self.notice_copies.get(&peer.key)?;
            let key = encode(&peer.key);
            let release = self.announced.get(&key).and_then(|entry| entry.release());
            let standing = self
                .reach
                .copy_standing(&key, Some(copy.seen), release, now);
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
            notices.extend(
                copy.notices
                    .iter()
                    .filter(|entry| recent(entry, now))
                    .cloned()
                    .map(destination)
                    .map(|entry| with_computer(entry, &origin.computer))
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
        get_kuvo_setup_notices_events::Status200 {
            pending_computers: Some(
                self.pending(FEATURE, |key| self.notice_copies.contains_key(key)),
            ),
            origins,
            notices,
        }
    }
}
