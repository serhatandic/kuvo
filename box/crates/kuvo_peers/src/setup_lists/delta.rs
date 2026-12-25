//! Revisioned list mail. A recipient applies a delta only to its exact base.
//! An acknowledged copy is the sender's only baseline; a returning peer
//! either confirms the next revision or asks for a complete compatible copy.
use super::*;
use lists::{BotActivity, Catalog, Project, Queued, Session, Waiting};

pub const FEATURE: &str = "line.setup-list-deltas";
pub(super) const REVISION: &str = "line.setup-lists-revision";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Delta {
    pub base: Millis,
    pub at: Millis,
    #[serde(default, deserialize_with = "later::rows", skip_serializing_if = "Vec::is_empty")]
    sessions: Vec<Arc<Session>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gone: Vec<String>,
    #[serde(default, deserialize_with = "later::rows", skip_serializing_if = "Option::is_none")]
    projects: Option<Vec<Project>>,
    #[serde(default, deserialize_with = "later::rows", skip_serializing_if = "Option::is_none")]
    waiting: Option<Vec<Waiting>>,
    #[serde(default, deserialize_with = "later::rows", skip_serializing_if = "Option::is_none")]
    queues: Option<Vec<Queued>>,
    #[serde(default, deserialize_with = "later::part", skip_serializing_if = "Option::is_none")]
    catalog: Option<Catalog>,
    #[serde(default, rename = "agentSignedIn", skip_serializing_if = "Option::is_none")]
    agent_signed_in: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    accounts: Option<Arc<lists::accounts::Accounts>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    asked: Option<Arc<lists::asked::Week>>,
    // A delta is sent only after the sender's bot inventory is ready.
    #[serde(default, deserialize_with = "later::rows", skip_serializing_if = "Option::is_none")]
    bots: Option<BTreeMap<String, BotActivity>>,
    // The empty string clears a previously reported reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pull_reason: Option<String>,
}

/// The rows of `after` not in `before` as they are (a row still shared is the same one), and the
/// ids `before` has that `after` hasn't. Lists made here are in the order of their ids, and are
/// walked together: rows shared aren't compared, nor looked up (#5346).
fn changed_rows(before: &[Arc<Session>], after: &[Arc<Session>]) -> (Vec<Arc<Session>>, Vec<String>) {
    let same = |old: &Arc<Session>, new: &Arc<Session>| Arc::ptr_eq(old, new) || old == new;
    if !(before.is_sorted_by(|a, b| a.id < b.id) && after.is_sorted_by(|a, b| a.id < b.id)) {
        let old: BTreeMap<_, _> = before.iter().map(|row| (row.id.as_str(), row)).collect();
        let new: BTreeSet<_> = after.iter().map(|row| row.id.as_str()).collect();
        return (
            after.iter().filter(|row| old.get(row.id.as_str()).is_none_or(|old| !same(old, row))).cloned().collect(),
            old.keys().filter(|id| !new.contains(*id)).map(|id| (*id).to_owned()).collect(),
        );
    }
    let (mut changed, mut gone) = (Vec::new(), Vec::new());
    let (mut old, mut new) = (before.iter().peekable(), after.iter().peekable());
    loop {
        match (old.peek(), new.peek()) {
            (None, None) => break,
            (Some(was), Some(now)) if was.id == now.id => {
                if !same(was, now) {
                    changed.push(Arc::clone(now));
                }
                old.next();
                new.next();
            }
            (Some(was), now) if now.is_none_or(|now| was.id < now.id) => {
                gone.push(was.id.clone());
                old.next();
            }
            (_, Some(now)) => {
                changed.push(Arc::clone(now));
                new.next();
            }
            (Some(_), None) => unreachable!("handled above"),
        }
    }
    (changed, gone)
}

