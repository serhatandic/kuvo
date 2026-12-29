//! Snapshots of moves announced by authenticated setup peers.
use std::{
    collections::BTreeMap,
    path::Path,
};

use kuvo_store::{format::{self, ObjectFormat}, peer_copies::PeerCopies};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    Role, Shown, journals,
    listing::{WithWords, name_of, place_name, plain_name},
};
use crate::{
    directory::{ComputerKey, Roster},
    reach::Millis,
};

const ELSEWHERE: ObjectFormat = ObjectFormat::additive("Moves on other computers");
// One small receipt per sender in its existing row store. A heartbeat
// can keep the deletion guard current across restart without rewriting the moves.
const RECEIPT: &str = "moving";
const KEEP_NOTICES: Millis = 180_000;
const MOST_MOVES: usize = 20;
const MOST_SESSIONS: usize = 50;

#[derive(Clone, Deserialize, Serialize)]
struct Said {
    at: Millis,
    moves: Vec<Shown>,
}

#[derive(Clone, Default)]
pub(crate) struct Notices(BTreeMap<String, Said>);

#[derive(Serialize)]
pub(super) struct Elsewhere<'a> {
    #[serde(rename = "box")]
    computer: &'a str,
    moves: Vec<WithWords>,
}

impl Notices {
    fn path(run: &Path) -> std::path::PathBuf {
        run.join("moves/elsewhere.json")
    }

    pub(crate) fn load(run: &Path) -> Self {
        let Ok(Some(record)) = ELSEWHERE.read(&Self::path(run)) else {
            return Self::default();
        };
        Self(
            record
                .fields
                .into_iter()
                .filter_map(|(key, value)| {
                    let mut said: Said = serde_json::from_value(value).ok()?;
                    if !said.moves.is_empty()
                        && let Some(peer) = kuvo_wire::keys::decode_exact(&key)
                        && let Some(copies) = PeerCopies::kept(&crate::setup_lists::copy_path(run, &peer, ""))
                        && let Ok(Some(receipt)) = copies.read(RECEIPT)
                        && let Some(at) = receipt["at"].as_i64()
                        && at > said.at && receipt["digest"] == revision(&serde_json::to_vec(&said.moves).ok()?)
                    {
                        said.at = at;
                    }
                    Some((key, said))
                })
                .collect(),
        )
    }

    pub(crate) fn take(
        &mut self,
        run: &Path,
        roster: &Roster,
        key: ComputerKey,
        mut value: Value,
        now: Millis,
    ) -> std::io::Result<bool> {
        let key = kuvo_wire::keys::encode(&key);
        let rows: Value = if let Some(delta) = value.get_mut("delta") {
            let Some(held) = self.0.get(&key) else { return Ok(false) };
            let base = serde_json::to_vec(&held.moves)?;
            let Some(bytes) = crate::copy_delta::apply(&base, delta.take()) else { return Ok(false) };
            serde_json::from_slice(&bytes)?
        } else {
            let Some(moves) = value.get_mut("moves") else { return Ok(true) };
            moves.take()
        };
        let Some(moves) = rows.as_array() else { return Ok(true) };
        let mut next = self.0.clone();
        next.retain(|key, _| name_of(roster, key).is_some());
        // A participant already has its own journal. Keep the first answer
        // from each peer for pendingComputers, even if nothing moves elsewhere.
        let here = roster.here.map(|key| kuvo_wire::keys::encode(&key));
        let moves: Vec<_> = moves
            .iter()
            .take(MOST_MOVES)
            .filter_map(taken_move)
            .filter(|movement| movement.elsewhere(here.as_deref()))
            .collect();
        // Empty answers never expire. A live move still needs its timestamp
        // refreshed, even if its stage hasn't changed.
        if moves.is_empty()
            && next.len() == self.0.len()
            && next.get(&key).is_some_and(|said| said.moves.is_empty())
            // A failed directory flush can leave a visible rename. Confirm
            // that the saved answer from this peer is also empty.
            && Self::load(run).0.get(&key).is_some_and(|said| said.moves.is_empty())
        {
            return Ok(true);
        }
        next.insert(key, Said { at: now, moves });
        self.persist(run, next)?;
        Ok(true)
    }

