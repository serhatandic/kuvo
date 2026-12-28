//! Settings changed on a main computer while no other was there, which the next main never heard of:
//! it took over from an older copy. Whoever has them asks the new main for each again, as a change made
//! here, where the main's value is still the one it was changed from. Where both changed the same one,
//! the main's stays; so it does for all of a kind where the main's copy has its own changes in it already
//! and nothing says what they were made from, except labels added here. What isn't taken is kept to read
//! (`NOT_TAKEN`).
use std::collections::BTreeMap;

use super::analytics::SetupAnalytics;
use super::instructions::SetupInstructions;
use serde::{Deserialize, Serialize};
use serde_json::Map;
use super::*;
use crate::document;
use crate::model::{Outcomes, Status, fingerprint};

pub(super) const FIELD: &str = "changesUntold";
const AGAIN: Duration = Duration::from_secs(5);
const TRIES: u32 = 10;
const KEPT: u64 = 30 * 24 * 60 * 60_000;
/// What was changed here and never got to be the setup's, for the person: the last of them.
const NOT_TAKEN: &str = "run/settings-not-taken.json";
const NOT_READ: &str = "run/settings-not-taken-earlier.json";
const MOST_NOT_TAKEN: usize = 20;
const KINDS: [SharedKind; 12] = [
    SharedKind::SetupNames,
    SharedKind::SetupTimeZone,
    SharedKind::SetupPersonalities,
    SharedKind::SetupUsageDisplay,
    SharedKind::SetupUsageNotices,
    SharedKind::SetupChoices,
    SharedKind::QueueLabels,
    SharedKind::SetupStarredModels,
    SharedKind::SetupSubagents,
    SharedKind::SetupInstructions,
    SharedKind::SetupQueueUse,
    SharedKind::SetupAnalytics,
];

type Fields = Map<String, Value>;

#[derive(Deserialize, Serialize)]
struct Untold {
    setup: String,
    /// When the first of these was kept.
    #[serde(default)]
    since: u64,
    kinds: BTreeMap<SharedKind, BTreeMap<String, Change>>,
}

#[derive(Deserialize, Serialize)]
struct Change {
    /// The fingerprint of what it was changed from.
    was: String,
    /// (Null: it's gone.)
    now: Value,
    /// Which change of the main's value that was, where the value is changed as a whole: one that was
    /// changed there since and put back is that one's choice too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    from: Option<u64>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct NotTaken {
    format_version: u8,
    rows: Vec<Lost>,
}

#[derive(Deserialize, Serialize)]
struct Lost {
    at: u64,
    kind: SharedKind,
    field: String,
    /// (Null: it was taken out here.)
    value: Value,
}

fn keep_to_read(files: &Files, mut lost: Vec<(SharedKind, String, Value)>) -> Result<(), Error> {
    // (What's one computer's own it tells again itself.)
    lost.retain(|(kind, field, _)| *kind != SharedKind::SetupChoices || crate::choices::whose(field).is_none());
    if lost.is_empty() {
        return Ok(());
    }
    let path = files.path(NOT_TAKEN);
    let kept = files.read::<NotTaken>(NOT_TAKEN).ok().flatten().filter(|kept| kept.format_version == 1);
    if kept.is_none() && path.exists() {
        // (Another version's, or damaged: it stays readable beside this one.)
        let bytes = std::fs::read(&path).map_err(|source| Error::File { action: "reading", path, source })?;
        files.write_bytes(NOT_READ, &bytes)?;
    }
    let mut kept = kept.unwrap_or(NotTaken { format_version: 1, rows: Vec::new() });
    for (kind, field, value) in lost {
        eprintln!("A setting changed here isn't the setup's, as the main computer's stays ({}, {field}): it's in {NOT_TAKEN}", json!(kind));
        kept.rows.retain(|row| (row.kind, &row.field, &row.value) != (kind, &field, &value));
        kept.rows.push(Lost { at: lease::wall(), kind, field, value });
    }
    kept.rows.drain(..kept.rows.len().saturating_sub(MOST_NOT_TAKEN));
    files.write(NOT_TAKEN, &kept)
}

