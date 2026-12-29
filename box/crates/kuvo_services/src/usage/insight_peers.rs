//! Peer synchronization of the indexed metadata: durable cursors in SQLite,
//! and peer usage slots in the existing small history cache.
use super::*;
use crate::usage::{
    history_peers,
    insight_mail::{self, Cursor, Mail, Record, Scope},
};

fn valid_cursor(n: u64) -> bool {
    n <= 9_007_199_254_740_991
}
fn small_epoch(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512
}
fn string(db: &Connection, key: &str) -> Result<Option<String>> {
    Ok(get(db, key)?.and_then(|v| v.as_str().map(str::to_owned)))
}
fn integer(db: &Connection, key: &str) -> Result<u64> {
    Ok(get(db, key)?.and_then(|v| v.as_u64()).unwrap_or(0))
}
fn history_scope(scope: &Scope) -> Option<String> {
    (!scope.historical.is_empty()).then(|| {
        hash(&json!([
            "historical Insights v1",
            scope.setup,
            scope.historical.keys().collect::<Vec<_>>()
        ]))
    })
}
pub(super) fn valid_sender(scope: &Scope, sender: &str) -> bool {
    scope.setup.is_some() && scope.peers.contains_key(sender)
}

/// For how long after somebody looked they're taken to still look: the app asks every 20 seconds.
/// What a computer sent within that is shown as its latest.
pub(super) const LOOKING: i64 = 45_000;
/// One in reach that hasn't answered for this long isn't awaited any more.
const ANSWERS: i64 = 30_000;
/// The question itself can wait for the index here, which says nothing about the other computer.
const ASKED_WITHIN: i64 = 10 * 60_000;

impl super::Looks {
    /// Whether somebody looks at what was used at `now`.
    pub fn at(&self, now: i64) -> bool {
        (0..LOOKING).contains(&(now - self.insights))
    }
    pub fn at_history(&self, now: i64) -> bool {
        (0..LOOKING).contains(&(now - self.history))
    }
}

