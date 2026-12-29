//! A source's departure and a destination's activation survive either
//! resident stopping between journal, ownership, and receipt writes.

use std::{collections::BTreeSet, io, path::Path};

use kuvo_store::{files, locks::try_file_lock};
use serde_json::{Value, json};
use crate::setup_lists::Reader;
use kuvo_engine::{Engine, ProjectTrip};
use std::{collections::BTreeMap, time::Duration};
use tokio::{sync::watch, time::Instant};
use super::{AgentMoves, wake_folder};

use super::{
    Activation, DEPARTED_FOR, DEPARTURE, Departure, Journal, Kind, Role, Stage, departures, journal_file,
    journals,
    receipt::{Decided, Decision, Receipts},
};
use crate::reach::Millis;

/// A worker owns the journal only until the conversations can be packed. The move loop
/// remains available for peer messages, cancellations and unrelated transfers throughout.
pub(super) async fn prepare(
    reader: &Reader,
    engine: &Engine,
    agents: &AgentMoves,
    row: &mut Journal,
    trip: ProjectTrip,
    mut cancel: watch::Receiver<bool>,
) -> io::Result<()> {
    let run = reader.run.as_ref();
    if row.cancelled(run) || *cancel.borrow() { return Err(stayed()); }
    let places = engine.project_places().ok_or(io::ErrorKind::WouldBlock)?;
    let runs = agents.carrying.runs();
    let sessions = &agents.sessions;
    let send = |last| places.trips().send(&trip, last);
    if row.extra["phase"] == "copying" {
        let result = tokio::select! {
            _ = cancel.changed() => return Err(stayed()),
            result = send(false) => result,
        };
        result?;
        if testing("copying") {
            let _ = cancel.changed().await;
            return Err(stayed());
        }
        if row.cancelled(run) { return Err(stayed()); }
        // Finish settling any Stop and Hold admitted before the reservation.
        row.extra.insert("queueSettled".into(), true.into());
        row.extra.insert("progressAt".into(), reader.now().into());
        row.set_phase(run, "step")?;
    }
    if row.extra["phase"] == "step" {
        sessions.settle_writes(&row.sessions).await?;
        // An account may have signed out while
        // the folder travelled. Check under the fence before pausing even one turn.
        let accepts = kuvo_wire::keys::decode_exact(&trip.peer)
            .is_some_and(|peer| reader.view().advertises(&peer, "sign-in.waits"));
        row.check_waits(agents, accepts).await?;
        for id in &trip.sessions {
            sessions.prepare(id).await.map_err(|error| row.session_error(id, error))?;
        }
        if agents.carrying.families(&trip.sessions).await? != row.sessions {
            return Err(io::Error::other("The sessions in this folder changed. Try the move again."));
        }
        for id in &row.sessions {
            runs.ready_to_move(id).await.map_err(|error| row.session_error(id, error))?;
        }
        let since = note_turns(reader, agents, row, 120_000)?;
        wake_folder::hold_trip(run, row)?;
        if testing("step") {
            let _ = cancel.changed().await;
            return Err(stayed());
        }
        let now = row.extra["progressAt"].as_i64().ok_or(io::ErrorKind::InvalidData)?;
        let check = || {
            let view = reader.view();
            let heard = view.announced.get(&trip.peer).and_then(|entry| entry.heard);
            if *cancel.borrow() || run.join("moves").join(format!("{}.cancel", trip.id)).exists()
                || reader.now().saturating_sub(now) > 600_000
                || !view.relay_connected || view.reach.peer_is_away(&trip.peer, heard, reader.now())
            {
                return Err(stayed());
            }
            Ok(())
        };
        pause(agents, row, since, reader.now(), &cancel, check).await?;
        if testing("cut") {
            let _ = cancel.changed().await;
            return Err(stayed());
        }
        reconcile(agents, row).await?;
        for id in row.sessions.clone() {
            runs.ready_to_move(&id).await.map_err(|error| row.session_error(&id, error))?;
            runs.stop_move_commands(&id, check, |command| {
                let stops = row.extra.entry("stops").or_insert_with(|| json!({}));
                if stops[&id].is_null() { stops[&id] = json!([]); }
                stops[&id].as_array_mut().ok_or(io::ErrorKind::InvalidData)?.push(command.into());
                row.save(run)
            }).await.map_err(|error| row.session_error(&id, error))?;
        }
        sessions.settle(&row.sessions).await.map_err(io::Error::other)?;
        check()?;
        row.extra.insert("progressAt".into(), reader.now().into());
        row.set_phase(run, "sending")?;
    }
    if row.cancelled(run) || *cancel.borrow() { return Err(stayed()); }
    let left = tokio::select! {
        _ = cancel.changed() => return Err(stayed()),
        result = send(true) => result?,
    };
    row.extra.insert("projectPass".into(), places.trips().sent_pass(&trip.id)?.into());
    row.extra.insert("left".into(), json!(left));
    row.extra.insert("progressAt".into(), reader.now().into());
    row.save(run)
}

