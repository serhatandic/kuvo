//! Revisioned list mail. A recipient applies a delta only to its exact base.
//! On ordered connections, small edits can name the preceding edit directly.
//! A gap at the next edit or heartbeat starts the usual inventory comparison.
use super::*;
use lists::{BotActivity, Catalog, Project, Queued, Session, Waiting};

pub const FEATURE: &str = "line.setup-list-deltas";
pub(super) const REVISION: &str = "line.setup-lists-revision";
/// Lists kept from before a restart are compared with these before anything is sent again.
pub(super) const CHECK: &str = "line.setup-lists-check";
/// Reads which bots and projects changed, where one before gets all of them (`Delta::by_rows`).
pub(super) const ROWS: &str = "line.setup-list-rows";
/// Reads what changed of a session, where one before gets its whole row (`fields`).
pub(super) const FIELDS: &str = "line.setup-list-fields";
/// Small changes can follow one another without a receipt for each.
pub(super) const CHAIN: &str = "line.setup-list-chain";

/// (Which sessions are at work, and what waits for the person since when, are said whether or not
/// somebody looks: the Work Queue of every computer shows its items' statuses by it.)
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
    #[serde(default, rename = "projectRows", deserialize_with = "later::rows", skip_serializing_if = "Vec::is_empty")]
    project_rows: Vec<Project>,
    #[serde(default, rename = "projectsGone", skip_serializing_if = "Vec::is_empty")]
    projects_gone: Vec<String>,
    #[serde(default, rename = "botRows", deserialize_with = "later::rows", skip_serializing_if = "BTreeMap::is_empty")]
    bot_rows: BTreeMap<String, BotActivity>,
    #[serde(default, rename = "botsGone", skip_serializing_if = "Vec::is_empty")]
    bots_gone: Vec<String>,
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

/// Each project by its folder, or none where their order isn't that of their folders.
fn by_folder(projects: &[Project]) -> Option<BTreeMap<&str, &Project>> {
    projects.is_sorted_by(|a, b| a.directory < b.directory).then(|| projects.iter().map(|row| (row.directory.as_str(), row)).collect())
}

/// The rows of `now` that `was` hasn't as they are, and the names of those only `was` has.
fn differing<'a, T: PartialEq>(was: &BTreeMap<&'a str, &'a T>, now: &BTreeMap<&'a str, &'a T>) -> (Vec<(&'a str, &'a T)>, Vec<&'a str>) {
    (
        now.iter().filter(|(name, row)| was.get(*name) != Some(*row)).map(|(name, row)| (*name, *row)).collect(),
        was.keys().filter(|name| !now.contains_key(*name)).copied().collect(),
    )
}

/// What `after` says otherwise than `before`: each field as it's now, or null where it's gone. None
/// where that can't say it.
fn changed_fields(before: &Value, after: &Value) -> Option<Value> {
    fn changed(before: &Value, after: &Value) -> Value {
        let (Some(was), Some(now)) = (before.as_object(), after.as_object()) else { return after.clone() };
        let gone = was.keys().filter(|name| !now.contains_key(*name)).map(|name| (name.clone(), Value::Null));
        gone.chain(now.iter().filter(|(name, value)| was.get(*name) != Some(*value))
            .map(|(name, value)| (name.clone(), was.get(name).map_or_else(|| value.clone(), |was| changed(was, value))))).collect()
    }
    let fields = changed(before, after);
    let mut made = before.clone();
    set_fields(&mut made, fields.clone());
    (made == *after).then_some(fields)
}

fn set_fields(row: &mut Value, fields: Value) {
    match (row, fields) {
        (Value::Object(row), Value::Object(fields)) => for (name, value) in fields {
            if value.is_null() {
                row.shift_remove(&name);
            } else {
                set_fields(row.entry(name).or_insert(Value::Null), value);
            }
        },
        (row, value) => *row = value,
    }
}