impl Service {
    pub(crate) fn peer_reads_whole(&self, service: &str, identity: &str, now: i64) -> bool {
        if self.scope().setup.is_none() {
            return false;
        }
        self.history_peers
            .lock()
            .expect("usage peer book")
            .reads_whole(self.own_key(), service, identity, now)
    }
    pub(crate) fn cursor_days(
        &self,
        provider: &str,
        user: &str,
        now: i64,
    ) -> Result<(BTreeMap<i64, bool>, Option<i64>)> {
        let _gate = self.hold();
        let db = self.open()?;
        Ok((
            super::super::cursor_history_store::kept_days(&db, user, now)?,
            super::super::cursor_history_store::known(&db, provider, user)?,
        ))
    }
    pub(crate) fn save_cursor_day(
        &self,
        user: &str,
        day: super::super::cursor_history_store::Day,
        now: i64,
    ) -> Result<()> {
        let _gate = self.hold();
        let mut db = self.open()?;
        let pricing = self.pricing()?;
        super::super::cursor_history_store::save_day(&mut db, user, day, &pricing, now)
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn keep_cursor_account(
        &self,
        provider: &str,
        account: &str,
        label: Option<&str>,
        identity: &str,
        user: &str,
        scanned: Option<i64>,
        mark: &str,
    ) -> Result<()> {
        let _gate = self.hold();
        let db = self.open()?;
        super::super::cursor_history_store::account(
            &db, provider, account, label, identity, user, scanned, mark,
        )?;
        self.changed_index();
        Ok(())
    }
    pub(crate) fn forget_cursor_signin(&self, provider: &str, mark: &str) -> Result<()> {
        let _gate = self.hold();
        let db = self.open()?;
        if super::super::cursor_history_store::forget_changed(&db, provider, mark)? {
            self.changed_index();
        }
        Ok(())
    }
    pub(crate) fn retain_cursor_accounts(&self, providers: BTreeSet<String>) -> Result<()> {
        let _gate = self.hold();
        let db = self.open()?;
        if super::super::cursor_history_store::retain(&db, &providers)? {
            self.changed_index();
        }
        Ok(())
    }
    pub fn subscribe_index(&self) -> tokio::sync::watch::Receiver<u64> {
        self.index_changes.subscribe()
    }
    pub fn subscribe_manual(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.manual_refresh.subscribe()
    }
    pub(super) fn changed_index(&self) {
        self.index_changes.send_modify(|n| *n = n.wrapping_add(1));
        self.changed_summary();
    }
    pub(super) fn changed_summary(&self) {
        self.rail_update.notify_one();
        self.summary_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }
    pub(super) fn request_peer_refresh(&self) {
        let _ = self.manual_refresh.send(());
    }
    pub(super) fn scope(&self) -> Scope {
        self.scope.lock().expect("Insights origins").clone()
    }
    /// Which computers there are as this one starts, before anyone can look: none of them was asked
    /// yet, so none is called behind until they had time to answer.
    pub fn peer_roster_at_start(&self, scope: Scope, now: i64) -> Result<()> {
        self.reach_changed(now);
        self.peer_roster(scope)
    }
    /// Which computers there are. Never waits for the index: a start does this, and opening the
    /// index can take long (`peer_ages` reads what's in it).
    pub fn peer_roster(&self, scope: Scope) -> Result<()> {
        let mut old = self.scope.lock().expect("Insights origins");
        if *old == scope {
            return Ok(());
        }
        self.peer_summaries.lock().expect("peer summaries").retain(&scope, old.setup == scope.setup);
        let roster = scope.setup.as_ref().map(|_| scope.peers.clone());
        let new: Vec<_> = scope.peers.keys().filter(|id| old.setup != scope.setup || !old.peers.contains_key(*id)).cloned().collect();
        let left: Vec<_> = old.peers.keys().filter(|id| old.setup == scope.setup && !scope.peers.contains_key(*id)).cloned().collect();
        if old.setup != scope.setup {
            self.peer_observations
                .lock()
                .expect("peer usage observations")
                .clear();
            self.peer_whole.lock().expect("whole peer usage").clear();
            self.awaited.lock().expect("awaited peer usage").clear();
        } else {
            self.peer_observations
                .lock()
                .expect("peer usage observations")
                .retain(|sender, _| scope.peers.contains_key(sender));
            self.peer_whole.lock().expect("whole peer usage").retain(|sender, _| scope.peers.contains_key(sender));
        }
        self.last_pages.lock().expect("last pages").retain(|id| {
            old.setup == scope.setup && !scope.cut_off && scope.rentals.contains(id)
                && (!scope.connected.contains(id) || old.connected.contains(id))
        });
        *old = scope;
        drop(old);
        if roster.is_some() {
            let mut due = self.whole_due.lock().expect("whole peer usage due");
            for id in left {
                due.0.remove(&id);
                due.1.insert(id);
            }
            due.0.extend(new);
        }
        self.changed_summary();
        let Some(roster) = roster else {
            return Ok(());
        };
        let mut book = self.history_peers.lock().expect("usage peer book");
        if book.roster(&roster) {
            book.keep(&self.history_file)?;
        }
        Ok(())
    }
    pub(super) fn local_accounts(
        &self,
        db: &Connection,
        now: i64,
    ) -> Result<Vec<super::super::history::Account>> {
        let identities = self
            .history
            .as_ref()
            .map(|h| {
                h.limits
                    .peer_snapshot(None, now.max(0) as u64)
                    .accounts
                    .into_iter()
                    .filter_map(|a| Some((a.provider, a.identity?)))
                    .collect()
            })
            .unwrap_or_default();
        let mut accounts = super::super::history::own(db, now, &identities)?;
        let observed = self.account_scans.lock().expect("usage account scans");
        for account in &mut accounts {
            account.scanned = account.scanned.max(
                observed
                    .iter()
                    .filter(|((provider, _), _)| provider == &account.provider)
                    .map(|(_, at)| *at)
                    .max(),
            );
        }
        Ok(accounts)
    }
    pub fn history_snapshot(&self, now: i64) -> Result<history_peers::Snapshot> {
        let _gate = self.hold();
        let mut db = self.open()?;
        self.price_index(&mut db, now)?;
        Ok(history_peers::Snapshot::new(
            self.local_accounts(&db, now)?,
            now,
        ))
    }
    /// Which copy of its accounts' hours is here.
    pub fn history_revision(&self, sender: &str) -> Value {
        self.history_peers.lock().expect("usage peer book").revision(sender)
    }
    pub fn has_history(&self, sender: &str) -> bool {
        self.history_peers.lock().expect("usage peer book").has_copy(sender)
    }
    pub fn take_history(&self, sender: &str, mail: &Value, now: i64) -> Result<Option<bool>> {
        let scope = self.scope();
        if !valid_sender(&scope, sender) {
            return Ok(None);
        }
        let mut book = self.history_peers.lock().expect("usage peer book");
        let ask = book.take(sender, mail, now);
        if mail["accounts"].is_array() && ask.is_some() {
            book.keep(&self.history_file)?;
        }
        Ok(ask)
    }
    pub(super) fn peer_history(&self, now: i64) -> Vec<super::super::history::Computer> {
        if self.scope().setup.is_none() {
            return vec![];
        }
        self.history_peers
            .lock()
            .expect("usage peer book")
            .computers(now)
    }
    pub(super) fn keys(&self, scope: &Scope, selected: Option<&str>) -> (Vec<String>, Vec<String>) {
        let local = [self.own_key().to_owned(), self.alias().to_owned()]
            .into_iter()
            .collect::<BTreeSet<_>>();
        let all = local
            .iter()
            .cloned()
            .chain(scope.eligible())
            .collect::<BTreeSet<_>>();
        let selected = match selected {
            None => all.clone(),
            Some(key) if local.contains(key) => local,
            Some(key) if all.contains(key) => BTreeSet::from([key.to_owned()]),
            _ => BTreeSet::new(),
        };
        (all.into_iter().collect(), selected.into_iter().collect())
    }
    pub(super) fn computers(&self, scope: &Scope) -> BTreeMap<String, String> {
        let mut names = scope.peers.clone();
        names.extend(scope.historical.clone());
        names.insert(self.own_key().into(), self.name.clone());
        names
    }
    pub(super) fn peer_scan(&self, db: &Connection, sender: &str) -> Result<Option<Value>> {
        let durable = get(db, &format!("peer/{sender}"))?;
        Ok(durable.map(|stored| {
            self.peer_observations
                .lock()
                .expect("peer usage observations")
                .get(sender)
                .filter(|(old, _)| old == &stored)
                .map_or(stored, |(_, latest)| latest.clone())
        }))
    }
    pub(super) fn pending_computers(
        &self,
        db: &Connection,
        scope: &Scope,
        selected: Option<&str>,
    ) -> Result<Vec<Value>> {
        let mut pending = vec![];
        for id in &scope.connected {
            if selected.is_some_and(|key| key != id) {
                continue;
            }
            if get(db, &format!("peer/{id}"))?.is_none()
                && let Some(name) = scope.peers.get(id)
            {
                pending.push(json!({"id":id,"name":name}));
            }
        }
        pending.sort_by(|a, b| {
            a["name"]
                .as_str()
                .cmp(&b["name"].as_str())
                .then(a["id"].as_str().cmp(&b["id"].as_str()))
        });
        Ok(pending)
    }
    /// Somebody looks at usage here: the computers that send theirs only when asked are asked, and
    /// awaited.
    pub(super) fn looked(&self, now: i64) {
        self.looked_at(now, None);
    }
    pub(super) fn looked_at(&self, now: i64, summary: Option<summary::remote::Want>) {
        let scope = self.scope();
        {
            let whole = self.peer_whole.lock().expect("whole peer usage");
            let mut awaited = self.awaited.lock().expect("awaited peer usage");
            if !self.looks.borrow().at(now) {
                awaited.clear();
            }
            for id in scope.on_demand.intersection(&scope.connected) {
                if whole.get(id).is_none_or(|at| !(0..LOOKING).contains(&(now - at))) {
                    awaited.entry(id.clone()).or_insert((now, false));
                }
            }
        }
        self.looks.send_modify(|looks| { looks.insights = now; looks.summary = summary; });
    }
    /// This computer just started, connected or lost its connection.
    pub fn reach_changed(&self, now: i64) {
        self.reach_from.store(now, std::sync::atomic::Ordering::Relaxed);
    }
    /// Reads how old the usage kept from other computers is, known from before a restart too.
    pub fn peer_ages(&self) -> Result<()> {
        if !self.peer_ages_due() {
            return Ok(());
        }
        let _gate = self.hold();
        let db = self.open()?;
        let due = || self.whole_due.lock().expect("whole peer usage due");
        // (Each is due until it's done, as any can fail. The lock isn't held while the disk is
        // waited for: who names the computers takes it.)
        loop {
            let Some(id) = due().1.first().cloned() else { break };
            db.execute("DELETE FROM state WHERE key IN (?,?)", [format!("peer-whole/{id}"), format!("peer-copy/{id}")])?;
            due().1.remove(&id);
        }
        loop {
            let Some(id) = due().0.first().cloned() else { break };
            let at = get(&db, &format!("peer-whole/{id}"))?.and_then(|at| at.as_i64());
            let mut due = due();
            // (It can have left meanwhile.)
            if due.0.remove(&id) && let Some(at) = at {
                self.peer_whole.lock().expect("whole peer usage").entry(id).or_insert(at);
            }
        }
        Ok(())
    }
    pub fn peer_ages_due(&self) -> bool {
        *self.whole_due.lock().expect("whole peer usage due") != Default::default()
    }
    /// `sender` was asked for its usage: from now on its silence is its own.
    pub fn asked(&self, sender: &str, now: i64) {
        if let Some(awaited) = self.awaited.lock().expect("awaited peer usage").get_mut(sender).filter(|awaited| !awaited.1) {
            *awaited = (now, true);
        }
    }
    pub fn subscribe_looks(&self) -> tokio::sync::watch::Receiver<super::Looks> {
        self.looks.subscribe()
    }
    /// When all of `sender`'s usage last came.
    pub fn whole_at(&self, sender: &str) -> Option<i64> {
        self.peer_whole.lock().expect("whole peer usage").get(sender).copied()
    }
    /// The person's other computers whose latest usage isn't here though earlier usage may be. First
    /// those it's coming from now. Then those it may stay missing from: out of reach (`away`), on a
    /// version that doesn't send it (`older`), or in reach and silent, or an hour without all of it
    /// from one that sends each change. Nobody's silence is told of a computer that's itself cut
    /// off (`cutOff`), nor before the others had time to answer. `at`: when all of it last came, unset where it never has.
    pub(super) fn behind_computers(&self, selected: Option<&str>, pending: &Value, now: i64) -> (Vec<Value>, Vec<Value>) {
        let scope = self.scope();
        let whole = self.peer_whole.lock().expect("whole peer usage");
        let awaited = self.awaited.lock().expect("awaited peer usage");
        let (mut updating, mut behind) = (vec![], vec![]);
        let too_soon = (0..ANSWERS).contains(&(now - self.reach_from.load(std::sync::atomic::Ordering::Relaxed)));
        for (id, name) in scope.peers.iter().filter(|(id, _)| selected.is_none_or(|key| key == *id)) {
            let at = whole.get(id).copied();
            let connected = scope.connected.contains(id);
            let on_demand = scope.on_demand.contains(id);
            let mut row = json!({"id":id,"name":name});
            if let Some(at) = at {
                row["at"] = json!(at);
            }
            if !connected && scope.rentals.contains(id) {
                if at.is_none() || !self.last_pages.lock().expect("last pages").contains(id) {
                    row["standby"] = json!(true);
                    row["away"] = json!(false);
                    behind.push(row);
                }
                continue;
            }
            let older = scope.unsupported.contains(id);
            // (Nothing can come: only what came just now is its latest.)
            if scope.cut_off && !too_soon && !older {
                if at.is_none_or(|at| !(0..LOOKING).contains(&(now - at))) {
                    row["away"] = json!(false);
                    row["cutOff"] = json!(true);
                    behind.push(row);
                }
                continue;
            }
            if connected && on_demand {
                match awaited.get(id) {
                    None => continue,
                    Some((since, asked)) if now - since < if *asked { ANSWERS } else { ASKED_WITHIN } => {
                        updating.push(row);
                        continue;
                    }
                    Some(_) => {}
                }
            }
            let waited = pending.as_array().is_some_and(|pending| pending.iter().any(|each| each["id"] == **id));
            // (One that sends unasked is sending its first.)
            if waited && (!on_demand || too_soon) {
                updating.push(row);
                continue;
            }
            if waited || connected && !on_demand && at.is_some_and(|at| at > now - 60 * 60 * 1000) {
                continue;
            }
            if !older && too_soon {
                updating.push(row);
                continue;
            }
            row["away"] = json!(!connected && !older);
            if older {
                row["older"] = json!(true);
            }
            behind.push(row);
        }
        (updating, behind)
    }
    fn peer_cursor_from(db: &Connection, sender: &str, scope: &Scope) -> Result<Cursor> {
        let scope_hash = history_scope(scope);
        let stored = string(db, &format!("cursor-scope/{sender}"))?;
        if scope_hash != stored {
            return Ok(Cursor::default());
        }
        Ok(Cursor {
            after: integer(db, &format!("cursor/{sender}"))?,
            epoch: string(db, &format!("peer-epoch/{sender}"))?,
        })
    }
    pub fn peer_cursor(&self, sender: &str) -> Result<Option<Cursor>> {
        let scope = self.scope();
        if !valid_sender(&scope, sender) {
            return Ok(None);
        }
        let _gate = self.hold();
        let db = self.open()?;
        Ok(Some(Self::peer_cursor_from(&db, sender, &scope)?))
    }
    /// The first copy is due a day after meeting, even across short runs.
    /// Reserve the next day before asking so a lost answer or restart can't
    /// start a loop. Only a committed page with more can bring it forward.
    pub fn daily_copy(&self, sender: &str, now: i64) -> Result<(i64, Option<Cursor>)> {
        let scope = self.scope();
        let tomorrow = now.saturating_add(DAY);
        if !valid_sender(&scope, sender) {
            return Ok((tomorrow, None));
        }
        let _gate = self.hold();
        let db = self.open()?;
        let key = format!("peer-copy/{sender}");
        let due = match get(&db, &key)?.and_then(|at| at.as_i64()) {
            Some(at) => Some(at),
            None => get(&db, &format!("peer-whole/{sender}"))?
                .and_then(|at| at.as_i64())
                .map(|at| at.saturating_add(DAY)),
        };
        if let Some(at) = due.filter(|at| now < *at && *at <= tomorrow) {
            return Ok((at, None));
        }
        let cursor = due.map(|_| Self::peer_cursor_from(&db, sender, &scope)).transpose()?;
        set(&db, &key, &json!(tomorrow))?;
        Ok((tomorrow, cursor))
    }
    pub fn served_cursor(&self, sender: &str) -> Result<Option<Cursor>> {
        let scope = self.scope();
        if !valid_sender(&scope, sender) {
            return Ok(None);
        }
        let _gate = self.hold();
        let db = self.open()?;
        Ok(get(&db, &format!("served/{sender}"))?.and_then(|v| serde_json::from_value(v).ok()))
    }
    pub fn peer_page(&self, sender: &str, cursor: Cursor, remember: bool) -> Result<Option<Mail>> {
        let scope = self.scope();
        if !valid_sender(&scope, sender)
            || !valid_cursor(cursor.after)
            || cursor.epoch.as_ref().is_some_and(|s| !small_epoch(s))
        {
            return Ok(None);
        }
        let _gate = self.hold();
        let mut db = self.open()?;
        let tx = db.transaction()?;
        if remember {
            set(
                &tx,
                &format!("served/{sender}"),
                &serde_json::to_value(&cursor)?,
            )?;
        }
        let index_epoch = if let Some(epoch) = string(&tx, "epoch")? {
            epoch
        } else {
            let mut bytes = [0u8; 16];
            getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(e.to_string()))?;
            let epoch = hex::encode(bytes);
            set(&tx, "epoch", &json!(epoch))?;
            epoch
        };
        // A new reader starts at zero. It doesn't change the sequence already
        // served to anyone else. Keep the previous release's epoch on upgrade,
        // then pin it to the origins we export, independent of who is reading.
        // A rebuilt index, a different computer/setup or a change of historical
        // origins still requires a fresh traversal.
        let origin = hash(&json!([
            index_epoch,
            scope.setup,
            scope.own,
            self.own_key(),
            self.alias(),
            history_scope(&scope)
        ]));
        let saved = get(&tx, "export-epoch")?;
        let epoch = match saved
            .as_ref()
            .filter(|v| v["origin"] == origin)
            .and_then(|v| v["epoch"].as_str())
        {
            Some(epoch) => epoch.to_owned(),
            None => {
                let (eligible, _) = self.keys(&scope, None);
                let export_scope = hash(&json!([scope.setup, eligible]));
                let epoch = hash(&json!([index_epoch, export_scope]));
                set(&tx, "export-epoch", &json!({"origin":origin,"epoch":epoch}))?;
                epoch
            }
        };
        let mut sequence = integer(&tx, "sequence")?;
        // A survivor can relay a historical origin after the signed membership
        // accepted its retirement. Current peers' copied rows are not re-exported.
        if !scope.historical.is_empty() {
            let promoted=tx.execute("WITH pending AS MATERIALIZED (SELECT key, ?1+ROW_NUMBER() OVER (ORDER BY at,key) AS seq FROM event WHERE seq IS NULL AND computer IN (SELECT value FROM json_each(?2))) UPDATE event SET seq=pending.seq FROM pending WHERE event.key=pending.key",params![sequence,serde_json::to_string(&scope.historical.keys().collect::<Vec<_>>())?])?;
            sequence += promoted as u64;
            if promoted > 0 {
                set(&tx, "sequence", &json!(sequence))?;
            }
        }
        let reset =
            cursor.after > sequence || cursor.epoch.as_ref().is_some_and(|old| old != &epoch);
        let start = if reset { 0 } else { cursor.after };
        let mut next = start;
        let more;
        let mut records = vec![];
        let now = kuvo_store::now_ms();
        let seen = scope.eligible();
        {
            let mut query = tx.prepare(&format!(
                "SELECT seq,received,{} FROM event WHERE seq>? ORDER BY seq LIMIT 101",
                body_columns("event")
            ))?;
            let mut rows = query.query([start])?;
            let mut decoded = 0;
            let mut bytes = 0usize;
            let mut limited = false;
            while let Some(row) = rows.next()? {
                // The one-row lookahead avoids asking for an empty page
                // when the final record fills the hundredth slot.
                if decoded == 100 {
                    limited = true;
                    break;
                }
                let at_seq: u64 = row.get(0)?;
                let body = body_of(row, 2)?;
                let Ok(mut record) = serde_json::from_str::<Record>(&body) else {
                    next = at_seq;
                    decoded += 1;
                    continue;
                };
                record.observed_at = Some(row.get(1)?);
                if record.computer == self.alias() {
                    record.computer = self.own_key().into();
                    if let Some(a) = record.account.as_mut()
                        && let Some(tail) = a.strip_prefix(&format!("{}/", self.alias()))
                    {
                        *a = format!("{}/{}", self.own_key(), tail);
                    }
                }
                if record.validate(now, &seen) {
                    let size = serde_json::to_vec(&record)?.len();
                    if !records.is_empty() && bytes.saturating_add(size) > 400_000 {
                        limited = true;
                        break;
                    }
                    bytes += size;
                    records.push(record);
                }
                next = at_seq;
                decoded += 1;
            }
            more = limited;
        }
        let scanned = self.counted(&tx)?.filter(|_| self.ready());
        let issues = self
            .issues
            .lock()
            .expect("usage issues")
            .iter()
            .cloned()
            .collect();
        tx.commit()?;
        Ok(Some(Mail::Page {
            after: cursor.after,
            next,
            more,
            epoch,
            reset,
            scanned,
            issues,
            records,
        }))
    }
    pub fn take_page(&self, sender: &str, mail: Mail) -> Result<Option<Cursor>> {
        self.take_page_for_copy(sender, mail, None)
    }
    /// A daily continuation and the cursor it needs survive a restart together.
    pub fn take_page_for_copy(&self, sender: &str, mail: Mail, continue_at: Option<i64>) -> Result<Option<Cursor>> {
        self.commit_page(sender, mail, continue_at, false)
    }