/// When the main is asked next, and how often it was since it last took one.
#[derive(Default)]
pub(super) struct Asked {
    next: Option<Instant>,
    times: u32,
    /// How often it was in all.
    turn: usize,
    /// Whether it took none of those that went together.
    apart: bool,
}

fn edited(kind: SharedKind) -> bool {
    edits::Target { kind }.validate().is_ok() && kind != SharedKind::QueueLabels
}

/// What of `kind` is changed by itself.
fn fields(files: &Files, link: &Link, kind: SharedKind) -> Result<Fields, Error> {
    if edited(kind) {
        return edits::project(files, link, kind);
    }
    let Some(value) = link.value(kind) else { return Ok(Fields::new()) };
    Ok(match kind {
        SharedKind::QueueLabels => value["labels"].as_array().into_iter().flatten()
            .filter_map(|label| Some((label["id"].as_str()?.to_owned(), label.clone()))).collect(),
        SharedKind::SetupStarredModels => model_stars::list(Some(value)).into_iter().map(|star| (json!(star).to_string(), json!(true))).collect(),
        SharedKind::SetupSubagents => value["agents"].as_object().cloned().unwrap_or_default(),
        SharedKind::SetupAnalytics => Fields::from_iter([("enabled".into(), value["enabled"].clone())]),
        _ => value.as_object().cloned().unwrap_or_default(),
    })
}

fn at<'a>(fields: &'a Fields, key: &str) -> &'a Value {
    fields.get(key).unwrap_or(&Value::Null)
}

/// Whether both say the same, whoever chose it and when.
fn same(kind: SharedKind, one: &Value, other: &Value) -> bool {
    one == other || kind == SharedKind::SetupChoices && one.is_object() && other.is_object() && one["value"] == other["value"]
}

const DELETED: &str = "deleted";

/// The fingerprint of `key` as it is in `fields` of `link`. One that was deleted isn't the same as one
/// that never was.
fn mark(link: &Link, kind: SharedKind, fields: &Fields, key: &str) -> String {
    let deleted = |list: &str, key: &str| link.value(kind).is_some_and(|value| value[list].as_array().is_some_and(|gone| gone.iter().any(|gone| gone == key)));
    let deleted = !fields.contains_key(key) && match kind {
        SharedKind::QueueLabels => deleted("removed", key),
        SharedKind::SetupSubagents => deleted("retired", &key.to_lowercase()),
        _ => false,
    };
    if deleted { DELETED.into() } else { fingerprint(at(fields, key)) }
}

fn sequence(link: &Link, kind: SharedKind) -> u64 {
    link.shared.get(&kind).map_or(0, |entry| entry.sequence)
}

/// Takes out of `changes` those that would break a rule of the list, which holds however it's changed: no
/// two labels, subagents or computers go by one name, and there are only so many labels. What's there stays.
fn keep_the_rules(link: &Link, kind: SharedKind, present: &Fields, changes: &mut BTreeMap<String, Change>) -> Result<Vec<(String, Value)>, Error> {
    let computers = if kind == SharedKind::SetupNames { link.member_list()?.boxes } else { Vec::new() };
    let name = |key: &str, value: &Value| match kind {
        SharedKind::QueueLabels => value["name"].as_str().map(str::to_lowercase),
        SharedKind::SetupSubagents => (!value.is_null()).then(|| key.to_lowercase()),
        SharedKind::SetupNames => computers.iter().find(|peer| peer.key == key)
            .map(|peer| crate::names::alike(&crate::names::of(&Fields::from_iter([(key.to_owned(), value.clone())]), peer))),
        _ => None,
    };
    let mut lost = Vec::new();
    loop {
        let after: Vec<_> = present.iter().filter(|(key, _)| !changes.contains_key(*key))
            .chain(changes.iter().map(|(key, change)| (key, &change.now)))
            .map(|(key, value)| (key, name(key, value))).collect();
        // (One that keeps its name makes no double, whatever else has it.)
        let double = changes.iter().find(|(key, change)| {
            let own = name(key, &change.now);
            own.is_some() && own != name(key, at(present, key)) && after.iter().any(|(other, name)| other != key && *name == own)
        });
        let too_many = kind == SharedKind::QueueLabels && after.iter().flat_map(|(_, name)| name).count() > work_queue::MOST_LABELS;
        let one_more = || changes.iter().rev().find(|(key, change)| too_many && !change.now.is_null() && !present.contains_key(*key));
        let Some(key) = double.or_else(one_more).map(|(key, _)| key.clone()) else { return Ok(lost) };
        lost.extend(changes.remove(&key).map(|change| (key, change.now)));
    }
}

