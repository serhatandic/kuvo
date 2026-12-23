//! Connect the engine's session cards to the vault, browser and work ask holders in this resident.

use std::sync::Arc;

use http::StatusCode;
use kuvo_engine::{
    AskResult, ExternalAsk, ExternalAskKind, ExternalAsks, ExternalCard, ExternalDecision,
    ExternalReply, ExternalWaiting,
};
use kuvo_server::{DispatchRequest, Refusal};
use kuvo_services::browser::manager::BrowserAsks;
use kuvo_services::proposals::Proposals;
use kuvo_services::vault::{Resident, VaultAskReply, VaultDecision, VaultWaiting};
use kuvo_work::work::session_asks::WorkAsks;
use tokio::{sync::watch, task::JoinHandle};

pub(crate) struct VaultAsks {
    vault: Arc<Resident>,
    work: WorkAsks,
    browser: BrowserAsks,
    proposals: Proposals,
    waiting: watch::Receiver<Arc<Vec<ExternalWaiting>>>,
    updates: JoinHandle<()>,
}

impl VaultAsks {
    pub fn new(vault: Arc<Resident>, work: WorkAsks, browser: BrowserAsks, proposals: Proposals) -> Self {
        let mut source = vault.session_waiting();
        let mut work_source = work.waiting();
        let mut proposed = proposals.waiting();
        let mut browser_changes = browser.changes();
        let requests = browser.clone();
        let (publish, waiting) = watch::channel(joined(
            &requests,
            &source.borrow_and_update(),
            &work_source.borrow_and_update(),
            &proposed.borrow_and_update(),
        ));
        let updates = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = source.changed() => if changed.is_err() { break; },
                    changed = browser_changes.changed() => if changed.is_err() { break; },
                    changed = work_source.changed() => if changed.is_err() { break; },
                    changed = proposed.changed() => if changed.is_err() { break; },
                }
                publish.send_replace(joined(
                    &requests,
                    &source.borrow_and_update(),
                    &work_source.borrow_and_update(),
                    &proposed.borrow_and_update(),
                ));
            }
        });
        Self {
            vault,
            work,
            browser,
            proposals,
            waiting,
            updates,
        }
    }
}

impl Drop for VaultAsks {
    fn drop(&mut self) {
        self.updates.abort();
    }
}

impl ExternalAsks for VaultAsks {
    fn list<'a>(
        &'a self,
        sessions: &'a [String],
        viewer: &'a DispatchRequest,
    ) -> AskResult<'a, Vec<ExternalAsk>> {
        Box::pin(async move {
            let proposed = self.proposals.cards(sessions).await;
            self.vault.session_asks(sessions, viewer).await.map(|asks| {
                asks.into_iter()
                    .map(|ask| ExternalAsk {
                        at: ask.at,
                        card: ExternalCard::Vault(ask.card),
                    })
                    .chain(self.work.cards(sessions))
                    .chain(self.browser.session_cards(sessions))
                    .chain(proposed)
                    .collect()
            })
        })
    }

    fn reply<'a>(&'a self, answer: ExternalReply<'a>) -> AskResult<'a, ()> {
        Box::pin(async move {
            if answer.kind == ExternalAskKind::Proposal {
                return self
                    .proposals
                    .reply(answer.session, answer.id, answer.decision, answer.given, answer.request)
                    .await;
            }
            if answer.kind == ExternalAskKind::Browser {
                return self
                    .browser
                    .answer_card(answer.session, answer.id, answer.decision, answer.sign_in)
                    .then_some(())
                    .ok_or_else(|| {
                        Refusal::new(
                            StatusCode::NOT_FOUND,
                            "The browser is no longer waiting for that answer.",
                        )
                    });
            }
            if matches!(answer.kind, ExternalAskKind::Reset | ExternalAskKind::Project) {
                return self
                    .work
                    .reply(answer.session, answer.id, answer.decision, answer.folder)
                    .await
                    .map_err(|(status, message)| {
                        Refusal::new(
                            StatusCode::from_u16(status)
                                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                            message,
                        )
                    });
            }
            let decision = match answer.decision {
                ExternalDecision::Once => VaultDecision::Once,
                ExternalDecision::Always => VaultDecision::Always,
                ExternalDecision::Reject => VaultDecision::Reject,
            };
            self.vault.decide_session_ask(VaultAskReply {
                session: answer.session,
                id: answer.id,
                decision,
                item: answer.item,
                request: answer.request,
                cancel: answer.cancel,
            })
            .await
        })
    }

    fn waiting(&self) -> watch::Receiver<Arc<Vec<ExternalWaiting>>> {
        self.waiting.clone()
    }

    fn reopen(&self, session: &str, id: &str) -> Result<(), Refusal> {
        self.proposals.reopen(session, id)
    }

    fn undo<'a>(&'a self, session: &'a str, id: &'a str) -> AskResult<'a, ()> {
        Box::pin(self.proposals.undo(session, id))
    }

    fn show<'a>(&'a self, session: &'a str, id: &'a str) -> AskResult<'a, ()> {
        Box::pin(self.proposals.show(session, id))
    }

    fn takes_back(&self, session: &str) -> Vec<serde_json::Value> {
        self.proposals.takes_back(session)
    }

    fn unreadable<'a>(
        &'a self,
        _: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(std::future::ready(self.vault.requests_unreadable()))
    }

    fn item_refusal<'a>(
        &'a self,
        item: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Refusal>> + Send + 'a>> {
        Box::pin(self.vault.item_refusal(item))
    }
}

