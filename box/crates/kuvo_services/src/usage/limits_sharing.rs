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
                    facts: entry.facts.clone(),
                    windows: ordered_trails(entry)
                        .into_iter()
                        .map(|trail| trail.current.clone())
                        .collect(),
                    notices: if scope.is_some() {
                        entry
                            .notices
                            .iter()
                            .filter(|fact| fact.current(now))
                            .cloned()
                            .collect()
                    } else {
                        vec![]
                    },
                    notice_state: if scope.is_some() {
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
            notice_setup: scope,
        }
    }
    pub fn peer_roster(&self, names: &BTreeMap<String, String>, scope: Option<&str>, now: u64) {
        let (changed, replaced_scope) = {
            let mut state = self.state.lock().expect("limits lock");
            let mut book = self.peer_book.lock().expect("peer limits");
            let (marker_changed, replaced_scope) =
                update_notice_scope(&mut state, book.scope.as_deref(), scope);
            let roster_changed = book.roster(names, scope);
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
        self.replay_notices(now);
        self.changes.send_modify(|n| *n = n.wrapping_add(1));
        if !refresh.is_empty() {
            let _ = self.local_refresh.send(refresh);
        }
    }
    pub fn remote_refreshes(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.remote_refresh.subscribe()
    }
    pub fn peer_refresh_targets(&self, now: u64) -> BTreeMap<String, Vec<String>> {
        let answer = self.answer(now);
        let mut targets = BTreeMap::<String, Vec<String>>::new();
        for row in answer["data"]["rows"].as_array().into_iter().flatten() {
            let Some(id) = row["id"].as_str() else {
                continue;
            };
            let Some(boxes) = row["boxes"].as_array() else {
                continue;
            };
            if boxes.iter().any(|b| b["here"] == true) {
                continue;
            }
            if let Some(peer) = boxes
                .iter()
                .find(|b| b["away"] != true)
                .or_else(|| boxes.first())
                .and_then(|b| b["key"].as_str())
            {
                let rows = targets.entry(peer.into()).or_default();
                if rows.len() < 200 {
                    rows.push(id.into());
                }
            }
        }
        targets
    }
    pub(super) fn save_peers(&self, book: &Book) {
        if let Err(error) = book.store(&self.peer_file) {
            eprintln!("Couldn't keep peer limits: {error}");
        }
    }
}
