//! Limits observed from the agents and their logs, and the notices they raise.
use super::{counts::{Count, counts_resets, known_at, say_known}, *};
use kuvo_setup::usage_notices::Delivery;

/// A native quota log cannot identify its maker. Codex shadow homes share
/// their sessions with the default home, so every previously admitted Codex
/// folder must have belonged to the same maker account.
pub(super) fn log_admitted(state: &Saved, account: &Account) -> bool {
    account.service == Provider::Codex
        && account.account.is_some()
        && account.identity.as_ref().is_some_and(|identity| {
            state
                .codex_log_accounts
                .get(&account.provider)
                .and_then(Option::as_ref)
                == Some(identity)
                && state
                    .codex_log_accounts
                    .values()
                    .all(|first| first.as_ref() == Some(identity))
                && state
                    .entries
                    .values()
                    .filter(|entry| {
                        entry.account.service == Provider::Codex && entry.account.account.is_some()
                    })
                    .all(|entry| entry.account.identity.as_ref() == Some(identity))
        })
}

impl Service {
    pub(super) fn save_notice_entries(&self, state: &Saved) {
        if self.cache_error.is_none()
            && let Ok(bytes) = serde_json::to_vec(state)
            && let Err(error) = kuvo_store::files::write_secret(&self.file, &bytes)
        {
            eprintln!("Couldn't keep usage notice decisions: {error}");
        }
    }
    /// Local history may supply a fresh quota snapshot without waking Codex.
    /// Reconfirm the provider sign-in separately; a new credential's log cannot
    /// populate the account that was removed or replaced.
    pub(crate) fn observe_logged(&self, provider: &str, windows: Vec<Window>, now: u64) {
        let account = self.state.lock().ok().and_then(|state| {
            let account = &state.entries.get(provider)?.account;
            log_admitted(&state, account).then(|| account.clone())
        });
        let Some(account) = account else {
            return;
        };
        for mut window in windows {
            window.canonicalize_codex_slot();
            let fresh = self.state.lock().is_ok_and(|state| {
                state.entries.get(provider).is_some_and(|entry| {
                    same_sign_in(&account, &entry.account)
                        && entry
                            .trails
                            .get(&window.id)
                            .is_none_or(|old| window.read > old.current.read)
                })
            });
            if fresh
                && let Err(error) = self.observe_facts_inner(
                    account.clone(),
                    vec![window],
                    None,
                    now,
                    true,
                    false,
                    None,
                )
            {
                eprintln!("Couldn't keep logged plan limits: {error}");
            }
        }
    }
    pub fn attach_notices(&self, tell: Arc<Tell>) {
        let _ = self.tell.set(tell);
    }
    /// Replay after sign-in/roster confirmation, and retry failed notice
    /// journal writes on later observations. The rendered answer remains the
    /// authority for which facts still belong to current accepted windows.
    pub fn replay_notices(&self, at: u64) {
        let facts = {
            let state = self.state.lock().expect("limits lock");
            self.publish(&state, at).1
        };
        self.dispatch_notices(facts, at);
    }
    pub(super) fn dispatch_notices(&self, facts: Vec<Fact>, at: u64) {
        let Some(tell) = self.tell.get() else {
            return;
        };
        let mut delivered = self.told.lock().expect("usage notice deliveries");
        delivered.retain(|_, read| at.saturating_sub(*read) < 600_000);
        for fact in facts
            .into_iter()
            .filter(|fact| fact.forwarder.as_deref() == Some(self.key.as_str()))
        {
            if delivered.contains_key(&fact.id) {
                continue;
            }
            let delivery = self.settings.notice_delivery(fact.milestone).unwrap_or(Delivery::Background);
            if delivery == Delivery::Never || tell(fact.clone(), delivery) {
                delivered.insert(fact.id, fact.at);
            }
        }
    }
    /// A completed engine model step proves entitlement for the credential
    /// that actually ran it, not a replacement or the selected model alone.
    /// It proves no quota amounts or freshness of the meter itself.
    pub fn observe_engine_success(&self, account: &Account, at: u64) -> std::io::Result<()> {
        use super::super::plan_facts::{GoEntitlement, Facts};
        if account.account.is_some() {
            return Ok(());
        }
        let mut state = self.state.lock().expect("limits lock");
        let mut successes = self.engine_successes.lock().expect("engine successes");
        if successes.get(&account.provider).is_some_and(|(sign_in, old)| {
            *sign_in == account.sign_in && *old >= at
        }) {
            return Ok(());
        }
        if state.entries.get(&account.provider).is_some_and(|entry| {
            entry.account.sign_in != account.sign_in || entry.account.account.is_some()
        }) {
            return Ok(());
        }
        successes.insert(account.provider.clone(), (account.sign_in.clone(), at));
        let old = state.entries.get(&account.provider);
        let is_go = account.service == Provider::Opencode;
        let local_ended = old.is_some_and(|entry| entry.facts.subscription_ended()
            || is_go && entry.facts.go_entitlement().is_some_and(|e| e.ended));
        let peer_ended = is_go && {
            let book = self.peer_book.lock().expect("peer limits");
            super::super::plan_facts::latest_go_entitlement(
                book.peers.iter().filter(|(key, _)| book.roster.contains_key(*key))
                    .flat_map(|(_, peer)| &peer.accounts)
                    .filter(|other| same_account(account, &other.account()))
                    .map(|other| &other.facts)
            ).is_some_and(|e| e.ended && e.at <= at)
        };
        if !is_go && !local_ended {
            return Ok(());
        }
        let mut entry = old.cloned().unwrap_or_else(|| Entry {
            account: account.clone(),
            facts: Facts::default(),
            trails: BTreeMap::new(),
            partial_missing: BTreeSet::new(),
            window_order: vec![],
            notices: vec![],
            refusals: 0,
            borrowed_until: None,
        });
        if entry.facts.subscription_ended() && entry.facts.checked.is_none_or(|checked| checked <= at) {
            entry.facts.problem = None;
            entry.facts.next = Some(at);
        }
        if is_go && entry.facts.go_entitlement().is_none_or(|e| e.at <= at) {
            entry.facts.go_entitlement = Some(GoEntitlement { at, ended: false });
        }
        if self.cache_error.is_some() {
            return Err(std::io::Error::other("Accepted limits cache is unavailable"));
        }
        // Keep the watermark live on every Go step, but do not write or
        // announce an unchanged active state on each model response.
        if old.is_some() && !local_ended && !peer_ended {
            state.entries.insert(account.provider.clone(), entry);
            return Ok(());
        }
        let before = state.clone();
        if !state.order.contains(&account.provider) {
            state.order.push(account.provider.clone());
        }
        state.entries.insert(account.provider.clone(), entry);
        if let Err(error) = kuvo_store::files::write_secret(
            &self.file, &serde_json::to_vec(&*state).map_err(std::io::Error::other)?,
        ) {
            *state = before;
            return Err(error);
        }
        self.ended_list_checks.lock().expect("ended list checks").remove(&account.provider);
        self.publish(&state, at);
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
        Ok(())
    }
    pub fn observe(&self, account: Account, windows: Vec<Window>, now: u64) -> std::io::Result<()> {
        self.observe_facts(account, windows, None, now)
    }
    pub fn observe_facts(
        &self,
        account: Account,
        windows: Vec<Window>,
        facts: Option<super::super::plan_facts::Facts>,
        now: u64,
    ) -> std::io::Result<()> {
        self.observe_facts_inner(account, windows, facts, now, false, false, None)
    }
    /// A reader admitted the account before asking its maker. If a sign-out
    /// was published while it waited, that answer can no longer resurrect it.
    pub fn observe_confirmed_facts(
        &self,
        account: Account,
        windows: Vec<Window>,
        facts: super::super::plan_facts::Facts,
        started: u64,
        now: u64,
    ) -> std::io::Result<()> {
        self.observe_facts_inner(
            account,
            windows,
            Some(facts),
            now,
            true,
            false,
            Some(started),
        )
    }
    pub fn observe_reset_facts(
        &self,
        account: Account,
        facts: super::super::plan_facts::Facts,
        now: u64,
    ) -> std::io::Result<()> {
        self.observe_facts_inner(account, vec![], Some(facts), now, true, true, None)
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn observe_facts_inner(
        &self,
        account: Account,
        mut windows: Vec<Window>,
        facts: Option<super::super::plan_facts::Facts>,
        now: u64,
        require_current: bool,
        only_resets: bool,
        maker_started: Option<u64>,
    ) -> std::io::Result<()> {
        use super::super::plan_facts::ProblemKind;
        let heard = facts.is_none()
            && !windows.is_empty()
            && windows
                .iter()
                .all(|w| w.source == super::super::readings::Source::Turn);
        if let Some(error) = &self.cache_error {
            return Err(std::io::Error::other(format!(
                "Accepted limits cache: {error}"
            )));
        }
        let mut state = self.state.lock().expect("limits lock");
        // A logged observation has no maker sign-in mark. Recheck its
        // folder's provenance with the same lock that admits the reading.
        if require_current && facts.is_none() && !log_admitted(&state, &account) {
            return Ok(());
        }
        if require_current
            && !state
                .entries
                .get(&account.provider)
                .is_some_and(|e| same_sign_in(&account, &e.account))
        {
            return Ok(());
        }
        // A maker refusal sampled before a successful model step cannot
        // turn that same credential back into an ended subscription.
        if account.account.is_none()
            && facts.as_ref().is_some_and(|facts| facts.subscription_ended())
            && self.engine_successes.lock().expect("engine successes")
                .get(&account.provider).is_some_and(|(sign_in, at)| {
                    *sign_in == account.sign_in
                        && maker_started.or_else(|| facts.as_ref().and_then(|f| f.checked))
                            .unwrap_or(now) <= *at
                })
        {
            return Ok(());
        }
        let old = state
            .entries
            .get(&account.provider)
            .filter(|entry| same_sign_in(&entry.account, &account));
        // Who the account is, once its maker said it, stays known for the same sign-in while a
        // read can't say it again (Antigravity between `agy`'s runs, #5781): its rows on other
        // computers stay one.
        let mut account = account;
        if account.identity.is_none()
            && let Some(old) = old.filter(|old| old.account.sign_in == account.sign_in)
        {
            account.identity = old.account.identity.clone();
        }
        if account.login.is_none()
            && let Some(old) = old.filter(|old| old.account.sign_in == account.sign_in && old.account.identity == account.identity)
        {
            account.login = old.account.login.clone();
        }
        let sibling = state
            .entries
            .values()
            .filter(|entry| same_account(&entry.account, &account))
            .max_by_key(|entry| entry.trails.values().map(|t| t.current.read).max());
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
        if entry.trails.is_empty()
            && entry.facts.checked.is_none()
            && let Some((facts, trails, order)) = self
                .legacy
                .lock()
                .expect("legacy plan readings")
                .import(&account, now)
        {
            entry.facts = facts;
            entry.trails = trails;
            entry.window_order = order;
        }
        // Notice occurrences belong to the maker account. Other sign-ins
        // contribute evidence in the account-wide projection, not as this
        // login's own observed windows.
        if let Some(other) = sibling {
            for trail in entry.trails.values_mut() {
                if let Some(other_id) = equivalent_trail(&other.trails, &trail.current) {
                    trail.merge_fired(&other.trails[&other_id]);
                }
            }
            for fact in &other.notices {
                if !entry.notices.iter().any(|n| n.id == fact.id) {
                    entry.notices.push(fact.clone());
                }
            }
        }
        entry.account = account;
        // A complete native Codex answer is an inventory, including when
        // there are no windows. A rolling turn or a log is only a sample.
        let native_codex = entry.account.service == Provider::Codex && entry.account.account.is_some();
        let complete_read = (!windows.is_empty() || native_codex && !only_resets)
            && windows.iter().all(|w| w.source == super::super::readings::Source::Usage)
            && facts.as_ref().is_some_and(|facts| !facts.partial && facts.problem.is_none());
        if native_codex && heard && let Some(checked) = entry.facts.window_set_read {
            // A delayed scan or another process still using the previous
            // sign-in must not add a window to a current full inventory.
            windows.retain(|window| {
                equivalent_trail(&entry.trails, window).is_some()
                    || window.read > checked
                        && now.saturating_sub(checked) >= super::super::readings::FRESH_WINDOW_MS
            });
        }
        if let Some(started) = maker_started {
            // A turn can hear a new quota while a maker request is in flight.
            // An answer to the earlier request cannot supersede that window.
            windows.retain(|window| {
                !equivalent_trail(&entry.trails, window)
                    .and_then(|id| entry.trails.get(&id))
                    .is_some_and(|trail| {
                        trail.current.source == super::super::readings::Source::Turn
                            && trail.current.read >= started
                    })
            });
        }
        let mut window_order = if facts
            .as_ref()
            .is_some_and(|facts| !only_resets && facts.problem.is_none())
        {
            windows.iter().map(|w| w.id.clone()).collect::<Vec<_>>()
        } else {
            entry.window_order.clone()
        };
        for id in entry
            .window_order
            .iter()
            .chain(windows.iter().map(|w| &w.id))
        {
            if !window_order.contains(id) {
                window_order.push(id.clone());
            }
        }
        let count_before = Count::of(&entry.account.service, &entry.facts);
        let count = facts.as_ref().and_then(|facts| Count::of(&entry.account.service, facts));
        // Fewer resets left: one was used, which also explains a window starting over early.
        let fell = count.as_ref().zip(count_before.as_ref()).is_some_and(|(n, old)| n.fell(old));
        // An agent can give again what it was told before, with the time of then.
        let counted = count.filter(|n| count_before.as_ref().is_none_or(|old| {
            // (One from later than now was read before this computer's clock was set back.)
            n.read > old.read || old.read > now
        }));
        if let Some(mut facts) = facts {
            if counted.is_none() && let Some(before) = &count_before {
                before.stay(&mut facts);
            }
            if !only_resets && facts.problem.is_none() {
                entry.borrowed_until = None;
            }
            if !only_resets {
                if let Some(problem) = facts.problem.as_mut() {
                    if problem.kind == ProblemKind::RateLimited {
                        entry.refusals = entry.refusals.saturating_add(1);
                        let wait = problem.until.unwrap_or_else(|| {
                            now + (super::super::readings::REFRESH_INTERVAL_MS
                                * (1u64 << entry.refusals.saturating_sub(1).min(4)))
                            .min(60 * 60_000)
                        });
                        facts.next = Some(wait);
                        problem.until = Some(wait);
                    } else if problem.kind == ProblemKind::Failed {
                        if problem.reason != Some(super::super::plan_facts::ProblemReason::NoSource)
                        {
                            entry.refusals = entry.refusals.saturating_add(1);
                        }
                        let delay = if matches!(
                            problem.reason,
                            Some(
                                super::super::plan_facts::ProblemReason::Connection
                                    | super::super::plan_facts::ProblemReason::Timeout
                            )
                        ) {
                            super::super::readings::REFRESH_INTERVAL_MS
                        } else {
                            (super::super::readings::REFRESH_INTERVAL_MS
                                * (1u64 << entry.refusals.saturating_sub(1).min(4)))
                            .min(60 * 60_000)
                        };
                        facts.next = Some(now.saturating_add(delay));
                    }
                } else {
                    entry.refusals = 0;
                }
            }
            if entry.account.service == Provider::Opencode && !only_resets {
                // A transient failure does not revoke the last explicit subscription answer.
                entry.facts.go_entitlement = entry.facts.go_entitlement();
                facts.go_entitlement = super::super::plan_facts::latest_go_entitlement(
                    [&facts, &entry.facts].into_iter(),
                );
            }
            if only_resets {
                entry.facts.extras.retain(|extra| match extra {
                    super::super::plan_facts::Extra::Resets { .. } => false,
                    super::super::plan_facts::Extra::Unreadable { id, .. } if id == "resets" => {
                        false
                    }
                    _ => true,
                });
                entry.facts.extras.extend(facts.extras);
                if entry.facts.checked.is_none() && entry.account.service != Provider::Claude {
                    entry.facts.checked = facts.checked;
                    entry.facts.next = facts.next;
                }
            } else if facts.no_allowance == Some(true) {
                windows.clear();
                entry.trails.clear();
                entry.partial_missing.clear();
                entry.notices.clear();
                entry.facts = facts;
            } else if let Some(problem) = facts.problem.as_ref() {
                if matches!(problem.kind, ProblemKind::Ended | ProblemKind::None) {
                    entry.trails.clear();
                    entry.partial_missing.clear();
                    entry.notices.clear();
                    if problem.kind == ProblemKind::Ended {
                        facts.plan = facts.plan.or_else(|| entry.facts.plan.clone());
                    }
                    entry.facts = facts;
                } else {
                    if entry.no_allowance()
                        || entry.facts.balance.is_some()
                        || !entry.facts.extras.is_empty()
                        || entry.account.service == Provider::Claude
                            && (entry.facts.plan.is_some() || !entry.trails.is_empty())
                    {
                        entry.facts.values_read = entry.facts.meter_read();
                    }
                    // An idle check can carry a current plan forward, never revive one
                    // invalidated by a failed sign-in or a newer incomplete reading.
                    if problem.reason == Some(super::super::plan_facts::ProblemReason::NoSource)
                        && entry.current_plan(now).is_none()
                    {
                        entry.facts.plan = None;
                    }
                    entry.facts.problem = facts.problem;
                    entry.facts.checked = facts.checked;
                    entry.facts.next = facts.next;
                    entry.facts.hold_until = facts.hold_until.or(entry.facts.hold_until);
                }
            } else {
                if facts.cursor_merged == Some(true) {
                    entry.trails.retain(|_, trail| !matches!(trail.current.id.as_str(), "auto" | "api"));
                }
                // Complete Claude and native Codex inventories replace older turn
                // windows too. A partial read keeps missing windows, even once
                // they reset, unless the maker ruled them out above. (A reset-less
                // one stays for just one read, even across restart.)
                let present = windows
                    .iter()
                    .map(Window::limit_key)
                    .collect::<BTreeSet<_>>();
                let missing = entry
                    .trails
                    .iter()
                    .filter(|(_, trail)| !present.contains(&trail.current.limit_key()))
                    .map(|(id, _)| id.clone())
                    .collect::<BTreeSet<_>>();
                let before = &entry.partial_missing;
                let authoritative = entry.account.service == Provider::Claude
                    || native_codex && complete_read;
                entry.trails.retain(|id, trail| {
                    present.contains(&trail.current.limit_key())
                        || trail.current.source == super::super::readings::Source::Turn
                            && (!authoritative
                                || maker_started.is_some_and(|started| trail.current.read >= started))
                        || facts.partial
                            && (trail.current.resets_at.is_some() || !before.contains(id))
                });
                entry.partial_missing = if facts.partial {
                    missing
                } else {
                    BTreeSet::new()
                };
                let mut facts = facts;
                facts.window_set_read = if complete_read {
                    facts.checked
                } else {
                    entry.facts.window_set_read
                };
                if facts.partial && !entry.no_allowance() {
                    if facts.balance.is_none() && entry.facts.balance.is_some() {
                        facts.balance = entry.facts.balance.clone();
                        facts.values_read = entry.facts.meter_read();
                    }
                    if facts.extras.is_empty() && !entry.facts.extras.is_empty() {
                        facts.extras = entry.facts.extras.clone();
                        facts.values_read = entry.facts.meter_read();
                    }
                }
                facts.plan_read = if facts.plan.is_some() {
                    facts.checked
                } else {
                    entry.facts.plan_read.or(entry.facts.meter_read())
                };
                if facts.plan.is_none() && !entry.no_allowance() && facts.partial {
                    facts.plan = entry.facts.plan.clone();
                }
                // (Which models a group counts, as last said, where this reading couldn't say.)
                if facts.pool_models.is_empty() {
                    facts.pool_models = std::mem::take(&mut entry.facts.pool_models);
                }
                entry.facts = facts;
            }
        }

        if !entry.facts.subscription_ended()
            && !entry.facts.go_entitlement().is_some_and(|e| e.ended)
        {
            self.ended_list_checks.lock().expect("ended list checks").remove(&entry.account.provider);
        }
        let mut facts = vec![];
        let row_id = entry.account.row(&self.key);
        let mut book = self.peer_book.lock().expect("peer limits");
        let resets = counts_resets(&entry.account);
        // (One Kuvo itself used is known already.)
        let fell = fell
            && resets
            && count_before.is_some_and(|before| {
                book.reset_known(&row_id, now, true).is_none_or(|used| used <= before.read)
            });
        if fell {
            book.notice_reset(&self.key, &row_id, true, now);
        }
        let explained = book.reset_known(&row_id, now, false);
        let used = book.reset_known(&row_id, now, true);
        let mut refilled = false;
        for window in windows {
            let toggles = self.settings.notification_milestones(
                entry.account.service.name(),
                entry.account.notice_card.as_deref(),
                &window,
            );
            let semantic = window.limit_key();
            let shared_trail = book
                .groups
                .get(&row_id)
                .and_then(|group| group.get(&semantic))
                .cloned();
            let local_toggles = toggles.as_ref().map(|toggles| {
                if shared_trail.is_none() {
                    toggles.clone()
                } else {
                    BTreeSet::new()
                }
            });
            let prior_id = equivalent_trail(&entry.trails, &window);
            let mut local = prior_id.as_ref().and_then(|id| entry.trails.remove(id));
            if let Some(trail) = local.as_mut() {
                let before = trail.current.clone();
                trail.know_reset(used);
                let observed = trail.observe_for(
                    &entry.account.service, window.clone(), local_toggles.as_ref(), now,
                );
                refilled |= before.refilled_early(&trail.current, explained);
                if let Some(fired) = observed {
                    trail.codex_account_proven =
                        entry.account.service == Provider::Codex && heard && !require_current;
                    facts.extend(fired.into_iter().map(|m| {
                        Fact::new(
                            &entry.account,
                            &self.key,
                            &trail.current,
                            m,
                            trail.occurrence(m),
                        )
                    }));
                    if let Some(old_id) = prior_id
                        .as_ref()
                        .filter(|old_id| **old_id != trail.current.id)
                    {
                        for fact in &mut entry.notices {
                            if fact.window == *old_id && fact.resets_at == trail.current.resets_at {
                                fact.window = trail.current.id.clone();
                            }
                        }
                    }
                }
            } else {
                local = Trail::new(window.clone());
                if let Some(trail) = local.as_mut() {
                    trail.codex_account_proven =
                        entry.account.service == Provider::Codex && heard && !require_current;
                }
                if toggles.is_none()
                    && let Some(trail) = local.as_mut()
                {
                    trail.hide_notice();
                }
            }
            if let Some(mut shared) = shared_trail {
                if let Some(local) = local.as_ref() {
                    shared.merge_fired(local);
                }
                let before = shared.current.clone();
                shared.know_reset(used);
                let observed = shared.observe_for(
                    &entry.account.service, window, toggles.as_ref(), now,
                );
                refilled |= before.refilled_early(&shared.current, explained);
                if let Some(fired) = observed {
                    for m in fired {
                        if let Some(local) = local.as_mut() {
                            local.merge_fired(&shared);
                        }
                        facts.push(Fact::new(
                            &entry.account,
                            &self.key,
                            &shared.current,
                            m,
                            shared.occurrence(m),
                        ));
                    }
                }
                if let Some(group) = book.groups.get_mut(&row_id) {
                    group.insert(semantic, shared);
                }
            }
            if let Some(trail) = local {
                // A newer turn interrupts consecutive failures without changing the
                // direct reader's retry deadline or clearing a sign-in problem.
                let reading = &trail.current;
                if reading.source == super::super::readings::Source::Turn
                    && reading.fresh(now)
                    && entry.facts.checked.is_some_and(|checked| reading.read > checked)
                {
                    entry.refusals = 0;
                }
                entry.trails.insert(trail.current.id.clone(), trail);
            }
        }
        let refilled = refilled && resets;
        if refilled {
            book.notice_reset(&self.key, &row_id, false, now);
        }
        let reset_noticed = fell || refilled;
        if let Some(count) = counted {
            // What this same answer showed of a used reset is in its count too.
            let same = maker_started.is_none_or(|started| count.read >= started);
            let by = (reset_noticed && same).then_some(self.key.as_str());
            say_known(&mut entry.facts, known_at(book.resets_used.get(&row_id), count.read, by));
        }
        // Keep the chosen forwarder pinned to the fact. A peer merely relaying it cannot
        // create another push or tell it again.
        for fact in &mut facts {
            if book.scope.is_none() {
                continue;
            }
            // An older holder would turn a bell-only fact into a system
            // notification. Keep that delivery on the computer that chose it.
            if self.settings.notice_delivery(fact.milestone) == Some(Delivery::InKuvo) {
                fact.forwarder = Some(self.key.clone());
                continue;
            }
            let peer = book
                .peers
                .iter()
                .filter(|(id, peer)| {
                    book.roster.contains_key(*id)
                        && peer.setup == book.scope
                        && book.scope.is_some()
                        && now.saturating_sub(peer.heard) <= AWAY
                        && peer
                            .accounts
                            .iter()
                            .any(|a| same_account(&entry.account, &a.account()))
                })
                .map(|(id, _)| id.as_str())
                .min();
            fact.forwarder = Some(
                peer.map_or(self.key.as_str(), |id| id.min(&self.key))
                    .into(),
            );
        }
        drop(book);
        entry.notices.retain(|fact| {
            fact.current(now)
                && entry
                    .trails
                    .get(&fact.window)
                    .is_some_and(|t| t.current.resets_at == fact.resets_at)
        });
        entry.notices.extend(facts.clone());
        window_order.retain(|id| entry.trails.contains_key(id));
        entry.window_order = window_order;
        let provider = entry.account.provider.clone();
        // The accepted reading is always live. Normal in-window turn samples
        // need not write the whole cache on each assistant response. Preserve
        // new windows/sign-ins, dormant scope transitions and new notice facts
        // immediately; ordinary samples keep TS's thirty-second disk cadence.
        let critical = state.entries.get(&provider).is_none_or(|old| {
            !same_sign_in(&old.account, &entry.account)
                || entry.trails.values().any(|trail| {
                    old.trails.get(&trail.current.id).is_none_or(|prior| {
                        prior.current.resets_at != trail.current.resets_at
                            || prior.notice_is_dormant() != trail.notice_is_dormant()
                    })
                })
        });
        use std::sync::atomic::Ordering::Relaxed;
        let last = self.last_turn_save.load(Relaxed);
        let persist = !heard
            || critical
            || reset_noticed
            || !facts.is_empty()
            || last == 0
            || now.saturating_sub(last) >= 30_000;
        let before = persist.then(|| state.clone());
        if !state.order.contains(&provider) {
            state.order.push(provider.clone());
        }
        state.entries.insert(provider, entry);
        if persist {
            if let Err(err) = kuvo_store::files::write_secret(
                &self.file,
                &serde_json::to_vec(&*state).map_err(std::io::Error::other)?,
            ) {
                if let Some(before) = before {
                    *state = before;
                }
                return Err(err);
            }
            if heard {
                self.last_turn_save.store(now, Relaxed);
            }
            let book = self.peer_book.lock().expect("peer limits");
            if reset_noticed || book.groups.contains_key(&row_id) {
                self.save_peers(&book);
            }
        }
        let (_, current_notices) = self.publish(&state, now);
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
        drop(state);
        self.dispatch_notices(current_notices, now);
        Ok(())
    }
}
