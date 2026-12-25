//! A round of wake-ups and watches, as `kuvo-wake fire` sends them: each due wake-up to its
//! conversation (a repeating one comes back at its next time, on your clock), what changed in a
//! watch's check, and the folders of conversations that ended, were archived or are a subagent's
//! settled. One round at a time for each root, kept apart by the same `.firing` folder
//! `kuvo-wake` and Cancel use.

use std::{
    collections::BTreeSet,
    fs, io,
    path::Path,
    time::{Duration, SystemTime},
};

use kuvo_engine::{Unreachable, WakeDelivered, WakeEngine};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use kuvo_store::{files, locks::OwnedLock};

use super::{
    check::{self, Fence, Reading},
    clock,
    folder::{self, Kind, Roots, WakeName, names, text},
    inbox,
};

/// What a round needs of the engine; `WakeEngine` in the resident, a stand-in in tests.
pub(crate) trait Reach: Sync {
    async fn session(&self, id: &str) -> Result<Option<Value>, Unreachable>;
    async fn stopped(&self, session: &str) -> bool;
    async fn waits_occurrence(&self, session: &str, occurrence: &str) -> Result<bool, Unreachable>;
    async fn deliver_watch(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>, observation: Option<&WatchObservation>) -> Result<WakeDelivered, Unreachable> {
        let _ = observation;
        self.deliver(session, occurrence, note, summary).await
    }
    async fn deliver(
        &self,
        session: &str,
        occurrence: &str,
        note: &str,
        summary: Option<&str>,
    ) -> Result<WakeDelivered, Unreachable>;
}

impl Reach for WakeEngine {
    async fn deliver_watch(&self, session: &str, occurrence: &str, note: &str, summary: Option<&str>, observation: Option<&WatchObservation>) -> Result<WakeDelivered, Unreachable> {
        if let Some(result) = observation {
            self.deliver_watch_result(session, occurrence, note, summary, &result.check, &result.output, result.after).await
        } else {
            Reach::deliver(self, session, occurrence, note, summary).await
        }
    }
    async fn session(&self, id: &str) -> Result<Option<Value>, Unreachable> {
        WakeEngine::session(self, id).await
    }
    async fn stopped(&self, session: &str) -> bool {
        WakeEngine::stopped(self, session).await
    }
    async fn waits_occurrence(&self, session: &str, occurrence: &str) -> Result<bool, Unreachable> {
        WakeEngine::waits_occurrence(self, session, occurrence).await
    }
    async fn deliver(
        &self,
        session: &str,
        occurrence: &str,
        note: &str,
        summary: Option<&str>,
    ) -> Result<WakeDelivered, Unreachable> {
        // (Those that waited for the person gather for nothing: they're here now.)
        if note.starts_with("Your watch (") && note.contains(" is paused:") || kuvo_store::at_computer::waited_for_return(occurrence) {
            WakeEngine::deliver(self, session, occurrence, note, summary).await
        } else {
            WakeEngine::deliver_routine(self, session, occurrence, note, summary).await
        }
    }
}

pub use kuvo_store::now_secs as now;

/// How late a wake-up due at `due` (seconds since 1970, as its name keeps it) started now.
fn late_ms(due: f64, now_ms: i64) -> Option<u64> {
    let due_ms = (due * 1000.0).round();
    (due_ms.is_finite() && due_ms >= 0.0).then(|| {
        let due_ms = due_ms as i64;
        u64::try_from(now_ms.saturating_sub(due_ms)).unwrap_or(0)
    })
}