impl Delta {
    pub fn between(before: &Lists, after: &Lists, base: Millis, at: Millis) -> Self {
        let (sessions, gone) = changed_rows(&before.sessions, &after.sessions);
        Self {
            base,
            at,
            sessions,
            gone,
            projects: (before.projects != after.projects).then(|| after.projects.clone()),
            waiting: (before.waiting != after.waiting).then(|| after.waiting.clone()),
            queues: (before.queues != after.queues).then(|| after.queues.clone()),
            catalog: (before.catalog != after.catalog).then(|| after.catalog.clone()),
            agent_signed_in: (before.agent_signed_in != after.agent_signed_in)
                .then_some(after.agent_signed_in).flatten(),
            accounts: (before.accounts != after.accounts).then(|| after.accounts.clone()).flatten(),
            asked: (before.asked != after.asked).then(|| after.asked.clone()).flatten(),
            bots: (before.bots != after.bots)
                .then(|| after.bots.clone())
                .flatten(),
            pull_reason: (before.pull_reason != after.pull_reason).then(|| after.pull_reason.clone().unwrap_or_default()),
        }
    }

    pub fn empty(&self) -> bool {
        self.sessions.is_empty()
            && self.gone.is_empty()
            && self.projects.is_none()
            && self.waiting.is_none()
            && self.queues.is_none()
            && self.catalog.is_none()
            && self.agent_signed_in.is_none()
            && self.accounts.is_none()
            && self.asked.is_none()
            && self.bots.is_none()
            && self.pull_reason.is_none()
    }

    pub fn apply(self, copy: &Copy<Lists>, seen: Millis) -> Option<Copy<Lists>> {
        if copy.at != self.base || self.at <= self.base {
            return None;
        }
        let mut value = copy.value.clone();
        if !self.sessions.is_empty() || !self.gone.is_empty() {
            let mut rows: BTreeMap<_, _> = value
                .sessions
                .into_iter()
                .map(|row| (row.id.clone(), row))
                .collect();
            for id in self.gone {
                rows.remove(&id);
            }
            for row in self.sessions {
                rows.insert(row.id.clone(), row);
            }
            value.sessions = rows.into_values().collect();
        }
        if let Some(projects) = self.projects {
            value.projects = projects;
        }
        if let Some(waiting) = self.waiting {
            value.waiting = waiting;
        }
        if let Some(queues) = self.queues {
            value.queues = queues;
        }
        if let Some(catalog) = self.catalog {
            value.catalog = catalog;
        }
        if let Some(signed_in) = self.agent_signed_in {
            value.agent_signed_in = Some(signed_in);
        }
        if let Some(accounts) = self.accounts {
            value.accounts = Some(accounts);
        }
        if let Some(asked) = self.asked {
            value.asked = Some(asked);
        }
        if let Some(bots) = self.bots {
            value.bots = Some(bots);
        }
        if let Some(reason) = self.pull_reason {
            value.pull_reason = (!reason.is_empty()).then_some(reason);
        }
        Some(Copy {
            at: self.at,
            seen,
            short: copy.short.clone(),
            said: None,
            value,
        })
    }
}

#[derive(Default)]
pub(super) struct SendState {
    acknowledged: Option<(Millis, Arc<Lists>)>,
    pending: Option<(Millis, Millis, Arc<Lists>)>, // revision, first send time, list
    latest_revision: Millis,
    legacy: Option<([u8; 32], Millis)>,
}
impl SendState {
    pub fn acknowledge(&mut self, at: Millis) -> bool {
        if at == 0 {
            self.pending = None;
            self.acknowledged = None;
            return true;
        }
        if self.pending.as_ref().is_some_and(|(rev, _, _)| *rev == at) {
            let (_, _, lists) = self.pending.take().expect("matching pending");
            self.acknowledged = Some((at, lists));
            true
        } else {
            false
        }
    }

    /// Old peers get the original whole-copy spelling. Both formats share
    /// one sequence, including attempts that fail halfway through.
    // COMPAT(2027-03-11): Keep the complete list publisher for peers without delta support. Goes when no supported peer, client or rollback release uses the earlier protocol.
    pub async fn publish_legacy(
        &mut self,
        relay: &relay::Sender,
        host: &Host,
        mut content: Value,
        now: Millis,
        forced: bool,
    ) {
        self.acknowledged = None;
        self.pending = None;
        let digest = Sha256::digest(content.to_string()).into();
        if !forced
            && self
                .legacy
                .is_some_and(|(old, sent)| old == digest && now.saturating_sub(sent) < 60_000)
        {
            return;
        }
        let at = now.max(self.latest_revision.saturating_add(1));
        self.latest_revision = at;
        content["at"] = json!(at);
        if send_content(relay, host, "setupLists", &content, now).await {
            self.legacy = Some((digest, now));
        }
    }