/// `delta` as it's sent to one that reads what changed of a session: `sessionFields`, by its id.
fn by_fields(delta: &Delta, before: &Lists) -> Value {
    let mut said = serde_json::to_value(delta).expect("delta serializes");
    let was: BTreeMap<_, _> = {
        let changed: BTreeSet<_> = delta.sessions.iter().map(|row| row.id.as_str()).collect();
        before.sessions.iter().filter(|row| changed.contains(row.id.as_str())).map(|row| (row.id.as_str(), row)).collect()
    };
    let mut fields = serde_json::Map::new();
    if let Some(rows) = said.get_mut("sessions").and_then(Value::as_array_mut) {
        rows.retain(|row| {
            let id = row["id"].as_str().unwrap_or_default();
            let changed = was.get(id).and_then(|was| changed_fields(&serde_json::to_value(was).ok()?, row));
            let whole = changed.is_none();
            if let Some(changed) = changed {
                fields.insert(id.to_owned(), changed);
            }
            whole
        });
    }
    if !fields.is_empty() {
        if said["sessions"].as_array().is_some_and(Vec::is_empty) {
            said.as_object_mut().unwrap().shift_remove("sessions");
        }
        said["sessionFields"] = Value::Object(fields);
    }
    said
}

/// The rows that `sessionFields` makes of those here, among the others told. False where one isn't here.
fn whole_rows(said: &mut Value, copy: &Copy<Lists>) -> bool {
    let Some(Value::Object(mut fields)) = said.as_object_mut().and_then(|said| said.shift_remove("sessionFields")) else { return true };
    if said["base"].as_i64() != Some(copy.at) {
        return true; // (Not taken: it's from before, or made of something else.)
    }
    let mut rows = Vec::with_capacity(fields.len());
    for row in &copy.value.sessions {
        if let Some(changed) = fields.shift_remove(&row.id) {
            let Ok(mut row) = serde_json::to_value(row) else { return false };
            set_fields(&mut row, changed);
            rows.push(row);
        }
    }
    // (One a later Kuvo tells in a way this one can't read was left out, and stays so.)
    if !fields.is_empty() && copy.short.is_none() {
        return false;
    }
    match said.get_mut("sessions").and_then(Value::as_array_mut) {
        Some(sessions) => sessions.extend(rows),
        None => said["sessions"] = Value::Array(rows),
    }
    true
}

impl Delta {
    /// The same change, with only the bots and projects that differ from `before`.
    fn by_rows(mut self, before: &Lists) -> Self {
        if let (Some(was), Some(now)) = (&before.bots, &self.bots) {
            let (rows, gone) = differing(
                &was.iter().map(|(id, bot)| (id.as_str(), bot)).collect(),
                &now.iter().map(|(id, bot)| (id.as_str(), bot)).collect(),
            );
            // A name, look or job is announced separately. Only compare
            // the wire fields of rows whose in-memory values differ.
            self.bot_rows = rows.into_iter().filter(|(id, bot)| {
                was.get(*id).is_none_or(|old| json!(old) != json!(bot))
            }).map(|(id, bot)| (id.to_owned(), bot.clone())).collect();
            self.bots_gone = gone.into_iter().map(str::to_owned).collect();
            self.bots = None;
        }
        if let Some(now) = self.projects.take() {
            let rows = by_folder(&before.projects).zip(by_folder(&now)).map(|(was, now)| {
                let (rows, gone) = differing(&was, &now);
                (rows.into_iter().map(|(_, row)| row.clone()).collect(), gone.into_iter().map(str::to_owned).collect())
            });
            match rows {
                Some((rows, gone)) => (self.project_rows, self.projects_gone) = (rows, gone),
                None => self.projects = Some(now),
            }
        }
        self
    }

    /// As every Kuvo reads it, made from what it led to: what's kept on disk outlives this version.
    fn whole(mut self, after: &Lists) -> Self {
        if !self.bot_rows.is_empty() || !self.bots_gone.is_empty() {
            self.bots.clone_from(&after.bots);
            (self.bot_rows, self.bots_gone) = Default::default();
        }
        if !self.project_rows.is_empty() || !self.projects_gone.is_empty() {
            self.projects = Some(after.projects.clone());
            (self.project_rows, self.projects_gone) = Default::default();
        }
        self
    }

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
            project_rows: vec![],
            projects_gone: vec![],
            bot_rows: BTreeMap::new(),
            bots_gone: vec![],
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
            && self.bot_rows.is_empty() && self.bots_gone.is_empty()
            && self.project_rows.is_empty() && self.projects_gone.is_empty()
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
        if !self.bot_rows.is_empty() || !self.bots_gone.is_empty() {
            let bots = value.bots.get_or_insert_default();
            bots.retain(|id, _| !self.bots_gone.contains(id));
            bots.extend(self.bot_rows);
        }
        if !self.project_rows.is_empty() || !self.projects_gone.is_empty() {
            let mut rows: BTreeMap<_, _> = value.projects.into_iter().map(|row| (row.directory.clone(), row)).collect();
            rows.retain(|folder, _| !self.projects_gone.contains(folder));
            rows.extend(self.project_rows.into_iter().map(|row| (row.directory.clone(), row)));
            value.projects = rows.into_values().collect();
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

/// This computer's lists in digests, for one that may have kept them from before this one
/// restarted: of each part, and of the sessions in as many groups as `rows`, by their ids.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Check {
    at: Millis,
    parts: BTreeMap<String, String>,
    rows: Vec<String>,
}

/// What it has of them: the revision it keeps, the parts that differ, and every session it has of
/// the groups that differ, with its digest.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Has {
    pub at: Millis,
    base: Millis,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    parts: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    groups: BTreeSet<usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    rows: BTreeMap<String, String>,
    /// The digests of the parts the check doesn't know yet: they needn't come once it does.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    unread: BTreeMap<String, String>,
}