/// What outlives the call that asked (the Vault's, projects and resets, proposals) ends with its
/// conversation: a deleted one's cards leave every list, and nothing is told to it later. (An
/// agent's questions are kept in the conversation's own folder, and go with that.)
pub(crate) fn end_with_conversations(engine: kuvo_engine::Engine, vault: Arc<Resident>, work: WorkAsks, proposals: Proposals) -> JoinHandle<()> {
    tokio::spawn(async move {
        let Some(mut events) = engine.agent_events() else { return };
        loop {
            match events.recv().await {
                Ok(event) if event.kind == "session.deleted" => {
                    if let Err(error) = vault.withdraw_session(&event.session) {
                        eprintln!("Kuvo could not take back a deleted conversation's Vault requests: {error}");
                    }
                    work.forget_session(&event.session);
                    proposals.forget_session(&event.session);
                }
                Ok(_) | Err(kuvo_engine::NotHeard::Missed) => {}
                Err(kuvo_engine::NotHeard::Closed) => return,
            }
        }
    })
}

/// The Vault's asks and the bots' work asks waiting now, by conversation and request id: what the
/// bell keeps their notices by, so one answered anywhere, taken back or ended leaves every
/// computer's bell.
pub(crate) fn live_requests(vault: &Resident, work: &WorkAsks, proposals: &Proposals) -> watch::Receiver<Arc<Vec<(String, String)>>> {
    let (mut source, mut work_source, mut offers) = (vault.session_waiting(), work.waiting(), proposals.waiting());
    let ids = |rows: &[VaultWaiting], asked: &[ExternalWaiting], offered: &[ExternalWaiting]| {
        let rows = rows.iter().map(|row| (row.session.clone(), row.id.clone()));
        let asked = asked.iter().chain(offered).map(|row| (row.session.clone(), row.id.clone()));
        Arc::new(rows.chain(asked).collect::<Vec<_>>())
    };
    let (publish, live) = watch::channel(ids(&source.borrow_and_update(), &work_source.borrow_and_update(), &offers.borrow_and_update()));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = source.changed() => if changed.is_err() { return; },
                changed = work_source.changed() => if changed.is_err() { return; },
                changed = offers.changed() => if changed.is_err() { return; },
            }
            if publish.send(ids(&source.borrow_and_update(), &work_source.borrow_and_update(), &offers.borrow_and_update())).is_err() {
                return;
            }
        }
    });
    live
}

fn joined(
    browser: &BrowserAsks,
    rows: &[VaultWaiting],
    work: &[ExternalWaiting],
    proposed: &[ExternalWaiting],
) -> Arc<Vec<ExternalWaiting>> {
    Arc::new(
        rows.iter()
            .map(|row| ExternalWaiting {
                id: row.id.clone(),
                session: row.session.clone(),
                at: row.at,
                kind: ExternalAskKind::Vault,
                posted: row.posted,
            })
            .chain(work.iter().cloned())
            .chain(proposed.iter().cloned())
            .chain(browser.card_waiting())
            .collect(),
    )
}
