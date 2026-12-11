//! Browser asks are presented by the existing asks routes. Their answers are
//! delivered to just the waiting tool, not to its model or the other tools.
use kuvo_store::files;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{broadcast, oneshot, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

struct Pending {
    params: Value,
    reply: oneshot::Sender<Value>,
    claimed: bool,
}
#[derive(Clone)]
pub struct BrowserAsks(Arc<Inner>);
struct Inner {
    run: PathBuf,
    state: Mutex<State>,
    events: broadcast::Sender<Value>,
    changes: watch::Sender<u64>,
}
#[derive(Default)]
struct State {
    waiting: HashMap<String, Pending>,
    sites: HashMap<String, Instant>,
}
impl BrowserAsks {
    pub(super) fn new(run: PathBuf, events: broadcast::Sender<Value>) -> Self {
        Self(Arc::new(Inner {
            run,
            state: Mutex::default(),
            events,
            changes: watch::channel(0).0,
        }))
    }
    pub fn changes(&self) -> watch::Receiver<u64> {
        self.0.changes.subscribe()
    }
    fn record(&self, waiting: &HashMap<String, Pending>) {
        self.0.changes.send_modify(|revision| *revision += 1);
        let file = self.0.run.join("browser-asks.json");
        if waiting.is_empty() {
            let _ = files::remove_file_synced(&file);
            return;
        }
        let value = json!({"asks":waiting.values().map(|ask|&ask.params).collect::<Vec<_>>()});
        let _ = files::write_secret(&file, value.to_string().as_bytes());
    }
    pub fn pending(&self) -> Vec<Value> {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waiting
            .values()
            .map(|a| a.params.clone())
            .collect()
    }
    pub fn claim(&self, id: &str) -> Option<Claim> {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        let pending = state.waiting.get_mut(id)?;
        if pending.claimed {
            return None;
        }
        pending.claimed = true;
        Some(Claim {
            asks: self.clone(),
            id: id.into(),
            params: pending.params.clone(),
        })
    }

    pub fn answer(&self, id: &str, given: Value) -> bool {
        self.finish(id, given, false)
    }

    fn finish(&self, id: &str, given: Value, claimed: bool) -> bool {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .waiting
            .get(id)
            .is_none_or(|pending| pending.claimed != claimed)
        {
            return false;
        }
        let ask = state.waiting.remove(id).expect("waiting ask checked");
        self.record(&state.waiting);
        let _ = self
            .0
            .events
            .send(json!({"method":"Kuvo.askClosed","params":{"id":id}}));
        ask.reply.send(given).is_ok()
    }

    pub(super) fn mark_passkey(&self, host: &str) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .sites
            .retain(|_, at| at.elapsed() < Duration::from_secs(600));
        state.sites.insert(host.into(), Instant::now());
        for ask in state.waiting.values_mut() {
            if ask.params["host"] == host {
                ask.params["passkey"] = json!(true);
            }
        }
        self.record(&state.waiting);
    }
    pub(super) fn clear(&self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.waiting.clear();
        state.sites.clear();
        self.record(&state.waiting);
    }
    pub(super) async fn ask(&self, mut params: Value, cancel: &CancellationToken) -> Value {
        if cancel.is_cancelled() {
            return json!({"type":"cancelled"});
        }
        let mut bytes = [0; 16];
        let _ = getrandom::fill(&mut bytes);
        let id = hex::encode(bytes);
        params["id"] = json!(id);
        let (reply, answer) = oneshot::channel();
        {
            let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            if params["host"].as_str().is_some_and(|host| {
                state
                    .sites
                    .get(host)
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(600))
            }) {
                params["passkey"] = json!(true);
            }
            state.waiting.insert(
                id.clone(),
                Pending {
                    params: params.clone(),
                    reply,
                    claimed: false,
                },
            );
            self.record(&state.waiting);
            let _ = self
                .0
                .events
                .send(json!({"method":"Kuvo.asked","params":params}));
        }
        let _guard = Guard {
            asks: self.clone(),
            id,
        };
        tokio::select! {
            reply=answer=>reply.unwrap_or_else(|_|json!({"type":"lost"})),
            ()=cancel.cancelled()=>json!({"type":"cancelled"}),
            // A code is tied to a live challenge; sign-in and manual approval
            // remain available for the lifetime of their originating page.
            ()=tokio::time::sleep(Duration::from_secs(900)), if params["kind"] == "code" =>json!({"type":"timedOut"}),
        }
    }
}
/// One authenticated answer may be preparing a vault operation at a time.
pub struct Claim {
    asks: BrowserAsks,
    id: String,
    pub params: Value,
}
impl Claim {
    pub fn waiting(&self) -> bool {
        self.asks
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waiting
            .get(&self.id)
            .is_some_and(|pending| pending.claimed)
    }
    pub fn answer(self, given: Value) -> bool {
        self.asks.finish(&self.id, given, true)
    }
}
impl Drop for Claim {
    fn drop(&mut self) {
        if let Some(pending) = self
            .asks
            .0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .waiting
            .get_mut(&self.id)
        {
            pending.claimed = false;
        }
    }
}

struct Guard {
    asks: BrowserAsks,
    id: String,
}
impl Drop for Guard {
    fn drop(&mut self) {
        let mut state = self.asks.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.waiting.remove(&self.id).is_some() {
            self.asks.record(&state.waiting);
            let _ = self
                .asks
                .0
                .events
                .send(json!({"method":"Kuvo.askClosed","params":{"id":self.id}}));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn only_a_live_code_challenge_times_out() {
        let home = tempfile::tempdir().unwrap();
        let asks = BrowserAsks::new(home.path().join("run"), broadcast::channel(8).0);
        let mut changes = asks.changes();
        let sign_in = tokio::spawn({
            let asks = asks.clone();
            async move { asks.ask(json!({"kind":"signIn","host":"fixture.test"}), &CancellationToken::new()).await }
        });
        changes.changed().await.unwrap();
        let id = asks.pending()[0]["id"].as_str().unwrap().to_owned();
        let code = tokio::spawn({
            let asks = asks.clone();
            async move { asks.ask(json!({"kind":"code","host":"fixture.test"}), &CancellationToken::new()).await }
        });
        changes.changed().await.unwrap();
        tokio::time::advance(Duration::from_secs(901)).await;
        assert_eq!(code.await.unwrap()["type"], "timedOut");
        assert_eq!(asks.pending().len(), 1);
        assert!(asks.answer(&id, json!({"type":"declined"})));
        assert_eq!(sign_in.await.unwrap()["type"], "declined");
    }

    #[tokio::test]
    async fn a_claimed_answer_cannot_be_taken_twice_or_delivered_after_the_page_closes() {
        let home = tempfile::tempdir().unwrap();
        let events = broadcast::channel(8).0;
        let asks = BrowserAsks::new(home.path().join("run"), events);
        let mut changes = asks.changes();
        let cancel = CancellationToken::new();
        let pending = {
            let asks = asks.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                asks.ask(json!({"kind":"signIn","host":"fixture.test"}), &cancel).await
            })
        };
        changes.changed().await.unwrap();
        let id = asks.pending()[0]["id"].as_str().unwrap().to_owned();
        let claimed = asks.claim(&id).unwrap();
        assert!(asks.claim(&id).is_none());
        assert!(!asks.answer(&id, json!({"type":"declined"})));
        cancel.cancel();
        assert_eq!(pending.await.unwrap()["type"], "cancelled");
        assert!(!claimed.answer(json!({"type":"signIn","password":"fixture-password"})));
        assert!(asks.pending().is_empty());
        assert!(!home.path().join("run/browser-asks.json").exists());
    }
}
