//! Connect the engine's session cards to the vault, browser and work ask holders in this resident.

use std::{collections::BTreeMap, sync::Arc};

use http::StatusCode;
use kuvo_engine::{
    AgentCall, AskResult, ExternalAsk, ExternalAskKind, ExternalAsks, ExternalCard, ExternalDecision,
    ExternalReply, ExternalWaiting,
};
use kuvo_server::{DispatchRequest, Refusal};
use kuvo_services::browser::manager::BrowserAsks;
use kuvo_services::mac_permissions::MacAsks;
use kuvo_services::proposals::Proposals;
use kuvo_services::vault::{Resident, VaultAskReply, VaultDecision, VaultWaiting};
use kuvo_work::{group_chats::{GroupChatRef, OpenAsk, OpenAsks}, work::session_asks::WorkAsks};
use tokio::{sync::watch, task::JoinHandle};
use tokio_util::task::AbortOnDropHandle;

pub(crate) struct VaultAsks {
    native: kuvo_agents::live_asks::LiveAsks,
    vault: Arc<Resident>,
    work: WorkAsks,
    browser: BrowserAsks,
    proposals: Proposals,
    mac: MacAsks,
    waiting: watch::Receiver<Arc<Vec<ExternalWaiting>>>,
    updates: JoinHandle<()>,
}

impl VaultAsks {
    pub fn new(native: kuvo_agents::live_asks::LiveAsks, vault: Arc<Resident>, work: WorkAsks, browser: BrowserAsks, proposals: Proposals, mac: MacAsks) -> Arc<Self> {
        let mut source = vault.session_waiting();
        let mut work_source = work.waiting();
        let mut proposed = proposals.waiting();
        let mut permissions = mac.waiting();
        let mut browser_changes = browser.changes();
        let requests = browser.clone();
        let (publish, waiting) = watch::channel(joined(
            &requests,
            &source.borrow_and_update(),
            &work_source.borrow_and_update(),
            &proposed.borrow_and_update(),
            &permissions.borrow_and_update(),
        ));
        let updates = tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = source.changed() => if changed.is_err() { break; },
                    changed = browser_changes.changed() => if changed.is_err() { break; },
                    changed = work_source.changed() => if changed.is_err() { break; },
                    changed = permissions.changed() => if changed.is_err() { break; },
                    changed = proposed.changed() => if changed.is_err() { break; },
                }
                publish.send_replace(joined(
                    &requests,
                    &source.borrow_and_update(),
                    &work_source.borrow_and_update(),
                    &proposed.borrow_and_update(),
                    &permissions.borrow_and_update(),
                ));
            }
        });
        let all = Arc::new(Self {
            native: native.clone(),
            vault,
            work,
            browser,
            proposals,
            mac,
            waiting,
            updates,
        });
        let source = Arc::downgrade(&all);
        native.set_more(move |session, wrote, kinds| {
            let Some(asks) = source.upgrade() else { return };
            // Read each owner's latest publication, even when the joined watch
            // hasn't run since a change. Never render cards or ask a peer here.
            if asks.vault.has_open_for(session) { kinds.push("Vault"); }
            if asks.mac.has_open_for(session) { kinds.push("Mac permission"); }
            // This very message ends the browser's wait once delivered.
            if !wrote && asks.browser.has_open_for(session) { kinds.push("browser"); }
            for ask in asks.work.waiting().borrow().iter().filter(|ask| ask.session == session) {
                kinds.push(if ask.kind == ExternalAskKind::Reset { "limit reset" } else { "project" });
            }
            if asks.proposals.waiting().borrow().iter().any(|ask| ask.session == session) {
                kinds.push("proposal");
            }
        });
        all
    }
}

impl Drop for VaultAsks {
    fn drop(&mut self) {
        self.updates.abort();
    }
}