/// Client changes and rounds use the same owner-marked lock, recoverable as soon as
/// the previous resident exits, not after a stale clock timeout.
pub(crate) async fn lock(folder: &Path, name: &str, deadline: Duration) -> io::Result<OwnedLock> {
    let root = folder.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let path = root.join(name);
    let until = tokio::time::Instant::now() + deadline;
    loop {
        match OwnedLock::acquire(&path, Duration::ZERO) {
            Ok(lock) => return Ok(lock),
            Err(error) if tokio::time::Instant::now() >= until => return Err(error),
            Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
}

/// When the next wake-up waits to go: the earliest of every folder not held, past a retry's wait.
pub fn next_wake(roots: &Roots) -> Option<f64> {
    let mut soonest: Option<f64> = None;
    for (_, folder) in roots.folders() {
        if folder.join("paused").exists() || !folder.join("session").exists() {
            continue;
        }
        let retry = retry_at(&folder).unwrap_or(0) as f64;
        if inbox::pending(&folder) {
            let at = (now() as f64).max(retry);
            soonest = Some(soonest.map_or(at, |current| current.min(at)));
        }
        for name in names(&folder.join("wakes")) {
            let Some(wake) = WakeName::parse(&name) else {
                continue;
            };
            if super::back::waits(&name) {
                continue;
            }
            let at = wake.due.max(retry);
            soonest = Some(soonest.map_or(at, |soonest: f64| soonest.min(at)));
        }
    }
    soonest
}

fn retry_at(folder: &Path) -> Option<i64> {
    text(&folder.join(".retry"))
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// Whether a round now has anything for the coding agents' conversations: a wake-up due, or a
/// watch, in a folder that's neither held nor waiting to try again. (One an earlier box kept for
/// its engine's conversation is OpenCode's, reached as the agents' too.)
pub fn wanted_by(roots: &Roots, now: i64) -> bool {
    for (_, folder) in roots.folders() {
        if folder.join("paused").exists() || !folder.join("session").exists() {
            continue;
        }
        if retry_at(&folder).is_some_and(|at| at > now) {
            continue;
        }
        let due = inbox::pending(&folder) || !names(&folder.join("watches")).is_empty()
            || names(&folder.join("wakes"))
                .iter()
                .filter_map(|name| WakeName::parse(name))
                .any(|wake| wake.due <= now as f64);
        if due {
            return true;
        }
    }
    false
}

#[derive(Deserialize, Serialize)]
struct Completion {
    name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next: Option<String>,
    /// If a previous occurrence was still waiting, this occurrence was coalesced with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery_session: Option<String>,
    /// When the occurrence sent was kept (ms, its file's time): what a lead hears of the session
    /// asks whether it was scheduled within a request (`work::watch::held::wakes_sent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    made: Option<u64>,
}

fn recorded_completion(folder: &Path, wake: &WakeName) -> io::Result<Option<Completion>> {
    if !folder::letters(&wake.letters) {
        return Ok(None);
    }
    let path = folder.join(".occurrences").join(&wake.letters);
    let Some(bytes) = files::read(&path)? else { return Ok(None) };
    let saved: Completion = serde_json::from_slice(&bytes)?;
    let previous = WakeName::parse(&saved.name)
        .filter(|previous| previous.letters == wake.letters)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Invalid completed wake-up"))?;
    if let Some(next) = &saved.next {
        if !WakeName::parse(next).is_some_and(|next| next.letters == wake.letters && next.due > previous.due)
            || !next.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'@' | b'-'))
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid next wake-up"));
        }
    }
    files::sync_file_through(&path, folder.parent().unwrap_or(folder))?;
    Ok(Some(saved))
}

fn completion(folder: &Path, wake: &WakeName) -> io::Result<Option<Completion>> {
    Ok(recorded_completion(folder, wake)?.filter(|saved| {
        WakeName::parse(&saved.name).is_some_and(|previous| previous.due >= wake.due)
    }))
}

pub(super) fn completed(folder: &Path, wake: &WakeName) -> io::Result<bool> {
    Ok(completion(folder, wake)?.is_some())
}

/// Pin the original recipient before first handoff. If the schedule subsequently
/// moves to its parent, an interrupted delivery still settles against that recipient.
pub(super) fn delivery_session(folder: &Path, wake: &WakeName, session: &str) -> io::Result<String> {
    let file = folder.join(".delivering").join(&wake.name);
    if let Some(bytes) = files::read(&file)? {
        let saved = String::from_utf8(bytes).map_err(io::Error::other)?;
        if !folder::folder_name(&saved) { return Err(io::ErrorKind::InvalidData.into()) }
        files::sync_file_through(&file, folder.parent().unwrap_or(folder))?;
        return Ok(saved);
    }
    if !folder::folder_name(session) { return Err(io::ErrorKind::InvalidData.into()) }
    files::write_atomic_through(&file, session.as_bytes(), folder)?;
    Ok(session.to_owned())
}

/// A stage may be the only surviving copy of an occurrence whose completion was
/// recorded just before its next name was published. Restore that next name, not
/// the already accepted occurrence.
pub(super) fn recover_promoted(folder: &Path, wake: &WakeName, note: &[u8]) -> io::Result<bool> {
    let Some(saved) = completion(folder, wake)? else { return Ok(false) };
    if saved.name == wake.name && let Some(next) = saved.next {
        let destination = folder.join("wakes").join(next);
        if destination.try_exists()? {
            files::sync_file_through(&destination, folder.parent().unwrap_or(folder))?;
        } else {
            files::write_atomic_through(&destination, note, folder)?;
        }
    }
    Ok(true)
}

fn retire_occurrence(folder: &Path, wake: &WakeName, saved: &Completion) -> io::Result<()> {
    let path = folder.join("wakes").join(&wake.name);
    if saved.name != wake.name {
        // A later occurrence is already committed. This is a resurrected old name.
        return files::remove_file_synced(&path);
    }
    match &saved.next {
        Some(next) => {
            let destination = folder.join("wakes").join(next);
            if destination.try_exists()? {
                files::sync_file_through(&destination, folder.parent().unwrap_or(folder))?;
                files::remove_file_synced(&path)
            } else {
                files::replace_synced(&path, &destination)
            }
        }
        None => {
            files::remove_file_synced(&path)?;
            if folder::letters(&wake.letters) {
                files::remove_file_synced(&folder.join("summaries").join(&wake.letters))?;
            }
            Ok(())
        }
    }
}

