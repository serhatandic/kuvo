//! Resets spent on another computer's account: the asks, answers and decisions between them.
use super::*;

impl Resets {
    pub(super) async fn spend_remote(
        &self,
        row: &str,
        confirm: &str,
        by: Option<&str>,
        unasked: bool,
        via: &str,
        entered: u64,
    ) -> Answer<Value> {
        let _remote = self.remote_gate.lock().await;
        let (mut id, mut ask, mut prior, mut later) = {
            let mut inner = self.inner.lock().await;
            let ticket = inner
                .confirms
                .get(confirm)
                .filter(|c| {
                    c.row == row
                        && c.via.as_deref() == Some(via)
                        && now().saturating_sub(c.at) <= CONFIRM_FOR
                })
                .cloned();
            let journal = inner.journal.as_mut().map_err(|e| failure(&*e))?;
            let existing = journal.spends.iter().position(|s| {
                s.row == row
                    && s.via.as_deref() == Some(via)
                    && (s.id == confirm || s.also.iter().any(|id| id == confirm))
            });
            if let Some(i) = existing {
                let kept = &journal.spends[i];
                if matches!(kept.state, State::Done) {
                    return Ok(self.done_with(
                        row,
                        kept.outcome.unwrap_or(Outcome::Unknown),
                        false,
                        kept.until,
                    ));
                }
            } else if ticket.is_none() {
                return Err(missing("That confirmation has expired: ask again."));
            }
            if existing.is_none()
                && (!unasked || !journal.allowed.get(row).is_some_and(|d| !d.on))
                && let Some(i) = overlap(journal, row, Some(via), entered)
            {
                let mut changed = journal.clone();
                let kept = &mut changed.spends[i];
                attach_alias(kept, confirm);
                let outcome = kept.outcome.unwrap_or(Outcome::Unknown);
                let until = kept.until;
                self.save(&changed)?;
                *journal = changed;
                return Ok(self.done_with(row, outcome, false, until));
            }
            let open = existing.or_else(|| {
                journal.spends.iter().rposition(|s| {
                    s.row == row
                        && s.via.as_deref() == Some(via)
                        && matches!(s.state, State::Sending)
                        && now().saturating_sub(s.at) < UNSETTLED_FOR
                })
            });
            if unasked && journal.allowed.get(row).is_some_and(|d| !d.on) {
                let mut done = self.done(row, Outcome::Failed, open.is_some());
                done["message"] = json!(
                    "Always Allow is off for this account now: nothing was used. Ask the user first."
                );
                return Ok(done);
            }
            if !self.transport.as_ref().is_some_and(|t| t.member(via)) {
                let mut done = self.done(row, Outcome::NotNow, open.is_some());
                done["message"] = json!(if open.is_some() {
                    "The computer with its sign-in isn't one of yours now, so it can't be asked again from here. An earlier try may have gone through: nothing more was used."
                } else {
                    "The computer with its sign-in isn't one of yours now, so it doesn't use your resets: nothing was used."
                });
                return Ok(done);
            }
            if !self.transport.as_ref().is_some_and(|t| t.reachable(via)) {
                return Ok(self.done(row, Outcome::NotNow, open.is_some()));
            }
            let mut changed = journal.clone();
            let later = open.is_some_and(|i| {
                existing.is_none() && now().saturating_sub(journal.spends[i].at) >= CONFIRM_FOR
            });
            let i = if let Some(i) = open {
                let spend = &mut changed.spends[i];
                if existing.is_none() && !later {
                    attach_alias(spend, confirm);
                }
                if !unasked {
                    spend.unasked = false;
                }
                i
            } else {
                prune_spends(&mut changed);
                changed
                    .spends
                    .push(remote_spend(row, confirm, by, unasked, via));
                changed.spends.len() - 1
            };
            self.save(&changed)?;
            *journal = changed;
            let spend = &journal.spends[i];
            (spend.id.clone(), remote_ask(spend), open.is_some(), later)
        };
        loop {
            let asked = now();
            let (sent, result) = self.remote_exchange(via, ask.clone()).await;
            let settled = |answer: &RemoteAnswer| {
                !matches!(answer.outcome, Outcome::Reset | Outcome::NoReset) && !answer.outcome.open()
            };
            match &result {
                Some(answer) if answer.sign.is_some() => {
                    let sign = answer.sign.expect("a sign");
                    self.limits.hear_reset(via, row, sign);
                }
                // Without an answer it may have been used, and an older computer doesn't say: the
                // count from before isn't offered again.
                answer if sent
                    && !answer.as_ref().is_some_and(settled)
                    && !self.limits.reset_known_since(row, asked) =>
                {
                    let used = answer.as_ref().is_some_and(|a| a.outcome == Outcome::Reset);
                    self.limits.reset_may_be_used(row, used);
                }
                _ => {}
            }
            let Some(answer) = result else {
                if later {
                    let mut inner = self.inner.lock().await;
                    let journal = inner.journal.as_mut().map_err(|e| failure(&*e))?;
                    let mut changed = journal.clone();
                    if let Some(spend) = changed
                        .spends
                        .iter_mut()
                        .find(|s| s.id == id && s.via.as_deref() == Some(via))
                    {
                        attach_alias(spend, confirm);
                        self.save(&changed)?;
                        *journal = changed;
                    }
                }
                return Ok(self.done(
                    row,
                    if sent {
                        Outcome::Unknown
                    } else {
                        Outcome::NotNow
                    },
                    prior || sent,
                ));
            };
            let terminal = !answer.open && !answer.outcome.open();
            let next = later && terminal && (answer.outcome != Outcome::Reset || answer.already);
            {
                let mut inner = self.inner.lock().await;
                let journal = inner.journal.as_mut().map_err(|e| failure(&*e))?;
                let mut changed = journal.clone();
                if let Some(spend) = changed
                    .spends
                    .iter_mut()
                    .find(|s| s.id == id && s.via.as_deref() == Some(via))
                {
                    if terminal {
                        spend.state = State::Done;
                        spend.outcome = Some(answer.outcome);
                        spend.until = answer.until;
                        spend.already = answer.already;
                        spend.finished = Some(now());
                    }
                    if later && !next {
                        attach_alias(spend, confirm);
                    }
                }
                if next {
                    if !self.transport.as_ref().is_some_and(|t| t.reachable(via)) {
                        self.save(&changed)?;
                        *journal = changed;
                        return Ok(self.done(row, Outcome::NotNow, false));
                    }
                    prune_spends(&mut changed);
                    changed
                        .spends
                        .push(remote_spend(row, confirm, by, unasked, via));
                    id = confirm.into();
                    ask = remote_ask(changed.spends.last().expect("new remote spend"));
                    prior = false;
                    later = false;
                }
                self.save(&changed)?;
                *journal = changed;
            }
            if next {
                continue;
            }
            let mut done = self.done_with(row, answer.outcome, answer.open, answer.until);
            if let Some(message) = answer.message {
                done["message"] = json!(message);
            }
            return Ok(done);
        }
    }
    pub(super) async fn remote_exchange(
        &self,
        via: &str,
        ask: RemoteAsk,
    ) -> (bool, Option<RemoteAnswer>) {
        let key = (via.to_owned(), ask.id.clone());
        let (send, receive) = tokio::sync::oneshot::channel();
        self.pending
            .lock()
            .expect("reset answers")
            .insert(key.clone(), send);
        let sent = if let Some(transport) = &self.transport {
            transport.send(via, ResetMail::ask(ask)).await
        } else {
            false
        };
        let result = if sent {
            tokio::time::timeout(std::time::Duration::from_secs(45), receive)
                .await
                .ok()
                .and_then(Result::ok)
        } else {
            None
        };
        self.pending.lock().expect("reset answers").remove(&key);
        (sent, result)
    }
    pub fn take_answer(&self, from: &str, answer: RemoteAnswer) {
        if valid_id(&answer.id)
            && let Some(send) = self
                .pending
                .lock()
                .expect("reset answers")
                .remove(&(from.to_owned(), answer.id.clone()))
        {
            let _ = send.send(answer);
        }
    }
    pub async fn take_decision(&self, from: &str, decision: RemoteDecision) -> Answer<()> {
        if !shared_row(&decision.row) || !self.transport.as_ref().is_some_and(|t| t.member(from)) {
            return Ok(());
        }
        let mut inner = self.inner.lock().await;
        let journal = inner.journal.as_mut().map_err(|e| failure(&*e))?;
        if journal
            .allowed
            .get(&decision.row)
            .is_some_and(|d| d.at > decision.at || d.at == decision.at && (!d.on || decision.on))
        {
            return Ok(());
        }
        let mut changed = journal.clone();
        changed.allowed.insert(
            decision.row,
            Decision {
                on: decision.on,
                at: decision.at,
                from: Some(from.into()),
            },
        );
        self.save(&changed)?;
        *journal = changed;
        Ok(())
    }
    pub async fn decisions(&self) -> Vec<RemoteDecision> {
        let mut inner = self.inner.lock().await;
        let Ok(journal) = inner.journal.as_mut() else {
            return vec![];
        };
        if let Some(transport) = &self.transport
            && transport.known()
        {
            let mut changed = journal.clone();
            changed
                .allowed
                .retain(|_, d| d.from.as_ref().is_none_or(|from| transport.member(from)));
            if changed.allowed.len() != journal.allowed.len() && self.save(&changed).is_ok() {
                *journal = changed;
            }
        }
        journal
            .allowed
            .iter()
            .filter(|(_, d)| d.from.is_none())
            .map(|(row, d)| RemoteDecision {
                row: row.clone(),
                on: d.on,
                at: d.at,
            })
            .collect()
    }
    pub async fn take_ask(&self, from: &str, ask: RemoteAsk) -> RemoteAnswer {
        let failed = |message: &str| RemoteAnswer {
            id: ask.id.clone(),
            outcome: Outcome::Failed,
            open: false,
            already: false,
            until: None,
            message: Some(message.into()),
            sign: None,
        };
        if !valid_id(&ask.id) || !shared_row(&ask.row) {
            return failed("That isn't a reset request.");
        }
        if !self.transport.as_ref().is_some_and(|t| t.member(from)) {
            return failed("The computer isn't one of yours now: nothing was used.");
        }
        let key = format!("{from}:{}", ask.id);
        let prior_done = {
            let mut inner = self.inner.lock().await;
            let known = inner.journal.as_ref().is_ok_and(|j| {
                j.spends.iter().any(|s| {
                    s.row == ask.row && (s.id == key || s.also.iter().any(|id| id == &key))
                })
            });
            if known
                && !ask.unasked
                && let Ok(journal) = inner.journal.as_mut()
            {
                let mut changed = journal.clone();
                if let Some(spend) = changed.spends.iter_mut().find(|s| {
                    s.row == ask.row
                        && (s.id == key || s.also.iter().any(|id| id == &key))
                        && s.unasked
                }) {
                    spend.unasked = false;
                    if self.save(&changed).is_err() {
                        return failed("Couldn't keep the confirmed reset request.");
                    }
                    *journal = changed;
                }
            }
            let already = inner.journal.as_ref().is_ok_and(|j| {
                j.spends.iter().any(|s| {
                    s.row == ask.row
                        && (s.id == key || s.also.iter().any(|id| id == &key))
                        && matches!(s.state, State::Done)
                        && s.outcome == Some(Outcome::Reset)
                })
            });
            if !known {
                let Some((account, _)) = self.limits.reset_account(Some(&ask.row), None) else {
                    return failed("This computer's sign-in can't use this account's resets.");
                };
                inner.confirms.insert(
                    key.clone(),
                    Confirm {
                        row: ask.row.clone(),
                        at: now(),
                        account: Some(account),
                        via: None,
                    },
                );
            }
            already
        };
        // A peer may not substitute a provider or credit target. The local
        // account and its maker choose those, just as for a local confirmation.
        let result = self
            .spend(&ask.row, &key, ask.by.as_deref(), ask.unasked)
            .await;
        let answer = match result {
            Ok(done) => done,
            Err(error) => return failed(&refusal_words(error).await),
        };
        let outcome = serde_json::from_value(answer["outcome"].clone()).unwrap_or(Outcome::Unknown);
        let (open, already) = {
            let inner = self.inner.lock().await;
            let kept = inner.journal.as_ref().ok().and_then(|j| {
                j.spends.iter().find(|s| {
                    s.row == ask.row && (s.id == key || s.also.iter().any(|id| id == &key))
                })
            });
            (
                kept.is_some_and(|s| matches!(s.state, State::Sending)),
                prior_done || kept.is_some_and(|s| s.already),
            )
        };
        RemoteAnswer {
            id: ask.id,
            outcome,
            open,
            already: already && outcome == Outcome::Reset,
            until: answer["until"].as_u64(),
            message: answer["message"].as_str().map(str::to_owned),
            sign: (matches!(outcome, Outcome::Reset | Outcome::NoReset) || outcome.open())
                .then(|| self.limits.own_sign(&ask.row))
                .flatten(),
        }
    }