    /// A minute renews only an exact copy. A missed clear or an
    /// expired base asks for repair just like a missed addition.
    pub(crate) fn confirm(
        self: &mut std::sync::Arc<Self>, run: &Path, key: &ComputerKey, digest: &str, now: Millis,
    ) -> std::io::Result<bool> {
        let id = kuvo_wire::keys::encode(key);
        let Some(held) = self.0.get(&id) else { return Ok(false) };
        if held.moves.is_empty() { return Ok(digest.is_empty()); }
        if revision(&serde_json::to_vec(&held.moves)?) != digest { return Ok(false); }
        if held.at != now {
            PeerCopies::open(&crate::setup_lists::copy_path(run, key, ""))
                .and_then(|mut copies| copies.keep(RECEIPT, &json!({"at":now, "digest":digest}), None))
                .map_err(std::io::Error::other)?;
            std::sync::Arc::make_mut(self).0.get_mut(&id).expect("held").at = now;
        }
        Ok(true)
    }

    pub(crate) fn next_expiry(&self) -> Option<Millis> {
        self.0
            .values()
            .filter(|said| !said.moves.is_empty())
            .map(|said| said.at.saturating_add(KEEP_NOTICES))
            .min()
    }

    pub(crate) fn expire(&mut self, run: &Path, now: Millis) -> std::io::Result<()> {
        if !self
            .0
            .values()
            .any(|said| !said.moves.is_empty() && now.saturating_sub(said.at) >= KEEP_NOTICES)
        {
            return Ok(());
        }
        let mut next = self.0.clone();
        for said in next
            .values_mut()
            .filter(|said| now.saturating_sub(said.at) >= KEEP_NOTICES)
        {
            said.moves.clear();
        }
        self.persist(run, next)
    }

    fn persist(&mut self, run: &Path, next: BTreeMap<String, Said>) -> std::io::Result<()> {
        if let Err(error @ format::Error::Unsupported { .. }) = ELSEWHERE.read(&Self::path(run)) {
            return Err(std::io::Error::other(error));
        }
        let fields = next
            .iter()
            .map(|(key, said)| Ok((key.clone(), serde_json::to_value(said)?)))
            .collect::<serde_json::Result<_>>()?;
        crate::kept::write(&Self::path(run), &ELSEWHERE.encode(fields))?;
        self.0 = next;
        Ok(())
    }

    pub(super) fn has(&self, key: &ComputerKey) -> bool {
        self.0.contains_key(&kuvo_wire::keys::encode(key))
    }

    /// Where `bot` is going, as another of your computers moving it told this one lately: the
    /// key of the computer it goes to. Not a move to or from here: this computer's own record of
    /// one it takes part in is what counts.
    pub(super) fn bot_going_to(&self, roster: &Roster, bot: &str, now: Millis) -> Option<&str> {
        let here = roster.here.map(|key| kuvo_wire::keys::encode(&key));
        self.0
            .iter()
            .filter(|(key, said)| {
                name_of(roster, key).is_some() && now.saturating_sub(said.at) < KEEP_NOTICES
            })
            .flat_map(|(_, said)| &said.moves)
            .filter(|movement| movement.elsewhere(here.as_deref()))
            .find(|movement| movement.kind == super::Kind::Bot && movement.thing == bot)
            .map(|movement| movement.to.as_str())
    }

    pub(super) fn visible(&self, roster: &Roster, now: Millis) -> Vec<Elsewhere<'_>> {
        let here = roster.here.map(|key| kuvo_wire::keys::encode(&key));
        let mut boxes: Vec<_> = self
            .0
            .iter()
            .filter_map(|(key, said)| {
                if name_of(roster, key).is_none() || now.saturating_sub(said.at) >= KEEP_NOTICES {
                    return None;
                }
                let moves: Vec<_> = said
                    .moves
                    .iter()
                    .filter(|movement| movement.elsewhere(here.as_deref()))
                    .cloned()
                    .map(|movement| {
                        let peer = if movement.role == Role::From {
                            &movement.to
                        } else {
                            &movement.from
                        };
                        let computer = name_of(roster, peer);
                        let destination = place_name(name_of(roster, &movement.to));
                        movement.with_words(computer, Some(&destination))
                    })
                    .collect();
                (!moves.is_empty()).then_some(Elsewhere {
                    computer: key,
                    moves,
                })
            })
            .collect();
        // Accepted keys are ASCII base64url. Node's default ICU collation ignores case at
        // the primary level, then puts lowercase before uppercase.
        boxes.sort_by(|a, b| compare_key(a.computer, b.computer));
        boxes
    }
}