/// A subagent's new name is one added and the old one deleted. Where one isn't taken, takes out of
/// `changes` the deletions that may belong to it: all but those whose new name is still among them.
fn keep_the_renamed(present: &Fields, changes: &mut BTreeMap<String, Change>) -> Vec<(String, Value)> {
    let gone: Vec<String> = changes.iter().filter(|(_, change)| change.now.is_null()).map(|(key, _)| key.clone())
        .filter(|key| !changes.iter().any(|(other, change)| {
            !change.now.is_null() && (other.to_lowercase() == key.to_lowercase() || &change.now == at(present, key))
        })).collect();
    gone.into_iter().filter_map(|key| changes.remove(&key).map(|change| (key, change.now))).collect()
}

/// The computer that `key` of `kind` is about, if it's one's own.
fn about(kind: SharedKind, key: &str) -> Option<&str> {
    match kind {
        SharedKind::SetupNames => Some(key),
        SharedKind::SetupChoices => crate::choices::whose(key),
        _ => None,
    }
}

/// What of `kind` goes at once. Where the main is another, two that go by themselves would each be made on
/// the same copy of its value, and the first one taken is the end of that: so one goes at a time, another
/// each `turn`. `apart`: the main took none of those that went together, as it does where it refuses one.
fn round(kind: SharedKind, changes: BTreeMap<String, Change>, here: bool, apart: bool, turn: usize) -> Vec<Fields> {
    let whole = turn % 2 == 0;
    let changes = changes.into_iter().map(|(key, change)| (key, change.now));
    if !edited(kind) && kind != SharedKind::SetupStarredModels {
        // (A list goes whole: some of its changes alone could break its rules.)
        return vec![changes.collect()];
    }
    // (Names go whole every other time too: two computers may have changed theirs with each other.)
    let names = kind == SharedKind::SetupNames;
    let turn = if names { turn / 2 } else { turn };
    if edited(kind) && (!apart || names && whole) {
        return vec![changes.take(64).collect()];
    }
    let mut each: Vec<_> = changes.map(|change| Fields::from_iter([change])).collect();
    if here {
        each.truncate(64);
    } else if !each.is_empty() {
        each = vec![each.swap_remove(turn % each.len())];
    }
    each
}

/// Whether both know the change `sequence` of `kind` and it isn't the same one.
fn forked(here: &Outcomes, there: &Outcomes, kind: SharedKind, sequence: u64) -> bool {
    let of = |outcomes: &Outcomes| -> Vec<String> {
        outcomes.iter().filter(|(_, outcome)| outcome.known().is_some_and(|known| {
            known.status == Status::Committed && (known.kind, known.sequence) == (kind, sequence)
        })).map(|(operation, _)| operation.clone()).collect()
    };
    let (here, there) = (of(here), of(there));
    !here.is_empty() && !there.is_empty() && !here.iter().any(|operation| there.contains(operation))
}

