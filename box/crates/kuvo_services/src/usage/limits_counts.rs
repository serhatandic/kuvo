//! How many limit resets an account has left: whose count is the newest, whether it can still
//! hold, and who reads it again. The computer that can read it is often not the one that read the
//! limits beside it, so a count goes by its own time, never by theirs.
//!
//! What makes a count old is a sign that a reset was used: a limit that started over early, fewer
//! resets left, a use in Kuvo. A sign keeps the name of the computer that noticed it and the time
//! that one gave it, also when another passes it on, and a count names those its computer knew of
//! when it asked. No clock is compared with another's.
use super::super::plan_facts::{Extra, Facts};
use super::*;

/// A count someone looks at is read again this often.
const EVERY: u64 = 60 * 60_000;
/// One older than this isn't offered: reading it again had failed, or no one could.
const HOLDS: u64 = 2 * EVERY;
/// A read that failed, or that didn't settle the count, waits this long for another.
const RETRY: u64 = super::super::readings::REFRESH_INTERVAL_MS;

/// This computer's own times can be later than now once its clock was set back: from this much on
/// they say nothing.
const AHEAD: u64 = 60_000;

/// That a reset of an account may have been used, as computers tell each other.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sign {
    /// When, by the clock of the computer that noticed: it only tells that one's signs apart.
    pub at: u64,
    /// How long ago it was noticed when this was sent.
    #[serde(default)]
    pub age: u64,
    /// One was used for certain, not only a limit that started over early.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sure: bool,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct Known {
    at: u64,
    sure: bool,
    /// When it was noticed and when this computer learned of it, by its own clock.
    noticed: u64,
    learned: u64,
}
impl Known {
    /// (A count from before it has aged out by itself by then.)
    fn matters(&self, now: u64) -> bool {
        self.noticed.saturating_add(HOLDS) > now && self.learned <= now.saturating_add(AHEAD)
    }
}
/// The last sign of each computer, by its key.
pub type Signs = BTreeMap<String, Known>;

/// The resets a sign-in's own maker answered, with when.
#[derive(Clone)]
pub(super) struct Count {
    pub left: u32,
    pub read: u64,
    expires: Option<u64>,
    /// The signs it was asked after. None from an older computer, which doesn't say.
    knew: Option<BTreeMap<String, u64>>,
    pub extra: Extra,
}
impl Count {
    pub fn of(service: &Provider, facts: &Facts) -> Option<Self> {
        facts.extras.iter().find_map(|extra| {
            let Extra::Resets { count, expiries, read, knew, .. } = extra else {
                return None;
            };
            Some(Self {
                left: *count,
                // COMPAT(2027-03-24): an older computer doesn't say when it asked. Claude's count could
                // be an hour older there than the reading it came with, so it's offered for less
                // long until that computer is updated.
                // Goes when all supported peers and kept readings name the time.
                read: read.unwrap_or_else(|| {
                    let kept = if *service == Provider::Claude { EVERY } else { 0 };
                    facts.meter_read().unwrap_or(0).saturating_sub(kept)
                }),
                expires: expiries.first().copied(),
                knew: read.map(|_| knew.clone()),
                extra: extra.clone(),
            })
        })
    }
    pub fn usable(&self) -> bool {
        matches!(self.extra, Extra::Resets { usable: true, .. })
    }
    /// Until when it can be offered, unless a reset is used before.
    pub fn until(&self) -> u64 {
        self.read.saturating_add(HOLDS).min(self.expires.unwrap_or(u64::MAX))
    }
    /// Whether nothing is known that would change it, however long ago it was read.
    fn stands(&self, signs: Option<&Signs>, now: u64) -> bool {
        self.read <= now.saturating_add(AHEAD)
            && self.expires.is_none_or(|at| at > now)
            && signs.into_iter().flatten().filter(|(_, known)| known.matters(now)).all(
                |(by, known)| match &self.knew {
                    Some(knew) => knew.get(by).is_some_and(|at| *at >= known.at),
                    None => self.read >= known.learned,
                },
            )
    }
    pub fn holds(&self, signs: Option<&Signs>, now: u64) -> bool {
        self.stands(signs, now) && now < self.until()
    }
    /// Puts this earlier count back into `facts`, which give it again or an even older one.
    pub fn stay(&self, facts: &mut Facts) {
        for extra in &mut facts.extras {
            if let Extra::Resets { read, knew, .. } = extra {
                if *read == Some(self.read) {
                    // (The same, perhaps without one that expired since.)
                    *knew = self.knew.clone().unwrap_or_default();
                } else {
                    *extra = self.extra.clone();
                }
            }
        }
    }
    /// Whether this count, after `before`, says a reset was used rather than expired.
    pub fn fell(&self, before: &Self) -> bool {
        self.read > before.read
            && self.left < before.left
            && before.expires.is_none_or(|at| at > self.read)
    }
}

