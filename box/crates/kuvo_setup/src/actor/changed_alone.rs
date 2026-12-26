//! Settings changed on a main computer while no other was there, which the next main never heard of:
//! it took over from an older copy. Whoever has them asks the new main for each again, as a change made
//! here, where the main's value is still the one it was changed from. Where both changed the same one,
//! the main's stays; so it does for all of a kind where the main's copy has its own changes in it already
//! and nothing says what they were made from, except labels added here.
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
}

/// When the main is asked next, and how often it was since it last took one.
#[derive(Default)]
pub(super) struct Asked {
    next: Option<Instant>,
    times: u32,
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
    for kind in KINDS {
        let Some(ours) = before.shared.get(&kind) else { continue };
        let theirs = next.shared.get(&kind);
        let sequence = theirs.map_or(0, |entry| entry.sequence);
        // (Without a time zone or personalities of the setup's, a computer has its own.)
        let apart = forked(&before.shared_outcomes, outcomes, kind, sequence.min(ours.sequence))
            || sequence == 0 && matches!(kind, SharedKind::SetupTimeZone | SharedKind::SetupPersonalities);
        if ours.sequence <= sequence || apart {
            if (apart || ours.sequence == sequence) && theirs.is_none_or(|theirs| theirs.value != ours.value) {
                eprintln!("A setting was changed here and on the new main computer: the main one's stays ({})", json!(kind));
            }
            if apart && kind == SharedKind::QueueLabels {
                let (there, removed) = (fields(files, next, kind)?, theirs.map_or(&Value::Null, |theirs| &theirs.value["removed"]));
                for (id, label) in fields(files, before, kind)? {
                    let gone = removed.as_array().is_some_and(|removed| removed.contains(&json!(id)));
                    if !gone && !there.contains_key(&id) && !there.values().any(|other| other["name"] == label["name"]) {
                        untold.kinds.entry(kind).or_default().insert(id, Change { was: fingerprint(&Value::Null), now: label });
                    }
                }
            }
            continue;
        }
        let (was, now) = (fields(files, next, kind)?, fields(files, before, kind)?);
        for key in was.keys().chain(now.keys().filter(|key| !was.contains_key(*key))) {
            let change = Change { was: fingerprint(at(&was, key)), now: at(&now, key).clone() };
            // (An edit takes nothing out, and adds no personality.)
            let sent = !edited(kind) || !change.now.is_null()
                && (was.contains_key(key) || !matches!(kind, SharedKind::SetupNames | SharedKind::SetupPersonalities));
            if sent && fingerprint(&change.now) != change.was {
                untold.kinds.entry(kind).or_default().insert(key.clone(), change);
            }
        }
    }
    if untold.kinds.is_empty() {
        next.extra.shift_remove(FIELD);
    } else {
        next.extra.insert(FIELD.into(), json!(untold));
    }
    Ok(())
}

impl Owner {
    /// Asks the main for what was changed here without it. When to do so again.
    pub(super) async fn tell_changed_alone(&mut self) -> Result<Option<Instant>, Error> {
        let Some(kept) = self.link.extra.get(FIELD) else { return Ok(None) };
        let setup = self.link.setup()?;
        let mut untold = serde_json::from_value::<Untold>(kept.clone()).ok().filter(|kept| kept.setup == setup.position.id && lease::wall().saturating_sub(kept.since) < KEPT)
            .unwrap_or(Untold { setup: setup.position.id.clone(), since: 0, kinds: BTreeMap::new() });
        let ended = untold.kinds.is_empty();
        let here = setup.role == Role::Primary;
        // (What it started from says nothing of what it changed since: its own copy does.)
        let there = if here { self.can_write().is_ok() } else { self.main_available() && document::cached(&self.link, Kind::SetupShared).is_some() };
        if !there && !ended {
            return Ok(Some(self.looks_again()));
        }
        if let Some(next) = self.changed_alone.next.filter(|next| !ended && *next > Instant::now()) {
            return Ok(Some(next));
        }
        let count = |untold: &Untold| untold.kinds.values().map(BTreeMap::len).sum::<usize>();
        let before = count(&untold);
        let mut present = BTreeMap::new();
        for (kind, changes) in &mut untold.kinds {
            let fields = fields(&self.files, &self.link, *kind)?;
            changes.retain(|key, change| {
                let now = at(&fields, key);
                let kept = *now != change.now && fingerprint(now) == change.was;
                if *now != change.now && !kept {
                    eprintln!("A setting was changed here and on the new main computer: the main one's stays ({}, {key})", json!(kind));
                }
                kept
            });
            present.insert(*kind, fields);
        }
        untold.kinds.retain(|_, changes| !changes.is_empty());
        if count(&untold) != before {
            self.changed_alone.times = 0;
        }
        if self.changed_alone.times >= TRIES {
            eprintln!("The main computer didn't take {} settings that were changed here.", count(&untold));
            untold.kinds.clear();
        }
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
        // (One the main refuses takes those sent with it along: the next times each goes by itself.)
        let alone = self.changed_alone.times > 0;
        let next = Instant::now() + AGAIN * (1 << self.changed_alone.times);
        self.changed_alone = Asked { next: Some(next), times: self.changed_alone.times + 1 };
        for (kind, changes) in untold.kinds {
            let changes: Fields = changes.into_iter().take(64).map(|(key, change)| (key, change.now)).collect();
            let each = if alone && edited(kind) { changes.into_iter().map(|change| Fields::from_iter([change])).collect() } else { vec![changes] };
            for changes in each {
                if let Err(error) = self.change_again(kind, &present[&kind], changes).await {
                    eprintln!("telling the main computer a setting that was changed here ({}): {error}", json!(kind));
                }
            }
        }
        Ok(Some(next))
    }

    /// The same as when it's changed here now. Its copy says whether the main took it.
    async fn change_again(&mut self, kind: SharedKind, present: &Fields, changes: Fields) -> Result<(), Error> {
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
                for (star, starred) in changes.iter().take(16) {
                    let Ok(star) = serde_json::from_str(star) else { continue };
                    self.ask_model_star(model_stars::Change::here(star, !starred.is_null()), reply()).await;
                }
            }
            SharedKind::SetupSubagents => self.change_subagents(json!(present), json!(all(changes)), reply()).await,
            SharedKind::SetupInstructions => {
                if let Ok(kept) = serde_json::from_value::<SetupInstructions>(json!(changes)) {
                    self.instructions(kept.text, reply()).await;
                }
            }
            SharedKind::SetupQueueUse => {
                if let Some(enabled) = changes.get("enabled").and_then(Value::as_bool) {
                    self.queue_use(enabled, reply()).await;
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
                    "ref": target, "operation": fingerprint(&json!([kind, view["revision"], changes])), "baseRevision": view["revision"], "fields": changes,
                }))?;
                let mut outgoing = edits::Outgoing::stage(&self.files, &self.link, &self.own()?.public.clone(), edit, edits::Submitter::Computer)?;
                self.deliver_edit(&mut outgoing).await?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "changed_alone_tests.rs"]
mod tests;
