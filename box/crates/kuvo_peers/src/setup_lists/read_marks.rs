//! Read only the turn the person saw. The signed-in owner's ordinary list stays
//! intact for comparing deltas. This computer overlays its marks until the owner
//! has applied them and the matching unread rows have left the copy.
use super::*;
use crate::{lists::{Facts, SessionAction}, memory_read::{self, Answer, Kind, Read}, ownership::session_id};
use http::StatusCode;
use kuvo_server::Refusal;
use kuvo_store::peer_copies::PeerCopies;
use kuvo_wire::keys::decode_exact;

pub const FEATURE: &str = "sandbox.read-marks";
const COPY: &str = "read-turns-v1";
const BATCH: usize = 128;
const LIMIT: usize = 50_000;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Turn {
    end: u64,
    applied: bool,
}

type Turns = BTreeMap<String, Turn>;
pub(crate) type Marks = BTreeMap<String, Arc<Turns>>;
type Batch = BTreeMap<String, u64>;

pub(super) fn load(run: &Path, roster: &Roster) -> Marks {
    roster.members.iter().filter_map(|peer| {
        let copies = PeerCopies::kept(&copy_path(run, &peer.key, ""))?;
        let mut copy = copies.read(COPY).ok()??;
        let turns: Turns = serde_json::from_value(copy.get_mut("turns")?.take()).ok()?;
        (!turns.is_empty()).then(|| (encode(&peer.key), Arc::new(turns)))
    }).collect()
}

impl View {
    pub(crate) fn read_here(&self, computer: &str, id: &str, facts: &mut Facts) {
        if let Some(mark) = self.read_marks.get(computer).and_then(|marks| marks.get(id))
            && facts.unread.as_ref().and_then(serde_json::Number::as_u64) == Some(mark.end)
        {
            facts.unread = None;
        }
    }

    #[cfg(test)]
    fn reads_pending(&self, id: &str) -> bool {
        self.read_marks.get(id).is_some_and(|marks| marks.values().any(|m| !m.applied))
    }

    fn to_mark(&self, key: ComputerKey, only: Option<&str>, project: Option<&str>, now: Millis) -> Result<Batch, Refusal> {
        let computer = encode(&key);
        let Some(copy) = self.lists.get(&key).filter(|_| self.wakes_by_itself(&key)) else {
            return Err(Refusal::new(StatusCode::CONFLICT, "This computer’s conversations aren’t available here yet."));
        };
        let rows: BTreeMap<_, _> = copy.value.sessions.iter().map(|s| (s.id.as_str(), s)).collect();
        if only.is_some_and(|id| !rows.contains_key(id)) {
            return Err(Refusal::new(StatusCode::NOT_FOUND, "This conversation isn’t listed here."));
        }
        let mut marks = Batch::new();
        for (&id, row) in &rows {
            if only.is_some_and(|one| one != id) || row.facts.unread.is_none() || !session_id(id) { continue; }
            let Some((end, root, facts)) = kuvo_protocol::session_unread::read_target(
                id, lists::unread_row(&row.facts),
                |id| rows.get(id).map(|s| lists::unread_row(&s.facts)),
                |id| self.lists_owner(id, &computer, now),
            ) else { continue };
            if !rows[root].actions.contains(&SessionAction::Open)
                || project.is_some_and(|folder| facts.project != Some(folder)) { continue; }
            marks.insert(id.to_owned(), end);
        }
        Ok(marks)
    }
}

pub(super) enum Edit {
    Mark { only: Option<String>, project: Option<String> },
    Applied(Batch),
    Retire,
}

fn unavailable() -> Refusal {
    Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "Couldn’t save what you read. Try again.")
}