    /// Return a revision the activity heartbeat can confirm without advancing the list.
    pub async fn publish(
        &mut self,
        relay: &relay::Sender,
        host: &Host,
        current: Arc<Lists>,
        now: Millis,
        forced: bool,
        peer: &Announcement,
    ) -> Option<Millis> {
        self.legacy = None;
        // Avoid an unbounded inflight queue when the recipient is away.
        // A missing acknowledgement is repaired by the next heartbeat.
        let expired = self
            .pending
            .as_ref()
            .is_some_and(|(_, sent, _)| !(0..60_000).contains(&now.saturating_sub(*sent)));
        if expired {
            // A peer may be unable to read this particular delta. Do not let
            // reconnect retries keep later, readable edits behind it forever.
            self.pending = None;
            self.acknowledged = None;
        }
        if !forced && self.pending.is_some() {
            return None;
        }
        // If the acknowledgement was lost, repeat the same delta. Either the receiver
        // still has its base or it can acknowledge the duplicate. Newer edits
        // follow as soon as this revision is acknowledged.
        let retry = self.pending.as_ref().filter(|_| self.acknowledged.is_some());
        let (at, first_sent, current) = match retry {
            Some((at, sent, pending)) => (*at, *sent, pending.clone()),
            None => (now.max(self.latest_revision.saturating_add(1)), now, current),
        };
        let (field, content) = if let Some((base, old)) = self.acknowledged.as_ref() {
            // Older readers age out the copy by its own receipt time, even while
            // receiving activity. Only they still need a periodic list revision.
            let confirm = peer.supports(REVISION);
            let refresh = !confirm && (forced || now.saturating_sub(*base) >= 60_000);
            if !refresh && Arc::ptr_eq(old, &current) {
                return confirm.then_some(*base);
            }
            let delta = Delta::between(old, &current, *base, at);
            if !refresh && delta.empty() {
                return confirm.then_some(*base);
            }
            (
                "setupListsDelta",
                serde_json::to_value(delta).expect("delta serializes"),
            )
        } else {
            let mut value = serde_json::to_value(current.as_ref()).expect("lists serialize");
            value["at"] = json!(at);
            ("setupLists", value)
        };
        // Only retransmissions of identical content reuse a revision.
        self.latest_revision = at;
        if send_content(relay, host, field, &content, now).await {
            self.pending = Some((at, first_sent, current));
        } else {
            // Some parts might have landed; don't try another delta until a
            // fresh complete copy has established the baseline.
            self.pending = None;
            self.acknowledged = None;
        }
        None
    }
}

const JOURNAL_FILE: &str = "lists-deltas-v1.jsonl";
const JOURNAL_LIMIT: u64 = 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Entry {
    seen: Millis,
    /// As its copy's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    short: Option<String>,
    delta: Delta,
}

/// The full copy remains a compatible restart seed; accepted changes live in
/// a bounded, synced journal beside it. After a crash replay only complete,
/// contiguous entries. An older binary ignores this additive file.
#[derive(Default)]
pub(super) struct Journals(BTreeMap<ComputerKey, u64>);

impl Journals {
    pub fn replay(&mut self, run: &Path, copies: &mut BTreeMap<ComputerKey, Arc<Copy<Lists>>>) {
        use std::io::BufRead;
        for (key, current) in copies.iter_mut() {
            let path = copy_path(run, key, JOURNAL_FILE);
            let Ok(file) = fs::File::open(path) else {
                continue;
            };
            let mut reader = io::BufReader::new(file);
            let mut length = 0u64;
            let mut line = Vec::new();
            loop {
                line.clear();
                let Ok(bytes) = reader.read_until(b'\n', &mut line) else {
                    break;
                };
                if bytes == 0 || line.last() != Some(&b'\n') {
                    break;
                }
                let Ok(Entry { seen, short, delta }) = serde_json::from_slice::<Entry>(&line) else {
                    break;
                };
                if delta.at > current.at {
                    let Some(mut next) = delta.apply(current, seen) else {
                        break;
                    };
                    next.short = short.or(next.short);
                    *current = Arc::new(next);
                }
                length += bytes as u64;
            }
            self.0.insert(*key, length);
        }
    }

