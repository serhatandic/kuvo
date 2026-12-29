//! Limits read from the other computers: what this one lends them and borrows from them.
use super::*;

impl Service {
    pub fn peer_snapshot(&self, scope: Option<String>, now: u64) -> Reading {
        let state = self.state.lock().expect("limits lock");
        let allowed = self.reset_permission.lock().expect("reset permissions");
        let book = self.peer_book.lock().expect("peer limits");
        let accounts = state
            .ordered()
            .into_iter()
            .filter(|entry| self.reads(&entry.account.service))
            .filter(|entry| {
                !entry
                    .facts
                    .problem
                    .as_ref()
                    .is_some_and(|p| p.kind == super::super::plan_facts::ProblemKind::None)
            })
            .map(|entry| {
                let acc = &entry.account;
                AccountMail {
                    provider: acc.provider.clone(),
                    service: acc.service.clone(),
                    account: acc.account.clone(),
                    agent: acc.account.as_ref().map(|_| acc.service.clone()),
                    identity: acc.identity.clone(),
                    label: acc.label.clone(),
                    facts: super::super::plan_facts::Facts {
                        consecutive_failures: (entry.refusals > 0).then_some(entry.refusals),
                        no_allowance: if entry.no_allowance() {
                            Some(true)
                        } else {
                            entry.facts.no_allowance
                        },
                        ..entry.facts.clone()
                    },
                    windows: ordered_trails(entry)
                        .into_iter()
                        .filter(|_| !entry.no_allowance())
                        .map(|trail| trail.current.clone())
                        .collect(),
                    notices: if scope.is_some() && !entry.no_allowance() {
                        entry
                            .notices
                            .iter()
                            .filter(|fact| fact.current(now))
                            .cloned()
                            .collect()
                    } else {
                        vec![]
                    },
                    notice_state: if scope.is_some() && !entry.no_allowance() {
                        let shared = book.groups.get(&acc.row(&self.key));
                        entry
                            .trails
                            .iter()
                            .map(|(id, trail)| {
                                let mut trail = trail.clone();
                                if let Some(other) =
                                    shared.and_then(|group| group.get(&trail.current.limit_key()))
                                {
                                    trail.merge_fired(other);
                                }
                                (id.clone(), trail.notice_state())
                            })
                            .collect()
                    } else {
                        BTreeMap::new()
                    },
                    agents_reset: allowed.get(&acc.row(&self.key)) == Some(&true),
                }
            })
            .collect();
        Reading {
            at: now,
            accounts,
            ask: false,
            refresh: vec![],
            passive_refresh: false,
            notice_setup: scope,
            resets_used: book.signs_to_tell(now),
            count_within: BTreeMap::new(),
        }
    }
    pub fn peer_roster(&self, names: &BTreeMap<String, String>, scope: Option<&str>, now: u64) {
        let (changed, replaced_scope) = {
            let mut state = self.state.lock().expect("limits lock");
            let mut book = self.peer_book.lock().expect("peer limits");
            let (marker_changed, replaced_scope) =
                update_notice_scope(&mut state, book.scope.as_deref(), scope);
            let roster_changed = book.roster(names, scope);
            if roster_changed {
                book.forget_signs(&self.key);
            }
            let (local_changed, peer_changed) =
                if marker_changed || roster_changed || replaced_scope {
                    reconcile_notice_pins(&mut state, &mut book, &self.key, now)
                } else {
                    (false, false)
                };
            // A scope marker alone must not create an empty accepted cache
            // before the still-admitted legacy accounts have been imported.
            if !state.entries.is_empty() && (marker_changed || local_changed || replaced_scope) {
                self.save_notice_entries(&state);
            }
            if roster_changed || peer_changed {
                self.save_peers(&book);
            }
            (
                roster_changed || local_changed || peer_changed || replaced_scope,
                replaced_scope,
            )
        };
        if replaced_scope {
            self.told.lock().expect("usage notice deliveries").clear();
        }
        if changed {
            self.replay_notices(now);
            self.changes.send_modify(|n| *n = n.wrapping_add(1));
        }
    }
    /// The next accepted peer reading to become away. No peer means no deadline.
    pub fn peer_expiry(&self, now: u64) -> Option<u64> {
        let book = self.peer_book.lock().expect("peer limits");
        book.peers
            .iter()
            .filter(|(key, _)| book.roster.contains_key(*key))
            .map(|(_, peer)| peer.heard.saturating_add(AWAY).saturating_add(1))
            .filter(|at| *at > now)
            .min()
    }
    pub fn take_peer(&self, key: &str, name: &str, reading: Reading, now: u64) {
        let refresh = reading.refresh.clone();
        let counts = reading.count_within.clone();
        let passive = reading.passive_refresh;
        {
            let has_notices = reading
                .accounts
                .iter()
                .any(|account| !account.notices.is_empty());
            let mut state = has_notices.then(|| self.state.lock().expect("limits lock"));
            let mut book = self.peer_book.lock().expect("peer limits");
            if !book.roster.contains_key(key) {
                return;
            }
            book.take(key, name, reading, now);
            if let Some(state) = state.as_deref_mut() {
                let (local_changed, _) = reconcile_notice_pins(state, &mut book, &self.key, now);
                if local_changed {
                    self.save_notice_entries(state);
                }
            }
            self.save_peers(&book);
        }
        self.take_count_asks(&counts, now);
        self.read_counts_behind(now, if passive { &[] } else { &refresh });
        self.replay_notices(now);
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
        if !refresh.is_empty() {
            if passive {
                self.peer_passive_refresh
                    .send_modify(|n| *n = n.wrapping_add(1));
            } else {
                let _ = self.local_refresh.send(refresh);
            }
        }
    }
    pub fn remote_refreshes(&self) -> tokio::sync::broadcast::Receiver<bool> {
        self.remote_refresh.subscribe()
    }
    pub fn peer_refresh_targets_for(
        &self,
        now: u64,
        stale_only: bool,
        available: impl Fn(&str) -> bool,
    ) -> BTreeMap<String, Vec<String>> {
        let answer = self.answer(now);
        let state = self.state.lock().expect("limits lock");
        let book = self.peer_book.lock().expect("peer limits");
        let mut targets = BTreeMap::<String, Vec<String>>::new();
        for row in answer["data"]["rows"].as_array().into_iter().flatten() {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let Some(boxes) = row["boxes"].as_array() else {
                continue;
            };
            let accepted_holder = book.groups.get(id).and_then(|agreed| {
                // The agreed trails include windows too old to project. Choose the
                // holder of the accepted observation, not merely the first sign-in.
                let stale = agreed
                    .values()
                    .map(|t| &t.current)
                    .filter(|w| {
                        !w.fresh(now)
                            || stale_only
                                && now.saturating_sub(w.read)
                                    >= super::super::readings::IDLE_READ_MS
                    })
                    .collect::<Vec<_>>();
                if stale.is_empty() {
                    return None;
                }
                let score = |given: Vec<&Window>| {
                    // Prefer the holder of the longest stale accepted window. If that
                    // exact observation has gone, favor a reading of the same period,
                    // then the latest maker period rather than a recently checked old one.
                    let mut exact = (0, 0);
                    let mut same_period = (0, 0);
                    let mut latest = (0, 0);
                    for w in &stale {
                        for g in given.iter().filter(|g| g.limit_key() == w.limit_key()) {
                            let span = w.minutes.unwrap_or(0);
                            if w.same_observation(g) {
                                exact = exact.max((span, g.read));
                            }
                            if same_reset(g.resets_at, w.resets_at) {
                                same_period = same_period.max((span, g.read));
                            }
                            latest = latest.max((g.resets_at.unwrap_or(0), g.read));
                        }
                    }
                    (exact, same_period, latest)
                };
                let local = state
                    .entries
                    .values()
                    .filter(|e| e.account.row(&self.key) == id && !e.no_allowance())
                    .map(|e| score(e.trails.values().map(|t| &t.current).collect()))
                    .max();
                let best = boxes
                    .iter()
                    .filter(|b| b["here"] != true && b["away"] != true)
                    .filter_map(|b| {
                        let key = b["key"].as_str().filter(|key| available(key))?;
                        let peer = book.peers.get(key)?;
                        let readings = peer
                            .accounts
                            .iter()
                            .filter(|a| a.row(key) == id)
                            .flat_map(|a| &a.windows)
                            .collect();
                        Some((key, score(readings)))
                    })
                    .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(a.0)));
                best.filter(|(_, rank)| local.is_none_or(|own| *rank > own))
                    .map(|(key, _)| key)
            });
            let holder = accepted_holder.or_else(|| {
                if stale_only || boxes.iter().any(|b| b["here"] == true) {
                    return None;
                }
                boxes
                    .iter()
                    .filter(|b| b["key"].as_str().is_some_and(&available))
                    .min_by_key(|b| b["away"] == true)
                    .and_then(|b| b["key"].as_str())
            });
            if let Some(peer) = holder {
                let rows = targets.entry(peer.into()).or_default();
                if rows.len() < 200 {
                    rows.push(id.into());
                }
            }
        }
        // An explicit refresh can discover a newly purchased plan even while its old
        // no-allowance account is hidden from the limits rows.
        if !stale_only {
            let mut known = state
                .entries
                .values()
                .map(|e| e.account.row(&self.key))
                .chain(
                    answer["data"]["rows"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|r| r["id"].as_str().map(str::to_owned)),
                )
                .collect::<BTreeSet<_>>();
            let mut peers = book
                .peers
                .iter()
                .filter(|(id, _)| book.roster.contains_key(*id) && available(id))
                .collect::<Vec<_>>();
            peers.sort_by_key(|(id, peer)| (now.saturating_sub(peer.heard) > AWAY, *id));
            for (id, peer) in peers {
                for account in &peer.accounts {
                    if self.reads(&account.service) && known.insert(account.row(id)) {
                        let rows = targets.entry(id.clone()).or_default();
                        if rows.len() < 200 {
                            rows.push(account.row(id));
                        }
                    }
                }
            }
        }
        targets
    }
    pub(super) fn save_peers(&self, book: &Book) {
        if let Err(error) = serde_json::to_vec(book).map_err(std::io::Error::other).and_then(|bytes| self.peer_file.save(&bytes)) {
            eprintln!("Couldn't keep peer limits: {error}");
        }
    }
}