/// Keeps what was changed here since `next`, where another main started from. `outcomes`: that one's.
pub(super) fn note(files: &Files, before: &Link, next: &mut Link, outcomes: &Outcomes) -> Result<(), Error> {
    let setup = next.setup()?.position.id.clone();
    if before.setup()?.position.id != setup {
        return Ok(());
    }
    let read = |link: &Link| link.extra.get(FIELD).and_then(|kept| serde_json::from_value::<Untold>(kept.clone()).ok()).filter(|kept| kept.setup == setup);
    let mut untold = read(next).unwrap_or(Untold { setup: setup.clone(), since: lease::wall(), kinds: BTreeMap::new() });
    let mut lost = Vec::new();
    let members = |link: &Link| Ok::<Vec<_>, Error>(link.member_list()?.boxes.into_iter().map(|peer| peer.key).collect());
    let (ours_too, theirs_too) = (members(before)?, members(next)?);
    // (What's of a computer that only one of them has goes with it.)
    let of_another = |kind, key: &str| {
        about(kind, key).is_some_and(|computer| ![&ours_too, &theirs_too].iter().all(|members| members.iter().any(|member| member == computer)))
    };
    for kind in KINDS {
        let Some(ours) = before.shared.get(&kind) else { continue };
        let theirs = next.shared.get(&kind);
        let sequence = theirs.map_or(0, |entry| entry.sequence);
        // (Without a time zone or personalities of the setup's, a computer has its own.)
        let apart = forked(&before.shared_outcomes, outcomes, kind, sequence.min(ours.sequence))
            || sequence == 0 && matches!(kind, SharedKind::SetupTimeZone | SharedKind::SetupPersonalities);
        if ours.sequence <= sequence || apart {
            if !apart && ours.sequence != sequence || theirs.is_some_and(|theirs| theirs.value == ours.value) {
                continue;
            }
            let (there, here) = (fields(files, next, kind)?, fields(files, before, kind)?);
            for key in there.keys().filter(|key| mark(before, kind, &here, key) == DELETED) {
                lost.push((kind, key.clone(), Value::Null));
            }
            for (key, mut now) in here.clone() {
                let was = mark(next, kind, &there, &key);
                let added = apart && kind == SharedKind::QueueLabels && was == fingerprint(&Value::Null)
                    && !there.values().any(|other| other["name"] == now["name"]);
                if added {
                    let changes = untold.kinds.entry(kind).or_default();
                    // (One still to be told, made on what's here, is the later: a deletion too.)
                    if let Some(waiting) = changes.remove(&key) {
                        if waiting.was == mark(before, kind, &here, &key) {
                            now = waiting.now;
                        } else if waiting.now != now {
                            lost.push((kind, key.clone(), waiting.now));
                        }
                    }
                    if !now.is_null() {
                        changes.insert(key, Change { was, now, from: None });
                    }
                } else if !now.is_null() && !same(kind, at(&there, &key), &now) && !of_another(kind, &key) {
                    lost.push((kind, key, now));
                }
            }
            continue;
        }
        let (was, here) = (fields(files, next, kind)?, fields(files, before, kind)?);
        for key in was.keys().chain(here.keys().filter(|key| !was.contains_key(*key))) {
            let mut now = at(&here, key).clone();
            // (One still to be told from the last time, made on what's here: it's the later.)
            if let Some(waiting) = untold.kinds.get_mut(&kind).and_then(|changes| changes.remove(key)) {
                if waiting.was == mark(before, kind, &here, key) && waiting.from.is_none_or(|from| ours.sequence <= from) {
                    now = waiting.now;
                } else if waiting.now != now {
                    lost.push((kind, key.clone(), waiting.now));
                }
            }
            if same(kind, &now, at(&was, key)) || of_another(kind, key) {
                continue;
            }
            // (An "off" of the usage data counts whenever it comes.)
            let whole = matches!(kind, SharedKind::SetupInstructions | SharedKind::SetupQueueUse) || kind == SharedKind::SetupAnalytics && now == true;
            // (An edit takes nothing out, and adds no personality.)
            let sent = !edited(kind) || !now.is_null()
                && (was.contains_key(key) || !matches!(kind, SharedKind::SetupNames | SharedKind::SetupPersonalities));
            if sent {
                let change = Change { was: mark(next, kind, &was, key), now, from: whole.then_some(sequence) };
                untold.kinds.entry(kind).or_default().insert(key.clone(), change);
            } else {
                lost.push((kind, key.clone(), now));
            }
        }
    }
    untold.kinds.retain(|_, changes| !changes.is_empty());
    if untold.kinds.is_empty() {
        next.extra.shift_remove(FIELD);
    } else {
        next.extra.insert(FIELD.into(), json!(untold));
    }
    keep_to_read(files, lost)
}