impl Shown {
    // Check on read too. An older resident kept moves involving this computer.
    fn elsewhere(&self, here: Option<&str>) -> bool {
        here.is_none_or(|here| self.from != here && self.to != here)
    }
}

fn compare_key(a: &str, b: &str) -> std::cmp::Ordering {
    fn primary(byte: u8) -> u8 {
        match byte {
            b'_' => 0,
            b'-' => 1,
            _ => byte.to_ascii_lowercase(),
        }
    }
    a.bytes()
        .map(primary)
        .cmp(b.bytes().map(primary))
        .then_with(|| {
            a.bytes()
                .map(|byte| byte.is_ascii_uppercase())
                .cmp(b.bytes().map(|byte| byte.is_ascii_uppercase()))
        })
}

#[test]
fn only_moves_between_other_computers_need_a_fresh_notice_on_disk() {
    use crate::{directory::Member, session::ComputerKind};
    use kuvo_wire::keys::encode;

    let run = tempfile::tempdir().unwrap();
    let run = run.path();
    let (here, peer, other) = ([1; 32], [2; 32], [3; 32]);
    let roster = Roster {
        here: Some(here),
        name: "Here".into(),
        main: None,
        members: [peer, other].into_iter().map(|key| Member {
            id: None, key, address: None, name: encode(&key), kind: ComputerKind::Machine,
        }).collect(),
    };
    let moving = |from: ComputerKey, to: ComputerKey| json!({"moves": [{
        "id":"mov_quiet","kind":"chat","thing":"ses_quiet","name":"Notes",
        "from":encode(&from),"to":encode(&to),"role":if from == peer { "from" } else { "to" },
        "stage":"copying","sessions":["ses_quiet"],
    }]});
    let stamp = || kuvo_store::files::file_stamp(&Notices::path(run)).unwrap().unwrap();
    let empty = json!({"moves":[]});
    let mut notices = Notices::default();
    notices.take(run, &roster, peer, empty.clone(), 1).unwrap();
    assert!(Notices::load(run).has(&peer));
    let first = stamp();
    notices.take(run, &roster, peer, empty.clone(), 2).unwrap();
    notices.take(run, &roster, peer, moving(peer, here), 3).unwrap();
    notices.take(run, &roster, peer, moving(here, peer), 4).unwrap();
    assert_eq!(stamp(), first);
    assert_eq!(notices.next_expiry(), None);

    notices.take(run, &roster, peer, moving(peer, other), 5).unwrap();
    notices.take(run, &roster, peer, moving(peer, other), 6).unwrap();
    let mut reopened = Notices::load(run);
    assert_eq!(reopened.visible(&roster, 5 + KEEP_NOTICES).len(), 1);
    assert_eq!(reopened.next_expiry(), Some(6 + KEEP_NOTICES));
    reopened.take(run, &roster, peer, moving(peer, here), 7).unwrap();
    let cleared = stamp();
    assert!(Notices::load(run).visible(&roster, 7).is_empty());
    reopened.take(run, &roster, peer, empty, 8).unwrap();
    assert_eq!(stamp(), cleared);

    // A failed directory sync can leave the new file visible without
    // updating memory. A later empty answer must clear that file too.
    reopened.clone().take(run, &roster, peer, moving(peer, other), 9).unwrap();
    assert_eq!(Notices::load(run).visible(&roster, 9).len(), 1);
    reopened.take(run, &roster, peer, json!({"moves":[]}), 10).unwrap();
    assert!(Notices::load(run).visible(&roster, 10).is_empty());
}