/// The stable occurrence name is also the engine's delivery key. Keep its completion and
/// exact next time before moving/removing the schedule, so retry cannot advance it twice.
pub(super) fn complete(folder: &Path, wake: &WakeName, next: Option<String>, delivery: Option<String>, delivery_session: Option<String>) -> io::Result<()> {
    let made = fs::metadata(folder.join("wakes").join(&wake.name)).and_then(|file| file.modified()).ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|at| at.as_millis() as u64);
    let saved = Completion { name: wake.name.clone(), next, delivery, delivery_session, made };
    if folder::letters(&wake.letters) {
        files::write_atomic_through(&folder.join(".occurrences").join(&wake.letters), &serde_json::to_vec(&saved)?, folder)?;
    }
    retire_occurrence(folder, wake, &saved)?;
    files::remove_file_synced(&folder.join(".delivering").join(&wake.name))
}

fn archived(session: &Value) -> bool {
    session["metadata"]["kuvo.archived"] == Value::Bool(true)
        || session["time"]["archived"].is_number()
}

/// How long a round waits for a change that's being saved in these folders, such as a bot's delete.
const BUSY: Duration = Duration::from_secs(2);

/// How a folder stands once its conversation is looked at: it goes on, or not this round (gone to
/// the trash, held as archived, or handed to the conversation that started it).
enum Settled {
    GoOn,
    Stop,
}

pub(crate) struct Round<'a, R: Reach> {
    pub roots: &'a Roots,
    pub reach: &'a R,
    pub now: i64,
}