impl Has {
    pub fn same(&self) -> bool {
        self.parts.is_empty() && self.groups.is_empty()
    }
}

/// The parts a computer that just started may not have read yet, while the others keep them from
/// before: none is said to be gone for that.
fn unread(lists: &Lists) -> [(&'static str, bool); 3] {
    [
        ("agentSignedIn", lists.agent_signed_in.is_none()),
        ("accounts", lists.accounts.is_none()),
        ("asked", lists.asked.is_none()),
    ]
}

/// Past this many sessions in the groups that differ, all the lists go again.
const HAS_ROWS: usize = 500;

fn digest(value: &impl Serialize) -> String {
    encode(&Sha256::digest(serde_json::to_vec(value).expect("lists serialize"))[..9])
}

fn group(id: &str, groups: usize) -> usize {
    let hash = Sha256::digest(id);
    u32::from_be_bytes([hash[0], hash[1], hash[2], hash[3]]) as usize % groups
}

fn part_digests(lists: &Lists) -> BTreeMap<String, String> {
    [
        ("projects", digest(&lists.projects)),
        ("waiting", digest(&lists.waiting)),
        ("queues", digest(&lists.queues)),
        ("catalog", digest(&lists.catalog)),
        ("agentSignedIn", digest(&lists.agent_signed_in)),
        ("accounts", digest(&lists.accounts)),
        ("asked", digest(&lists.asked)),
        ("bots", digest(&lists.bots)),
        ("pullReason", digest(&lists.pull_reason)),
    ]
    .map(|(name, digest)| (name.to_owned(), digest))
    .into()
}

/// Each group's sessions, by id, with their digests.
fn row_digests(lists: &Lists, groups: usize) -> Vec<BTreeMap<&str, String>> {
    let mut rows = vec![BTreeMap::new(); groups];
    for row in &lists.sessions {
        rows[group(&row.id, groups)].insert(row.id.as_str(), digest(row));
    }
    rows
}

impl Check {
    pub(super) fn of(lists: &Lists, at: Millis) -> Self {
        let groups = (lists.sessions.len() / 16).clamp(1, 256);
        Self { at, parts: part_digests(lists), rows: row_digests(lists, groups).iter().map(digest).collect() }
    }
}

/// What this computer kept of another's lists, held against its check. None where they come whole.
pub(super) fn compare(check: &Value, kept: Option<&Copy<Lists>>) -> Option<Has> {
    let check: Check = serde_json::from_value(check.clone()).ok()?;
    // (At no revision: an earlier Kuvo here read it in part, and all of it is wanted once.)
    let kept = kept.filter(|kept| kept.at > 0)?;
    if !(1..=256).contains(&check.rows.len()) {
        return None;
    }
    let mine = part_digests(&kept.value);
    let rows = row_digests(&kept.value, check.rows.len());
    let groups: BTreeSet<_> = rows.iter().zip(&check.rows).enumerate()
        .filter(|(_, (mine, told))| digest(mine) != **told)
        .map(|(n, _)| n)
        .collect();
    let none = digest(&None::<()>);
    let has = Has {
        unread: unread(&kept.value).iter().filter(|(name, none_here)| !none_here && check.parts.get(*name) == Some(&none))
            .map(|(name, _)| ((*name).to_owned(), mine[*name].clone())).collect(),
        at: check.at,
        base: kept.at,
        // (A part one of the two doesn't know differs.)
        parts: mine.keys().chain(check.parts.keys()).filter(|name| mine.get(*name) != check.parts.get(*name)).cloned().collect(),
        rows: groups.iter().flat_map(|n| &rows[*n]).map(|(id, digest)| ((*id).to_owned(), digest.clone())).collect(),
        groups,
    };
    (has.rows.len() <= HAS_ROWS).then_some(has)
}

/// The change that makes the lists `has` tells of these. None where a change can't say it.
fn difference(lists: &Lists, check: &Check, has: &Has, at: Millis) -> Option<Delta> {
    let differs = |name: &str| has.parts.contains(name);
    // (A change says what a part is now, never that it's gone.)
    if has.parts.iter().any(|name| !check.parts.contains_key(name))
        || lists.bots.is_none() && differs("bots")
        || has.groups.iter().any(|group| *group >= check.rows.len())
    {
        return None;
    }
    let rows = row_digests(lists, check.rows.len());
    let here: BTreeMap<&str, &String> = has.groups.iter().flat_map(|n| &rows[*n]).map(|(id, digest)| (*id, digest)).collect();
    Some(Delta {
        base: has.base,
        at,
        sessions: lists.sessions.iter()
            .filter(|row| here.get(row.id.as_str()).is_some_and(|digest| has.rows.get(&row.id) != Some(*digest)))
            .cloned()
            .collect(),
        gone: has.rows.keys().filter(|id| !here.contains_key(id.as_str())).cloned().collect(),
        projects: differs("projects").then(|| lists.projects.clone()),
        waiting: differs("waiting").then(|| lists.waiting.clone()),
        queues: differs("queues").then(|| lists.queues.clone()),
        catalog: differs("catalog").then(|| lists.catalog.clone()),
        agent_signed_in: lists.agent_signed_in.filter(|_| differs("agentSignedIn")),
        accounts: lists.accounts.clone().filter(|_| differs("accounts")),
        asked: lists.asked.clone().filter(|_| differs("asked")),
        bots: lists.bots.clone().filter(|_| differs("bots")),
        project_rows: vec![],
        projects_gone: vec![],
        bot_rows: BTreeMap::new(),
        bots_gone: vec![],
        pull_reason: differs("pullReason").then(|| lists.pull_reason.clone().unwrap_or_default()),
    })
}

/// Whether lists that nobody confirmed go again, before a minute is over.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Repeat {
    No,
    Asked,
    AtOnce,
}