    pub async fn spend_for(
        &self,
        row: &str,
        by: &str,
        always: bool,
        unasked: bool,
    ) -> (String, bool) {
        let result = async {
            if always {
                self.always(Some(row), None, true).await?;
            }
            let offer = self.offer(row).await?;
            let confirm = offer["confirm"]
                .as_str()
                .ok_or_else(|| conflict("The reset couldn't be asked for."))?;
            self.spend(row, confirm, Some(by), unasked).await
        }
        .await;
        match result {
            Ok(done) => {
                let name = done["row"]["title"].as_str().unwrap_or("the account");
                let (text, error) = match done["outcome"].as_str() {
                    Some("reset") => (
                        format!("Used one of {name}'s rate-limit resets: its limits started over."),
                        false,
                    ),
                    Some("unconfirmed") => (
                        format!(
                            "The reset of {name} may still be going through: read plan_limits again in a minute."
                        ),
                        false,
                    ),
                    _ => (
                        done["message"]
                            .as_str()
                            .unwrap_or("The reset didn't go through. Nothing was used.")
                            .to_owned(),
                        true,
                    ),
                };
                (text, error)
            }
            Err(error) => (
                format!(
                    "The reset didn't go through: {}",
                    refusal_words(error).await
                ),
                true,
            ),
        }
    }
}