// Serialized with the roster and its copies so a late receipt cannot retire
// a newer mark or recreate a removed computer's folder.
impl Resident {
    pub(super) async fn edit_marks(&mut self, key: ComputerKey, edit: Edit, now: Millis) -> Result<u64, Refusal> {
        let id = encode(&key);
        let view = &self.view;
        if view.roster.member(&key).is_none() {
            return Err(Refusal::new(StatusCode::NOT_FOUND, "That computer is no longer in your setup."));
        }
        let mut marks = view.read_marks.get(&id).cloned().unwrap_or_default();
        let mut changed = 0;
        let retire = matches!(&edit, Edit::Retire);
        match edit {
            Edit::Mark { only, project } => {
                for (session, end) in view.to_mark(key, only.as_deref(), project.as_deref(), now)? {
                    if marks.get(&session).is_some_and(|old| old.end >= end) { continue; }
                    Arc::make_mut(&mut marks).insert(session, Turn { end, applied: false });
                    changed += 1;
                }
            }
            Edit::Applied(batch) => {
                for (session, end) in batch {
                    if let Some(mark) = Arc::make_mut(&mut marks).get_mut(&session)
                        && mark.end == end && !mark.applied
                    {
                        mark.applied = true;
                        changed += 1;
                    }
                }
            }
            Edit::Retire => {}
        }
        if let Some(copy) = view.lists.get(&key) && (retire || marks.values().any(|m| m.applied)) {
            // A changed row also acknowledges a lost receipt. A missing row
            // alone is insufficient until the owner has actually answered.
            let listed: BTreeMap<_, _> = copy.value.sessions.iter()
                .map(|s| (s.id.as_str(), s.facts.unread.as_ref().and_then(serde_json::Number::as_u64))).collect();
            let before = marks.len();
            Arc::make_mut(&mut marks).retain(|session, mark| match listed.get(session.as_str()) {
                Some(end) => *end == Some(mark.end),
                None => !mark.applied,
            });
            if retire { changed = (before - marks.len()) as u64; }
        }
        if view.read_marks.get(&id).map_or(marks.is_empty(), |before| *before == marks) { return Ok(0); }
        if marks.len() > LIMIT { return Err(unavailable()); }
        let folder = copy_path(&self.run, &key, "");
        let save = Arc::clone(&marks);
        tokio::task::spawn_blocking(move || {
            PeerCopies::open(&folder)?.keep(COPY, &json!({"turns": &*save}), None)
        }).await.map_err(|_| unavailable())?.map_err(|_| unavailable())?;
        let held = Arc::make_mut(&mut self.view.read_marks);
        if marks.is_empty() { held.remove(&id); } else { held.insert(id, marks); }
        Ok(changed)
    }
}

#[derive(Clone)]
pub struct Handle {
    reader: Reader,
    changes: mpsc::Sender<Change>,
}

impl ResidentPeers {
    pub fn read_marks(&self) -> Handle {
        Handle { reader: self.reader(), changes: self.changes.clone() }
    }
}

impl Handle {
    pub async fn mark(&self, computer: String, only: Option<String>, project: Option<String>) -> Result<u64, Refusal> {
        let key = decode_exact::<32>(&computer)
            .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Choose a computer in your setup."))?;
        self.edit(key, Edit::Mark { only, project }).await
    }

    async fn edit(&self, key: ComputerKey, edit: Edit) -> Result<u64, Refusal> {
        let (done, reply) = oneshot::channel();
        self.changes.send(Change::ReadMarks(key, edit, done)).await.map_err(|_| unavailable())?;
        reply.await.map_err(|_| unavailable())?
    }

    /// Receipts are independent of work. Retry a transient failure on this
    /// connection, without starting a guest or calling it while it sleeps.
    pub async fn follow(self, memory: memory_read::Handle) {
        use tokio::time::Instant;
        let mut reader = self.reader.watch();
        let mut retry = BTreeMap::<ComputerKey, (Instant, Duration)>::new();
        let mut checked = BTreeMap::<String, Millis>::new();
        loop {
            let view = reader.view();
            checked.retain(|id, _| view.read_marks.contains_key(id));
            retry.retain(|key, _| view.read_marks.contains_key(&encode(key))
                && can_send(&view, key, reader.now()));
            for (id, marks) in view.read_marks.iter() {
                let Some(key) = decode_exact::<32>(id) else { continue };
                if let Some(copy) = view.lists.get(&key) && checked.get(id) != Some(&copy.at) {
                    checked.insert(id.clone(), copy.at);
                    if self.edit(key, Edit::Retire).await.is_ok_and(|retired| retired > 0) { continue; }
                }
                if retry.get(&key).is_some_and(|(at, _)| *at > Instant::now())
                    || !can_send(&reader.view(), &key, reader.now()) { continue; }
                let batch: Batch = marks.iter().filter(|(_, m)| !m.applied).take(BATCH)
                    .map(|(session, m)| (session.clone(), m.end)).collect();
                let prior = retry.remove(&key);
                if batch.is_empty() { continue; }
                let answer = memory.request(key, request(&batch)).await;
                if !matches!(answer, Ok(Answer { status: 200, .. }))
                    || self.edit(key, Edit::Applied(batch)).await.is_err()
                {
                    let delay = prior.map_or(Duration::from_secs(1), |(_, delay)| (delay * 2).min(Duration::from_secs(300)));
                    retry.insert(key, (Instant::now() + delay, delay));
                }
            }
            let next = retry.values().map(|(at, _)| *at).min();
            tokio::select! {
                changed = reader.changed() => if changed.is_err() { return; },
                _ = async {
                    if let Some(at) = next { timer_fires::sleep_until(Timer::PeerListsAgain, at).await; }
                    else { std::future::pending::<()>().await; }
                } => {}
            }
        }
    }
}

