//! Connect the engine's session cards to the vault, browser and reset ask holders in this resident.

use std::sync::Arc;

use http::StatusCode;
use kuvo_engine::{
    AskResult, ExternalAsk, ExternalAskKind, ExternalAsks, ExternalCard, ExternalDecision,
    ExternalReply, ExternalWaiting,
};
use kuvo_server::{DispatchRequest, Refusal};
use kuvo_services::browser::manager::BrowserAsks;
use kuvo_services::vault::{Resident, VaultAskReply, VaultDecision, VaultWaiting};
use kuvo_work::work::reset_asks::ResetAsks;
use tokio::{sync::watch, task::JoinHandle};

pub(crate) struct VaultAsks {
    vault: Arc<Resident>,
    resets: ResetAsks,
    browser: BrowserAsks,
    waiting: watch::Receiver<Arc<Vec<ExternalWaiting>>>,
    updates: JoinHandle<()>,
}

impl VaultAsks {
    pub fn new(vault: Arc<Resident>, resets: ResetAsks, browser: BrowserAsks) -> Self {
        let mut source = vault.session_waiting();
        let mut reset_source = resets.waiting();
        let mut browser_changes = browser.changes();
        let requests = browser.clone();
        let (publish, waiting) = watch::channel(joined(
            &requests,
            &source.borrow_and_update(),
            &reset_source.borrow_and_update(),
        ));
        let updates = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = source.changed() => if changed.is_err() { break; },
                    changed = browser_changes.changed() => if changed.is_err() { break; },
                    changed = reset_source.changed() => if changed.is_err() { break; },
                }
                publish.send_replace(joined(
                    &requests,
                    &source.borrow_and_update(),
                    &reset_source.borrow_and_update(),
                ));
            }
        });
        Self {
            vault,
            resets,
            browser,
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
            self.vault.session_asks(sessions, viewer).await.map(|asks| {
                asks.into_iter()
                    .map(|ask| ExternalAsk {
                        at: ask.at,
                        card: ExternalCard::Vault(ask.card),
                    })
                    .chain(self.resets.cards(sessions))
                    .chain(self.browser.session_cards(sessions))
                    .collect()
            })
        })
    }

    fn reply<'a>(&'a self, answer: ExternalReply<'a>) -> AskResult<'a, ()> {
        Box::pin(async move {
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
            if answer.kind == ExternalAskKind::Reset {
                return self
                    .resets
                    .reply(answer.session, answer.id, answer.decision)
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

    fn unreadable<'a>(
        &'a self,
        session: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(self.vault.asks_unreadable(session))
    }

    fn item_refusal<'a>(
        &'a self,
        item: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Refusal>> + Send + 'a>> {
        Box::pin(self.vault.item_refusal(item))
    }
}

/// The Vault's asks waiting now, by conversation and request id: what the bell keeps their
/// notices by, so one answered anywhere, taken back or ended leaves every computer's bell.
pub(crate) fn live_requests(vault: &Resident) -> watch::Receiver<Arc<Vec<(String, String)>>> {
    let mut source = vault.session_waiting();
    let ids = |rows: &[VaultWaiting]| {
        Arc::new(rows.iter().map(|row| (row.session.clone(), row.id.clone())).collect::<Vec<_>>())
    };
    let (publish, live) = watch::channel(ids(&source.borrow_and_update()));
    tokio::spawn(async move {
        while source.changed().await.is_ok() {
            if publish.send(ids(&source.borrow_and_update())).is_err() {
                return;
            }
        }
    });
    live
}

fn joined(
    browser: &BrowserAsks,
    rows: &[VaultWaiting],
    resets: &[ExternalWaiting],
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
            .chain(resets.iter().cloned())
            .chain(browser.card_waiting())
            .collect(),
    )
}
