//! How many limit resets an account has left: whose count is the newest, whether it can still
//! hold, and who reads it again. The computer that can read it is often not the one that read the
//! limits beside it, so a count goes by its own time, never by theirs.
use super::super::plan_facts::{Extra, Facts};
use super::*;

/// A count someone looks at is read again this often.
const EVERY: u64 = 60 * 60_000;
/// One older than this isn't offered: reading it again had failed, or no one could.
const HOLDS: u64 = 2 * EVERY;
/// A read that failed, or that didn't settle the count, waits this long for another.
const RETRY: u64 = super::super::readings::REFRESH_INTERVAL_MS;

/// The resets a sign-in's own maker answered, with when.
pub(super) struct Count<'a> {
    pub left: u32,
    pub read: u64,
    expires: Option<u64>,
    pub extra: &'a Extra,
}
impl<'a> Count<'a> {
    pub fn of(service: &Provider, facts: &'a Facts) -> Option<Self> {
        facts.extras.iter().find_map(|extra| {
            let Extra::Resets { count, expiries, read, .. } = extra else {
                return None;
            };
            Some(Self {
                left: *count,
                // COMPAT(2027-03-24): an older computer doesn't say when it asked. Claude's count could
                // be an hour older there than the reading it came with.
                // Goes when all supported peers and kept readings name the time.
                read: read.unwrap_or_else(|| {
                    let kept = if *service == Provider::Claude { EVERY } else { 0 };
                    facts.meter_read().unwrap_or(0).saturating_sub(kept)
                }),
                expires: expiries.first().copied(),
                extra,
            })
        })
    }
    /// Until when it can be offered, unless a reset is used before.
    pub fn until(&self) -> u64 {
        self.read.saturating_add(HOLDS).min(self.expires.unwrap_or(u64::MAX))
    }
    /// Whether this count, after `before`, says a reset was used rather than expired.
    pub fn fell(&self, before: &Self) -> bool {
        self.read > before.read
            && self.left < before.left
            && before.expires.is_none_or(|at| at > self.read)
    }
}

/// What this computer knows of reading counts again. In memory: a restart asks anew.
#[derive(Default)]
pub(super) struct Asked {
    /// The oldest a row's count may be, by the last who asked for it.
    after: BTreeMap<String, u64>,
    /// When a sign-in's maker was last asked, by its provider and fingerprint.
    tried: BTreeMap<String, (String, u64)>,
}

fn counts_resets(account: &Account) -> bool {
    account.service == Provider::Codex
        || account.service == Provider::Claude && account.account.is_some()
}

impl Service {
    /// The newest count of `row` from any computer.
    fn newest_count(&self, state: &Saved, book: &Book, row: &str) -> Option<u64> {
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
        here.chain(elsewhere).map(|count| count.read).max()
    }

