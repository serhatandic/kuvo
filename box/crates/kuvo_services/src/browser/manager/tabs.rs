//! The resident owns tab order and selection, even when no panel is connected.
use super::{Claim, Duration, HashMap, Instant, Living, PanelTab, Tabs, Target, files, view};
use serde_json::{Value, json};
use std::io;

/// The page the conversation will continue in. Chrome's foreground page
/// can belong to a different agent or viewer.
pub(super) fn last_page(claims: &HashMap<String, Claim>, session: &str) -> Option<String> {
    claims.iter()
        .filter(|(_, claim)| claim.session == session)
        .max_by_key(|(_, claim)| claim.recency())
        .map(|(id, _)| id.clone())
}

#[derive(Default)]
pub(super) struct Task {
    // The prompt that began the turn and whether the person sent it.
    turn: Option<(String, bool)>,
    // The last page left for the person and when the turn ended.
    result: Option<(String, Instant)>,
}

impl Task {
    fn finish(&mut self, session: &str, claims: &HashMap<String, Claim>, borrowed: bool) {
        // A wake-up neither replaces nor renews the previous result. A
        // personal tab the bot borrowed already stays open on its own.
        if let Some((_, true)) = self.turn.take() {
            self.result = if borrowed { None } else {
                last_page(claims, session).map(|id| (id, Instant::now()))
            };
        }
    }

    fn keeps(&self, id: &str, limit: Option<Duration>) -> bool {
        // Idle shutdown and the unused-tab timer can race the end of a turn.
        matches!(self.turn, Some((_, true)))
            || self.result.as_ref().is_some_and(|(target, left)| {
                target == id && limit.is_none_or(|age| left.elapsed() < age)
            })
    }
}

impl Tabs {
    pub(super) fn in_use(&self, id: &str) -> bool {
        self.panel_tabs.contains_key(id)
            || self.held.contains_key(id)
            || self.working.contains_key(id)
            || self.viewer_sizes.values().any(|viewer| viewer.target == id)
    }

    // A viewer can share a personal page with its conversation, never
    // another task's tab. Tool arguments cannot confer access.
    pub(super) fn available_to(&self, id: &str, session: Option<&str>) -> bool {
        if let Some(owner) = self.claims.get(id) {
            return Some(owner.session.as_str()) == session;
        }
        if self.panel_tabs.contains_key(id) {
            return self.sharing.values().any(|(chat, target)| {
                Some(chat.as_str()) == session && target == id
            });
        }
        // Only a fresh, unused page can be claimed without an owner.
        self.targets.iter().any(|page| {
            page.target_id == id && page.opener_id.is_none()
                && matches!(page.url.as_str(), "" | "about:blank")
        })
    }

    /// The personal tab shared with a conversation survives other panels
    /// taking the foreground. Never guess between different shared pages.
    pub(super) fn shared_page(&self, session: &str) -> Option<&str> {
        let mut shared = self.sharing.values()
            .filter(|(chat, id)| chat == session && self.open(id))
            .map(|(_, id)| id.as_str());
        let first = shared.next()?;
        shared.all(|id| id == first).then_some(first)
    }

    pub(super) fn use_for_session(&mut self, id: &str, session: &str) {
        if self.panel_tabs.contains_key(id) {
            self.borrowed.insert(session.into(), id.into());
        } else {
            self.borrowed.remove(session);
            self.claims.insert(
                id.into(),
                Claim {
                    session: session.into(),
                    used: Instant::now(),
                    inherited: false,
                },
            );
        }
    }