/// The signs this computer knew when it asked for a count at `asked`, and the last one of `by`.
pub(super) fn known_at(signs: Option<&Signs>, asked: u64, by: Option<&str>) -> BTreeMap<String, u64> {
    signs
        .into_iter()
        .flatten()
        .filter(|(key, known)| known.learned <= asked || by == Some(key.as_str()))
        .map(|(by, known)| (by.clone(), known.at))
        .collect()
}
/// Puts what a count was asked after beside it.
pub(super) fn say_known(facts: &mut Facts, known: BTreeMap<String, u64>) {
    for extra in &mut facts.extras {
        if let Extra::Resets { knew, .. } = extra {
            *knew = known;
            return;
        }
    }
}

/// What this computer knows of reading counts again. In memory: a restart asks anew.
#[derive(Default)]
pub(super) struct Asked {
    /// When a person last asked here for everything to be read.
    pressed: u64,
    /// The oldest a row's count may be, by the last who asked for it.
    after: BTreeMap<String, u64>,
    /// When a sign-in's maker was last asked, by its provider and fingerprint.
    tried: BTreeMap<String, (String, u64)>,
}

/// A maker that answers the resets apart from the limits, where only some sign-ins can be asked.
fn apart(account: &Account) -> bool {
    account.service == Provider::Claude && account.account.is_some()
}
pub(super) fn counts_resets(account: &Account) -> bool {
    account.service == Provider::Codex || apart(account)
}

impl Service {
    /// Every computer's count of `row`.
    fn row_counts(&self, state: &Saved, book: &Book, row: &str) -> Vec<Count> {
        let here = state
            .entries
            .values()
            .filter(|entry| entry.account.row(&self.key) == row)
            .filter_map(|entry| Count::of(&entry.account.service, &entry.facts));
        let elsewhere = book
            .peers
            .iter()
            .filter(|(key, _)| book.roster.contains_key(*key))
            .flat_map(|(key, peer)| peer.accounts.iter().filter(move |a| a.row(key) == row))
            .filter_map(|account| Count::of(&account.service, &account.facts));
        here.chain(elsewhere).collect()
    }