#[test]
fn the_current_session_rides_only_on_an_existing_move_notice() {
    let mut moves: Vec<_> = (0..MOST_MOVES).map(|n| {
        let sessions: Vec<_> = (0..MOST_SESSIONS).map(|i| format!("ses_{n:02}_{i:02}")).collect();
        taken_move(&json!({
            "id":format!("mov_{n}"), "kind":"bot", "thing":format!("bot_{n}"), "name":"Traveller",
            "from":"Studio", "to":"Lab", "role":"from", "stage":"holding", "sessions":sessions,
        })).unwrap()
    }).collect();
    let base = serde_json::to_vec(&moves).unwrap();
    let stages = stage_digest(&moves).unwrap();
    let line = "Moving “Website header”, 2 of 3";
    moves[0].progress = Some(line.into());
    assert_eq!(stage_digest(&moves), Some(stages));
    let old: Vec<_> = moves.iter().cloned().map(|row| for_peer(row, false)).collect();
    assert_eq!(serde_json::to_vec(&old).unwrap(), base);
    let mut next: Vec<_> = moves.into_iter().map(|row| for_peer(row, true)).collect();
    assert_eq!(serde_json::to_vec(&next).unwrap().len(), base.len() + 49);
    next[1].stage = super::Stage::Copying;
    assert_ne!(stage_digest(&next), Some(stages));
    let bytes = serde_json::to_vec(&next).unwrap();
    let delta = crate::copy_delta::between(&base, &bytes).unwrap();
    assert!(delta.to_string().len() < 400);
    let received = crate::copy_delta::apply(&base, delta).unwrap();
    let rows: Vec<Value> = serde_json::from_slice(&received).unwrap();
    let kept: Vec<_> = rows.iter().filter_map(taken_move).collect();
    assert_eq!(serde_json::to_vec(&kept).unwrap(), bytes);
    let shown = kept[0].clone().with_words(Some("Lab"), None);
    assert_eq!(json!(shown)["progress"], line);
}

fn taken_move(value: &Value) -> Option<Shown> {
    // The peer snapshot allows malformed optional fields and non-string session elements.
    let mut fields = value.as_object()?.clone();
    let sessions = fields.get_mut("sessions")?.as_array_mut()?;
    *sessions = sessions
        .iter()
        .filter(|session| session.is_string())
        .take(MOST_SESSIONS)
        .cloned()
        .collect();
    for field in ["sent", "size"] {
        if fields.get(field).is_some_and(|value| !value.is_number()) {
            fields.remove(field);
        }
    }
    if fields.get("waiting").and_then(Value::as_bool) != Some(true) {
        fields.remove("waiting");
    }
    if fields.get("progress").is_some_and(|value| !value.is_string()) {
        fields.remove("progress");
    }
    Some(bounded(serde_json::from_value(fields.into()).ok()?))
}

fn for_peer(mut movement: Shown, shows_sessions: bool) -> Shown {
    // An older reader would drop this field and keep a different delta base.
    if !shows_sessions {
        movement.progress = None;
    }
    bounded(movement)
}

// Both sides use the same bytes as the next delta's base.
fn bounded(mut movement: Shown) -> Shown {
    movement.sessions.truncate(MOST_SESSIONS);
    for session in &mut movement.sessions {
        *session = short(session, 100);
    }
    movement.id = short(&movement.id, 100);
    movement.thing = short(&movement.thing, 200);
    movement.name = short(&plain_name(&movement.name), 200).trim_end().to_owned();
    movement.from = short(&movement.from, 100);
    movement.to = short(&movement.to, 100);
    movement.progress = match (movement.kind, movement.role, movement.stage) {
        (super::Kind::Bot, Role::From, super::Stage::Holding) => movement.progress
            .map(|line| crate::calls::plain(&line, 144).trim_end().to_owned())
            .filter(|line| !line.is_empty()),
        _ => None,
    };
    movement
}

fn short(text: &str, most: usize) -> String {
    let mut remaining = most;
    text.chars()
        .take_while(|character| {
            if let Some(rest) = remaining.checked_sub(character.len_utf16()) {
                remaining = rest;
                true
            } else {
                false
            }
        })
        .collect()
}