    pub(super) fn inherit(&mut self, target: &Target) {
        let id = &target.target_id;
        if !self.preview_targets.contains_key(id) {
            let preview = target
                .browser_context_id
                .as_ref()
                .and_then(|context| self.preview_contexts.get(context).map(|folder| super::PreviewTarget { context: context.clone(), folder: folder.clone() }))
                .or_else(|| target.opener_id.as_ref().and_then(|opener| self.preview_targets.get(opener).cloned()));
            if let Some(preview) = preview {
                self.preview_targets.insert(id.clone(), preview);
            }
        }
        let Some(opener) = &target.opener_id else {
            return;
        };
        if self.claims.contains_key(id) || self.panel_tabs.contains_key(id) {
            return;
        }
        if let Some(parent) = self.panel_tabs.get(opener) {
            self.panel_tabs.insert(
                id.clone(),
                PanelTab {
                    group: parent.group.clone(),
                    id: view::id(),
                },
            );
        } else if let Some(claim) = self.claims.get(opener).cloned() {
            self.claims.insert(id.clone(), Claim { inherited: true, ..claim });
        }
    }

    pub(super) fn arrange(&mut self, id: &str, pin: Option<bool>, before: Option<&str>) -> io::Result<()> {
        if !self.open(id) || before.is_some_and(|other| !self.open(other)) {
            return Err(io::Error::other("That tab is closed."));
        }
        if before == Some(id) {
            return Ok(());
        }
        if let Some(pin) = pin {
            let changed = if pin {
                self.pinned.insert(id.into())
            } else {
                self.pinned.remove(id)
            };
            if !changed {
                return Ok(());
            }
        }
        let at = self.targets.iter().position(|t| t.target_id == id).expect("open tab");
        let page = self.targets.remove(at);
        let split = self.targets.partition_point(|t| self.pinned.contains(&t.target_id));
        let position = if pin.is_some() {
            split
        } else {
            let to = self
                .targets
                .iter()
                .position(|t| Some(t.target_id.as_str()) == before)
                .unwrap_or(self.targets.len());
            if self.pinned.contains(id) {
                to.min(split)
            } else {
                to.max(split)
            }
        };
        self.targets.insert(position, page);
        Ok(())
    }

    // No history, POST bodies, scripts, or navigation commands are persisted.
    fn session_pages(&self) -> Vec<Value> {
        self.targets
            .iter()
            .filter_map(|target| {
                let id = &target.target_id;
                if self.preview_targets.contains_key(id) {
                    return None;
                }
                let panel = self.panel_tabs.get(id);
                let address = (self.restore_urls.get(id) == Some(&target.url)
                    && ["http:", "https:", "file:"]
                        .iter()
                        .any(|prefix| target.url.starts_with(prefix)))
                .then_some(target.url.as_str());
                if address.is_none() && panel.is_none() {
                    return None;
                }
                let claim = self.claims.get(id);
                let mut page = json!({"url":address.unwrap_or("about:blank"),"session":claim.map(|c|&c.session)});
                if address.is_some() {
                    page["verifiedAddress"] = json!(true);
                }
                if claim.is_some_and(|c| self.tasks.contains_key(&c.session)) {
                    page["task"] = json!(true);
                }
                if self.active.as_ref() == Some(id) {
                    page["active"] = json!(true);
                }
                if self.pinned.contains(id) {
                    page["pinned"] = json!(true);
                }
                if let Some(claim) = claim
                    && self
                        .claims
                        .values()
                        .all(|other| other.session != claim.session || other.recency() <= claim.recency())
                {
                    page["current"] = json!(true);
                }
                if let Some(panel) = panel {
                    page["panel"] = json!(panel.group);
                    page["panelTab"] = json!(panel.id);
                }
                Some(page)
            })
            .collect()
    }
}

impl Living {
    pub(super) async fn save_pages(&self) {
        let mut previous = self.saved_pages.lock().await;
        let state = self.tabs.lock().await;
        if !state.ready {
            return;
        }
        let pages = state.session_pages();
        drop(state);
        if previous.as_ref() == Some(&pages) {
            return;
        }
        let file = self.home.join("run/pages.json");
        let bytes = json!(pages).to_string();
        if tokio::task::spawn_blocking(move || files::write_secret(&file, bytes.as_bytes()))
            .await
            .is_ok_and(|result| result.is_ok())
        {
            *previous = Some(pages);
        } else {
            eprintln!("Could not save browser tabs.");
        }
    }