/// For how long lists sent are taken to be still on their way to one that asks.
pub(super) const ON_THE_WAY: Millis = 3_000;

#[derive(Default)]
pub(super) struct SendState {
    baseline: Option<(Millis, Arc<Lists>)>,
    // What the other computer is asked to compare with what it kept: when it was first asked, and
    // the lists. Once until it confirms them, so that what it can't take goes whole at last.
    checking: Option<(Check, Millis, Arc<Lists>)>,
    checked: bool,
    pending: Option<(Millis, Millis, Arc<Lists>)>, // revision, first send time, list
    latest_revision: Millis,
    // It asked while they were taken to be on their way: they go again if it doesn't confirm them.
    asked: bool,
    // What it has of the parts that weren't read here yet when it compared.
    unread: BTreeMap<String, String>,
    legacy: Option<([u8; 32], Millis)>,
}
impl SendState {
    /// Whether what it asked for is still to be confirmed.
    pub fn asked_again(&self) -> bool {
        self.asked && (self.pending.is_some() || self.checking.is_some())
    }

    pub fn acknowledge(&mut self, at: Millis) -> bool {
        if at == 0 {
            self.pending = None;
            self.baseline = None;
            self.checking = None;
            return true;
        }
        if self.pending.as_ref().is_some_and(|(rev, _, _)| *rev == at) {
            let (_, _, lists) = self.pending.take().expect("matching pending");
            self.baseline = Some((at, lists));
            self.checked = false;
            true
        } else {
            false
        }
    }

    /// Takes what the other computer kept as the baseline, where it's these lists, or sends what
    /// makes it these. True once there's a baseline to go on from.
    pub async fn answer(&mut self, relay: &relay::Sender, host: &Host, has: &Has, now: Millis, long: bool) -> bool {
        let Some((check, _, lists)) = self.checking.take_if(|(check, ..)| check.at == has.at) else { return false };
        // (Never behind what it keeps, whatever this computer's clock says.)
        self.latest_revision = self.latest_revision.max(has.base);
        if has.same() {
            self.baseline = Some((has.base, lists));
            self.checked = false;
            return true;
        }
        let at = now.max(self.latest_revision.saturating_add(1));
        // (The lists go whole at the next round otherwise.)
        let Some(delta) = difference(&lists, &check, has, at) else { return true };
        self.unread = has.unread.clone();
        if delta.empty() {
            self.baseline = Some((has.base, lists));
            self.checked = false;
            return true;
        }
        self.latest_revision = at;
        if send_content(relay, host, "setupListsDelta", &serde_json::to_value(delta).expect("delta serializes"), now, long).await {
            self.pending = Some((at, now, lists));
        }
        false
    }