fn can_send(view: &View, key: &ComputerKey, now: Millis) -> bool {
    let id = encode(key);
    view.relay_connected && view.roster.member(key).is_some() && view.wakes_by_itself(key) && !view.on_standby(key, now)
        && view.confirmed_announcement(&id).is_some_and(|a| a.heard.is_some()
            && a.supports(FEATURE) && a.supports(memory_read::FEATURE))
}

fn request(batch: &Batch) -> Read {
    Read {
        area: Some("sessions".into()), item: "read".into(), kind: Kind::ReadTurns,
        body: json!({"turns": batch}).as_object().cloned(),
    }
}

/// Check the ids and the exact unread times against the owner's live list.
/// No sender can supply a future timestamp to hide a later reply.
pub async fn receive(engine: kuvo_engine::Engine, mut sessions: kuvo_engine::LocalSessions, read: Read) -> Answer {
    use futures_util::{StreamExt, stream};
    let answer = |status| Answer { status, value: json!({}) };
    if kuvo_os::rental::wake_stamp().is_none() { return answer(409); }
    let Some(body) = read.body.and_then(|mut body| body.remove("turns")) else { return answer(400) };
    let Ok(turns) = serde_json::from_value::<Batch>(body) else { return answer(400) };
    if read.kind != Kind::ReadTurns || turns.is_empty() || turns.len() > BATCH || turns.keys().any(|id| !session_id(id)) {
        return answer(400);
    }
    let cancel = tokio_util::sync::CancellationToken::new();
    let Some(unread) = sessions.unread_conversations(None, &BTreeSet::new(), &cancel).await else { return answer(503) };
    let picked = unread.into_iter().filter(|(id, end)| turns.get(id) == Some(end));
    let mut results = stream::iter(picked).map(|(id, end)| {
        let engine = engine.clone();
        async move { engine.mark_read(&id, Some(end)).await }
    }).buffer_unordered(8);
    let mut ok = true;
    while let Some(result) = results.next().await {
        if result.is_err() { ok = false; }
    }
    sessions.request_read_refresh();
    answer(if ok { 200 } else { 503 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_merged_read_uses_the_saved_end_and_survives_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let run = folder.path().to_path_buf();
        let key = [7; 32];
        let id = encode(&key);
        let now = 1_800_000_000_000i64;
        let peer = crate::directory::Member { id: None, key, address: Some([8; 16]),
            name: "Guest".into(), kind: crate::session::ComputerKind::Machine };
        let roster = Roster { here: Some([1; 32]), name: "Desk".into(), main: None, members: vec![peer] };
        let start = |end| {
            let mut r = Resident::load(run.clone(), roster.clone(), None);
            Arc::make_mut(&mut r.view.announced).insert(id.clone(), Announcement {
                features: Some(vec![crate::manage::RENTAL_GUEST_FEATURE.into(), FEATURE.into()]),
                heard: Some(now - 1_000_000), ..Default::default()
            });
            let facts = serde_json::from_value(json!({"kind":"chat","directory":"/chats","created":1,
                "updated":end,"unread":end,"title":"A chat"})).unwrap();
            let session = lists::Session { id: "ses_1".into(), facts, actions: vec![SessionAction::Open],
                agent: None, has_run: Some(true) };
            r.view.lists.insert(key, Arc::new(Copy::new(now, now, Lists {
                sessions: vec![Arc::new(session)], projects: vec![], waiting: vec![], queues: vec![],
                catalog: lists::Catalog::default(), agent_signed_in: None, accounts: None, asked: None,
                bots: None, pull_reason: None,
            })));
            r
        };
        let mark = || Edit::Mark { only: Some("ses_1".into()), project: None };
        let unread = |r: &Resident| r.view.sidebar(now).unwrap().sessions["ses_1"].unread.clone();
        let mut r = start(12u64);
        assert!(unread(&r).is_some());
        assert!(!can_send(&r.view, &key, now));
        assert_eq!(r.edit_marks(key, mark(), now).await.ok(), Some(1));
        assert!(unread(&r).is_none());
        assert!(r.view.lists[&key].value.sessions[0].facts.unread.is_some());
        let mut r = start(12);
        assert!(unread(&r).is_none());
        assert_eq!(r.edit_marks(key, mark(), now).await.ok(), Some(0));
        let mut r = start(14);
        assert_eq!(unread(&r).unwrap().as_u64(), Some(14));
        assert_eq!(r.edit_marks(key, mark(), now).await.ok(), Some(1));
        let applied = |end| Edit::Applied(Batch::from([("ses_1".into(), end)]));
        assert_eq!(r.edit_marks(key, applied(12), now).await.ok(), Some(0));
        assert!(r.view.reads_pending(&id));
        assert_eq!(r.edit_marks(key, applied(14), now).await.ok(), Some(1));
        assert!(!start(14).view.reads_pending(&id));
        let mut r = start(16);
        assert!(r.edit_marks(key, Edit::Retire, now).await.is_ok());
        assert!(start(16).view.read_marks.is_empty());
    }
}