impl ExternalAsks for VaultAsks {
    fn withdraw<'a>(&'a self, session: &'a str, id: &'a str) -> AgentCall<'a, bool> {
        Box::pin(async move {
            // A prefix only selects the owner. The owner checks session and
            // current state under the same lock or claim as an answer.
            if id.starts_with("msg_ask_") {
                self.native.restored().await?;
                match self.native.withdraw(session, id).await {
                    Ok(()) => Ok(true),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                    Err(e) => Err(e),
                }
            } else if id.starts_with("prp_") {
                self.proposals.withdraw(session, id)
            } else if id.starts_with("mac_") {
                self.mac.withdraw(session, id).await
            } else if id.starts_with("q_") {
                Ok(self.vault.cancel_session_ask(session, id))
            } else if id.starts_with("wak_") {
                self.work.withdraw(session, id)
            } else {
                Ok(self.browser.withdraw(session, id))
            }
        })
    }

    fn open_for<'a>(&'a self, session: &'a str) -> AgentCall<'a, Vec<(String, String)>> {
        Box::pin(async move {
            self.native.restored().await?;
            let mut open = self.native.open_for(session);
            open.extend(self.vault.open_for(session));
            open.extend(self.mac.open_for(session));
            open.extend(self.proposals.open_for(session));
            let sessions = [session.to_owned()];
            for ask in self.work.cards(&sessions).into_iter().chain(self.browser.session_cards(&sessions)) {
                match ask.card {
                    ExternalCard::Project(card) | ExternalCard::Reset(card) | ExternalCard::Browser(card) =>
                        open.push((card.id, card.title)),
                    ExternalCard::SignIn(card) => open.push((card.id, card.title)),
                    _ => {}
                }
            }
            Ok(open)
        })
    }

    fn list<'a>(
        &'a self,
        sessions: &'a [String],
        viewer: &'a DispatchRequest,
    ) -> AskResult<'a, Vec<ExternalAsk>> {
        Box::pin(async move {
            let proposed = self.proposals.cards(sessions).await;
            let mac = self.mac.cards(sessions, viewer).await?;
            self.vault.session_asks(sessions, viewer).await.map(|asks| {
                asks.into_iter()
                    .map(|ask| ExternalAsk {
                        at: ask.at,
                        card: ExternalCard::Vault(ask.card),
                    })
                    .chain(self.work.cards(sessions))
                    .chain(self.browser.session_cards(sessions))
                    .chain(mac)
                    .chain(proposed)
                    .collect()
            })
        })
    }

    fn reply<'a>(&'a self, answer: ExternalReply<'a>) -> AskResult<'a, ()> {
        Box::pin(async move {
            if answer.kind == ExternalAskKind::Mac { return self.mac.reply(answer).await; }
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

    fn waiting_in(&self, session: &str) -> bool {
        // The joined feed may still be delivering a card when the turn ends.
        self.vault.session_waiting().borrow().iter().any(|ask| ask.session == session)
            || self.work.waiting().borrow().iter().any(|ask| ask.session == session)
            || self.proposals.waiting().borrow().iter().any(|ask| ask.session == session)
            || self.mac.waiting().borrow().iter().any(|ask| ask.session == session)
            || self.browser.waiting_in(session)
    }

    fn withdraw_mac_request<'a>(&'a self, session: &'a str) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(self.mac.forget_session(session))
    }

    fn reopen(&self, session: &str, id: &str) -> Result<(), Refusal> {
        self.proposals.reopen(session, id)
    }

    fn press<'a>(&'a self, session: &'a str, id: &'a str, action: kuvo_engine::ProposalPress) -> AskResult<'a, ()> {
        Box::pin(self.proposals.press(session, id, action))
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
pub(crate) fn end_with_conversations(
    engine: kuvo_engine::Engine,
    vault: Arc<Resident>,
    work: WorkAsks,
    proposals: Proposals,
    mac: MacAsks,
) -> AbortOnDropHandle<()> {
    AbortOnDropHandle::new(tokio::spawn(async move {
        let Some(mut events) = engine.agent_events() else { return };
        // The observer can be ahead of forget_session in the book's lock queue.
        // It must keep running while this task waits for the same lock.
        let _observer = AbortOnDropHandle::new(tokio::spawn(mac.clone().follow(engine)));
        loop {
            match events.recv().await {
                Ok(event) if event.kind == "session.execution.interrupted" && event.data["reason"] == "stopped" => {
                    mac.forget_session(&event.session).await;
                }
                Ok(event) if event.kind == "session.deleted" => {
                    if let Err(error) = vault.withdraw_session(&event.session) {
                        eprintln!("Kuvo could not take back a deleted conversation's Vault requests: {error}");
                    }
                    mac.forget_session(&event.session).await;
                    work.forget_session(&event.session);
                    proposals.forget_session(&event.session);
                }
                Ok(_) | Err(kuvo_engine::NotHeard::Missed) => {}
                Err(kuvo_engine::NotHeard::Closed) => return,
            }
        }
    }))
}

/// The Vault's asks, the bots' work asks and the group chats' own asks waiting now, by conversation and request id: what the
/// bell keeps their notices by, so one answered anywhere, taken back or ended leaves every
/// computer's bell.
pub(crate) fn live_requests(vault: &Resident, work: &WorkAsks, proposals: &Proposals, group_chats: &OpenAsks, mut mac: watch::Receiver<Arc<Vec<ExternalWaiting>>>) -> watch::Receiver<Arc<Vec<(String, String)>>> {
    let (mut source, mut work_source, mut offers, mut chats) = (vault.session_waiting(), work.waiting(), proposals.waiting(), group_chats.waiting());
    let ids = |rows: &[VaultWaiting], asked: &[ExternalWaiting], offered: &[ExternalWaiting], permissions: &[ExternalWaiting], chats: &BTreeMap<GroupChatRef, Vec<OpenAsk>>| {
        let rows = rows.iter().map(|row| (row.session.clone(), row.id.clone()));
        let asked = asked.iter().chain(offered).chain(permissions).map(|row| (row.session.clone(), row.id.clone()));
        let chats = chats.values().flatten().map(|ask| (ask.group_chat.id.to_string(), ask.id.clone()));
        Arc::new(rows.chain(asked).chain(chats).collect::<Vec<_>>())
    };
    let (publish, live) = watch::channel(ids(&source.borrow_and_update(), &work_source.borrow_and_update(), &offers.borrow_and_update(), &mac.borrow_and_update(), &chats.borrow_and_update()));
    tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = source.changed() => if changed.is_err() { return; },
                changed = work_source.changed() => if changed.is_err() { return; },
                changed = mac.changed() => if changed.is_err() { return; },
                changed = offers.changed() => if changed.is_err() { return; },
                changed = chats.changed() => if changed.is_err() { return; },
            }
            if publish.send(ids(&source.borrow_and_update(), &work_source.borrow_and_update(), &offers.borrow_and_update(), &mac.borrow_and_update(), &chats.borrow_and_update())).is_err() {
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
    mac: &[ExternalWaiting],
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
            .chain(mac.iter().cloned())
            .chain(browser.card_waiting())
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(feature = "agent-runtime-fixture")]
    #[tokio::test]
    async fn retiring_a_moved_conversation_hands_its_mac_card_to_the_next_waiter() {
        use kuvo_engine::{AgentCall, AgentSessionRead, AgentSessionSource, Engine};
        use kuvo_server::Registry;

        struct Sessions;
        impl AgentSessionSource for Sessions {
            fn inventory(&self) -> AgentSessionRead<'_> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn retire_moved<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
                Box::pin(async move {
                    assert_eq!(id, "ses_moved");
                    Ok(true)
                })
            }
        }

        let home = tempfile::tempdir().unwrap();
        let path = home.path();
        std::fs::write(path.join("test-mac.json"), r#"{"at":"you","screenRecording":false}"#).unwrap();
        let mac = kuvo_services::mac_permissions::register(&mut Registry::new(), path, true, || "Studio".into());
        let vault = Resident::new_fixture(path, path.to_owned(), path, None);
        let work = WorkAsks::new(path, kuvo_work::work::WorkSettings::new(path, path, false));
        let asks = VaultAsks::new(kuvo_agents::live_asks::LiveAsks::start(), vault, work, BrowserAsks::for_home(path), Proposals::new(path), mac.clone());
        let engine = Engine::new(path.to_owned(), Default::default()).unwrap()
            .with_agent_sessions(Arc::new(Sessions)).with_external_asks(asks);
        let args = json!({"permission":"screen","why":"Check the layout."});
        for session in ["ses_moved", "ses_here"] {
            mac.request(session, args.as_object().unwrap()).await.unwrap();
        }
        assert_eq!(mac.waiting().borrow()[0].session, "ses_moved");
        engine.agent_move().unwrap().remove_retired("ses_moved").await.unwrap();
        assert_eq!(mac.waiting().borrow()[0].session, "ses_here");
        let restarted = kuvo_services::mac_permissions::register(&mut Registry::new(), path, true, || "Studio".into());
        assert_eq!(restarted.waiting().borrow()[0].session, "ses_here");
    }

    #[cfg(feature = "agent-runtime-fixture")]
    #[tokio::test(start_paused = true)]
    async fn a_stop_behind_the_permission_follower_leaves_cards_readable() {
        use kuvo_engine::{AgentEvent, AgentEventHub, AgentEvents, AgentSessionRead, AgentSessionSource, Engine};
        use kuvo_server::{Caller, LocalOrigin, Registry, Transport};
        use tokio::time::{Duration, sleep, timeout};

        struct Sessions(AgentEventHub);
        impl AgentSessionSource for Sessions {
            fn inventory(&self) -> AgentSessionRead<'_> {
                Box::pin(async { Ok(Vec::new()) })
            }
            fn events(&self) -> Option<AgentEvents> {
                Some(self.0.subscribe())
            }
        }

        let home = tempfile::tempdir().unwrap();
        let path = home.path();
        std::fs::write(path.join("test-mac.json"), r#"{"at":"you","screenRecording":false}"#).unwrap();
        let mac = kuvo_services::mac_permissions::register(&mut Registry::new(), path, true, || "Studio".into());
        let session = "ses_one";
        let args = json!({"permission":"screen","why":"Check the layout."});
        mac.request(session, args.as_object().unwrap()).await.unwrap();
        let mut waiting = mac.waiting();
        assert_eq!(waiting.borrow_and_update().len(), 1);
        let events = AgentEventHub::new();
        let engine = Engine::new(path.to_owned(), Default::default()).unwrap()
            .with_agent_sessions(Arc::new(Sessions(events.clone())));
        let vault = Resident::new_fixture(path, path.to_owned(), path, None);
        let work = WorkAsks::new(path, kuvo_work::work::WorkSettings::new(path, path, false));
        let viewer = DispatchRequest {
            method: http::Method::GET,
            path: format!("kuvo/sessions/{session}/asks"),
            body: Default::default(),
            headers: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };

        let held = mac.hold_book_for_test().await;
        let task = end_with_conversations(engine, vault, work, Proposals::new(path), mac.clone());
        // Paused time advances only when every task has parked. First the follower
        // queues for the book, then the Stop handler queues for it behind the follower.
        sleep(Duration::from_millis(1)).await;
        events.send(AgentEvent {
            session: session.into(), kind: "session.execution.interrupted",
            data: json!({"reason":"stopped"}), sequence: None,
        });
        sleep(Duration::from_millis(1)).await;
        drop(held);
        timeout(Duration::from_secs(1), async {
            waiting.changed().await.unwrap();
            assert!(waiting.borrow().is_empty());
            let cards = mac.cards(&[session.into()], &viewer).await.ok().unwrap();
            assert!(cards.is_empty());
        }).await.expect("Stop and reading cards must both finish after the book is released");
        // Dropping the resident's handle must also retire the observer.
        drop(task);
        drop(mac);
        timeout(Duration::from_secs(1), waiting.changed()).await
            .expect("The observer outlived the event listener").expect_err("the channel closes");
    }

    /// The bell keeps an ask's notice only while this says it's open.
    #[tokio::test]
    async fn a_group_chats_ask_is_open_until_its_answered() {
        let home = tempfile::tempdir().unwrap();
        let vault = Resident::new_fixture(home.path(), home.path().to_owned(), home.path(), None);
        let work = WorkAsks::new(home.path(), kuvo_work::work::WorkSettings::new(home.path(), home.path(), false));
        let (chats, proposals) = (OpenAsks::default(), Proposals::new(home.path()));
        let (_mac, permissions) = watch::channel(Arc::new(vec![]));
        let mut live = live_requests(&vault, &work, &proposals, &chats, permissions);
        let mut chat = json!({
            "kuvo":2,"groupChat":{"host":"key","id":"group_chat_one"},"creator":"user","leader":"bot_ivy","name":"Launch","createdAt":1,"updatedAt":1,"revision":1,
            "state":"resting","members":[],"agenda":[],"messages":[],"viewedThrough":0,"asked":[],"scopes":[],"reserved":[],"leaderDue":false,"requests":[],"checks":[],
            "results":[{"at":1,"leader":"bot_ivy","tasks":[],"answers":[],"aside":false,"result":{"id":"r","end":"open","fallback":false,"summary":"","decided":[],"assignments":[],
                "open":[{"point":"p","question":"Which?","forYou":true,"cites":{}}]}}],"outbox":[],"receipts":[]
        });
        chats.follow(&serde_json::from_value(chat.clone()).unwrap());
        live.changed().await.unwrap();
        assert_eq!(**live.borrow_and_update(), [("group_chat_one".to_owned(), "question:r:0".to_owned())]);
        chat["results"][0]["answers"] = json!([{"question":0,"text":null,"at":2}]);
        chats.follow(&serde_json::from_value(chat).unwrap());
        live.changed().await.unwrap();
        assert!(live.borrow().is_empty());
    }
}