    pub(super) async fn note_task(&self, session: &str) -> io::Result<()> {
        let Some(source) = self.engine.agent_source() else { return Ok(()) };
        let turn = source.current_turn(session).await?;
        {
            let mut tabs = self.tabs.lock().await;
            let Tabs { tasks, claims, borrowed, .. } = &mut *tabs;
            let task = tasks.entry(session.into()).or_default();
            if task.turn.as_ref().map(|(id, _)| id) == turn.as_ref() {
                return Ok(());
            }
            // A new turn can get the browser before the previous one's
            // idle notification. Settle its selection before using any tab.
            if task.turn.is_some() {
                task.finish(session, claims, borrowed.remove(session).is_some());
            }
        }
        if let Some(id) = turn {
            let prompt = source.message(session, &id).await?;
            let person = prompt.as_ref().is_some_and(kuvo_store::message_origin::persons_word);
            self.tabs.lock().await.tasks.entry(session.into()).or_default().turn = Some((id, person));
        }
        Ok(())
    }

    pub(super) fn keep_for_user(&self, tabs: &Tabs, id: &str, session: &str, limit: Option<Duration>) -> bool {
        tabs.tasks.get(session).is_some_and(|task| {
            task.keeps(id, limit) || self.engine.waiting_in(session)
        })
    }

    pub(super) async fn busy(&self) -> bool {
        let sessions = {
            let tabs = self.tabs.lock().await;
            // Idle shutdown (including switching browser builds) would destroy
            // the live document. Only the unused-tab tidy expires a result.
            if !tabs.downloads.is_empty() || !tabs.working.is_empty()
                || tabs.claims.iter().any(|(id, c)| self.keep_for_user(&tabs, id, &c.session, None))
            {
                return true;
            }
            tabs.claims
                .values()
                .map(|c| c.session.clone())
                .chain(tabs.borrowed.keys().cloned())
                .collect::<Vec<_>>()
        };
        !sessions.is_empty()
            && self
                .engine
                .work_queue_active_sessions()
                .await
                .is_ok_and(|running| sessions.iter().any(|id| running.contains(id)))
    }

    pub(super) fn follow_tasks(self: &std::sync::Arc<Self>) {
        let Some(mut running) = self.engine.agent_source().and_then(|source| source.running_changes()) else {
            return;
        };
        let weak = std::sync::Arc::downgrade(self);
        let stop = self.pipe.stopping();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    changed = running.changed() => if changed.is_err() { break; }
                }
                let Some(live) = weak.upgrade() else { break };
                // Serialize with tool calls. Check the live turn again after waiting:
                // another turn may already have picked up this session's page.
                if live.tabs.lock().await.tasks.is_empty() {
                    continue;
                }
                let Ok(_permit) = live.turn.acquire().await else {
                    break;
                };
                let candidates = {
                    let mut tabs = live.tabs.lock().await;
                    let active = running.borrow_and_update();
                    let Tabs { tasks, claims, borrowed, .. } = &mut *tabs;
                    let owners: super::HashSet<_> = claims.values().map(|c| &c.session).collect();
                    tasks.retain(|session, task| {
                        if active.contains(session) {
                            return true;
                        }
                        task.finish(session, claims, borrowed.contains_key(session));
                        owners.contains(session)
                    });
                    borrowed.retain(|session, _| active.contains(session));
                    tabs.claims
                        .iter()
                        .filter(|(_, claim)| tabs.tasks.contains_key(&claim.session) && !active.contains(&claim.session))
                        .map(|(id, claim)| (id.clone(), claim.session.clone(), claim.used))
                        .collect::<Vec<_>>()
                };
                for (id, session, used) in candidates {
                    // Check viewers under the same lock that marks the tab closing.
                    // A watched task tab keeps its owner and its live document.
                    let _ = live.close_page_if(&id, |tabs| {
                        !running.borrow().contains(&session)
                            && tabs.claims.get(&id).is_some_and(|c| c.used == used && c.session == session)
                            && !tabs.in_use(&id)
                            && !live.keep_for_user(tabs, &id, &session, None)
                    }).await;
                }
            }
        });
    }
}