    /// Acknowledge a drain only after a complete, valid page commits at the expected
    /// cursor. An empty tail can prove completeness without replaying the last record.
    pub fn take_last_page(&self, sender: &str, mail: Mail) -> Result<bool> {
        Ok(self.commit_page(sender, mail, None, true)?.is_some())
    }

    fn commit_page(&self, sender: &str, mail: Mail, continue_at: Option<i64>, closing: bool) -> Result<Option<Cursor>> {
        let scope = self.scope();
        let Mail::Page {
            after,
            next,
            more,
            epoch,
            reset,
            scanned,
            issues,
            records,
        } = mail
        else {
            return Ok(None);
        };
        if !valid_sender(&scope, sender)
            || !valid_cursor(after)
            || !valid_cursor(next)
            || (!reset && next < after)
            || !small_epoch(&epoch)
            || records.len() > 100
        {
            return Ok(None);
        }
        let now = kuvo_store::now_ms();
        let _gate = self.hold();
        let pricing = self.pricing()?;
        let mut db = self.open()?;
        let tx = db.transaction()?;
        let expected = Self::peer_cursor_from(&tx, sender, &scope)?;
        if after != expected.after
            || expected
                .epoch
                .as_ref()
                .is_some_and(|old| old != &epoch && !reset)
        {
            return Ok(None);
        }
        let before = tx.total_changes();
        let mut seq = integer(&tx, "sequence")?;
        let origins = scope.eligible();
        if closing && (more || !scope.rentals.contains(sender) || scope.cut_off
            || !scope.connected.contains(sender))
        {
            return Ok(None);
        }
        // Keep the new records even if a recount couldn't finish before sleep.
        // Only a clean scan may suppress the partial-coverage note.
        let complete = closing && issues.is_empty()
            && scanned.is_some_and(|at| at > 0 && at <= now + DAY);
        for mut record in records {
            if record.validate(now, &origins) {
                self.take_record(&tx, &mut seq, sender, record, now, &scope, &pricing)?;
            } else if closing {
                return Ok(None);
            }
        }
        set(&tx, "sequence", &json!(seq))?;
        set(&tx, &format!("cursor/{sender}"), &json!(next))?;
        set(&tx, &format!("peer-epoch/{sender}"), &json!(epoch))?;
        set(
            &tx,
            &format!("cursor-scope/{sender}"),
            &json!(history_scope(&scope)),
        )?;
        let mut observed = None;
        let mut coverage_saved = false;
        if !more && scanned.is_some_and(|at| at > 0 && at <= now + DAY) {
            let issues = issues
                .into_iter()
                .filter(|s| !s.is_empty() && s.len() <= 512)
                .take(12)
                .collect::<Vec<_>>();
            let key = format!("peer/{sender}");
            let next = json!({"scanned":scanned,"issues":issues});
            // A heartbeat can confirm freshness without a new observation. Persist
            // the first coverage, an issue change or a real page/checkpoint change.
            match get(&tx, &key)? {
                Some(old) if tx.total_changes() == before && old["issues"] == next["issues"] => {
                    observed = Some((old, next));
                }
                _ => {
                    set(&tx, &key, &next)?;
                    coverage_saved = true;
                }
            }
        }
        let changed = tx.total_changes() != before;
        // (Without `scanned` it's still reading its own.)
        let whole = !more && scanned.is_some();
        // (Within a minute is near enough for how old it's said to be after a restart.)
        let at = format!("peer-whole/{sender}");
        if whole && get(&tx, &at)?.and_then(|at| at.as_i64()).is_none_or(|at| (now - at).abs() >= 60_000) {
            set(&tx, &at, &json!(now))?;
        }
        if whole {
            tx.execute("DELETE FROM state WHERE key=?", [format!("peer-copy/{sender}")])?;
        } else if more && (reset || next > after) && let Some(at) = continue_at {
            set(&tx, &format!("peer-copy/{sender}"), &json!(at))?;
        }
        tx.commit()?;
        if whole {
            self.peer_summaries.lock().expect("peer summaries").committed(sender, next);
            // (All of it is new: nothing kept from before is to be read or forgotten.)
            let mut due = self.whole_due.lock().expect("whole peer usage due");
            due.0.remove(sender);
            due.1.remove(sender);
        }
        {
            let mut whole_at = self.peer_whole.lock().expect("whole peer usage");
            let mut awaited = self.awaited.lock().expect("awaited peer usage");
            if whole {
                whole_at.insert(sender.to_owned(), now);
                awaited.remove(sender);
            } else if let Some(awaited) = awaited.get_mut(sender) {
                *awaited = (now, true);
            }
        }
        if let Some(observation) = observed {
            self.peer_observations
                .lock()
                .expect("peer usage observations")
                .insert(sender.into(), observation);
        } else if coverage_saved {
            self.peer_observations
                .lock()
                .expect("peer usage observations")
                .remove(sender);
        }
        let proof_changed = {
            let mut last = self.last_pages.lock().expect("last pages");
            if complete {
                last.insert(sender.to_owned())
            } else if closing || more || reset || next > after {
                last.remove(sender)
            } else { false }
        };
        if changed || proof_changed {
            self.changed_summary();
        }
        // Return progress independently of whether the reader needs more.
        // The next request starts from this committed cursor.
        Ok((if closing { complete } else { reset || next > after }).then_some(Cursor {
            after: next,
            epoch: Some(epoch),
        }))
    }
    #[allow(clippy::too_many_arguments)]
    fn take_record(
        &self,
        db: &Connection,
        seq: &mut u64,
        sender: &str,
        mut record: Record,
        now: i64,
        scope: &Scope,
        pricing: &Pricing,
    ) -> Result<()> {
        // (Folded into a rollup here, it stays there, #5599.)
        if super::rollup::folded(db, &record.key, record.supersedes.as_deref())? {
            return Ok(());
        }
        let prior: Option<(String, Option<u64>, Option<String>, i64)> = db
            .query_row(
                &format!(
                    "SELECT seq,sender,received,{} FROM event WHERE key=?",
                    body_columns("event")
                ),
                [&record.key],
                |r| Ok((body_of(r, 3)?, r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let first_seen = record
            .observed_at
            .take()
            .map_or(now, |at| at.max(record.at).min(now));
        let mut received = first_seen;
        let mut source = Some(sender.to_owned());
        let mut export = false;
        if let Some((body, old_seq, old_sender, old_received)) = prior {
            let before: Record = serde_json::from_str(&body)?;
            let local_equivalent =
                |computer: &str| computer == self.alias() || computer == self.own_key();
            let same = before.computer == record.computer
                || local_equivalent(&before.computer) && local_equivalent(&record.computer);
            if !same {
                let eligible = scope.eligible().contains(&before.computer)
                    || local_equivalent(&before.computer);
                if eligible
                    && (before.attributed && !record.attributed
                        || before.attributed == record.attributed
                            && (old_received, &before.computer) <= (first_seen, &record.computer))
                {
                    return Ok(());
                }
            }
            let historical = same && scope.historical.contains_key(&record.computer);
            let keep_local =
                old_sender.is_none() && same && (!record.attributed || before.attributed);
            let quality = |r: &Record| {
                if r.tokens.is_none() {
                    0
                } else if r.partial
                    || r.tokens
                        .as_ref()
                        .and_then(insight_mail::Buckets::complete)
                        .is_none()
                {
                    1
                } else {
                    2
                }
            };
            let keep = if historical {
                (
                    before.attributed,
                    quality(&before),
                    std::cmp::Reverse(old_received),
                ) > (
                    record.attributed,
                    quality(&record),
                    std::cmp::Reverse(first_seen),
                ) || (before.attributed, quality(&before), old_received)
                    == (record.attributed, quality(&record), first_seen)
                    && serde_json::to_string(&before)? <= serde_json::to_string(&record)?
            } else {
                before.tokens.is_some() && (record.tokens.is_none() || keep_local)
            };
            if keep {
                if !same
                    || before.account_observed
                    || !record.account_observed
                    || record.account.is_none()
                {
                    return Ok(());
                }
                let account = record.account.take();
                record = before.clone();
                record.account = account;
                record.account_observed = true;
                if keep_local {
                    source = None;
                }
            }
            if same && before.account_observed {
                record.account = before.account.clone();
                record.account_observed = true;
            }
            if before.session == record.session {
                if record.root.is_none() {
                    record.root = before.root.clone();
                }
                if record.bot.is_none() {
                    record.bot = before.bot.clone();
                    record.bot_name = before.bot_name.clone();
                    record.bot_own = before.bot_own;
                }
            }
            if same && local_equivalent(&before.computer) {
                record.computer = before.computer.clone();
            }
            received = if historical {
                if keep { old_received } else { first_seen }
            } else if same {
                old_received.min(first_seen)
            } else {
                first_seen
            };
            if serde_json::to_string(&record)? == body && (!historical || received == old_received)
            {
                return Ok(());
            }
            export = old_seq.is_some();
        }
        let body = serde_json::to_value(&record)?;
        let t = record.tokens.as_ref();
        let fields = t.map(insight_mail::Buckets::fields).unwrap_or([None; 5]);
        let [input, output, cache, write5, write1] = fields;
        let count = insight_mail::total([input, output, write5, write1]);
        let processed = record
            .reported_total
            .or_else(|| insight_mail::total(fields));
        let creation = insight_mail::total([write5, write1]);
        let event_seq = if export {
            *seq += 1;
            Some(*seq)
        } else {
            None
        };
        let skills = serde_json::to_string(record.skills.as_deref().unwrap_or(&[]))?;
        // (Kept without what its columns hold, from the very values written to them.)
        let mirror = slim::Mirror::new(
            Some(record.at),
            [
                Some(record.key.as_str()),
                Some(record.session.as_str()),
                Some(record.computer.as_str()),
                Some(record.provider.as_str()),
                record.bot.as_deref(),
                record.bot_name.as_deref(),
                record.title.as_deref(),
                record.account.as_deref(),
                record.model.as_deref(),
                record.agent.as_deref(),
                record.supersedes.as_deref(),
            ],
            skills.clone(),
        );
        let stored = slim::slim(&serde_json::to_string(&body)?, &mirror);
        db.execute("INSERT OR REPLACE INTO event VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",params![
            record.key,event_seq,source,received,record.at,record.session,record.computer,record.bot,record.bot_name,record.title,record.provider,record.account,record.model,record.agent,record.human,record.is_partial(),estimate_body(&body,pricing,now),count,input,cache,creation,output,skills,stored,record.supersedes,processed
        ])?;
        Ok(())
    }
}
