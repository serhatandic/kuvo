//! The analytics switch and the setup's random ID, kept for all its computers the way the time
//! zone is. Any computer may change the switch: a member passes the change to the main computer.

use std::{collections::BTreeMap, time::Duration};

use kuvo_wire::documents::Document;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::Instant;

use super::{Owner, Response, SetupHandle, changes, computer_requests::ComputerRequest};
use crate::{Error, SharedKind, edits::Submitter, lease, model::{Link, Role}};

/// What the setup keeps: whether analytics are on, the ID its computers send, and the UTC day
/// that ID was made. (Fields a newer computer adds are skipped, not refused.)
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupAnalytics {
    pub enabled: bool,
    /// The first-launch note was shown on one of the setup's computers: nothing is recorded before.
    #[serde(default)]
    pub noted: bool,
    pub setup_id: String,
    /// The UTC day (`YYYY-MM-DD`) the setup's random ID was made (date only, never a time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_since: Option<String>,
    /// Counts the main computer's changes to this value: a computer's own "off" holds until the
    /// value it has from the main computer is at least the change that took it.
    #[serde(default)]
    pub revision: u64,
    /// The computer whose choice the switch has now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The number of the last choice taken from each of the setup's computers (`changes`): a
    /// computer's "off" holds until its own is here. (None: from a main computer that keeps none.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken: Option<BTreeMap<String, u64>>,
}

impl SetupAnalytics {
    /// What a setup without one starts with.
    pub(super) fn fresh(enabled: bool, noted: bool) -> Self {
        Self {
            enabled,
            noted,
            revision: 0,
            setup_id: kuvo_telemetry::store::random_id().unwrap_or_default(),
            setup_since: Some(kuvo_telemetry::store::today_utc()),
            by: None,
            taken: None,
        }
    }

    fn last_of(&self, computer: &str) -> u64 {
        self.taken.as_ref().and_then(|taken| taken.get(computer)).copied().unwrap_or(0)
    }
}

/// A choice as the main computer gets it.
pub(super) struct Made<'a> {
    computer: &'a str,
    /// Its number among that computer's (`changes`).
    at: u64,
    /// Which change of the setup's value that computer had when it was made.
    seen: Option<u64>,
    /// COMPAT(2027-03-11): An older computer doesn't say what it had seen. Its "on" counts once
    /// the switch has been off here for longer than a choice takes to arrive.
    /// Goes when all supported computers say it.
    long_off: bool,
}

impl Made<'_> {
    /// Whether the switch becomes `on`. An "off" always does, unless it was taken before. An "on"
    /// does only where it's surely the newer: made on a value that had the "off", or by the
    /// computer whose "off" it was. When that can't be told, off stays.
    fn counts(&self, on: bool, before: &SetupAnalytics) -> bool {
        let last = before.last_of(self.computer);
        if !on {
            return self.at != last;
        }
        self.at > last
            && (before.enabled
                || before.by.as_deref() == Some(self.computer)
                || self.seen.map_or(self.long_off, |seen| seen >= before.revision))
    }
}

/// Past how long a choice can still be on its way here: 20 seconds of tries, taken for 50.
const ON_ITS_WAY: Duration = Duration::from_secs(60);
/// How long after an older main computer's word of its lease a copy it had to send is here.
const QUIET: Duration = Duration::from_secs(5);

/// What this computer knows of the switch as the main computer has it now.
#[derive(Default)]
pub(super) struct Heard {
    /// This computer has the main computer's value, as heard since it last connected.
    pub heard: bool,
    /// The value the main computer said it has: its term, and its place in it.
    told: Option<(u64, u64)>,
    /// COMPAT(2027-03-11): An older main computer doesn't say. It sends a changed value right
    /// after its lease, so none by then means the one here is its own.
    /// Goes when all supported main computers say it.
    pub quiet_until: Option<Instant>,
    /// Since when this "off" is known here (its change, and when).
    off: Option<(u64, Instant)>,
}