/// A computer that checks the moves it still has in its activity heartbeat.
pub(crate) const MOVE_DELTAS: &str = "line.move-deltas";

fn revision(bytes: &[u8]) -> String {
    if bytes == b"[]" { String::new() } else { crate::copy_delta::digest(bytes) }
}

// Neither a byte count nor a session title by itself sends a notice.
fn stage_digest(moves: &[Shown]) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    let mut changes = Sha256::new();
    for row in moves {
        let state = Shown { sent: None, size: None, progress: None, ..row.clone() };
        serde_json::to_writer(&mut changes, &state).ok()?;
    }
    Some(changes.finalize().into())
}

struct Sent {
    stages: [u8; 32],
    bytes: Vec<u8>,
    revision: String,
    at: tokio::time::Instant,
}

#[derive(Default)]
pub(crate) struct Announcer {
    sent: BTreeMap<ComputerKey, Sent>,
    unreadable: bool,
}

impl Announcer {
    pub(crate) fn active(&self) -> bool {
        self.unreadable || self.sent.values().any(|sent| !sent.revision.is_empty())
    }

    pub(crate) fn forget(&mut self, key: &ComputerKey) {
        self.sent.remove(key);
    }

    pub(crate) fn revision(&self, key: &ComputerKey) -> Option<&str> {
        self.sent.get(key).map(|sent| sent.revision.as_str())
    }

    pub(crate) async fn announce(
        &mut self,
        run: &Path,
        view: &crate::setup_lists::View,
        relay: &crate::relay::Sender,
        now: Millis,
    ) -> Option<tokio::time::Instant> {
        use std::time::Duration;
        use tokio::time::Instant;

        self.sent.retain(|key, _| view.roster.member(key).is_some());
        let Ok(records) = journals(run) else {
            // Never certify the previous list when the journals are unreadable.
            self.sent.clear();
            self.unreadable = true;
            return None;
        };
        self.unreadable = false;
        let ticks = Instant::now();
        let mut next = None;
        let mut wake = |at| next = Some(next.map_or(at, |old: Instant| old.min(at)));
        for host in view.roster.members.iter().filter_map(crate::directory::Member::host) {
            if view.away(&host.key) { continue; }
            let modern = view.supports_activity_revisions(&host.key) && view.advertises(&host.key, MOVE_DELTAS);
            let shows_sessions = view.advertises(&host.key, super::TOOL_MOVES);
            let recipient = kuvo_wire::keys::encode(&host.key);
            // A participant follows its own journal. Filter before taking
            // twenty so it can still see the other moves.
            let moves: Vec<_> = records.iter()
                .filter(|record| record.listed())
                .filter_map(|record| record.shown_waiting(&view.move_waiting))
                .filter(|movement| movement.elsewhere(Some(&recipient)))
                .take(MOST_MOVES)
                .map(|movement| for_peer(movement, shows_sessions))
                .collect();
            let stages = stage_digest(&moves)?;
            let before = self.sent.get(&host.key);
            let refresh = !modern && !moves.is_empty();
            if let Some(sent) = before.filter(|sent| sent.stages == stages) {
                if !refresh { continue; }
                let due = sent.at + Duration::from_secs(60);
                if ticks < due {
                    wake(due);
                    continue;
                }
            }
            let bytes = serde_json::to_vec(&moves).ok()?;
            let change = before.filter(|_| modern).and_then(|sent| crate::copy_delta::between(&sent.bytes, &bytes));
            let moving = match change {
                Some(delta) => json!({"delta":delta}),
                None => json!({"moves":moves}),
            };
            let message = kuvo_wire::mail::Envelope(serde_json::Map::from_iter([
                ("at".into(), json!(now)),
                ("moving".into(), moving),
            ]));
            let key = host.key;
            if relay.mail(host, message).await.is_ok() {
                self.sent.insert(key, Sent { stages, revision: revision(&bytes), bytes, at: ticks });
                if refresh { wake(ticks + Duration::from_secs(60)); }
            } else {
                self.sent.remove(&key);
                wake(ticks + Duration::from_secs(1));
            }
        }
        next
    }
}