impl<R: Reach> Round<'_, R> {
    /// A delete cannot commit while its bot is unreadable. Keep that bot's work
    /// pending too, including older schedules in its conversation's own folder.
    /// Check again each pass so a repaired bot can resume without a restart.
    fn held_schedules(&self) -> BTreeSet<String> {
        use crate::bots::here::{BotHere, bot_id};

        let bots = &self.roots.bots;
        let mut held = self.roots.held.clone();
        for id in names(bots) {
            if bot_id(&id) && BotHere::read(bots, &id).is_none() {
                let session = text(&bots.join(&id).join("session"));
                if !session.trim().is_empty() {
                    held.insert(session.trim().to_owned());
                }
                held.insert(id);
            }
        }
        held
    }

    /// Each due wake-up sent, root by root; then each root's watches, apart, so a slow check
    /// never holds a wake-up up. False where something else had a folder all along: what's due in
    /// it didn't go, and is soon to be tried again.
    pub async fn wakes(&self) -> bool {
        let _step = kuvo_telemetry::steps::step("kuvo_work::wakes::fire::wakes");
        // An interrupted restore must finish before its records can fire.
        if self
            .roots
            .run
            .parent()
            .is_some_and(|home| home.join("backup/restoring").exists())
        {
            return true;
        }
        expire_trash(&self.roots.trash);
        let held = self.held_schedules();
        let mut whole = true;
        for (root, kind) in [
            (&self.roots.bots, Kind::Bot),
            (&self.roots.sessions, Kind::Session),
        ] {
            if !root.is_dir() {
                continue;
            }
            // (One bot's delete has it, as another's work is due: that waits, and isn't passed over.)
            let _lock = match lock(&root.join("any"), ".firing", BUSY).await {
                Ok(lock) => lock,
                Err(error) => {
                    eprintln!("Wake-ups in {} wait for another change there: {error}", root.display());
                    whole = false;
                    continue;
                }
            };
            let deleting = crate::bots::deleting_sessions(&self.roots.run);
            for name in names(root) {
                if held.contains(&name) || deleting.contains(&name) {
                    continue;
                }
                let folder = root.join(name);
                if kind == Kind::Bot && !folder::bot_active(&folder) {
                    continue;
                }
                if folder.is_dir() {
                    self.folder(&folder, kind).await;
                }
            }
        }
        whole
    }

    async fn folder(&self, folder: &Path, kind: Kind) {
        let session = text(&folder.join("session"));
        if let Some(hold) = folder::hold(folder) {
            let moving = folder::moving(folder) || hold.trim() == "moving";
            if !moving && !session.is_empty() {
                self.settle(folder, kind, &session, true).await;
            }
            if folder.join("paused").exists() || !folder.is_dir() {
                return;
            }
        }
        if retry_at(folder).is_some_and(|at| at > self.now) {
            return;
        }
        if inbox::pending(folder) {
            let Some(root) = folder.parent() else { return };
            let Ok(_watching) = OwnedLock::acquire(&root.join(".watching"), Duration::ZERO) else { return };
            if let Err(error) = inbox::take(folder, self.now as u64) {
                eprintln!("Kuvo could not take in wake-ups: {error}");
                return;
            }
        }
        if names(&folder.join("wakes")).is_empty() && names(&folder.join("watches")).is_empty() {
            return;
        }
        if session.is_empty() {
            return;
        }
        if matches!(
            self.settle(folder, kind, &session, false).await,
            Settled::Stop
        ) {
            return;
        }
        let mut failed = false;
        for name in names(&folder.join("wakes")) {
            let path = folder.join("wakes").join(&name);
            let Some(wake) = WakeName::parse(&name) else {
                continue;
            };
            let Some(due) = wake.due_seconds() else {
                continue;
            };
            if due > self.now || !path.is_file() {
                continue;
            }
            if folder::letters(&wake.letters) {
                match inbox::cancel_requested(folder, &wake.letters) {
                    Ok(true) => {
                        // The ongoing round owns firing but not a concurrent
                        // check. Leave retirement to inbox promotion if busy.
                        if let Some(root) = folder.parent()
                            && let Ok(_watching) = OwnedLock::acquire(&root.join(".watching"), Duration::ZERO)
                        {
                            if inbox::cancel(folder, &wake.letters).is_err() { failed = true; }
                        }
                        continue;
                    }
                    Ok(false) => {}
                    Err(_) => { failed = true; continue; }
                }
            }
            match completion(folder, &wake) {
                Ok(Some(saved)) => {
                    if retire_occurrence(folder, &wake, &saved).is_err() { failed = true; }
                    continue;
                }
                Ok(None) => {}
                Err(_) => { failed = true; continue; }
            }
            let note = match files::read(&path).and_then(|bytes| bytes.map(|bytes| String::from_utf8(bytes).map_err(io::Error::other)).transpose()) {
                Ok(Some(note)) => note.trim_end_matches('\n').to_owned(),
                _ => { failed = true; continue; }
            };
            let summary = text(&folder.join("summaries").join(&wake.letters));
            let summary = summary.trim_end_matches('\n');
            let summary = (!summary.is_empty()).then_some(summary);
            let repeating = wake.repeat.is_some();
            let previous = if repeating {
                match recorded_completion(folder, &wake) {
                    Ok(saved) => saved.map(|saved| (saved.delivery.unwrap_or(saved.name), saved.delivery_session.unwrap_or_else(|| session.clone()))),
                    Err(_) => { failed = true; continue; }
                }
            } else { None };
            let delivery = match previous {
                Some((previous, recipient)) => match self.reach.waits_occurrence(&recipient, &previous).await {
                    Ok(true) => Some((previous, recipient)),
                    Ok(false) => None,
                    Err(_) => { failed = true; continue; }
                },
                None => None,
            };
            let waits = delivery.is_some();
            if !waits {
                kuvo_telemetry::origins::mark(&session, kuvo_telemetry::catalog::StartedBy::WakeUp);
            }
            if folder::letters(&wake.letters) && !matches!(inbox::cancel_requested(folder, &wake.letters), Ok(false)) {
                failed = true;
                continue;
            }
            let recipient = match &delivery {
                Some((_, recipient)) => recipient.clone(),
                None => match delivery_session(folder, &wake, &session) {
                    Ok(recipient) => recipient,
                    Err(_) => { failed = true; continue; }
                },
            };
            let went = waits || self.reach.deliver(&recipient, &wake.name, &note, summary).await.is_ok();
            let kind = if wake.every().is_some() {
                kuvo_telemetry::catalog::RoutineKind::Repeating
            } else {
                kuvo_telemetry::catalog::RoutineKind::OneOff
            };
            if !went {
                kuvo_telemetry::routines::undelivered(kind);
                failed = true;
                continue;
            }
            if !waits {
                let late = late_ms(wake.due, kuvo_store::now_ms());
                kuvo_telemetry::routines::started(&session, kind, late);
            }
            let next = wake
                .repeat
                .as_deref()
                .filter(|repeat| clock::repeats(repeat.split('@').next().unwrap_or_default()))
                .map(|repeat| {
                    let zone = clock::zone_of(folder);
                    let repeat = clock::kept(&zone, due, repeat);
                    let at = clock::next(&zone, due, &repeat, self.now);
                    format!("{at}-{}-{repeat}", wake.letters)
                });
            if let Err(error) = complete(folder, &wake, next, delivery.map(|(name, _)| name), Some(recipient)) {
                eprintln!("Kuvo could not settle wake-up {}: {error}", wake.name);
                failed = true;
            }
        }
        if failed {
            let waited: i64 = text(&folder.join(".retry"))
                .split_whitespace()
                .nth(1)
                .and_then(|wait| wait.parse().ok())
                .unwrap_or(30);
            let wait = (waited * 2).min(1_800);
            let _ = fs::write(
                folder.join(".retry"),
                format!("{} {wait}\n", self.now + wait),
            );
        } else {
            let _ = fs::remove_file(folder.join(".retry"));
        }
    }

    /// A conversation's own folder as its engine has the conversation now: one that's gone goes
    /// to the trash rather than being tried for ever; one archived is held as archiving holds it;
    /// a subagent's goes to the conversation that started it; and it works where its conversation
    /// does. A bot's folder always goes on. `held`: only looked at, as a held one is let go once
    /// its conversation is gone or (held as archived) back.
    async fn settle(&self, folder: &Path, kind: Kind, session: &str, held: bool) -> Settled {
        if kind == Kind::Bot {
            return if held { Settled::Stop } else { Settled::GoOn };
        }
        let found = match self.reach.session(session).await {
            Ok(found) => found,
            Err(_) => return if held { Settled::Stop } else { Settled::GoOn },
        };
        let Some(found) = found else {
            let trash = self.roots.trash.clone();
            if fs::create_dir_all(&trash).is_ok() {
                let _ = fs::rename(folder, trash.join(format!("wakes-{session}-{}", self.now)));
            }
            return Settled::Stop;
        };
        if held {
            if folder::hold(folder).as_deref() == Some("archived") && !archived(&found) {
                let _ = fs::remove_file(folder.join("paused"));
            }
            return Settled::Stop;
        }
        if archived(&found) {
            let _ = fs::write(folder.join("paused"), "archived");
            return Settled::Stop;
        }
        if let Some(directory) = found["location"]["directory"].as_str()
            && !directory.is_empty()
            && directory != text(&folder.join("directory"))
        {
            let _ = fs::write(folder.join("directory"), directory);
        }
        let Some(parent) = found["parentID"]
            .as_str()
            .filter(|id| folder::session_id(id))
        else {
            return Settled::GoOn;
        };
        self.hand_to(folder, parent);
        Settled::Stop
    }

    /// A subagent's wake-ups and watches handed to the conversation that started it (its bot's
    /// folder, if it's a bot's).
    fn hand_to(&self, folder: &Path, parent: &str) {
        let to = names(&self.roots.bots)
            .into_iter()
            .map(|id| self.roots.bots.join(id))
            .find(|bot| text(&bot.join("session")) == parent)
            .unwrap_or_else(|| self.roots.sessions.join(parent));
        let hand = (|| -> io::Result<()> {
            let from_root = folder.parent().ok_or(io::ErrorKind::InvalidInput)?;
            let to_root = to.parent().ok_or(io::ErrorKind::InvalidInput)?;
            // The current round already owns its root's firing lock.
            let _other_firing = (from_root != to_root)
                .then(|| OwnedLock::acquire(&to_root.join(".firing"), Duration::ZERO)).transpose()?;
            let _from_watches = OwnedLock::acquire(&from_root.join(".watching"), Duration::ZERO)?;
            let _to_watches = (from_root != to_root)
                .then(|| OwnedLock::acquire(&to_root.join(".watching"), Duration::ZERO)).transpose()?;
            match files::read(&to.join("session"))? {
                Some(saved) if String::from_utf8_lossy(&saved).trim() == parent => {},
                Some(_) => return Err(io::Error::other("The parent's wake-up folder names another conversation")),
                None => {
                    if files::read(&to.join("directory"))?.is_none() {
                        files::write_atomic_through(&to.join("directory"), &files::read(&folder.join("directory"))?.unwrap_or_default(), to_root)?;
                    }
                    if let Some(via) = files::read(&folder.join("via"))? {
                        files::write_atomic_through(&to.join("via"), &via, to_root)?;
                    }
                    files::write_atomic_through(&to.join("session"), parent.as_bytes(), to_root)?;
                }
            }
            // Copy receipts before names. A newer receipt on the parent is proof
            // that a prior partial handover already carried that occurrence.
            for part in [".cancelled", ".occurrences", ".delivering"] {
                for name in folder::names_checked(&folder.join(part))? {
                    let from = folder.join(part).join(&name);
                    let into = to.join(part).join(&name);
                    let bytes = files::read(&from)?.ok_or(io::ErrorKind::NotFound)?;
                    match files::read(&into)? {
                        Some(prior) if prior == bytes => files::sync_file_through(&into, to.parent().unwrap_or(&to))?,
                        Some(prior) if part == ".occurrences" => {
                            let source: Completion = serde_json::from_slice(&bytes)?;
                            let target: Completion = serde_json::from_slice(&prior)?;
                            let source = WakeName::parse(&source.name).ok_or(io::ErrorKind::InvalidData)?;
                            let target = WakeName::parse(&target.name).ok_or(io::ErrorKind::InvalidData)?;
                            if source.letters != target.letters || target.due < source.due {
                                return Err(io::Error::other("Conflicting wake-up receipts"));
                            }
                            files::sync_file_through(&into, to.parent().unwrap_or(&to))?;
                        }
                        Some(_) => return Err(io::Error::other("A wake-up ID is already kept by the parent")),
                        None => files::write_atomic_through(&into, &bytes, &to)?,
                    }
                }
            }
            for part in ["summaries", "wakes"] {
                for name in folder::names_checked(&folder.join(part))? {
                    let from = folder.join(part).join(&name);
                    let into = to.join(part).join(&name);
                    let bytes = files::read(&from)?.ok_or(io::ErrorKind::NotFound)?;
                    if part == "wakes" && let Some(wake) = WakeName::parse(&name) {
                        if folder::letters(&wake.letters) && inbox::cancelled(&to, &wake.letters)?
                            || recover_promoted(&to, &wake, &bytes)?
                        {
                            files::remove_file_synced(&from)?;
                            continue;
                        }
                    }
                    match files::read(&into)? {
                        Some(prior) if prior == bytes => files::sync_file_through(&into, to.parent().unwrap_or(&to))?,
                        Some(_) => return Err(io::Error::other("A wake-up ID is already kept by the parent")),
                        None => files::write_atomic_through(&into, &bytes, &to)?,
                    }
                    files::remove_file_synced(&from)?;
                }
            }
            for name in folder::names_checked(&folder.join("watches"))? {
                let from = folder.join("watches").join(&name);
                let into = to.join("watches").join(&name);
                if inbox::cancelled(&to, &name)? {
                    files::remove_tree_synced(&from)?;
                    continue;
                }
                if into.try_exists()? {
                    for field in ["every", "check", "note", "summary"] {
                        if files::read(&from.join(field))? != files::read(&into.join(field))? {
                            return Err(io::Error::other("A watch ID is already kept by the parent"));
                        }
                    }
                    files::sync_tree(&into, &to)?;
                    files::remove_tree_synced(&from)?;
                } else {
                    files::create_private_dirs(&to.join("watches"))?;
                    files::sync_folder_through(&to.join("watches"), &to)?;
                    files::sync_tree(&from, folder)?;
                    files::replace_synced(&from, &into)?;
                }
            }
            if inbox::pending(folder) {
                // New commands remain at their source for the next round.
                return Ok(());
            }
            files::remove_tree_synced(folder)
        })();
        if let Err(error) = hand {
            eprintln!("Kuvo could not hand wake-ups to {parent}: {error}");
        }
    }

    /// Each root's watches that are due, one round of them at a time: what changed wakes its
    /// conversation with what its check prints now; one that can't go is told at the next check.
    pub async fn watches(&self, fence: &Fence, env: &kuvo_os::platform::Environment) {
        let held = self.held_schedules();
        for (root, kind) in [
            (&self.roots.bots, Kind::Bot),
            (&self.roots.sessions, Kind::Session),
        ] {
            if !root.is_dir() {
                continue;
            }
            let Ok(_lock) = OwnedLock::acquire(&root.join(".watching"), Duration::ZERO)
            else {
                continue;
            };
            let deleting = crate::bots::deleting_sessions(&self.roots.run);
            for name in names(root) {
                if held.contains(&name) || deleting.contains(&name) {
                    continue;
                }
                let folder = root.join(name);
                if kind == Kind::Bot && !folder::bot_active(&folder) {
                    continue;
                }
                if folder.join("paused").exists() || !folder.join("watches").is_dir() {
                    continue;
                }
                let session = text(&folder.join("session"));
                if session.is_empty() {
                    continue;
                }
                if kind == Kind::Session
                    && matches!(self.reach.session(&session).await, Ok(Some(found)) if archived(&found))
                {
                    continue;
                }
                if self.reach.stopped(&session).await {
                    continue;
                }
                kuvo_os::process::wait_for_background_memory().await;
                let changed = {
                    let (folder, fence, env, now) =
                        (folder.clone(), fence.clone(), env.clone(), self.now);
                    tokio::task::spawn_blocking(move || checks(&folder, now, &fence, &env))
                        .await
                        .unwrap_or_default()
                };
                for letters in changed {
                    let watch = folder.join("watches").join(&letters);
                    let Ok(Some(mut pending)) = pending_watch(&watch) else { continue };
                    if !matches!(inbox::cancel_requested(&folder, &letters), Ok(false))
                        || project_pending(&watch, &pending).is_err()
                    {
                        continue;
                    }
                    if pending.delivery_session.is_none() {
                        pending.delivery_session = Some(session.clone());
                        let saved = serde_json::to_vec(&pending).map_err(io::Error::other)
                            .and_then(|bytes| files::write_atomic_through(&watch.join("pending-v1.json"), &bytes, &watch));
                        if saved.is_err() { continue; }
                    }
                    let recipient = pending.delivery_session.as_deref().unwrap_or(&session);
                    let summary = text(&watch.join("summary"));
                    let summary = summary.trim_end_matches('\n');
                    kuvo_telemetry::origins::mark(&session, kuvo_telemetry::catalog::StartedBy::WakeUp);
                    let went = self
                        .reach
                        .deliver_watch(
                            recipient,
                            &format!("watch:{letters}:{}", pending.id),
                            pending.message.trim_end_matches('\n'),
                            (!summary.is_empty()).then_some(summary),
                            pending.observation.as_ref(),
                        )
                        .await
                        .is_ok();
                    let kind = kuvo_telemetry::catalog::RoutineKind::Watch;
                    if went {
                        if let Err(error) = delivered(&watch, &pending) {
                            eprintln!("Kuvo could not settle watch {letters}: {error}");
                            continue;
                        }
                        kuvo_telemetry::routines::started(&session, kind, None);
                    } else {
                        kuvo_telemetry::routines::undelivered(kind);
                    }
                }
            }
        }
    }
}