    /// A reset of `row` may have been used by now, or `sure`ly was: no count from before can be
    /// offered.
    pub(crate) fn reset_may_be_used(&self, row: &str, sure: bool) {
        {
            let mut book = self.peer_book.lock().expect("peer limits");
            book.notice_reset(&self.key, row, sure, now());
            self.save_peers(&book);
        }
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// What this computer noticed itself of `row`'s resets, for the one it used a reset for.
    pub(crate) fn own_sign(&self, row: &str) -> Option<Sign> {
        let book = self.peer_book.lock().expect("peer limits");
        book.signs_to_tell(now()).get(row)?.get(&self.key).copied()
    }
    /// The computer `key` used a reset of `row` for this one, and says so with its answer.
    pub(crate) fn hear_reset(&self, key: &str, row: &str, sign: Sign) {
        {
            let mut book = self.peer_book.lock().expect("peer limits");
            book.hear_reset(key, row, sign, now());
            self.save_peers(&book);
        }
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }
    /// The signs in `mail` that this computer noticed itself: news for the others.
    pub fn noticed(&self, mail: &Reading) -> Vec<u64> {
        mail.resets_used.values().filter_map(|signs| Some(signs.get(&self.key)?.at)).collect()
    }

    /// Whether this computer learned since `at` that a reset of `row` may have been used.
    pub(crate) fn reset_known_since(&self, row: &str, at: u64) -> bool {
        self.peer_book
            .lock()
            .expect("peer limits")
            .reset_known(row, now(), false)
            .is_some_and(|learned| learned >= at)
    }

    /// `provider`'s maker is about to be asked for its count.
    pub fn count_tried(&self, provider: &str, at: u64) {
        let Some(sign_in) = self
            .state
            .lock()
            .expect("limits lock")
            .entries
            .get(provider)
            .map(|entry| entry.account.sign_in.clone())
        else {
            return;
        };
        self.counts
            .lock()
            .expect("reset counts")
            .tried
            .insert(provider.to_owned(), (sign_in, at));
    }

    /// Whether `provider`'s maker is to be asked for the resets left now that someone looks.
    /// One computer's answer serves them all.
    pub fn count_due(&self, provider: &str, now: u64) -> bool {
        self.due(provider, now, true)
    }

    /// With no one looking (not `watched`), only for what was asked or no longer stands, not for
    /// its age.
    fn due(&self, provider: &str, now: u64, watched: bool) -> bool {
        let state = self.state.lock().expect("limits lock");
        let Some(entry) = state.entries.get(provider).filter(|e| counts_resets(&e.account)) else {
            return false;
        };
        let apart = apart(&entry.account);
        // One that comes with the limits is asked as they are: none known here means it has none
        // to tell, and a refused reading waits its time.
        if !apart
            && (Count::of(&entry.account.service, &entry.facts).is_none()
                || entry.facts.problem.is_some() && entry.facts.next.is_some_and(|at| at > now))
        {
            return false;
        }
        let book = self.peer_book.lock().expect("peer limits");
        let row = entry.account.row(&self.key);
        let signs = book.resets_used.get(&row);
        let counts = self.row_counts(&state, &book, &row);
        let asked = self.counts.lock().expect("reset counts");
        let after = asked.after.get(&row).copied().unwrap_or(0);
        let no_older = after.max(if watched { now.saturating_sub(EVERY) } else { 0 });
        let every = if counts.is_empty() {
            if !apart || !watched {
                return false;
            }
            EVERY
        } else if counts.iter().any(|count| count.read >= no_older && count.stands(signs, now)) {
            return false;
        } else {
            RETRY
        };
        let wanted = after.max(book.reset_known(&row, now, false).unwrap_or(0));
        asked
            .tried
            .get(provider)
            .filter(|(sign_in, _)| *sign_in == entry.account.sign_in)
            .is_none_or(|(_, at)| *at < wanted || now.saturating_sub(*at) >= every)
    }

    /// A person's refresh reads the counts anew too.
    pub(super) fn ask_counts(&self, now: u64) {
        let state = self.state.lock().expect("limits lock");
        let mut counts = self.counts.lock().expect("reset counts");
        counts.pressed = now;
        for entry in state.entries.values().filter(|e| counts_resets(&e.account)) {
            counts.after.insert(entry.account.row(&self.key), now);
        }
    }

    /// The counts someone wants, each at most this many milliseconds old.
    pub(super) fn take_count_asks(&self, asks: &BTreeMap<String, u64>, now: u64) {
        let mut counts = self.counts.lock().expect("reset counts");
        for (row, within) in asks {
            let known = counts.after.entry(row.clone()).or_default();
            *known = (*known).max(now.saturating_sub(*within));
        }
        // (Asks for rows no one has here never pile up.)
        while counts.after.len() > 200 {
            counts.after.pop_first();
        }
    }

    /// Reads again what this computer can read and now knows to be behind, except the rows whose
    /// limits are being read anyway.
    pub(super) fn read_counts_behind(&self, now: u64, except: &[String]) {
        let here = {
            let state = self.state.lock().expect("limits lock");
            state
                .entries
                .iter()
                .filter(|(_, entry)| Count::of(&entry.account.service, &entry.facts).is_some())
                .filter(|(_, entry)| !except.contains(&entry.account.row(&self.key)))
                .map(|(provider, _)| provider.clone())
                .collect::<Vec<_>>()
        };
        for provider in here {
            if self.due(&provider, now, false) {
                let _ = self.count_reads.send(provider);
            }
        }
    }

    /// Whether there's nothing to read now for the counts of `rows` that another computer asks for.
    /// Its last mail may not have arrived, so what it has is sent again instead.
    pub fn counts_settled(&self, rows: &BTreeMap<String, u64>, now: u64) -> bool {
        let here = {
            let state = self.state.lock().expect("limits lock");
            state
                .entries
                .iter()
                .filter(|(_, entry)| rows.contains_key(&entry.account.row(&self.key)))
                .map(|(provider, _)| provider.clone())
                .collect::<Vec<_>>()
        };
        !here.is_empty() && !here.iter().any(|provider| self.due(provider, now, false))
    }

    /// Reads each count that's behind, one at a time and never beside another round.
    pub(super) fn follow_counts<F, Fut>(&self, read: Arc<F>)
    where
        F: Fn(Option<String>, bool) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = bool> + Send + 'static,
    {
        use tokio::sync::broadcast::error::RecvError;
        let mut reads = self.count_reads.subscribe();
        let service = self.clone();
        tokio::spawn(async move {
            loop {
                let provider = match reads.recv().await {
                    Ok(provider) => provider,
                    // (What was missed is still behind: the next mail or look finds it.)
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => return,
                };
                let guard = service.refreshing.clone().lock_owned().await;
                let at = now();
                if service.due(&provider, at, false) {
                    read(Some(provider), false).await;
                }
                drop(guard);
                service.changes.send_modify(|n| *n = n.wrapping_add(1));
            }
        });
    }

    /// The counts to ask of other computers, with how old each may be at most: those this one
    /// can't read itself, once they no longer stand or are old, or on a person's refresh (`press`).
    /// Each of one computer that can.
    pub fn peer_count_asks(
        &self,
        now: u64,
        press: bool,
        available: impl Fn(&str) -> bool,
    ) -> BTreeMap<String, BTreeMap<String, u64>> {
        let state = self.state.lock().expect("limits lock");
        let book = self.peer_book.lock().expect("peer limits");
        let asked = self.counts.lock().expect("reset counts");
        // (Not one whose last try gave no newer count: another computer may do better.)
        let answers = |entry: &Entry, count: &Count| {
            asked.tried.get(&entry.account.provider).is_none_or(|(_, at)| {
                *at <= count.read || now.saturating_sub(*at) < RETRY / 10
            })
        };
        let own = state
            .entries
            .values()
            .filter(|entry| {
                Count::of(&entry.account.service, &entry.facts)
                    .is_some_and(|count| answers(entry, &count))
            })
            .map(|entry| entry.account.row(&self.key))
            .collect::<BTreeSet<_>>();
        let mut holders = BTreeMap::<String, (u64, &str)>::new();
        for (key, peer) in &book.peers {
            if !book.roster.contains_key(key) || !available(key) || now.saturating_sub(peer.heard) > AWAY {
                continue;
            }
            for account in peer.accounts.iter().filter(|a| a.identity.is_some()) {
                if let Some(count) = Count::of(&account.service, &account.facts) {
                    let best = holders.entry(account.row(key)).or_insert((count.read, key));
                    if count.read > best.0 {
                        *best = (count.read, key);
                    }
                }
            }
        }
        let within = if press { now.saturating_sub(asked.pressed).min(EVERY) } else { EVERY };
        let mut asks = BTreeMap::<String, BTreeMap<String, u64>>::new();
        for (row, (_, key)) in holders {
            let signs = book.resets_used.get(&row);
            let fine = |count: &Count| {
                count.read >= now.saturating_sub(EVERY) && count.stands(signs, now)
            };
            if !own.contains(&row)
                && (press || !self.row_counts(&state, &book, &row).iter().any(fine))
            {
                asks.entry(key.to_owned()).or_default().insert(row, within);
            }
        }
        asks
    }

    /// Before a reset is offered: whether `row`'s count holds, read again first where it doesn't.
    pub(crate) async fn count_settled(&self, row: &str) -> bool {
        let old = |service: &Self| {
            service.row(row).is_some_and(|row| {
                row["extras"].as_array().into_iter().flatten().any(|e| e["old"] == true)
            })
        };
        if !old(self) {
            return true;
        }
        let mut changes = self.changes.subscribe();
        let at = now();
        self.take_count_asks(&BTreeMap::from([(row.to_owned(), EVERY)]), at);
        self.read_counts_behind(at, &[]);
        let _ = self.remote_refresh.send(false);
        tokio::time::timeout(std::time::Duration::from_secs(8), async {
            while old(self) {
                if changes.changed().await.is_err() {
                    return false;
                }
            }
            true
        })
        .await
        .unwrap_or(false)
    }
}

impl Book {
    /// This computer (`me`) noticed that a reset of `row` may have been used, or `sure`ly was.
    pub(super) fn notice_reset(&mut self, me: &str, row: &str, sure: bool, now: u64) {
        let last = self.resets_used.get(row).and_then(|signs| signs.get(me));
        // (Later than its last one, also where the clock was set back.)
        let at = last.map_or(now, |last| now.max(last.at.saturating_add(1)));
        self.keep_sign(me, row, Known { at, sure, noticed: now, learned: now });
    }
    /// The computer `key` noticed one, as it or another says in each mail.
    pub(super) fn hear_reset(&mut self, key: &str, row: &str, sign: Sign, now: u64) {
        let last = self.resets_used.get(row).and_then(|signs| signs.get(key));
        let stale = |last: &Known| last.learned > now.saturating_add(AHEAD);
        if last.is_none_or(|last| sign.at > last.at || stale(last)) {
            let noticed = now.saturating_sub(sign.age);
            self.keep_sign(key, row, Known { at: sign.at, sure: sign.sure, noticed, learned: now });
        }
    }
    fn keep_sign(&mut self, by: &str, row: &str, known: Known) {
        // Kept for longer than it matters: another computer may still tell it for a while.
        self.resets_used.retain(|_, signs| {
            signs.retain(|_, old| old.noticed.saturating_add(2 * HOLDS) > known.learned);
            !signs.is_empty()
        });
        self.resets_used.entry(row.to_owned()).or_default().insert(by.to_owned(), known);
    }
    /// When this computer last learned that a reset of `row` may have been used, or only of those
    /// that `sure`ly were.
    pub(crate) fn reset_known(&self, row: &str, now: u64, sure: bool) -> Option<u64> {
        self.resets_used
            .get(row)?
            .values()
            .filter(|known| known.matters(now) && (known.sure || !sure))
            .map(|known| known.learned)
            .max()
    }
    /// The signs to tell other computers, whoever noticed them: that one may be away by now.
    pub(super) fn signs_to_tell(&self, now: u64) -> BTreeMap<String, BTreeMap<String, Sign>> {
        let tell = |known: &Known| Sign {
            at: known.at,
            age: now.saturating_sub(known.noticed),
            sure: known.sure,
        };
        self.resets_used
            .iter()
            .map(|(row, signs)| {
                let signs = signs.iter().filter(|(_, known)| known.matters(now));
                (row.clone(), signs.map(|(by, known)| (by.clone(), tell(known))).collect())
            })
            .filter(|(_, signs): &(_, BTreeMap<_, _>)| !signs.is_empty())
            .collect()
    }
    /// Takes the signs in a peer's mail: its own, and those of computers in this setup.
    pub(crate) fn hear_resets(&mut self, key: &str, mail: &Reading, now: u64) {
        for (row, signs) in &mail.resets_used {
            for (by, sign) in signs {
                if by == key || self.roster.contains_key(by) {
                    self.hear_reset(by, row, *sign, now);
                }
            }
        }
    }
    /// Lets go of the signs of computers no longer in this setup.
    pub(super) fn forget_signs(&mut self, me: &str) {
        self.resets_used.retain(|_, signs| {
            signs.retain(|by, _| by == me || self.roster.contains_key(by));
            !signs.is_empty()
        });
    }
}

#[cfg(test)]
#[path = "limits_counts_tests.rs"]
mod tests;