impl Heard {
    pub fn note_off(&mut self, link: &Link) {
        self.off = match Shared::of(link.value(SharedKind::SetupAnalytics)) {
            Shared::Kept(kept) if !kept.enabled => match self.off {
                Some((revision, since)) if revision == kept.revision => Some((revision, since)),
                _ => Some((kept.revision, Instant::now())),
            },
            _ => None,
        };
    }

    fn long_off(&self) -> bool {
        self.off.is_some_and(|(_, since)| since.elapsed() >= ON_ITS_WAY)
    }
}

/// The value's place among the main computer's changes to it (0: it keeps none).
pub(super) fn place(link: &Link) -> u64 {
    link.value(SharedKind::SetupAnalytics)
        .and_then(|_| link.shared.get(&SharedKind::SetupAnalytics))
        .map_or(0, |entry| entry.sequence)
}

/// How the setup's value stands on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Here {
    /// It's surely the main computer's own now. (Always so with no other computer.)
    pub heard: bool,
    /// The number of this computer's last choice in it, where the value has them.
    pub taken: Option<u64>,
    /// Which main computer's it is.
    pub epoch: u64,
}

impl Here {
    pub(super) fn of(link: &Link, own: Option<&str>) -> Self {
        let taken = match (Shared::of(link.value(SharedKind::SetupAnalytics)), own) {
            (Shared::Kept(kept), Some(own)) if kept.taken.is_some() => Some(kept.last_of(own)),
            _ => None,
        };
        Self {
            heard: link.setup().is_err() || link.member_list().is_ok_and(|roster| roster.boxes.len() < 2),
            taken,
            epoch: link.setup().map_or(0, |setup| setup.position.epoch),
        }
    }
}

/// What the setup made of a change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnalyticsChanged {
    /// The switch is the setup's, not this computer's alone for now.
    pub setup_wide: bool,
    /// Where the main computer has it after the change (where it says).
    pub kept: Option<kuvo_telemetry::OffTaken>,
}

/// The setup's analytics as this computer sees them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shared {
    /// Not in a setup, or its value hasn't reached this computer: its own holds.
    Local,
    Kept(SetupAnalytics),
    /// There, but unreadable: counts as off.
    Unreadable,
}

