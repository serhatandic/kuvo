//! Snapshots of moves announced by authenticated setup peers.
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use kuvo_store::format::{self, ObjectFormat};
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
                .filter_map(|(key, value)| Some((key, serde_json::from_value(value).ok()?)))
                .collect(),
        )
    }

    pub(crate) fn take(
        &mut self,
        run: &Path,
        roster: &Roster,
        key: ComputerKey,
        value: Value,
        now: Millis,
    ) -> std::io::Result<()> {
        let Some(moves) = value.get("moves").and_then(Value::as_array) else {
            return Ok(());
        };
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
        let key = kuvo_wire::keys::encode(&key);
        // Empty answers never expire. A live move still needs its timestamp
        // refreshed, even if its stage hasn't changed.
        if moves.is_empty()
            && next.len() == self.0.len()
            && next.get(&key).is_some_and(|said| said.moves.is_empty())
            // A failed directory flush can leave a visible rename. Confirm
            // that the saved answer from this peer is also empty.
            && Self::load(run).0.get(&key).is_some_and(|said| said.moves.is_empty())
        {
            return Ok(());
        }
        next.insert(key, Said { at: now, moves });
        self.persist(run, next)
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

fn taken_move(value: &Value) -> Option<Shown> {
    // The peer snapshot allows malformed optional fields and non-string session elements.
    let mut fields = value.as_object()?.clone();
    let sessions = fields.get_mut("sessions")?.as_array_mut()?;
    *sessions = sessions
        .iter()
        .filter_map(Value::as_str)
        .take(MOST_SESSIONS)
        .map(|session| Value::String(short(session, 100)))
        .collect();
    for field in ["sent", "size"] {
        if fields.get(field).is_some_and(|value| !value.is_number()) {
            fields.remove(field);
        }
    }
    if fields.get("waiting").and_then(Value::as_bool) != Some(true) {
        fields.remove("waiting");
    }
    let mut movement: Shown = serde_json::from_value(fields.into()).ok()?;
    movement.id = short(&movement.id, 100);
    movement.thing = short(&movement.thing, 200);
    movement.name = short(&plain_name(&movement.name), 200);
    movement.from = short(&movement.from, 100);
    movement.to = short(&movement.to, 100);
    Some(movement)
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

/// Announce on a journal/stage change or an explicit peer request. Active copies
/// keep their own one-minute wire deadline; an empty acknowledged list has none.
#[derive(Default)]
pub(crate) struct Announcer {
    sent: Option<([u8; 32], tokio::time::Instant)>,
}

impl Announcer {
    pub(crate) fn repeat(&mut self) {
        self.sent = None;
    }

    pub(crate) async fn announce(
        &mut self,
        run: &Path,
        roster: &Roster,
        waiting: &BTreeSet<String>,
        relay: &crate::relay::Sender,
        now: Millis,
    ) -> Option<tokio::time::Instant> {
        use std::time::Duration;
        use tokio::time::Instant;
        let current = announcement(run, waiting)?;
        let ticks = Instant::now();
        let every = Duration::from_secs(60);
        if let Some((_, at)) = self.sent.filter(|(digest, _)| *digest == current.digest) {
            if !current.active { return None; }
            let due = at + every;
            if ticks < due { return Some(due); }
        }
        let mut sent = roster.members.is_empty();
        let message = kuvo_wire::mail::Envelope(serde_json::Map::from_iter([
            ("at".into(), json!(now)),
            ("moving".into(), json!({"moves": current.moves})),
        ]));
        for host in roster
            .members
            .iter()
            .filter_map(crate::directory::Member::host)
        {
            sent |= relay.mail(host, message.clone()).await.is_ok();
        }
        if sent {
            self.sent = Some((current.digest, ticks));
            current.active.then(|| ticks + every)
        } else if roster.members.iter().any(|member| member.host().is_some()) {
            // Retry only the actual snapshot that failed to get to the relay.
            Some(ticks + Duration::from_secs(1))
        } else {
            None
        }
    }
}

/// A full snapshot, including the first empty one and the empty one after the
/// last move. A progress byte count doesn't count as a change in stage.
struct Announcement {
    moves: Value,
    digest: [u8; 32],
    active: bool,
}

fn announcement(run: &Path, waiting: &BTreeSet<String>) -> Option<Announcement> {
    use sha2::{Digest, Sha256};

    let moves: Vec<_> = journals(run)
        .ok()?
        .iter()
        .filter(|record| record.listed())
        .take(MOST_MOVES)
        .filter_map(|record| record.shown_waiting(waiting))
        .map(|mut movement| {
            movement.sessions.truncate(MOST_SESSIONS);
            movement
        })
        .collect();
    let changes: Vec<_> = moves
        .iter()
        // Checking, copying and finishing the step all share the holding stage.
        .map(|movement| (
            &movement.id,
            movement.stage,
            movement.trip.as_ref().map(|trip| &trip.phase),
            movement.waiting == Some(true),
        ))
        .collect();
    let digest = Sha256::digest(serde_json::to_vec(&changes).ok()?).into();
    Some(Announcement {
        active: !moves.is_empty(),
        moves: serde_json::to_value(moves).ok()?,
        digest,
    })
}