/// The turn was captured on admission. Drain any writer already admitted
/// when that happened, then start the pause deadline only at the step.
fn note_turns(reader: &Reader, agents: &AgentMoves, row: &mut Journal, limit: i64) -> io::Result<Instant> {
    let mut turns = intents(row)?;
    let current = agents.carrying.runs().turns();
    let mut changed = false;
    for id in &row.sessions {
        // An already admitted start can overtake the approval snapshot.
        // Keep a missing turn for crash repair, but pause the live one.
        if let Some(turn) = current.get(id) && turns.get(id) != Some(turn) {
            turns.insert(id.clone(), turn.clone());
            changed = true;
        }
    }
    // Start observing the live turns before publishing the pause. The
    // saved deadline still bounds how long a restarted move can wait.
    let since = Instant::now();
    if row.extra.contains_key("stepUntil") && !changed { return Ok(since); }
    let limit = if cfg!(debug_assertions) && std::env::var_os("KUVO_TEST_SHORT_MOVE_STEP").is_some() {
        1_000
    } else { limit };
    row.extra.insert("turns".into(), json!(turns));
    row.extra.entry("stepUntil").or_insert_with(|| (reader.now() + limit).into());
    row.save(reader.run.as_ref())?;
    Ok(since)
}

async fn pause(
    agents: &AgentMoves, row: &Journal, since: Instant, now: Millis, cancel: &watch::Receiver<bool>,
    check: impl Fn() -> io::Result<()> + Copy,
) -> io::Result<()> {
    let runs = agents.carrying.runs();
    let until = row.extra["stepUntil"].as_i64().ok_or(io::ErrorKind::InvalidData)?;
    let deadline = Instant::now() + Duration::from_millis((until - now).clamp(0, 120_000) as u64);
    let turns = intents(row)?;
    // Drain even the losing siblings. Never abandon an in-flight cut.
    let results = futures_util::future::join_all(turns.iter().map(|(id, turn)| {
        runs.pause_for_move(id, turn, since, deadline, cancel.clone(), check)
    })).await;
    check()?;
    for (id, result) in turns.keys().zip(results) {
        result.map_err(|error| row.session_error(id, error))?;
    }
    Ok(())
}

/// A chat or bot being moved by another conversation cannot be told to
/// finish its turn. Use the same interruption and recovery as a project.
pub(super) async fn pause_conversation(
    reader: &Reader, agents: &AgentMoves, row: &mut Journal, cancel: watch::Receiver<bool>,
) -> io::Result<()> {
    let run = reader.run.as_ref();
    row.extra.insert("queueSettled".into(), true.into());
    row.save(run)?;
    agents.sessions.settle_writes(&row.sessions).await?;
    for id in &row.sessions {
        agents.carrying.runs().ready_to_move(id).await?;
    }
    let since = note_turns(reader, agents, row, 60_000)?;
    let check = || {
        if *cancel.borrow() || reader.view().peer_is_away(&row.peer, reader.now()) {
            return Err(stayed());
        }
        Ok(())
    };
    pause(agents, row, since, reader.now(), &cancel, check).await?;
    reconcile(agents, row).await?;
    row.extra.insert("pausedForMove".into(), true.into());
    row.save(run)
}

