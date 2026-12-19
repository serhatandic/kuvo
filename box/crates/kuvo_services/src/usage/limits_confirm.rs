//! Which signed-in accounts are confirmed, held and checked again, and when.
use super::*;

impl Service {
    /// A reader may have had to start again under a new sign-in during a
    /// round. Check admission before attempting to keep that reader's facts.
    pub fn is_confirmed(&self, account: &Account) -> bool {
        self.state
            .lock()
            .expect("limits lock")
            .entries
            .get(&account.provider)
            .is_some_and(|entry| same_sign_in(account, &entry.account))
    }
    /// Only current sign-ins may expose kept readings after restart.
    pub fn confirm_accounts(&self, accounts: &[Account], now: u64) {
        self.confirm_group(accounts, &Default::default(), false, now)
    }
    pub fn confirm_standalone_accounts(
        &self,
        accounts: &[Account],
        unreadable: &std::collections::BTreeSet<String>,
        now: u64,
    ) {
        self.confirm_group(accounts, unreadable, true, now)
    }
    pub(super) fn confirm_group(
        &self,
        accounts: &[Account],
        unreadable: &std::collections::BTreeSet<String>,
        standalone: bool,
        now: u64,
    ) {
        let belongs = |account: &Account| {
            account.account.is_some()
                && (matches!(
                    account.service,
                    Provider::Cursor | Provider::Antigravity | Provider::Grok
                ) == standalone)
        };
        let mut state = self.state.lock().expect("limits lock");
        let before = state
            .entries
            .iter()
            .map(|(id, e)| (id.clone(), e.account.clone()))
            .collect::<BTreeMap<_, _>>();
        let old_order = state.order.clone();
        let old_log_accounts = state.codex_log_accounts.clone();
        // A retired (or external) app-server may still append log events
        // after a switch, including to a newly created rollout. A timestamp
        // cannot prove their maker account. Keep logs for history in this
        // folder, but no longer use their unproven quota readings.
        if !standalone {
            for account in before
                .values()
                .chain(accounts)
                .filter(|account| account.service == Provider::Codex && account.account.is_some())
            {
                let identity = account.identity.clone();
                let first = state
                    .codex_log_accounts
                    .entry(account.provider.clone())
                    .or_insert_with(|| identity.clone());
                if *first != identity {
                    *first = None;
                }
            }
        }
        let log_accounts_changed = state.codex_log_accounts != old_log_accounts;
        state.entries.retain(|provider, entry| {
            !belongs(&entry.account)
                || unreadable.contains(provider)
                || accounts
                    .iter()
                    .any(|a| provider == &a.provider && same_sign_in(a, &entry.account))
        });
        let mut imported = false;
        let mut withdrawn = BTreeSet::new();
        for account in accounts {
            // A replacement login loses the previous inventory immediately.
            // First admission at startup alone must never wake the CLI.
            if account.service == Provider::Codex && before.get(&account.provider).map_or_else(
                || self.turn_refresh.receiver_count() > 0,
                |old| !same_sign_in(old, account),
            ) {
                self.codex_changes.lock().expect("Codex changes").insert(account.provider.clone());
                self.refresh_after_turn(&account.provider);
            }
            let ambiguous_logs = account.service == Provider::Codex
                && !super::observe::log_admitted(&state, account);
            let entry = state
                .entries
                .entry(account.provider.clone())
                .or_insert_with(|| Entry {
                    account: account.clone(),
                    facts: Default::default(),
                    trails: BTreeMap::new(),
                    partial_missing: BTreeSet::new(),
                    window_order: vec![],
                    notices: vec![],
                    refusals: 0,
                    borrowed_until: None,
                });
            if entry.trails.is_empty()
                && entry.facts.checked.is_none()
                && let Some((facts, trails, order)) = self
                    .legacy
                    .lock()
                    .expect("legacy plan readings")
                    .import(account, now)
            {
                entry.facts = facts;
                entry.trails = trails;
                entry.window_order = order;
                imported = true;
            }
            if ambiguous_logs {
                // Old persisted Turn windows do not say whether they came
                // from an authenticated turn or a shared native log. Withdraw
                // just the unproven ones; new authenticated turns keep proof.
                let count = entry.trails.len();
                entry.trails.retain(|_, trail| {
                    trail.current.source != super::super::readings::Source::Turn
                        || trail.codex_account_proven
                });
                if entry.trails.len() != count {
                    entry
                        .window_order
                        .retain(|id| entry.trails.contains_key(id));
                    entry
                        .partial_missing
                        .retain(|id| entry.trails.contains_key(id));
                    entry
                        .notices
                        .retain(|notice| entry.trails.contains_key(&notice.window));
                    entry.facts.next = Some(now);
                    entry.borrowed_until = None;
                    withdrawn.insert(account.row(&self.key));
                }
            }
            // Unlike a never-read sign-in (which may get its first reading
            // from a log), a replacement account needs a new maker read on
            // the next demand cycle, even though it has no stale trails yet.
            if ambiguous_logs && entry.facts.checked.is_none() && entry.facts.next.is_none() {
                entry.facts.next = Some(now);
            }
            // Cursor's stable maker identity is learned during the token exchange.
            // The same unchanged key keeps that identity between demand reads.
            let mut a = account.clone();
            if a.identity.is_none() && a.sign_in == entry.account.sign_in {
                a.identity = entry.account.identity.clone();
            }
            if a.login.is_none() && a.sign_in == entry.account.sign_in && a.identity == entry.account.identity {
                a.login = entry.account.login.clone();
            }
            if a.sign_in != entry.account.sign_in
                && entry.facts.problem.as_ref().is_some_and(|p| {
                    matches!(
                        p.kind,
                        super::super::plan_facts::ProblemKind::Expired
                            | super::super::plan_facts::ProblemKind::Unreadable
                    )
                })
            {
                entry.facts.problem = None;
                entry.facts.next = None;
            }
            entry.account = a;
        }
        let mut order = state
            .order
            .iter()
            .filter(|id| state.entries.contains_key(*id))
            .cloned()
            .collect::<Vec<_>>();
        for account in accounts {
            if !order.contains(&account.provider) {
                order.push(account.provider.clone());
            }
        }
        // All default accounts precede added accounts, and the engine's follow both.
        // Keep the existing order within each group; a read-only check must not
        // reorder rows or notify clients just because the groups finished in another order.
        order.sort_by_key(|id| match state.entries.get(id).map(|e| &e.account) {
            Some(a) if a.account.as_deref() == Some("default") => match a.service {
                Provider::Claude => 0,
                Provider::Codex => 1,
                Provider::Cursor => 2,
                Provider::Grok => 3,
                Provider::Antigravity => 4,
                _ => 5,
            },
            Some(a) if a.account.is_some() => 6,
            _ => 7,
        });
        state.order = order;
        let changed = before.len() != state.entries.len()
            || state
                .entries
                .iter()
                .any(|(id, e)| before.get(id) != Some(&e.account))
            || old_order != state.order;
        if !withdrawn.is_empty() {
            let mut book = self.peer_book.lock().expect("peer limits");
            for row in &withdrawn {
                book.groups.remove(row);
            }
            self.save_peers(&book);
        }
        if !changed && !imported && !log_accounts_changed && withdrawn.is_empty() {
            return;
        }
        // Persist imports, removals and changed sign-ins, even when the account count stays equal.
        let removed = before.iter().any(|(id, a)| {
            state
                .entries
                .get(id)
                .is_none_or(|e| a.sign_in != e.account.sign_in || !same_sign_in(a, &e.account))
        });
        if (imported
            || log_accounts_changed
            || !withdrawn.is_empty()
            || removed && self.file.exists())
            && self.cache_error.is_none()
            && let Ok(bytes) = serde_json::to_vec(&*state)
            && let Err(error) = kuvo_store::files::write_secret(&self.file, &bytes)
        {
            eprintln!("Couldn't keep the current plan sign-ins: {error}");
        }
        self.publish(&state, now);
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    /// Withdraw only rows whose current credential no longer belongs to them.
    /// A new engine credential isn't a plan reading until its maker answers.
    pub fn has_engine_accounts(&self) -> bool {
        self.state
            .lock()
            .expect("limits lock")
            .entries
            .values()
            .any(|e| e.account.account.is_none())
    }
    pub fn confirm_engine_sign_ins(&self, accounts: &[Account], now: u64) {
        let mut state = self.state.lock().expect("limits lock");
        let before = state.entries.len();
        state.entries.retain(|provider, entry| {
            entry.account.account.is_some()
                || accounts
                    .iter()
                    .any(|a| provider == &a.provider && same_sign_in(a, &entry.account))
        });
        let mut changed = state.entries.len() != before;
        for account in accounts {
            if let Some(entry) = state.entries.get_mut(&account.provider)
                && entry.account.account.is_none()
            {
                if entry.account.login != account.login {
                    entry.account.login = account.login.clone();
                    changed = true;
                }
                if entry.account.sign_in == account.sign_in {
                    continue;
                }
                entry.account.sign_in = account.sign_in.clone();
                // A renewal of the same maker identity makes an expired
                // sign-in eligible again, not a new usage window.
                if entry.facts.problem.as_ref().is_some_and(|p| {
                    matches!(
                        p.kind,
                        super::super::plan_facts::ProblemKind::Expired
                            | super::super::plan_facts::ProblemKind::Unreadable
                    )
                }) {
                    entry.facts.problem = None;
                    entry.facts.next = None;
                }
                changed = true;
            }
        }
        if !changed {
            return;
        }
        let keep = state
            .entries
            .keys()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>();
        state.order.retain(|id| keep.contains(id));
        if self.file.exists()
            && self.cache_error.is_none()
            && let Ok(bytes) = serde_json::to_vec(&*state)
            && let Err(error) = kuvo_store::files::write_secret(&self.file, &bytes)
        {
            eprintln!("Couldn't keep the current engine plan sign-ins: {error}");
        }
        self.publish(&state, now);
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }

    pub fn confirm_engine_accounts(&self, providers: &[String], now: u64) {
        let mut state = self.state.lock().expect("limits lock");
        let before = state.entries.len();
        state.entries.retain(|provider, entry| {
            entry.account.account.is_some() || providers.contains(provider)
        });
        let mut order = state
            .order
            .iter()
            .filter(|p| {
                state
                    .entries
                    .get(*p)
                    .is_some_and(|e| e.account.account.is_some())
            })
            .cloned()
            .collect::<Vec<_>>();
        order.extend_from_slice(providers);
        if state.entries.len() == before && state.order == order {
            return;
        }
        state.order = order;
        if state.entries.len() < before
            && self.file.exists()
            && self.cache_error.is_none()
            && let Ok(bytes) = serde_json::to_vec(&*state)
        {
            let _ = kuvo_store::files::write_secret(&self.file, &bytes);
        }
        self.publish(&state, now);
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
    }
    pub fn held_engine_providers(&self, now: u64) -> std::collections::BTreeSet<String> {
        let state = self.state.lock().expect("limits lock");
        state
            .entries
            .values()
            .filter(|entry| {
                entry.account.account.is_none()
                    && entry.facts.problem.as_ref().is_some_and(|p| match p.kind {
                        super::super::plan_facts::ProblemKind::Expired
                        | super::super::plan_facts::ProblemKind::Unreadable => true,
                        super::super::plan_facts::ProblemKind::RateLimited => {
                            entry.facts.next.is_some_and(|n| n > now)
                        }
                        _ => false,
                    })
            })
            .map(|e| e.account.provider.clone())
            .collect()
    }

    /// The Cursor plan and account-wide history share a maker's pause. A
    /// retained refusal belongs to the credential that received it, not a
    /// replacement sign-in. Unlike normal freshness, explicit refresh cannot
    /// override it.
    pub(crate) fn held_cursor(&self, account: &Account, now: u64) -> bool {
        account.service == Provider::Cursor && self.held(account, now)
    }

    /// Whether nothing more is to be asked of `account`'s maker now: its sign-in was turned
    /// away and is the one that was, or its maker is turning requests away for a while.
    pub(crate) fn held(&self, account: &Account, now: u64) -> bool {
        let state = self.state.lock().expect("limits lock");
        state.entries.get(&account.provider).is_some_and(|entry| {
            account.sign_in == entry.account.sign_in
                && (entry.facts.hold_until.is_some_and(|at| at > now)
                    || entry.facts.problem.as_ref().is_some_and(|problem| {
                        use super::super::plan_facts::ProblemKind;
                        match problem.kind {
                            ProblemKind::Expired => {
                                !matches!(account.service, Provider::Antigravity | Provider::Grok)
                            }
                            ProblemKind::RateLimited => problem
                                .until
                                .or(entry.facts.next)
                                .is_some_and(|until| until > now),
                            _ => false,
                        }
                    }))
        })
    }

    pub fn held_provider(&self, provider: &str, now: u64) -> bool {
        let account = self
            .state
            .lock()
            .expect("limits lock")
            .entries
            .get(provider)
            .map(|entry| entry.account.clone());
        account.is_some_and(|account| self.held(&account, now))
    }

    /// Claim the account's own idle slot, unless the maker requested a
    /// pause or an admitted peer already read it. A borrowed reading never
    /// becomes a local checked timestamp or notice.
    pub fn defer_passive(&self, account: &Account, now: u64, every: u64) -> bool {
        let mut state = self.state.lock().expect("limits lock");
        let mut account = account.clone();
        let old = state
            .entries
            .get(&account.provider)
            .filter(|entry| same_sign_in(&entry.account, &account));
        if let Some(entry) = old {
            if account.identity.is_none() && account.sign_in == entry.account.sign_in {
                account.identity = entry.account.identity.clone();
            }
            // Grok owns renewal; an explicit native read can renew the
            // token, but passive checks never start that program.
            let can_renew = account.service == Provider::Grok && account.account.is_some();
            if entry.facts.problem.is_some() && entry.facts.next.is_some_and(|at| at > now)
                || !can_renew
                    && entry.facts.problem.as_ref().is_some_and(|p| {
                        matches!(
                            p.kind,
                            super::super::plan_facts::ProblemKind::Expired
                                | super::super::plan_facts::ProblemKind::Unreadable
                        )
                    })
            {
                return true;
            }
        }
        let peer_checked = {
            let book = self.peer_book.lock().expect("peer limits");
            book.freshest(&account, now)
                .and_then(|peer| peer.facts.checked)
        };
        let Some(checked) = peer_checked else {
            return !self.claim_passive(&account, now, every);
        };
        let Some(next) = peer_borrow_until(
            checked,
            now,
            every,
            old.and_then(|entry| entry.borrowed_until),
        ) else {
            return !self.claim_passive(&account, now, every);
        };
        if old.is_some_and(|entry| entry.borrowed_until == Some(next) && entry.account == account) {
            return true;
        }
        let mut entry = old.cloned().unwrap_or_else(|| Entry {
            account: account.clone(),
            facts: Default::default(),
            trails: BTreeMap::new(),
            partial_missing: BTreeSet::new(),
            window_order: vec![],
            notices: vec![],
            refusals: 0,
            borrowed_until: None,
        });
        entry.account = account.clone();
        entry.borrowed_until = Some(next);
        if !state.order.contains(&account.provider) {
            state.order.push(account.provider.clone());
        }
        state.entries.insert(account.provider, entry);
        if self.cache_error.is_none()
            && let Ok(bytes) = serde_json::to_vec(&*state)
            && let Err(error) = kuvo_store::files::write_secret(&self.file, &bytes)
        {
            eprintln!("Couldn't keep the peer plan read schedule: {error}");
        }
        self.publish(&state, now);
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
        true
    }
    /// A passive round claims only the due slots of this sign-in. Other kinds
    /// of read don't move this clock. Advance from the due time, not completion,
    /// and skip missed slots on wake rather than making a burst of requests.
    fn claim_passive(&self, account: &Account, now: u64, every: u64) -> bool {
        let mut clocks = self.passive_due.lock().expect("passive read clocks");
        let clock = clocks
            .entry(account.provider.clone())
            .or_insert_with(|| (account.sign_in.clone(), now));
        if clock.0 != account.sign_in {
            *clock = (account.sign_in.clone(), now);
        }
        if now < clock.1 {
            return false;
        }
        clock.1 = now.saturating_add(every - (now - clock.1) % every);
        true
    }

    pub fn take_codex_change(&self, provider: &str) -> bool {
        self.codex_changes.lock().expect("Codex changes").remove(provider)
    }

    /// Compare a complete answer with the previous inventory before replacing it.
    /// Spending more or moving a reset doesn't change which models are offered.
    pub fn codex_plan_changed(&self, account: &Account, plan: Option<&str>, windows: &[Window]) -> bool {
        let state = self.state.lock().expect("limits lock");
        let Some(previous) = state.entries.get(&account.provider) else { return false };
        if previous.facts.plan.as_deref().zip(plan).is_some_and(|(old, new)| old != new) {
            return true;
        }
        previous.facts.window_set_read.is_some() &&
            previous.trails.values().map(|t| t.current.limit_key()).collect::<BTreeSet<_>>()
                != windows.iter().map(Window::limit_key).collect()
    }

    pub fn needs_native_refresh(&self, provider: &str, now: u64) -> bool {
        use super::super::readings::{IDLE_READ_MS, REFRESH_INTERVAL_MS};
        let state = self.state.lock().expect("limits lock");
        state.entries.get(provider).is_some_and(|entry| {
            // Leave a refresh round for the next idle check to finish. A fresh
            // turn updates the windows but cannot renew the plan name.
            let through = now.saturating_add(IDLE_READ_MS + REFRESH_INTERVAL_MS);
            entry.account.service == Provider::Codex
                && !entry.no_allowance()
                && (entry.trails.values().any(|t| !t.current.fresh(through))
                    || entry.plan_deadline().is_some_and(|at| at <= through)
                    || entry.facts.next.is_none_or(|at| at <= now)
                        && (entry.trails.is_empty() || entry.current_plan(now).is_none()))
        })
    }
    pub fn defer_passive_provider(&self, provider: &str, now: u64, every: u64) -> bool {
        let account = self
            .state
            .lock()
            .expect("limits lock")
            .entries
            .get(provider)
            .map(|entry| entry.account.clone());
        account.is_some_and(|account| self.defer_passive(&account, now, every))
    }

    /// Completion belongs to a refresh round, not to any one provider.
    pub(super) fn checked_times(&self) -> BTreeMap<String, u64> {
        self.state
            .lock()
            .expect("limits lock")
            .entries
            .iter()
            .filter_map(|(id, entry)| entry.facts.checked.map(|at| (id.clone(), at)))
            .collect()
    }
    pub(super) fn round_failed(
        &self,
        before: &BTreeMap<String, u64>,
        transport_failed: bool,
    ) -> bool {
        let state = self.state.lock().expect("limits lock");
        let mut checked = false;
        for (id, entry) in &state.entries {
            let Some(at) = entry.facts.checked.filter(|at| before.get(id) != Some(at)) else {
                continue;
            };
            checked = true;
            let Some(problem) = &entry.facts.problem else {
                return false;
            };
            if problem.kind == super::super::plan_facts::ProblemKind::Ended
                || problem.unknown && entry.trails.values().any(|trail| trail.current.read == at)
            {
                return false;
            }
        }
        checked || transport_failed
    }
}