/// A confirmed change has one occurrence ID, reading, words and next check.
#[derive(Deserialize, Serialize)]
pub(crate) struct WatchObservation {
    check: String,
    output: String,
    after: u64,
}

#[derive(Deserialize, Serialize)]
struct WatchPending {
    id: String,
    sum: String,
    message: String,
    next: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observation: Option<WatchObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivery_session: Option<String>,
}

fn pending_watch(watch: &Path) -> io::Result<Option<WatchPending>> {
    let journal = watch.join("pending-v1.json");
    if let Some(bytes) = files::read(&journal)? {
        let pending = serde_json::from_slice::<WatchPending>(&bytes)?;
        files::sync_file_through(&journal, watch.parent().unwrap_or(watch))?;
        return Ok(Some(pending));
    }
    let sum = files::read(&watch.join("pending"))?;
    let message = files::read(&watch.join("message"))?;
    match (sum, message) {
        (None, None) => Ok(None),
        (Some(sum), Some(message)) => {
            let next = number(&watch.join("next")).unwrap_or(0);
            let pending = WatchPending {
                // COMPAT(2027-03-11): Give the wake from the older schedule format a stable ID. Goes when supported upgrades, restores and rollbacks no longer need the old records.
                id: format!("legacy-{next}"),
                sum: String::from_utf8(sum).map_err(io::Error::other)?,
                message: String::from_utf8(message).map_err(io::Error::other)?,
                next,
                observation: None,
                delivery_session: None,
            };
            files::write_atomic_through(&journal, &serde_json::to_vec(&pending)?, watch)?;
            Ok(Some(pending))
        }
        _ => {
            // Older writers could stop after writing message alone or after
            // moving pending to last. Re-read the watch using its intact baseline.
            files::remove_file_synced(&watch.join("pending"))?;
            files::remove_file_synced(&watch.join("message"))?;
            files::remove_file_synced(&watch.join("seen"))?;
            files::write_atomic_through(&watch.join("next"), b"0", watch)?;
            Ok(None)
        }
    }
}