    pub fn clear(&mut self, run: &Path, key: ComputerKey) -> io::Result<()> {
        let path = copy_path(run, &key, JOURNAL_FILE);
        let result = kuvo_store::files::remove_file_synced(&path);
        if result.is_ok() || !path.exists() {
            self.0.remove(&key);
        }
        result
    }

    fn append(
        &mut self,
        run: &Path,
        key: ComputerKey,
        entry: &Entry,
        copy: &Copy<Lists>,
    ) -> io::Result<()> {
        let mut bytes = serde_json::to_vec(entry).map_err(io::Error::other)?;
        bytes.push(b'\n');
        let length = self.0.get(&key).copied().unwrap_or(0);
        if length.saturating_add(bytes.len() as u64) >= JOURNAL_LIMIT {
            // Checkpoint first: if interrupted before removing the journal,
            // all its old revisions are skipped by replay.
            copy.keep(&copy_path(run, &key, LIST_FILE))?;
            // The new seed is already durable; a cleanup failure cannot
            // invalidate it. Replay skips all earlier journal revisions.
            if let Err(error) = self.clear(run, key) {
                eprintln!("Removing covered list journal: {error}");
            }
            return Ok(());
        }
        kuvo_store::files::append_staged_line(&copy_path(run, &key, JOURNAL_FILE), length, &bytes)?;
        self.0.insert(key, length + bytes.len() as u64);
        Ok(())
    }
}