/// Hold at a durable boundary in the two-computer crash scenario.
pub(super) fn testing(phase: &str) -> bool {
    cfg!(debug_assertions) && std::env::var("KUVO_TEST_HOLD_TRIP").as_deref() == Ok(phase)
}

fn stayed() -> io::Error {
    io::Error::other("The session stayed here.")
}

fn intents(row: &Journal) -> io::Result<BTreeMap<String, String>> {
    Ok(row.extra.get("turns").cloned().map(serde_json::from_value).transpose()?.unwrap_or_default())
}

/// Only the recorded turn can continue. A successful turn, an older
/// interruption and a later turn are all left alone.
pub(super) async fn reconcile(agents: &AgentMoves, row: &Journal) -> io::Result<()> {
    for (id, turn) in intents(row)? {
        if agents.carrying.runs().cut_for_move(&id, &turn).await? {
            let waiting = row.reservation.as_ref().and_then(|r| r.waiting.get(&id));
            agents.sessions.continue_cut(&id, &turn, waiting.map(Vec::as_slice)).await?;
        }
    }
    Ok(())
}

pub(super) fn begin_activation(
    run: &Path,
    record: &mut Journal,
    at: Millis,
    last: Option<String>,
) -> io::Result<bool> {
    if record.role != Role::To
        || record.dropping
        || !record.complete
        || record.set_up_since.is_some()
        || record.sessions.is_empty() && record.kind != Some(Kind::Group)
    {
        return Ok(false);
    }
    if record.activation.is_none() {
        if record.extra.contains_key("botProof")
            || record.extra.get("trip").is_some_and(|trip| trip["home"] != true)
        {
            record.step = Some("verify".into());
        }
        record.activation = Some(Activation { at, last });
        record.save(run)?;
    }
    Ok(true)
}

/// Claim the routed ownership without lifting the prompt fence. Queue
/// restoration still runs under the activation journal after this write.
pub(super) fn claim_destination(run: &Path, record: &Journal, here: &str) -> io::Result<()> {
    let activation = record.activation.as_ref().ok_or_else(no_activation)?;
    if record.to.as_deref() != Some(here)
        || journals(run)
            .map_err(io::Error::other)?
            .iter()
            .any(|other| {
                other.id != record.id
                    && other.live()
                    && (other.reservation.is_some() || other.step.as_deref() != Some("check"))
                    && (record.covers(&other.thing)
                        || other.sessions.iter().any(|session| record.covers(session)))
            })
    {
        return Err(io::Error::other("Waiting for the accepted move ownership."));
    }
    note_owners(run, record, here, activation.at, true)
}

/// Called after held records and queues are safe to run. A lost wire reply
/// can be recovered from the immutable receipt without reopening the bundle.
pub(super) fn commit_destination(run: &Path, record: &Journal, accepted: Option<String>) -> io::Result<()> {
    let activation = record.activation.as_ref().ok_or_else(no_activation)?;
    let payloads = if record.verify_payloads {
        Some(
            record
                .payloads
                .clone()
                .ok_or_else(|| io::Error::other("The move’s file inventory is unavailable."))?,
        )
    } else {
        None
    };
    Receipts::open(run)
        .record(
            &record.id,
            &Decision {
                accepted,
                decided: Decided::Switched,
                at: activation.at,
                last: activation.last.clone(),
                peer: Some(record.peer.clone()),
                bundle: record.bundle.clone(),
                payloads,
            },
            &record.sessions,
        )
        .map_err(io::Error::other)
}

pub(super) fn retire_source(run: &Path, record: &mut Journal, at: Millis) -> io::Result<()> {
    if record.role != Role::From || !record.stage.switched() {
        return Err(io::Error::other("Ownership has not been switched"));
    }
    if record.stage != Stage::Finishing {
        record.stage = Stage::Finishing;
        record.step = Some("done".into());
        record.save(run)?;
    }
    note_owners(run, record, &record.peer, at, false)
}