    /// A reset of `row` may have been used by `at`: no count from before can be offered.
    pub fn reset_may_be_used(&self, row: &str, at: u64) {
        {
            let mut book = self.peer_book.lock().expect("peer limits");
            if !book.know_reset(row, at) {
                return;
            }
            self.save_peers(&book);
        }
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    fn count_wanted(&self, book: &Book, row: &str) -> u64 {
        let asked = self.counts.lock().expect("reset counts").after.get(row).copied();
        asked.max(book.resets_used.get(row).copied()).unwrap_or(0)
    }

    /// The least time to say for a count asked of `provider`'s maker from now on: it comes after
    /// everything known here, also where that was noticed by a clock running ahead.
    pub fn count_known(&self, provider: &str) -> u64 {
        let state = self.state.lock().expect("limits lock");
        let book = self.peer_book.lock().expect("peer limits");
        state
            .entries
            .get(provider)
            .map_or(0, |entry| self.count_wanted(&book, &entry.account.row(&self.key)))
    }

    /// `provider`'s maker was asked for its count.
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
    /// One computer's answer serves them all. `apart` is a maker that answers them on their own;
    /// another's come with its limits, so none known there means it has none to tell.
    pub fn count_due(&self, provider: &str, now: u64, apart: bool) -> bool {
        self.due(provider, now, now.saturating_sub(EVERY), apart)
    }

    /// The same, only for what was asked or a reset that was used, not for its age: this also
    /// runs with no one looking.
    fn count_behind(&self, provider: &str, now: u64) -> bool {
        self.due(provider, now, 0, false)
    }

    fn due(&self, provider: &str, now: u64, no_older: u64, unknown: bool) -> bool {
        let state = self.state.lock().expect("limits lock");
        let Some(entry) = state.entries.get(provider).filter(|e| counts_resets(&e.account)) else {
            return false;
        };
        let book = self.peer_book.lock().expect("peer limits");
        let row = entry.account.row(&self.key);
        let wanted = self.count_wanted(&book, &row);
        let every = match self.newest_count(&state, &book, &row) {
            Some(read) if read >= wanted.max(no_older) => return false,
            Some(_) => RETRY,
            None if unknown => EVERY,
            None => return false,
        };
        self.counts
            .lock()
            .expect("reset counts")
            .tried
            .get(provider)
            .filter(|(sign_in, _)| *sign_in == entry.account.sign_in)
            .is_none_or(|(_, at)| *at < wanted || now.saturating_sub(*at) >= every)
    }

    /// A person's refresh reads the counts anew too.
    pub(super) fn ask_counts(&self, now: u64) {
        let state = self.state.lock().expect("limits lock");
        let mut counts = self.counts.lock().expect("reset counts");
        for entry in state.entries.values().filter(|e| counts_resets(&e.account)) {
            counts.after.insert(entry.account.row(&self.key), now);
        }
    }

    /// The counts another computer asked for, each no older than the time beside it.
    pub(super) fn take_count_asks(&self, asks: &BTreeMap<String, u64>) {
        let mut counts = self.counts.lock().expect("reset counts");
        for (row, after) in asks {
            let known = counts.after.entry(row.clone()).or_default();
            *known = (*known).max(*after);
        }
        // (Asks for rows no one has here never pile up.)
        while counts.after.len() > 200 {
            counts.after.pop_first();
        }
    }

    /// Reads again what this computer can read and now knows to be behind.
    pub(super) fn read_counts_behind(&self, now: u64) {
        let here = {
            let state = self.state.lock().expect("limits lock");
            state
                .entries
                .iter()
                .filter(|(_, entry)| Count::of(&entry.account.service, &entry.facts).is_some())
                .map(|(provider, _)| provider.clone())
                .collect::<Vec<_>>()
        };
        for provider in here {
            if self.count_behind(&provider, now) {
                let _ = self.count_reads.send(provider);
            }
        }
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
                if service.count_behind(&provider, now()) {
                    read(Some(provider), false).await;
                }
                drop(guard);
                service.changes.send_modify(|n| *n = n.wrapping_add(1));
            }
        });
    }

    /// The counts to ask of other computers: those this one can't read itself, once they're
    /// behind or old, or on a person's refresh (`press`). Each of one computer that can.
    pub fn peer_count_asks(&self, now: u64, press: bool) -> BTreeMap<String, BTreeMap<String, u64>> {
        let state = self.state.lock().expect("limits lock");
        let book = self.peer_book.lock().expect("peer limits");
        let own = state
            .entries
            .values()
            .filter(|entry| Count::of(&entry.account.service, &entry.facts).is_some())
            .map(|entry| entry.account.row(&self.key))
            .collect::<BTreeSet<_>>();
        let mut holders = BTreeMap::<String, (u64, &str)>::new();
        for (key, peer) in &book.peers {
            if !book.roster.contains_key(key) || now.saturating_sub(peer.heard) > AWAY {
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
        let mut asks = BTreeMap::<String, BTreeMap<String, u64>>::new();
        for (row, (_, key)) in holders {
            if own.contains(&row) {
                continue;
            }
            let after = if press {
                now
            } else {
                self.count_wanted(&book, &row).max(now.saturating_sub(EVERY))
            };
            if self.newest_count(&state, &book, &row).is_none_or(|read| read < after) {
                asks.entry(key.to_owned()).or_default().insert(row, after);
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
        self.take_count_asks(&BTreeMap::from([(row.to_owned(), at.saturating_sub(EVERY))]));
        self.read_counts_behind(at);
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
    /// Keeps that a reset of `row` may have been used by `at`. Whether that's news.
    pub(crate) fn know_reset(&mut self, row: &str, at: u64) -> bool {
        if self.resets_used.get(row).is_some_and(|known| *known >= at) {
            return false;
        }
        // (A count from before has aged out by itself by then.)
        self.resets_used.retain(|_, used| used.saturating_add(HOLDS) > at);
        self.resets_used.insert(row.to_owned(), at);
        true
    }
}

#[cfg(test)]
#[path = "limits_counts_tests.rs"]
mod tests;