impl Shared {
    pub(crate) fn of(value: Option<&serde_json::Value>) -> Self {
        match value.map(|value| serde_json::from_value::<SetupAnalytics>(value.clone())) {
            None => Self::Local,
            Some(Ok(mut kept)) if valid_id(&kept.setup_id) => {
                kept.setup_since = valid_day(kept.setup_since);
                Self::Kept(kept)
            }
            Some(_) => Self::Unreadable,
        }
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn valid_day(day: Option<String>) -> Option<String> {
    day.filter(|d| kuvo_telemetry::store::parse_utc_day(d).is_some())
}

impl SetupHandle {
    pub fn analytics(&self) -> Shared {
        self.views.borrow().analytics.clone()
    }

    pub fn analytics_here(&self) -> Here {
        self.views.borrow().analytics_here.clone()
    }

    /// Set the switch for all the setup's computers (`set`), say the first-launch note was shown
    /// (`noted`), or only make sure the setup has its value, from this computer's own (`local`)
    /// where it has none yet. Whether the switch is
    /// the setup's (`true`) or this computer's alone for now; the main computer's words if not.
    pub async fn change_analytics(
        &self,
        set: Option<bool>,
        noted: bool,
        local: SetupAnalytics,
    ) -> Result<AnalyticsChanged, String> {
        let answer = self
            .request_command(super::Command::Analytics { set, noted, local })
            .await
            .map_err(|error| error.to_string())?;
        if answer.status != 200 {
            return Err(answer.value["message"]
                .as_str()
                .unwrap_or("Your main computer couldn't change it now.")
                .to_owned());
        }
        let kept = answer.value["setupId"].as_str().zip(answer.value["revision"].as_u64()).map(|(id, revision)| {
            kuvo_telemetry::OffTaken {
                setup_id: id.to_owned(),
                revision,
                at: answer.value["at"].as_u64(),
                epoch: answer.value["epoch"].as_u64(),
            }
        });
        // (Its copy of what the main computer kept follows the answer by a moment.)
        if let Some(kept) = &kept {
            let mut views = self.views.clone();
            let _ = tokio::time::timeout(Duration::from_secs(5), views.wait_for(|view| match &view.analytics {
                Shared::Kept(here) => here.setup_id != kept.setup_id || here.revision >= kept.revision,
                _ => false,
            })).await;
        }
        Ok(AnalyticsChanged { setup_wide: answer.value["setupWide"] == true, kept })
    }
}

impl Owner {
    pub(super) async fn analytics(
        &mut self,
        set: Option<bool>,
        noted: bool,
        local: SetupAnalytics,
        reply: tokio::sync::oneshot::Sender<Result<Response, Error>>,
    ) {
        let answer = match self.link.setup().map(|setup| (setup.role, setup.position.primary.clone())) {
            Err(_) => Ok(alone()),
            Ok((Role::Primary, _)) => {
                let own = self.own().map(|own| own.public.clone());
                let at = self.changes.number(lease::wall()).max(self.last_choice(own.as_deref().unwrap_or_default()) + 1);
                match own {
                    Ok(own) => {
                        let made = set.map(|_| Made { computer: &own, at, seen: Some(u64::MAX), long_off: false });
                        self.keep_analytics(set, noted, local, made).await
                    }
                    Err(error) => Err(error),
                }
            }
            Ok((Role::Member, primary)) => match (set, noted) {
                (None, false) => Ok(Response::ok(json!({
                    "setupWide": matches!(self.handle.analytics(), Shared::Kept(_)),
                }))),
                (enabled, noted) => {
                    let main_reads_it = kuvo_wire::keys::decode_exact::<32>(&primary)
                        .is_some_and(|key| self.knows_analytics(&key));
                    if !main_reads_it {
                        // An older main computer: the switch holds here, so turning it off
                        // always works.
                        Ok(alone())
                    } else {
                        let seen = match self.handle.analytics() {
                            Shared::Kept(kept) => kept.revision,
                            _ => 0,
                        };
                        let request = ComputerRequest::Analytics { enabled, noted, seen };
                        if let Err(error) =
                            self.begin_computer_request(request, Submitter::Computer, reply).await
                        {
                            eprintln!("passing the analytics switch to the main computer: {error}");
                        }
                        return;
                    }
                }
            },
        };
        let _ = reply.send(answer);
    }

    /// On the main computer: the switch as set, keeping the setup's ID; and which change of the
    /// setup's value has it.
    pub(super) async fn keep_analytics(
        &mut self,
        set: Option<bool>,
        noted: bool,
        local: SetupAnalytics,
        made: Option<Made<'_>>,
    ) -> Result<Response, Error> {
        let before = match Shared::of(self.link.value(SharedKind::SetupAnalytics)) {
            Shared::Kept(kept) => Some(kept),
            Shared::Local | Shared::Unreadable => None,
        };
        let computer = made.as_ref().map(|made| made.computer.to_owned());
        let mut after = kept_after(before.as_ref(), set, noted, local, made);
        if let (Some(taken), Ok(roster)) = (&mut after.taken, self.roster()) {
            taken.retain(|computer, _| roster.boxes.iter().any(|peer| peer.key == *computer));
        }
        if before.as_ref() != Some(&after) {
            self.save(SharedKind::SetupAnalytics, json!(after), None, None).await?;
        }
        let mut answer = json!({
            "setupWide": true, "setupId": after.setup_id, "revision": after.revision, "epoch": self.link.setup()?.position.epoch,
        });
        if let Some(computer) = computer {
            answer["at"] = json!(after.last_of(&computer));
        }
        Ok(Response::ok(answer))
    }

    fn last_choice(&self, computer: &str) -> u64 {
        match Shared::of(self.link.value(SharedKind::SetupAnalytics)) {
            Shared::Kept(kept) => kept.last_of(computer),
            _ => 0,
        }
    }

    /// Another computer's choice: the answer, and the last number taken from it where an "on" is
    /// no newer.
    pub(super) async fn take_analytics(&mut self, from: &str, at: u64, body: &Value) -> (Response, Option<u64>) {
        let refused = |status, message: &str| Response { status, value: json!({"message": message}) };
        let (enabled, noted) = (body["enabled"].as_bool(), body["noted"] == true);
        if enabled.is_none() && !noted {
            return (refused(400, "Say whether analytics are on, or that the note was shown."), None);
        }
        let local = SetupAnalytics::fresh(enabled.unwrap_or(true), noted);
        let last = self.last_choice(from);
        let made = enabled.map(|_| Made { computer: from, at, seen: body["seen"].as_u64(), long_off: self.usage.long_off() });
        let answer = self.keep_analytics(enabled, noted, local, made).await
            .unwrap_or_else(|error| refused(503, &error.to_string()));
        (answer, (enabled == Some(true) && at < last).then_some(last))
    }

    /// The main computer's own word of the value it has now, sent along with what it says anyway.
    pub(super) fn tell_usage(&self) {
        let Some(peers) = self.handle.heard.get() else { return };
        let main = self.link.setup().ok().filter(|setup| setup.role == Role::Primary && self.can_write().is_ok());
        peers.tell_usage(main.map(|setup| (setup.position.epoch, place(&self.link))));
    }

    pub(super) fn told_usage(&mut self, from: &str, epoch: Option<u64>, place: Option<u64>) {
        if let (Some(epoch), Some(place), Ok(setup)) = (epoch, place, self.link.setup())
            && setup.position.primary == from
        {
            self.usage.told = Some((epoch, place));
        }
    }

    /// A copy of the setup from the main computer itself has its value of now (where it has one:
    /// it's left out until the main computer knows this one reads it).
    pub(super) fn told_usage_in(&mut self, from: &str, doc: &Document) {
        let place = doc.body.get("replica").and_then(|replica| replica["setupAnalytics"]["sequence"].as_u64());
        if place.is_some() && self.link.setup().is_ok_and(|setup| setup.sign == kuvo_wire::keys::encode(&doc.origin)) {
            self.told_usage(from, Some(doc.n), place);
        }
    }

    pub(super) fn usage_told_by_silence(&mut self, from: &str) {
        let older_main = self.link.setup().is_ok_and(|setup| setup.position.primary == from)
            && kuvo_wire::keys::decode_exact::<32>(from).is_some_and(|key| self.lacks_feature(&key, changes::FEATURE));
        if older_main && !self.usage.heard {
            self.usage.quiet_until.get_or_insert_with(|| Instant::now() + QUIET);
        }
    }

    /// The connection ended or is a new one: the switch may be turned off while this computer
    /// can't hear of it.
    pub(super) fn unhear_usage(&mut self) {
        self.usage.told = None;
        self.usage.quiet_until = None;
        if std::mem::take(&mut self.usage.heard) {
            self.refresh();
        }
    }

    /// Whether the value here is known to be the main computer's own, and if that has changed.
    pub(super) fn hear_usage(&mut self) -> bool {
        let Ok(setup) = self.link.setup() else { return false };
        let quiet = self.usage.quiet_until.is_some_and(|at| at <= Instant::now());
        let before = self.usage.heard;
        self.usage.heard = match setup.role {
            Role::Primary => self.lease.holds(&self.link),
            // (Told of a newer one than it has, it doesn't know that one yet.)
            Role::Member => match self.usage.told.filter(|(epoch, _)| *epoch == setup.position.epoch) {
                Some((_, told)) => place(&self.link) >= told,
                None => before || quiet,
            },
        };
        if quiet || self.usage.heard {
            self.usage.quiet_until = None;
        }
        self.usage.heard != before
    }
}

/// The setup's value after a change. No computer's clock is compared with another's: an "off" that
/// arrives late, from a computer that couldn't reach the main computer, undoes an "on" made
/// meanwhile, and an "on" counts only where it's surely the newer (`Made`). Each change counts.
fn kept_after(before: Option<&SetupAnalytics>, set: Option<bool>, noted: bool, local: SetupAnalytics, made: Option<Made<'_>>) -> SetupAnalytics {
    let set = set.filter(|on| match (before, &made) {
        (Some(before), Some(made)) => made.counts(*on, before),
        _ => true,
    });
    let mut after = SetupAnalytics {
        enabled: set.or(before.map(|kept| kept.enabled)).unwrap_or(local.enabled),
        noted: noted || before.map_or(local.noted, |kept| kept.noted),
        setup_id: before.map_or(local.setup_id, |kept| kept.setup_id.clone()),
        setup_since: valid_day(before.and_then(|kept| kept.setup_since.clone()))
            .or_else(|| valid_day(local.setup_since)),
        revision: before.map_or(0, |kept| kept.revision),
        by: before.and_then(|kept| kept.by.clone()),
        taken: Some(before.and_then(|kept| kept.taken.clone()).unwrap_or_default()),
    };
    if let (Some(_), Some(made), Some(taken)) = (set, &made, &mut after.taken) {
        let last = taken.entry(made.computer.to_owned()).or_default();
        // (An "off" whose computer's numbers began again gets one of its own: past the last.)
        *last = made.at.max(*last + 1);
        after.by = Some(made.computer.to_owned());
    }
    let unchanged = before.is_some_and(|kept| (kept.enabled, kept.noted, &kept.by) == (after.enabled, after.noted, &after.by));
    if !unchanged {
        after.revision += 1;
    }
    after
}

fn alone() -> Response {
    Response::ok(json!({"setupWide": false}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_setup_value_that_cant_be_read_counts_as_off() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(Shared::of(None), Shared::Local);
        assert_eq!(
            Shared::of(Some(&json!({"enabled": false, "setupId": id}))),
            Shared::Kept(SetupAnalytics {
                enabled: false,
                noted: false,
                setup_id: id.into(),
                setup_since: None,
                revision: 0,
                by: None,
                taken: None,
            })
        );
        for broken in [json!({"enabled": "no", "setupId": id}), json!({"enabled": true}), json!({"enabled": true, "setupId": "me@example.com"}), json!(null)] {
            assert_eq!(Shared::of(Some(&broken)), Shared::Unreadable, "{broken}");
        }
    }

    fn made(computer: &str, at: u64, seen: Option<u64>) -> Option<Made<'_>> {
        Some(Made { computer, at, seen, long_off: false })
    }

    /// Whatever the clocks: an "off" always counts, a late one too. An "on" counts only where it's
    /// surely made after the "off" the setup has. The note's Keep On changes nothing else.
    #[test]
    fn an_off_always_counts_and_an_on_only_where_it_is_surely_the_newer() {
        let local = SetupAnalytics {
            enabled: true, noted: false, setup_id: "f".repeat(32), setup_since: Some("2026-12-07".into()), revision: 0, by: None, taken: None,
        };
        let after = |before: Option<&SetupAnalytics>, set, noted, made| kept_after(before, set, noted, local.clone(), made);
        let of = |kept: &SetupAnalytics| (kept.enabled, kept.noted, kept.revision);
        // The first value: a computer's own, counted.
        let first = kept_after(None, None, true, SetupAnalytics { enabled: false, ..local.clone() }, None);
        assert_eq!(of(&first), (false, true, 1));
        // Keep On: noted, counted, keeping the setup's ID and date. Shown again, nothing changes.
        let start = after(None, None, false, None);
        let noted = after(Some(&start), None, true, None);
        assert_eq!((of(&noted), &noted.setup_id, &noted.setup_since), ((true, true, 2), &start.setup_id, &start.setup_since));
        assert_eq!(after(Some(&noted), None, true, None), noted);

        let off = after(Some(&noted), Some(false), false, made("b", 100, Some(2)));
        assert_eq!((of(&off), off.last_of("b")), ((false, true, 3), 100));
        assert_eq!(after(Some(&off), Some(false), false, made("b", 100, Some(2))), off, "the same off again");
        // Made before the off was seen, or by a computer that doesn't say: off stays.
        for seen in [Some(2), None] {
            assert_eq!(after(Some(&off), Some(true), false, made("c", 900, seen)), off, "{seen:?}");
        }
        // Made with the off in view, by the computer that made it, or long after it by an older one.
        let on = after(Some(&off), Some(true), false, made("c", 900, Some(3)));
        assert_eq!(of(&on), (true, true, 4));
        assert!(after(Some(&off), Some(true), false, made("b", 101, Some(2))).enabled);
        assert!(after(Some(&off), Some(true), false, Some(Made { computer: "c", at: 900, seen: None, long_off: true })).enabled);
        assert!(!after(Some(&off), Some(true), false, made("b", 99, Some(3))).enabled, "older than that computer's own off");
        // An "off" that comes late, from a computer that couldn't reach the main one, still wins.
        let late = after(Some(&on), Some(false), false, made("d", 5, Some(1)));
        assert_eq!(of(&late), (false, true, 5));
        // Off again elsewhere, unseen by the one who then turns it on: that can't be told, so off.
        let again = after(Some(&late), Some(false), false, made("e", 7, Some(4)));
        assert!(!after(Some(&again), Some(true), false, made("c", 901, Some(5))).enabled);
    }

    async fn main_and_member(root: &std::path::Path) -> (Owner, Owner) {
        let (main, member) = super::super::replication::marketplace_replication_tests::pair(root).await;
        let ((mut main, _), (member, _)) = (main.owner(None).unwrap(), member.owner(None).unwrap());
        main.lease.hold(&main.link);
        (main, member)
    }

    fn switch(owner: &Owner) -> SetupAnalytics {
        match Shared::of(owner.link.value(SharedKind::SetupAnalytics)) {
            Shared::Kept(kept) => kept,
            other => panic!("{other:?}"),
        }
    }

    /// The same change delivered again after a newer choice, its answer late or lost: it changes
    /// nothing, also once the main computer started again and remembers no answers.
    #[tokio::test]
    async fn a_change_delivered_again_never_undoes_a_newer_one() {
        let root = tempfile::tempdir().unwrap();
        let (mut main, member) = main_and_member(root.path()).await;
        let from = member.own().unwrap().public.clone();
        let now = lease::wall();
        let act = |id: &str, at: u64, area: &str, item: &str, body: Value| json!({"id": format!("wqa_{id:0<20}"), "at": at, "area": area, "method": "PUT", "item": item, "body": body});
        // (From an older computer: it doesn't say what it had seen.)
        let on = act("on", now - 2, "analytics", "switch", json!({"enabled": true, "noted": true}));
        let off = act("off", now - 1, "analytics", "switch", json!({"enabled": false, "noted": true}));
        let first = act("first", now - 2, "instructions", "text", json!({"text": "Use npm."}));
        for act in [&on, &off, &first] {
            main.receive_forwarded_change(&from, Some(act), None).await.unwrap();
        }
        main.keep_instructions("Use pnpm.".into(), None).await.unwrap();
        let after = switch(&main);
        assert!(!after.enabled);
        for restarted in [false, true] {
            if restarted {
                main.reload().await.unwrap();
                main.changes = changes::Changes::default();
            }
            for act in [&on, &first] {
                main.receive_forwarded_change(&from, Some(act), None).await.unwrap();
            }
            assert_eq!(switch(&main), after, "a repeated on, restarted: {restarted}");
            assert!(super::super::instructions::is_kept(&main.link, "Use pnpm."), "a repeated text, restarted: {restarted}");
        }
    }

    /// Instructions change here, then its clock is set back or its folder is an older copy: its
    /// next change goes on after the numbers the main computer has. One removed leaves none.
    #[tokio::test]
    async fn a_computer_whose_numbers_began_again_is_still_heard() {
        let root = tempfile::tempdir().unwrap();
        let (mut main, mut member) = main_and_member(root.path()).await;
        let (from, to) = (member.own().unwrap().public.clone(), main.own().unwrap().public.clone());
        let ahead = lease::wall() + 9_000;
        for (area, body) in [("instructions", json!({"text": "Before."})), ("analytics", json!({"enabled": false, "seen": 0})), ("analytics", json!({"enabled": true, "seen": 1}))] {
            let act = json!({"id": format!("wqa_{area}{ahead}"), "at": ahead + body["seen"].as_u64().unwrap_or(0), "area": area, "method": "PUT", "item": "x", "body": body});
            main.receive_forwarded_change(&from, Some(&act), None).await.unwrap();
        }
        assert_eq!(changes::last(&main.link, &from, "instructions"), ahead);
        let on_there = switch(&main);
        for request in [ComputerRequest::Instructions { text: "After.".into(), seen: None }, ComputerRequest::Analytics { enabled: Some(false), noted: false, seen: 2 }, ComputerRequest::Analytics { enabled: Some(true), noted: false, seen: 3 }] {
            let (reply, mut answer) = tokio::sync::oneshot::channel();
            member.begin_computer_request(request, Submitter::Computer, reply).await.unwrap();
            for _ in 0..2 {
                let Some(act) = member.pending_act() else { break };
                let acted = main.answer_to(&from, &act).await;
                member.receive_computer_answer(&to, &acted).await;
            }
            let answer = answer.try_recv().unwrap().unwrap();
            assert_eq!(answer.status, 200);
            // (Its "off" is told from the choice before it: a copy without it doesn't end it.)
            if answer.value["revision"] == on_there.revision + 1 {
                assert!(answer.value["at"].as_u64().unwrap() > on_there.last_of(&from));
            }
        }
        assert!(super::super::instructions::is_kept(&main.link, "After."));
        assert!(switch(&main).enabled);

        let mut next = main.link.clone();
        changes::keep_only(&mut next, &[&to]);
        assert_eq!(changes::last(&next, &from, "instructions"), 0, "a computer removed and added again starts afresh");
    }

    /// A computer that starts or connects knows the switch as the main computer has it only once
    /// that one has said so and its copy is here.
    #[tokio::test]
    async fn the_switch_is_heard_once_the_main_computers_own_value_is_here() {
        let root = tempfile::tempdir().unwrap();
        let (mut main, mut member) = main_and_member(root.path()).await;
        let main_key = main.own().unwrap().public.clone();
        assert!(!member.handle.analytics_here().heard && !member.hear_usage());
        assert!(main.hear_usage(), "the main computer, once it surely is");
        let epoch = member.link.setup().unwrap().position.epoch;
        member.told_usage("another", Some(epoch), Some(0));
        assert!(!member.hear_usage(), "only the main computer's word counts");
        member.told_usage(&main_key, Some(epoch), Some(1));
        assert!(!member.usage.heard && !member.hear_usage(), "the main computer has a value this one doesn't");
        let act = json!({"enabled": false, "noted": true});
        main.take_analytics("x", 1, &act).await;
        member.link.shared = main.link.shared.clone();
        assert!(member.hear_usage() && member.usage.heard);
        member.told_usage(&main_key, Some(epoch), Some(place(&main.link) + 1));
        assert!(member.hear_usage() && !member.usage.heard, "a newer value that isn't here yet");
        member.told_usage(&main_key, Some(epoch), Some(place(&main.link)));
        assert!(member.hear_usage() && member.usage.heard);
        member.unhear_usage();
        assert!(!member.usage.heard, "a new connection");
        // An older main computer doesn't say: what it had to send follows its lease at once.
        member.usage.quiet_until = Some(Instant::now() + QUIET);
        assert!(!member.hear_usage());
        member.usage.quiet_until = Some(Instant::now());
        assert!(member.hear_usage());
    }

    #[test]
    fn setup_since_is_compatible_with_beta61_in_both_directions_and_backfills_once() {
        // Exact shape as released in 0.8.0-beta.61 (no `setupSince`, no `deny_unknown_fields`).
        #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Beta61SetupAnalytics {
            enabled: bool,
            #[serde(default)]
            noted: bool,
            setup_id: String,
            #[serde(default)]
            revision: u64,
        }

        let id = "0123456789abcdef0123456789abcdef".to_owned();

        // Direction 1: new main writes `setupSince` (date only) -> beta.61 member reads it without
        // refusing or losing the switch, note-shown fact, setup ID, or revision.
        let new_value = SetupAnalytics {
            enabled: true,
            noted: true,
            setup_id: id.clone(),
            setup_since: Some("2026-11-01".into()),
            revision: 3,
            by: None,
            taken: None,
        };
        let wire = serde_json::to_value(&new_value).unwrap();
        assert_eq!(wire["setupSince"], "2026-11-01");
        let beta_read: Beta61SetupAnalytics = serde_json::from_value(wire).unwrap();
        assert_eq!(
            beta_read,
            Beta61SetupAnalytics { enabled: true, noted: true, setup_id: id.clone(), revision: 3 }
        );

        // COMPAT(2027-03-11): Direction 2: beta.61 main writes old shape without `setupSince` -> new box reads it with
        // `setup_since: None` and preserves switch, noted, setup ID, and revision.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        let old_wire = serde_json::to_value(&beta_read).unwrap();
        assert!(old_wire.get("setupSince").is_none());
        let Shared::Kept(read_old) = Shared::of(Some(&old_wire)) else {
            panic!("expected Shared::Kept");
        };
        assert_eq!(
            read_old,
            SetupAnalytics {
                enabled: true,
                noted: true,
                setup_id: id.clone(),
                setup_since: None,
                revision: 3,
                by: None,
                taken: None,
            }
        );

        // Backfill on main: sets `setup_since` once without losing switch/noted/setup_id/revision.
        let backfill_local = SetupAnalytics {
            enabled: false,
            noted: false,
            setup_id: "f".repeat(32),
            setup_since: Some("2026-10-15".into()),
            revision: 0,
            by: None,
            taken: None,
        };
        let backfilled = kept_after(Some(&read_old), None, false, backfill_local, None);
        assert_eq!(
            backfilled,
            SetupAnalytics {
                enabled: true,
                noted: true,
                setup_id: id.clone(),
                setup_since: Some("2026-10-15".into()),
                revision: 3,
                by: None,
                taken: Some(BTreeMap::new()),
            }
        );
        // Once set, a later local value with a different date never overwrites the setup's date.
        let later_local = SetupAnalytics {
            enabled: true,
            noted: true,
            setup_id: "e".repeat(32),
            setup_since: Some("2026-12-07".into()),
            revision: 0,
            by: None,
            taken: None,
        };
        assert_eq!(kept_after(Some(&backfilled), None, false, later_local, None), backfilled);

        // A malformed timestamp (with time) is ignored as `None`, never turning the switch unreadable.
        let bad_date = json!({"enabled": true, "noted": true, "setupId": id, "setupSince": "2026-11-01T12:00:00Z", "revision": 3});
        assert_eq!(
            Shared::of(Some(&bad_date)),
            Shared::Kept(SetupAnalytics {
                enabled: true,
                noted: true,
                setup_id: id,
                setup_since: None,
                revision: 3,
                by: None,
                taken: None,
            })
        );
    }

    #[test]
    fn a_setup_value_with_a_field_a_newer_computer_added_is_read() {
        let value = json!({"enabled": false, "setupId": "0123456789abcdef0123456789abcdef", "later": 1});
        assert!(matches!(Shared::of(Some(&value)), Shared::Kept(SetupAnalytics { enabled: false, revision: 0, .. })));
    }

    #[test]
    fn a_kind_a_newer_computer_added_is_kept_but_not_applied() {
        let link: crate::model::Link = serde_json::from_value(json!({
            "shared": {
                "setupTimeZone": {"sequence": 2, "value": {"zone": "Europe/Istanbul"}},
                "setupSomethingLater": {"sequence": 1, "value": {}},
            },
            "sharedOutcomes": {
                "op_a": {"kind": "setupSomethingLater", "epoch": 1, "sequence": 1, "baseRevision": 0, "proposal": "p", "status": "committed"},
                "op_b": {"kind": "setupTimeZone", "epoch": 1, "sequence": 2, "baseRevision": 1, "proposal": "p", "status": "committed"},
            },
        }))
        .unwrap();
        assert_eq!(link.shared.known.keys().collect::<Vec<_>>(), [&SharedKind::SetupTimeZone]);
        assert_eq!(link.shared_outcomes.keys().collect::<Vec<_>>(), ["op_a", "op_b"]);
        assert!(link.shared_outcomes["op_a"].known().is_none());
        assert_eq!(json!(link)["shared"]["setupSomethingLater"]["sequence"], 1);
    }
}