pub(super) fn remove_completed(run: &Path, record: &Journal) -> io::Result<()> {
    // Remove the staged bytes first. A restart can proceed from the receipt
    // even if durable retirement of the move journal itself was interrupted.
    files::remove_tree_synced(&run.join("moves").join(&record.id))?;
    if record.extra.contains_key("trip") {
        files::remove_file_synced(&run.join("moves").join(format!("{}.cancel", record.id)))?;
    }
    files::remove_file_synced(&journal_file(run, &record.id))
}

fn note_owners(
    run: &Path,
    record: &Journal,
    key: &str,
    at: Millis,
    arrived: bool,
) -> io::Result<()> {
    write_owners(
        run,
        std::iter::once(&record.thing)
            .filter(|_| matches!(record.kind, Some(Kind::Chat | Kind::Group)))
            .chain(record.sessions.iter())
            .map(String::as_str),
        key,
        at,
        arrived,
    )
}

fn write_owners<'a>(
    run: &Path,
    ids: impl IntoIterator<Item = &'a str>,
    key: &str,
    at: Millis,
    arrived: bool,
) -> io::Result<()> {
    let root = run.join("moves");
    files::create_private_dirs(&root)?;
    // (One task moves conversations, so nobody's waited for.)
    let _lock = try_file_lock(&root.join(".departures-edit.lock"))?;
    let arrived = arrived.then_some(true);
    let mut rows = departures(run).map_err(io::Error::other)?;
    let mut changed = BTreeSet::new();
    let mut add = Vec::new();
    for id in ids {
        if !rows.iter().any(|row| {
            row.session == id
                && row.key == key
                && row.arrived == arrived
                && row.queue.is_none()
        }) && changed.insert(id)
        {
            add.push(Departure {
                session: id.into(),
                key: key.into(),
                at,
                arrived,
                queue: None,
            });
        }
    }
    if add.is_empty() {
        return Ok(());
    }
    rows.retain(|row| !changed.contains(row.session.as_str()) && at.saturating_sub(row.at) < DEPARTED_FOR);
    rows.extend(add);
    let encoded = rows
        .into_iter()
        .map(|row| {
            let Value::Object(fields) = serde_json::to_value(row)? else {
                unreachable!("a departure serializes to an object");
            };
            Ok(DEPARTURE.encode(fields))
        })
        .collect::<Result<Vec<_>, serde_json::Error>>()?;
    files::write_atomic_through(
        &root.join("moved.json"),
        &serde_json::to_vec(&encoded)?,
        run,
    )
}

fn no_activation() -> io::Error {
    io::Error::other("The move has no durable activation")
}

impl Journal {
    pub(super) fn covers(&self, id: &str) -> bool {
        self.thing == id || self.sessions.iter().any(|session| session == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_conversations_went_is_forgotten_a_month_later_and_their_decisions_a_year_later() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let day: Millis = 24 * 3_600_000;
        let went = |id: &str, at| write_owners(&run, [id], "other", at * day, false).unwrap();
        let known = || departures(&run).unwrap().into_iter().map(|row| row.session).collect::<Vec<_>>();
        went("ses_a", 100);
        went("ses_b", 129);
        assert_eq!(known(), ["ses_a", "ses_b"]);
        went("ses_c", 131);
        assert_eq!(known(), ["ses_b", "ses_c"]);

        let decided = |id: &str| Receipts::open(&run).record(id, &Decision {
            accepted: None,
            decided: Decided::Switched, at: 1, last: None, peer: None, bundle: Default::default(), payloads: None,
        }, &["ses_a".into()]).unwrap();
        let of = |folder: &str, id: &str| run.join("moves").join(folder).join(format!("{id}.json"));
        for (id, days) in [("mov_old", 366), ("mov_later", 364)] {
            decided(id);
            for folder in ["decisions", "decision-hints"] {
                let at = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 24 * 3600);
                std::fs::File::options().write(true).open(of(folder, id)).unwrap().set_modified(at).unwrap();
            }
        }
        decided("mov_new");
        for folder in ["decisions", "decision-hints"] {
            assert_eq!(["mov_old", "mov_later", "mov_new"].map(|id| of(folder, id).exists()), [false, true, true]);
        }
    }
}