/// Take a delta, or explicitly ask for a full copy if its base was missed.
pub(super) fn take(
    run: &Path,
    key: ComputerKey,
    value: Value,
    now: Millis,
    pending: &mut BTreeMap<ComputerKey, Parts>,
    copies: &mut BTreeMap<ComputerKey, Arc<Copy<Lists>>>,
    journals: &mut Journals,
) -> io::Result<Option<Millis>> {
    let Some(said) = whole(key, value, pending) else { return Ok(None) };
    let (delta, partly) = later::partly(|| Delta::deserialize(&said));
    let Ok(delta) = delta else { return Ok(None) };
    if let Some(before) = copies.get(&key) {
        if before.at >= delta.at {
            return Ok(Some(before.at)); // duplicate or delayed mail
        }
        if let Some(mut copy) = delta.clone().apply(before, now) {
            let short = partly.then(|| KNOWS.to_owned());
            copy.short = short.clone().or(copy.short);
            journals.append(run, key, &Entry { seen: now, short, delta }, &copy)?;
            copies.insert(key, Arc::new(copy));
            return Ok(Some(copies[&key].at));
        }
    }
    // Zero isn't a usable revision: the sender must send a complete copy.
    Ok(Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inventory() -> Lists {
        let local = json!({
            "epoch":"fixture","seq":1,"gone":{},"projects":{},
            "sessions": (0..2000).map(|n| (format!("ses_{n:04}"), json!({
                "facts":{"kind":"chat","directory":"/scratch","created":1,"updated":2,"title":format!("Conversation {n}")},
                "place":"bridge",
            }))).collect::<BTreeMap<_,_>>()
        });
        lists::Local {
            list: Some(serde_json::from_value(local).unwrap()),
            bots: Some(BTreeMap::new()),
            ..Default::default()
        }
        .publication()
        .unwrap()
    }

    /// A computer that updates tells its rows' coding agents as any changed row: they're kept, and
    /// read again after a restart, beside the rows that name none.
    #[test]
    fn a_rows_coding_agent_comes_with_a_change_and_is_kept() {
        let scratch = tempfile::tempdir().unwrap();
        let key = [1; 32];
        let (mut parts, mut copies, mut journals) = (BTreeMap::new(), BTreeMap::new(), Journals::default());
        let before = inventory();
        let mut full = serde_json::to_value(&before).unwrap();
        assert!(full["sessions"][7].get("agent").is_none());
        full["at"] = json!(10);
        take_copy(scratch.path(), key, LIST_FILE, Some(full), 10, &mut parts, &mut copies).unwrap();
        let mut after = before.clone();
        Arc::make_mut(&mut after.sessions[7]).agent = Some("claude-code".into());
        let delta = serde_json::to_value(Delta::between(&before, &after, 10, 11)).unwrap();
        assert_eq!(delta["sessions"].as_array().unwrap().len(), 1);
        let taken = take(scratch.path(), key, delta, 11, &mut parts, &mut copies, &mut journals).unwrap();
        assert_eq!(taken, Some(11));
        assert_eq!(copies[&key].value, after);
        let kept = Copy::<Lists>::load(&copy_path(scratch.path(), &key, LIST_FILE)).unwrap();
        let mut restarted = BTreeMap::from([(key, Arc::new(kept))]);
        Journals::default().replay(scratch.path(), &mut restarted);
        assert_eq!(restarted[&key].value.sessions[7].agent.as_deref(), Some("claude-code"));
        assert_eq!(restarted[&key].value.sessions[8].agent, None);
    }

    #[test]
    fn a_megabyte_of_edits_is_checkpointed_and_later_edits_survive_restart() {
        let scratch = tempfile::tempdir().unwrap();
        let run = scratch.path();
        let key = [1; 32];
        let seed = copy_path(run, &key, LIST_FILE);
        let journal = copy_path(run, &key, JOURNAL_FILE);
        let mut rows = inventory();
        let mut full = serde_json::to_value(&rows).unwrap();
        full["at"] = json!(1);
        let (mut parts, mut copies) = (BTreeMap::new(), BTreeMap::new());
        take_copy(run, key, LIST_FILE, Some(full), 1, &mut parts, &mut copies).unwrap();
        let mut journals = Journals::default();
        for at in 2..=5 {
            // A batch of 2,000 title edits spans the checkpoint boundary.
            let mut next = rows.clone();
            for row in &mut next.sessions {
                Arc::make_mut(row).facts.title = Some(format!("Revision {at} {}", "x".repeat(100)));
            }
            let delta = serde_json::to_value(Delta::between(&rows, &next, at - 1, at)).unwrap();
            assert_eq!(take(run, key, delta, at, &mut parts, &mut copies, &mut journals).unwrap(), Some(at));
            assert!(fs::metadata(&journal).map_or(!journal.exists(), |m| m.len() < 1024 * 1024));
            copies = BTreeMap::from([(key, Arc::new(Copy::<Lists>::load(&seed).unwrap()))]);
            journals = Journals::default();
            journals.replay(run, &mut copies);
            assert_eq!(copies[&key].at, at);
            assert_eq!(copies[&key].value, next);
            rows = next;
        }
        assert!(Copy::<Lists>::load(&seed).unwrap().at > 1);
    }

    #[test]
    fn three_computers_take_a_changed_row_and_a_missed_change_resyncs() {
        let scratch = tempfile::tempdir().unwrap();
        let initial = inventory();
        let mut changed = initial.clone();
        Arc::make_mut(&mut changed.sessions[123]).facts.title = Some("A changed conversation".into());
        let delta = Delta::between(&initial, &changed, 10, 11);
        let whole_bytes = serde_json::to_vec(&initial).unwrap().len();
        let delta_bytes = serde_json::to_vec(&delta).unwrap().len();
        eprintln!(
            "three recipients: full {} bytes, delta {} bytes",
            whole_bytes * 3,
            delta_bytes * 3
        );
        assert!(delta_bytes < 512);
        let key = [1; 32];
        let mut copies = BTreeMap::new();
        let mut parts = BTreeMap::new();
        let mut journals = Journals::default();
        let full = |lists: &Lists, at: i64| {
            let mut value = serde_json::to_value(lists).unwrap();
            value["at"] = json!(at);
            value
        };
        take_copy(
            scratch.path(),
            key,
            LIST_FILE,
            Some(full(&initial, 10)),
            10,
            &mut parts,
            &mut copies,
        )
        .unwrap();
        assert_eq!(
            take(
                scratch.path(),
                key,
                serde_json::to_value(&delta).unwrap(),
                11,
                &mut parts,
                &mut copies,
                &mut journals,
            )
            .unwrap(),
            Some(11)
        );
        assert_eq!(copies[&key].value, changed);
        let full_path = copy_path(scratch.path(), &key, LIST_FILE);
        let journal_path = copy_path(scratch.path(), &key, JOURNAL_FILE);
        let mut restarted = BTreeMap::from([(
            key,
            Arc::new(Copy::<Lists>::load(&full_path).unwrap()),
        )]);
        let mut replay = Journals::default();
        replay.replay(scratch.path(), &mut restarted);
        assert_eq!(restarted[&key].value, changed);
        eprintln!(
            "receiver write: full {} bytes, journal {} bytes",
            fs::metadata(full_path).unwrap().len(),
            fs::metadata(journal_path).unwrap().len()
        );
        // Duplicate mail doesn't change or remove rows, but acknowledges the kept revision.
        assert_eq!(
            take(
                scratch.path(),
                key,
                serde_json::to_value(&delta).unwrap(),
                12,
                &mut parts,
                &mut copies,
                &mut journals,
            )
            .unwrap(),
            Some(11)
        );
        let mut next = changed.clone();
        next.sessions.remove(1000);
        let mut newest = next.clone();
        Arc::make_mut(&mut newest.sessions[1]).facts.title = Some("After the missing change".into());
        let skipped = Delta::between(&next, &newest, 12, 13);
        assert_eq!(
            take(
                scratch.path(),
                key,
                serde_json::to_value(skipped).unwrap(),
                13,
                &mut parts,
                &mut copies,
                &mut journals,
            )
            .unwrap(),
            Some(0)
        );
        assert_eq!(copies[&key].value, changed);
        take_copy(
            scratch.path(),
            key,
            LIST_FILE,
            Some(full(&newest, 14)),
            14,
            &mut parts,
            &mut copies,
        )
        .unwrap();
        journals.clear(scratch.path(), key).unwrap();
        assert_eq!(copies[&key].value, newest);
        let kept = Copy::<Lists>::load(&copy_path(scratch.path(), &key, LIST_FILE)).unwrap();
        assert_eq!(kept.value, newest);
        // Losing power during append leaves at most an unacknowledged torn
        // tail. The next accepted append truncates it, even after restart.
        let mut latest = newest.clone();
        Arc::make_mut(&mut latest.sessions[1]).facts.title = Some("After reboot".into());
        let entry = Delta::between(&newest, &latest, 14, 15);
        let path = copy_path(scratch.path(), &key, JOURNAL_FILE);
        fs::write(&path, b"{torn").unwrap();
        journals.replay(scratch.path(), &mut copies);
        assert_eq!(
            take(
                scratch.path(),
                key,
                serde_json::to_value(entry).unwrap(),
                15,
                &mut parts,
                &mut copies,
                &mut journals
            )
            .unwrap(),
            Some(15)
        );
        let mut from_disk = BTreeMap::from([(key, Arc::new(kept))]);
        Journals::default().replay(scratch.path(), &mut from_disk);
        assert_eq!(from_disk[&key].value, latest);
        // If the full seed reached disk but retirement of its old journal
        // didn't, replay must not roll it backwards or apply it twice.
        kept::write(
            &copy_path(scratch.path(), &key, LIST_FILE),
            copies[&key].as_ref(),
        )
        .unwrap();
        let mut from_checkpoint = BTreeMap::from([(
            key,
            Arc::new(
                Copy::<Lists>::load(&copy_path(scratch.path(), &key, LIST_FILE)).unwrap(),
            ),
        )]);
        Journals::default().replay(scratch.path(), &mut from_checkpoint);
        assert_eq!(from_checkpoint[&key].value, latest);
    }
}