impl Owner {
    /// Asks the main for what was changed here without it. When to do so again.
    pub(super) async fn tell_changed_alone(&mut self) -> Result<Option<Instant>, Error> {
        let Some(kept) = self.link.extra.get(FIELD) else { return Ok(None) };
        let setup = self.link.setup()?;
        let give_up = |untold: &mut Untold| -> Vec<_> {
            std::mem::take(&mut untold.kinds).into_iter()
                .flat_map(|(kind, changes)| changes.into_iter().map(move |(key, change)| (kind, key, change.now))).collect()
        };
        let mut untold = serde_json::from_value::<Untold>(kept.clone()).ok().filter(|kept| kept.setup == setup.position.id)
            .unwrap_or(Untold { setup: setup.position.id.clone(), since: 0, kinds: BTreeMap::new() });
        let expired = lease::wall().saturating_sub(untold.since) >= KEPT;
        let mut lost = if expired { give_up(&mut untold) } else { Vec::new() };
        let ended = untold.kinds.is_empty();
        let here = setup.role == Role::Primary;
        // (What it started from says nothing of what it changed since: its own copy does.)
        let there = if here { self.can_write().is_ok() } else { self.can_report_to_main() && document::cached(&self.link, Kind::SetupShared).is_some() };
        if !there && !ended {
            return Ok(Some(self.looks_again()));
        }
        if let Some(next) = self.changed_alone.next.filter(|next| !ended && *next > Instant::now()) {
            return Ok(Some(next));
        }
        let count = |untold: &Untold| untold.kinds.values().map(BTreeMap::len).sum::<usize>();
        let before = count(&untold);
        let mut present = BTreeMap::new();
        let members = self.link.member_list()?.boxes;
        for (kind, changes) in &mut untold.kinds {
            let (fields, sequence) = (fields(&self.files, &self.link, *kind)?, sequence(&self.link, *kind));
            let mut no_place = false;
            changes.retain(|key, change| {
                // (What's of a computer that was removed since goes with it.)
                let removed = about(*kind, key).is_some_and(|computer| !members.iter().any(|peer| peer.key == computer));
                if removed || same(*kind, at(&fields, key), &change.now) {
                    return false;
                }
                let kept = mark(&self.link, *kind, &fields, key) == change.was && change.from.is_none_or(|from| sequence <= from);
                if !kept {
                    no_place |= !change.now.is_null();
                    lost.push((*kind, key.clone(), change.now.clone()));
                }
                kept
            });
            let mut out = keep_the_rules(&self.link, *kind, &fields, changes)?;
            if *kind == SharedKind::SetupSubagents && (no_place || !out.is_empty()) {
                out.extend(keep_the_renamed(&fields, changes));
            }
            lost.extend(out.into_iter().map(|(key, now)| (*kind, key, now)));
            present.insert(*kind, fields);
        }
        untold.kinds.retain(|_, changes| !changes.is_empty());
        if count(&untold) != before {
            self.changed_alone.times = 0;
        }
        if self.changed_alone.times >= TRIES {
            eprintln!("The main computer didn't take {} settings that were changed here.", count(&untold));
            lost.extend(give_up(&mut untold));
        }
        keep_to_read(&self.files, lost)?;
        if count(&untold) != before || ended {
            let mut next = self.link.clone();
            if untold.kinds.is_empty() {
                next.extra.shift_remove(FIELD);
            } else {
                next.extra.insert(FIELD.into(), json!(untold));
            }
            self.commit(next).await?;
        }
        if untold.kinds.is_empty() {
            self.changed_alone = Asked::default();
            return Ok(None);
        }
        let (apart, turn) = (self.changed_alone.apart || self.changed_alone.times > 0, self.changed_alone.turn);
        let next = Instant::now() + AGAIN * (1 << self.changed_alone.times);
        self.changed_alone = Asked { next: Some(next), times: self.changed_alone.times + 1, turn: turn + 1, apart };
        for (kind, changes) in untold.kinds {
            for changes in round(kind, changes, here, apart, turn) {
                if let Err(error) = self.change_again(kind, &present[&kind], changes).await {
                    eprintln!("telling the main computer a setting that was changed here ({}): {error}", json!(kind));
                }
            }
        }
        Ok(Some(next))
    }