    /// Takes a part that's read by now as told, where it's what the other computer kept.
    fn read_since(&mut self, current: &Lists) {
        let Some((_, told)) = self.baseline.as_mut().filter(|_| !self.unread.is_empty()) else { return };
        for ((name, before), (_, now)) in unread(told).into_iter().zip(unread(current)) {
            if !before || now { continue; }
            let Some(theirs) = self.unread.remove(name) else { continue };
            match name {
                "agentSignedIn" if theirs == digest(&current.agent_signed_in) => Arc::make_mut(told).agent_signed_in = current.agent_signed_in,
                "accounts" if theirs == digest(&current.accounts) => Arc::make_mut(told).accounts = current.accounts.clone(),
                "asked" if theirs == digest(&current.asked) => Arc::make_mut(told).asked = current.asked.clone(),
                _ => {}
            }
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
        self.baseline = None;
        self.pending = None;
        self.checking = None;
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
        if send_content(relay, host, "setupLists", &content, now, false).await {
            self.legacy = Some((digest, now));
        }
    }

    /// Return a revision the activity heartbeat can confirm without advancing the list. With
    /// `along`, a small change is left there for a mail that goes right after this.
    pub async fn publish(
        &mut self,
        relay: &relay::Sender,
        host: &Host,
        current: Arc<Lists>,
        now: Millis,
        repeat: Repeat,
        peer: &Announcement,
        along: Option<&mut Option<Value>>,
    ) -> Option<Millis> {
        self.legacy = None;
        let forced = repeat != Repeat::No;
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
            self.baseline = None;
        }
        let waits = |sent: Millis| match repeat {
            Repeat::No => true,
            Repeat::Asked => (0..ON_THE_WAY).contains(&now.saturating_sub(sent)),
            Repeat::AtOnce => false,
        };
        if self.pending.as_ref().is_some_and(|(_, sent, _)| waits(*sent)) {
            self.asked |= repeat == Repeat::Asked;
            return None;
        }
        // Nothing is known here of what it has, as this computer just started or that one was
        // away: it may have kept these lists, which go whole only if it hasn't or can't say.
        if self.baseline.is_none() && self.pending.is_none() {
            if let Some((_, asked, _)) = self.checking.as_ref().filter(|(_, asked, _)| (0..60_000).contains(&now.saturating_sub(*asked))) {
                if waits(*asked) {
                    self.asked |= repeat == Repeat::Asked;
                    return None;
                }
            } else if self.checked || !peer.supports(CHECK) {
                self.checking = None;
            } else {
                let at = now.max(self.latest_revision.saturating_add(1));
                self.latest_revision = at;
                self.checked = true;
                self.checking = Some((Check::of(&current, at), now, current.clone()));
            }
            if let Some((check, ..)) = &self.checking {
                self.asked = false;
                let _ = relay.mail(host.clone(), envelope(json!({"at":now,"setupListsCheck":check}))).await;
                return None;
            }
        }
        // If the acknowledgement was lost, repeat the same delta. Either the receiver
        // still has its base or it can acknowledge the duplicate. Newer edits
        // follow as soon as this revision is acknowledged.
        let retry = self.pending.as_ref().filter(|_| self.baseline.is_some());
        let (at, first_sent, current) = match retry {
            Some((at, sent, pending)) => (*at, *sent, pending.clone()),
            None => (now.max(self.latest_revision.saturating_add(1)), now, current),
        };
        self.read_since(&current);
        let (field, mut content) = if let Some((base, old)) = self.baseline.as_ref() {
            // Older readers age out the copy by its own receipt time, even while
            // receiving activity. Only they still need a periodic list revision.
            let confirm = peer.supports(REVISION);
            let refresh = !confirm && (forced || now.saturating_sub(*base) >= 60_000);
            if !refresh && Arc::ptr_eq(old, &current) {
                return confirm.then_some(*base);
            }
            let delta = Delta::between(old, &current, *base, at);
            let delta = if peer.supports(ROWS) { delta.by_rows(old) } else { delta };
            if !refresh && delta.empty() {
                return confirm.then_some(*base);
            }
            let content = if peer.supports(FIELDS) { by_fields(&delta, old) } else { serde_json::to_value(delta).expect("delta serializes") };
            ("setupListsDelta", content)
        } else {
            self.unread.clear();
            let mut value = serde_json::to_value(current.as_ref()).expect("lists serialize");
            value["at"] = json!(at);
            ("setupLists", value)
        };
        self.asked = false;
        // Only retransmissions of identical content reuse a revision.
        self.latest_revision = at;
        let sent = match along.filter(|_| field == "setupListsDelta" && content.to_string().len() <= ALONG) {
            Some(along) => {
                // A new small edit will be checked by the next base or
                // setupListsAt. Keep positive receipts for repairs and retries.
                if self.pending.is_none() && peer.supports(CHAIN) && peer.supports(REVISION) && peer.supports(CHECK) {
                    content["chain"] = json!(true);
                    *along = Some(content);
                    self.baseline = Some((at, current));
                    self.checked = false;
                    return None;
                }
                *along = Some(content);
                true
            }
            None => send_content(relay, host, field, &content, now, peer.supports(crate::parts::LONG_FEATURE)).await,
        };
        if sent {
            self.pending = Some((at, first_sent, current));
        } else {
            // Some parts might have landed; don't try another delta until a
            // fresh complete copy has established the baseline.
            self.pending = None;
            self.baseline = None;
        }
        None
    }
}