fn project_pending(watch: &Path, pending: &WatchPending) -> io::Result<()> {
    // The older files are derived from the canonical alert before the watch advances.
    files::write_atomic_through(&watch.join("pending"), pending.sum.as_bytes(), watch)?;
    files::write_atomic_through(&watch.join("message"), pending.message.as_bytes(), watch)?;
    files::write_atomic_through(&watch.join("next"), pending.next.to_string().as_bytes(), watch)
}

fn delivered(watch: &Path, pending: &WatchPending) -> io::Result<()> {
    files::write_atomic_through(&watch.join("last"), pending.sum.as_bytes(), watch)?;
    for field in ["seen", "pending", "message", "pending-v1.json"] {
        files::remove_file_synced(&watch.join(field))?;
    }
    Ok(())
}

fn period(every: &str) -> Option<i64> {
    let (count, unit) = every.split_at(every.len().checked_sub(1)?);
    if count.is_empty()
        || count.len() > 6
        || count.starts_with('0')
        || !count.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let count: i64 = count.parse().ok()?;
    match unit {
        "m" if count >= 5 => Some(count * 60),
        "h" => Some(count * 3_600),
        "d" => Some(count * 86_400),
        _ => None,
    }
}

fn number(path: &Path) -> Option<i64> {
    let value = text(path);
    (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

/// How many runs in a row may each print something new before a watch is paused: its check
/// prints what changes every time (a clock, an ad), so a real change can't be told apart.
const UNSTEADY_RUNS: i64 = 3;

/// A folder's due watches, each run once and compared with what its conversation last heard
/// (`last`). A run that's no reading is never a change. A change counts when two readings in a
/// row agree and differ from `last`: the one that saw it (`seen`) and a second look two minutes
/// later. One whose runs each print something new (`streak`, against the run before: `previous`)
/// is paused instead (`paused`), and its conversation told why. The wake-up's words go to
/// `message` and its reading's sum to `pending`; the letters of each returned. Blocking.
pub(crate) fn checks(
    folder: &Path,
    now: i64,
    fence: &Fence,
    env: &kuvo_os::platform::Environment,
) -> Vec<String> {
    let mut changed = Vec::new();
    for letters in names(&folder.join("watches")) {
        let watch = folder.join("watches").join(&letters);
        if !watch.join("check").is_file() || !matches!(inbox::cancel_requested(folder, &letters), Ok(false)) {
            continue;
        }
        match pending_watch(&watch) {
            Ok(Some(_)) => { changed.push(letters); continue; }
            Ok(None) => {}
            Err(error) => { eprintln!("Kuvo could not read watch {letters}: {error}"); continue; }
        }
        if watch.join("paused").exists() {
            continue;
        }
        if number(&watch.join("next")).unwrap_or(0) > now {
            continue;
        }
        let Some(period) = period(text(&watch.join("every")).trim_end_matches('\n')) else {
            continue;
        };
        let seen = number(&watch.join("seen"));
        let mut next = seen.unwrap_or(now) + period;
        if next <= now {
            next = now + period;
        }
        let advance = || files::write_atomic_through(&watch.join("next"), next.to_string().as_bytes(), &watch);
        let Reading::Printed(output) = check::run(&watch, folder, fence, env) else {
            let _ = advance();
            continue;
        };
        let sum = check::sum(&output);
        let previous = text(&watch.join("previous"));
        let streak = if !previous.is_empty() && previous != sum {
            number(&watch.join("streak")).unwrap_or(0) + 1
        } else {
            0
        };
        if files::write_atomic_through(&watch.join("previous"), sum.as_bytes(), &watch)
            .and_then(|()| files::write_atomic_through(&watch.join("streak"), streak.to_string().as_bytes(), &watch))
            .is_err()
        {
            continue;
        }
        let unsteady = streak >= UNSTEADY_RUNS;
        let last = text(&watch.join("last"));
        let forget = || {
            for name in ["pending", "message", "seen"] {
                let _ = files::remove_file_synced(&watch.join(name));
            }
        };
        if !last.starts_with("2/") {
            if files::write_atomic_through(&watch.join("last"), sum.as_bytes(), &watch).is_err() { continue; }
            forget();
            let _ = advance();
            continue;
        }
        if last == sum && !unsteady {
            forget();
            let _ = advance();
            continue;
        }
        // A first look at a change, or a second that doesn't agree with it: look again.
        if !unsteady && (streak > 0 || seen.is_none()) && !watch.join("pending").is_file() {
            if files::write_atomic_through(&watch.join("seen"), now.to_string().as_bytes(), &watch).is_ok() {
                let _ = files::write_atomic_through(&watch.join("next"), (now + 120).to_string().as_bytes(), &watch);
            }
            continue;
        }
        let prints = if output.is_empty() {
            "now prints nothing.".to_owned()
        } else {
            format!("now prints:\n{output}")
        };
        let command = text(&watch.join("check"));
        let check_line = command.split('\n').next().unwrap_or_default();
        let (note, every) = (text(&watch.join("note")), text(&watch.join("every")));
        let (note, every) = (note.trim_end_matches('\n'), every.trim_end_matches('\n'));
        let message = if unsteady {
            let why = format!("its check, {check_line}, printed something different on each of its last {UNSTEADY_RUNS} runs");
            if files::write_atomic_through(&watch.join("paused"), why.as_bytes(), &watch).is_err() { continue; }
            forget();
            format!(
                "Your watch ({letters}, every {every}) is paused: {why}, so a real change can't be told apart. Make the check print only what you watch, then cancel {letters} and set it again. It was for: {note}\nIt {prints}\n"
            )
        } else {
            format!("{note}\n\nYour watch ({letters}, every {every}) saw a change. Its check, {check_line}, {prints}\n")
        };
        let mut token = [0u8; 16];
        if getrandom::fill(&mut token).is_err() { continue; }
        let observation = (!unsteady).then(|| WatchObservation {
            check: command, output, after: u64::try_from(seen.unwrap_or(now).saturating_sub(period)).unwrap_or(0).saturating_mul(1000),
        });
        let pending = WatchPending { id: hex::encode(token), sum, message, next, observation, delivery_session: None };
        let saved = serde_json::to_vec(&pending).map_err(io::Error::other)
            .and_then(|bytes| files::write_atomic_through(&watch.join("pending-v1.json"), &bytes, &watch));
        if saved.is_ok() {
            // Even if the projection failed, the next round reads the journal.
            let _ = project_pending(&watch, &pending);
            changed.push(letters);
        }
    }
    changed
}

/// Wake-ups of conversations that ended are kept in the trash a month, then go for good.
fn expire_trash(trash: &Path) {
    for name in names(trash) {
        if !name.starts_with("wakes-") {
            continue;
        }
        let path = trash.join(&name);
        let old = fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .ok()
            // Compare the file modification time as SystemTime.
            .and_then(|at| SystemTime::now().duration_since(at).ok())
            .is_some_and(|age| age.as_secs() / 86_400 > 30);
        if old {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

#[cfg(test)]
mod tests;