    /// The same as when it's changed here now. Its copy says whether the main took it.
    async fn change_again(&mut self, kind: SharedKind, present: &Fields, changes: Fields) -> Result<(), Error> {
        // (One the person made here just now is the newer, and may be on its way still.)
        let area = match kind {
            SharedKind::SetupInstructions => "instructions",
            SharedKind::SetupQueueUse => "queueUse",
            SharedKind::SetupSubagents => "subagents",
            SharedKind::SetupAnalytics => "analytics",
            _ => "",
        };
        if self.forwarding.on_its_way(area) {
            return Ok(());
        }
        let seen = Some(sequence(&self.link, kind));
        let reply = || oneshot::channel().0;
        let all = |changes: Fields| {
            let mut all = present.clone();
            all.extend(changes);
            all.retain(|_, value| !value.is_null());
            all
        };
        match kind {
            SharedKind::QueueLabels => {
                let mut library = self.link.value(kind).cloned().unwrap_or_else(|| json!({"labels": [], "removed": []}));
                let mut removed: Vec<Value> = library["removed"].as_array().cloned().unwrap_or_default();
                removed.extend(changes.iter().filter(|(_, label)| label.is_null()).map(|(id, _)| json!(id)));
                removed.retain(|id| changes.get(id.as_str().unwrap_or_default()).is_none_or(Value::is_null));
                library["removed"] = json!(removed);
                // (In the order they're in.)
                let mut labels: Vec<Value> = library["labels"].as_array().cloned().unwrap_or_default();
                let mut added = changes;
                labels.retain_mut(|label| match added.remove(label["id"].as_str().unwrap_or_default()) {
                    Some(Value::Null) => false,
                    Some(changed) => { *label = changed; true }
                    None => true,
                });
                labels.extend(added.into_iter().map(|(_, label)| label).filter(|label| !label.is_null()));
                library["labels"] = json!(labels);
                let change = work_queue::Save::of(&self.link, library)?;
                self.ask_queue_labels(change, reply()).await;
            }
            SharedKind::SetupStarredModels => {
                for (star, starred) in &changes {
                    let Ok(star) = serde_json::from_str(star) else { continue };
                    self.ask_model_star(model_stars::Change::here(star, !starred.is_null(), seen), reply()).await;
                }
            }
            SharedKind::SetupSubagents => self.change_subagents(json!(present), json!(all(changes)), seen, reply()).await,
            SharedKind::SetupInstructions => {
                if let Ok(kept) = serde_json::from_value::<SetupInstructions>(json!(changes)) {
                    self.instructions(kept.text, seen, reply()).await;
                }
            }
            SharedKind::SetupQueueUse => {
                if let Some(enabled) = changes.get("enabled").and_then(Value::as_bool) {
                    self.queue_use(enabled, seen, reply()).await;
                }
            }
            SharedKind::SetupAnalytics => {
                if let Some(enabled) = changes.get("enabled").and_then(Value::as_bool) {
                    self.analytics(Some(enabled), false, SetupAnalytics::fresh(enabled, false), reply()).await;
                }
            }
            _ => {
                let target = edits::Target { kind };
                let view = edits::view(&self.files, &self.link, target, false)?;
                let edit = edits::Edit::read(json!({
                    "ref": target, "operation": fingerprint(&json!([kind, view["revision"], seen, changes])), "baseRevision": view["revision"], "fields": changes,
                }))?;
                let mut outgoing = edits::Outgoing::stage_for(&self.files, &self.link, &self.own()?.public.clone(), edit, edits::Submitter::Computer, seen)?;
                self.deliver_edit(&mut outgoing).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "changed_alone_tests.rs"]
mod tests;