const JOURNAL_FILE: &str = "lists-deltas-v1.jsonl";
/// At least this much, and as much as the full copy has: writing that whole costs no more than the
/// changes did.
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
        let whole = copy_path(run, &key, LIST_FILE);
        let limit = fs::metadata(&whole).map_or(0, |whole| whole.len()).max(JOURNAL_LIMIT);
        if length.saturating_add(bytes.len() as u64) >= limit {
            // Checkpoint first: if interrupted before removing the journal,
            // all its old revisions are skipped by replay.
            copy.keep(&whole)?;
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
    let Some(mut said) = whole(key, value, pending) else { return Ok(None) };
    if copies.get(&key).is_some_and(|copy| !whole_rows(&mut said, copy)) {
        return Ok(Some(0));
    }
    let (delta, partly) = later::partly(|| Delta::deserialize(&said));
    let Ok(delta) = delta else { return Ok(None) };
    if let Some(before) = copies.get(&key) {
        if before.at >= delta.at {
            return Ok(Some(before.at)); // duplicate or delayed mail
        }
        if let Some(mut copy) = delta.clone().apply(before, now) {
            let short = partly.then(|| KNOWS.to_owned());
            copy.short = short.clone().or(copy.short);
            let entry = Entry { seen: now, short, delta: delta.whole(&copy.value) };
            journals.append(run, key, &entry, &copy)?;
            for id in &entry.delta.gone {
                kuvo_pictures::Copies::at(&copy_path(run, &key, "")).forget(id);
            }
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

    #[allow(clippy::too_many_arguments)]
    fn take_copy(
        run: &Path, key: ComputerKey, file: &str, value: Option<Value>, seen: Millis,
        parts: &mut BTreeMap<ComputerKey, Parts>, copies: &mut BTreeMap<ComputerKey, Arc<Copy<Lists>>>,
    ) -> io::Result<Option<Millis>> {
        super::super::take_copy(key, value, seen, parts, copies, |copy| copy.keep(&copy_path(run, &key, file)))
    }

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

    /// Whatever one kept, what's sent after the comparison makes it these lists, or they go whole.
    #[test]
    fn a_kept_copy_is_brought_up_to_date_from_its_digests() {
        let now = inventory();
        let mut kept = now.clone();
        let copy = |value: &Lists| Copy::new(40, 1, value.clone());
        let sent = |lists: &Lists, kept: &Lists| {
            let check = Check::of(lists, 90);
            let has = compare(&serde_json::to_value(&check).unwrap(), Some(&copy(kept)))?;
            let has: Has = serde_json::from_value(serde_json::to_value(has).unwrap()).unwrap();
            if has.same() {
                assert_eq!(lists, kept);
                return None;
            }
            let delta = difference(lists, &check, &has, 91)?;
            Some((delta.sessions.len() + delta.gone.len(), delta))
        };
        assert!(sent(&now, &kept).is_none());
        assert!(compare(&json!(Check::of(&now, 90)), None).is_none(), "nothing kept: all of it");

        Arc::make_mut(&mut kept.sessions[4]).facts.title = Some("Its earlier name".into());
        kept.sessions.remove(700);
        let mut gone = (*kept.sessions[900]).clone();
        gone.id = "ses_deletedSince".into();
        kept.sessions.push(Arc::new(gone));
        kept.pull_reason = Some("no GitHub".into());
        kept.waiting.push(Waiting { ask_for_bot: false, session: "ses_0001".into(), since: 1.into(), title: None,
            asks: serde_json::from_value(json!({"kind":"question","summary":"asks"})).unwrap(), actions: vec![] });
        let (rows, delta) = sent(&now, &kept).unwrap();
        assert_eq!(rows, 3);
        assert_eq!((delta.base, delta.at), (40, 91));
        assert!(delta.projects.is_none() && delta.bots.is_none());
        let mut made = delta.apply(&copy(&kept), 2).unwrap().value;
        made.sessions.sort_by(|a, b| a.id.cmp(&b.id));
        assert_eq!(made, now);

        // What this computer hasn't read yet isn't gone: nothing goes for it, and nothing is lost.
        kept = now.clone();
        kept.agent_signed_in = Some(true);
        kept.asked = Some(Default::default());
        let (rows, delta) = sent(&now, &kept).expect("a change, not all of it");
        assert!(rows == 0 && delta.empty());
        let told = compare(&json!(Check::of(&now, 90)), Some(&copy(&kept))).unwrap().unread;
        let state = |current: &Lists| {
            let mut state = SendState { baseline: Some((40, Arc::new(now.clone()))), unread: told.clone(), ..Default::default() };
            state.read_since(current);
            Delta::between(&state.baseline.unwrap().1, current, 40, 91)
        };
        // Read later, it goes only where it isn't what the other computer kept.
        assert!(state(&kept).empty());
        kept.agent_signed_in = Some(false);
        let later = state(&kept);
        assert!(later.agent_signed_in == Some(false) && later.asked.is_none());

        // Too much of it goes whole.
        kept = now.clone();
        for row in &mut kept.sessions {
            Arc::make_mut(row).facts.title = Some("All of them".into());
        }
        assert!(sent(&now, &kept).is_none());
    }

    /// What changed of a session goes, and makes the same row there.
    #[test]
    fn a_changed_session_tells_its_changed_fields() {
        let scratch = tempfile::tempdir().unwrap();
        let key = [1; 32];
        let (mut parts, mut copies, mut journals) = (BTreeMap::new(), BTreeMap::new(), Journals::default());
        let before = inventory();
        let mut full = serde_json::to_value(&before).unwrap();
        full["at"] = json!(10);
        take_copy(scratch.path(), key, LIST_FILE, Some(full), 10, &mut parts, &mut copies).unwrap();
        let mut after = before.clone();
        Arc::make_mut(&mut after.sessions[7]).facts.title = Some("Another name".into());
        Arc::make_mut(&mut after.sessions[8]).facts.title = None;
        let mut new = (*after.sessions[9]).clone();
        new.id = "ses_9999".into();
        after.sessions.push(Arc::new(new));
        after.sessions.remove(20);
        let told = by_fields(&Delta::between(&before, &after, 10, 11), &before);
        assert_eq!(told["sessionFields"]["ses_0007"], json!({"facts":{"title":"Another name"}}));
        assert_eq!(told["sessions"].as_array().unwrap().len(), 1, "a new one goes whole");
        assert_eq!(told["gone"], json!(["ses_0020"]));
        let take = |told: Value, parts: &mut _, copies: &mut _, journals: &mut _| take(scratch.path(), key, told, 11, parts, copies, journals).unwrap();
        // Made of something else, or of one that isn't here: it asks for all.
        let mut other = told.clone();
        other["base"] = json!(9);
        assert_eq!(take(other, &mut parts, &mut copies, &mut journals), Some(0));
        let mut other = told.clone();
        other["sessionFields"]["ses_unknown"] = json!({"place":"bridge"});
        assert_eq!(take(other, &mut parts, &mut copies, &mut journals), Some(0));
        assert_eq!(take(told.clone(), &mut parts, &mut copies, &mut journals), Some(11));
        assert_eq!(copies[&key].value, after);
        assert_eq!(take(told, &mut parts, &mut copies, &mut journals), Some(11), "the same mail again");
        // What's kept is as any Kuvo reads it.
        assert!(!fs::read_to_string(copy_path(scratch.path(), &key, JOURNAL_FILE)).unwrap().contains("sessionFields"));
        // A field that's null can't be told so: that row goes whole.
        assert!(changed_fields(&json!({"a":{"b":1}}), &json!({"a":{"b":null}})).is_none());
        assert_eq!(changed_fields(&json!({"a":[1],"c":2}), &json!({"a":[1,2]})), Some(json!({"a":[1,2],"c":null})));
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

    /// One bot of many at work, one project fewer: only those are told, and what's kept on disk is
    /// what every Kuvo reads.
    #[test]
    fn only_the_bots_and_projects_that_changed_are_told() {
        let scratch = tempfile::tempdir().unwrap();
        let key = [1; 32];
        let (mut parts, mut copies, mut journals) = (BTreeMap::new(), BTreeMap::new(), Journals::default());
        let bot = |n: usize, state: &str| -> BotActivity {
            serde_json::from_value(json!({"session":format!("ses_{n}"),"created":"2026-10-01T09:00:00Z","now":{"state":state,"working":0,"asking":0,"since":1}})).unwrap()
        };
        let mut before = inventory();
        before.bots = Some((0..12).map(|n| (format!("bot_{n:02}"), bot(n, "idle"))).collect());
        before.projects = (0..9).map(|n| serde_json::from_value(json!({"directory":format!("/work/{n}"),"facts":{"name":format!("Project {n}"),"updated":1,"asking":0,"working":0}})).unwrap()).collect();
        let mut full = serde_json::to_value(&before).unwrap();
        full["at"] = json!(10);
        take_copy(scratch.path(), key, LIST_FILE, Some(full), 10, &mut parts, &mut copies).unwrap();
        let mut after = before.clone();
        let bots = after.bots.as_mut().unwrap();
        // Names and jobs go in agentsDelta. A change there mustn't
        // send even an empty list revision, or repeat unchanged activity.
        bots.get_mut("bot_02").unwrap().name = Some("New name".into());
        assert!(Delta::between(&before, &after, 10, 11).by_rows(&before).empty());
        let bots = after.bots.as_mut().unwrap();
        bots.insert("bot_03".into(), bot(3, "working"));
        bots.insert("bot_99".into(), bot(99, "idle"));
        bots.remove("bot_05");
        after.projects.remove(4);
        after.projects[0] = serde_json::from_value(json!({"directory":"/work/0","facts":{"name":"Its later name","updated":2,"asking":0,"working":1}})).unwrap();

        let told = serde_json::to_value(Delta::between(&before, &after, 10, 11).by_rows(&before)).unwrap();
        assert_eq!(told["botRows"].as_object().unwrap().keys().collect::<Vec<_>>(), ["bot_03", "bot_99"]);
        assert_eq!((&told["botsGone"], &told["projectsGone"]), (&json!(["bot_05"]), &json!(["/work/4"])));
        assert_eq!(told["projectRows"].as_array().unwrap().len(), 1);
        assert!(told.get("bots").is_none() && told.get("projects").is_none());
        assert_eq!(take(scratch.path(), key, told, 11, &mut parts, &mut copies, &mut journals).unwrap(), Some(11));
        after.bots.as_mut().unwrap().get_mut("bot_02").unwrap().name = None;
        assert_eq!(copies[&key].value, after);

        let kept = fs::read_to_string(copy_path(scratch.path(), &key, JOURNAL_FILE)).unwrap();
        assert!(!kept.contains("botRows") && !kept.contains("projectRows") && kept.contains("bot_07"));
        let mut restarted = BTreeMap::from([(key, Arc::new(Copy::<Lists>::load(&copy_path(scratch.path(), &key, LIST_FILE)).unwrap()))]);
        Journals::default().replay(scratch.path(), &mut restarted);
        assert_eq!(restarted[&key].value, after);

        // An order that isn't by folder can't be told by rows.
        let mut turned = after.clone();
        turned.projects.reverse();
        let told = Delta::between(&after, &turned, 11, 12).by_rows(&after);
        assert_eq!(told.projects.as_ref().unwrap().len(), after.projects.len());
        assert_eq!(told.apply(&copies[&key], 12).unwrap().value, turned);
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
