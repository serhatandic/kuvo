//! Browser asks are presented by the existing asks routes. Their answers are
//! delivered to just the waiting tool, not to its model or the other tools.
use kuvo_engine::{ExternalAsk, ExternalAskKind, ExternalCard, ExternalDecision, ExternalWaiting};
use kuvo_agents::person_waits::PersonWaits;
use kuvo_protocol::browser::passkey_card;
use kuvo_protocol::routes::types::GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemPermission as PermissionCard;
use kuvo_store::files;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    sync::{broadcast, oneshot, watch},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

struct Pending {
    // The parent for a child card, or the identified child for a parent card.
    // Keep this off the browser event and the user's card.
    other: Option<String>,
    at: u64,
    params: Value,
    reply: oneshot::Sender<Value>,
    claimed: bool,
}
impl Pending {
    fn asked_by(&self, session: &str) -> bool {
        self.params["session"] == session || self.other.as_deref() == Some(session)
    }
}

#[derive(Clone)]
pub struct BrowserAsks(Arc<Inner>);
struct Inner {
    run: PathBuf,
    state: Mutex<State>,
    events: broadcast::Sender<Value>,
    changes: watch::Sender<u64>,
    waits: OnceLock<PersonWaits>,
}
#[derive(Default)]
struct State {
    waiting: HashMap<String, Pending>,
    sites: HashMap<String, Instant>,
}
/// How long a page's code is waited for: it's tied to a live challenge.
const CODE_WAITS: Duration = Duration::from_secs(900);
const NOT_NOW: &str = "I Can’t Now";

fn card(at: u64, params: &Value) -> Option<ExternalCard> {
    // A recent passkey challenge for this site can outlive the page
    // that asked. Live fields (a sign-in's, a code's) are still what it needs.
    let fields: &[_] = match params["kind"].as_str()? {
        "signIn" => &[("username", "Email or username"), ("password", "Password")],
        "code" => &[("code", "Code")],
        _ => &[],
    };
    let code = params["kind"] == "code";
    let questions: Vec<_> = fields.iter().filter(|(key, _)| code || params[key] == true).map(|(key, label)| {
        json!({"key":key,"question":label,"masked":*key == "password","custom":true,"multiple":false,"required":true})
    }).collect();
    if questions.is_empty() {
        return step(params).map(ExternalCard::Browser);
    }
    let host = params["host"].as_str()?;
    let said = |field: &str| params[field].as_str().filter(|words| !words.trim().is_empty());
    let title = if code { format!("Enter the code {host} sent you") } else { format!("Sign in to {host}") };
    let mut shown = json!({"kind":"browser","id":params["id"],"session":params["session"],
        "title":title,"questions":questions,
        "shown":{"title":title,"about":"page","waits":true,"no":NOT_NOW,"yes":if code { "Enter Code" } else { "Sign In" },
            "note":if code { "The code goes into the page, not the chat." } else { "This goes into the page, not the chat." }}});
    if let Some(why) = said("prompt") {
        shown["shown"]["why"] = json!(why);
    }
    if let Some(page) = said("targetId") {
        shown["shown"]["page"] = json!(page);
    }
    if code {
        shown["shown"]["until"] = json!(at + CODE_WAITS.as_millis() as u64);
    }
    serde_json::from_value(shown).ok().map(ExternalCard::SignIn)
}

/// A step on a page only the person can do, or a sign-in this browser can't: nothing to type here.
fn step(params: &Value) -> Option<PermissionCard> {
    let said = |field: &str| params[field].as_str().filter(|words| !words.trim().is_empty());
    if params["passkey"] == true {
        // (Another way to sign in is picked on the page.)
        let mut card = serde_json::to_value(passkey_card(params)?).ok()?;
        card["shown"] = json!({"title":card["title"],"about":"page","waits":true,"line":card["message"]});
        if let Some(page) = said("targetId") {
            card["shown"]["page"] = json!(page);
        }
        return serde_json::from_value(card).ok();
    }
    let (host, instruction) = (said("host")?, said("instruction").filter(|_| params["kind"] == "action")?);
    let title = format!("Do one step on {host}");
    let choice = |answer, title| json!({"answer":answer,"title":title,"named":null,"placeholder":null,"help":null,"spoken":null});
    let mut card = json!({"kind":"permission","id":params["id"],"session":params["session"],
        "title":title,"message":instruction,"command":null,"files":[],"resources":[],
        "choices":[choice("once", "Done"), choice("reject", NOT_NOW)],
        "shown":{"title":title,"about":"page","waits":true,"why":instruction}});
    if let Some(page) = said("targetId") {
        card["shown"]["page"] = json!(page);
    }
    serde_json::from_value(card).ok()
}

impl BrowserAsks {
    /// Session cards and the browser task share the same pending requests.
    pub fn for_home(home: &std::path::Path) -> Self {
        Self::new(home.join("run"), broadcast::channel(128).0)
    }

    pub(super) fn events(&self) -> broadcast::Sender<Value> {
        self.0.events.clone()
    }

    fn cards(&self, sessions: Option<&[String]>) -> Vec<ExternalAsk> {
        let state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state
            .waiting
            .values()
            .filter_map(|pending| {
                let session = pending.params["session"].as_str()?;
                if sessions.is_some_and(|ids| !ids.iter().any(|id| id == session)) {
                    return None;
                }
                Some(ExternalAsk { at: pending.at, card: card(pending.at, &pending.params)? })
            })
            .collect()
    }

    pub fn session_cards(&self, sessions: &[String]) -> Vec<ExternalAsk> {
        self.cards(Some(sessions))
    }

    pub fn open_for(&self, session: &str) -> Vec<(String, String)> {
        let state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.waiting.values()
            .filter(|ask| !ask.claimed && ask.asked_by(session))
            .filter_map(|ask| match card(ask.at, &ask.params)? {
                ExternalCard::Browser(card) => Some((card.id, card.title)),
                ExternalCard::SignIn(card) => Some((card.id, card.title)),
                _ => None,
            })
            .collect()
    }

    pub fn waiting_in(&self, session: &str) -> bool {
        let state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.waiting.values().any(|pending| pending.params["session"] == session)
    }

    // A claimed answer still needs its page, but no longer needs a reminder.
    pub fn has_open_for(&self, session: &str) -> bool {
        let state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.waiting.values().any(|ask| !ask.claimed && ask.asked_by(session))
    }

    pub fn card_waiting(&self) -> Vec<ExternalWaiting> {
        self.cards(None).into_iter().filter_map(|ask| {
            let (id, session) = match ask.card {
                ExternalCard::Browser(card) => (card.id, card.session),
                ExternalCard::SignIn(card) => (card.id, card.session),
                _ => return None,
            };
            Some(ExternalWaiting { child: None, posted: false, at: ask.at, id, session, kind: ExternalAskKind::Browser })
        }).collect()
    }

    /// Only the live request can take its own fields. They go straight to
    /// the waiting browser, never to the agent's forms or transcript.
    pub fn answer_card(&self, session: &str, id: &str, decision: ExternalDecision, fields: Option<&Value>) -> bool {
        let Some(claim) = self.claim(id) else { return false };
        if claim.params["session"] != session {
            return false;
        }
        let Some(shown) = card(0, &claim.params) else { return false };
        let answer = match (decision, shown) {
            (ExternalDecision::Reject, _) => json!({"type":"declined"}),
            (ExternalDecision::Once, ExternalCard::Browser(_)) if claim.params["kind"] == "action" => json!({"type":"done"}),
            (ExternalDecision::Once, ExternalCard::SignIn(card)) => {
                let Some(values) = fields.and_then(Value::as_object) else { return false };
                if values.len() != card.questions.len() {
                    return false;
                }
                let mut answer = json!({"type":claim.params["kind"]});
                for field in card.questions {
                    let Some(value) = values.get(&field.key).and_then(Value::as_str).filter(|v| !v.is_empty()) else {
                        return false;
                    };
                    answer[field.key] = json!(value);
                }
                answer
            }
            _ => return false,
        };
        claim.answer(answer)
    }

    pub(super) fn new(run: PathBuf, events: broadcast::Sender<Value>) -> Self {
        Self(Arc::new(Inner {
            run,
            state: Mutex::default(),
            events,
            changes: watch::channel(0).0,
            waits: OnceLock::new(),
        }))
    }
    /// What the person writes to a conversation ends what waits for them there.
    pub fn attach_person_waits(&self, waits: PersonWaits) {
        let _ = self.0.waits.set(waits);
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

    /// Never send a decline, or interrupt an answer already using the Vault.
    pub fn withdraw(&self, session: &str, id: &str) -> bool {
        self.finish_for(id, json!({"type":"cancelled"}), false, Some(session))
    }

    fn finish(&self, id: &str, given: Value, claimed: bool) -> bool {
        self.finish_for(id, given, claimed, None)
    }

    fn finish_for(&self, id: &str, given: Value, claimed: bool, owner: Option<&str>) -> bool {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        if state
            .waiting
            .get(id)
            .is_none_or(|pending| pending.claimed != claimed
                || owner.is_some_and(|session| !pending.asked_by(session)))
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

    /// Whether an ask's answer is being taken, or was.
    fn answering(&self, id: &str) -> bool {
        let state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.waiting.get(id).is_none_or(|pending| pending.claimed)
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
    /// Nothing can be done on a page that's gone: its cards go too, and their agent goes on.
    pub(super) fn page_closed(&self, target: &str) {
        let gone: Vec<String> = {
            let state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
            state.waiting.iter().filter(|(_, ask)| ask.params["targetId"] == target).map(|(id, _)| id.clone()).collect()
        };
        for id in gone {
            self.finish(&id, json!({"type":"closed"}), false);
        }
    }
    pub(super) fn clear(&self) {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.waiting.clear();
        state.sites.clear();
        self.record(&state.waiting);
    }
    /// The person's answer; `wrote` where they wrote to the conversation instead, which takes the
    /// card back. `root` in `params`: the conversation the asking one works for.
    pub(super) async fn ask(&self, mut params: Value, cancel: &CancellationToken) -> Value {
        if cancel.is_cancelled() {
            return json!({"type":"cancelled"});
        }
        let root = params.as_object_mut().and_then(|params| params.remove("root"));
        let caller = params.as_object_mut().and_then(|params| params.remove("caller"));
        let session = params["session"].as_str();
        let other = [root.as_ref(), caller.as_ref()].into_iter().flatten()
            .filter_map(Value::as_str).find(|id| Some(*id) != session).map(str::to_owned);
        let wait = self.0.waits.get().zip(session).map(|(waits, session)| {
            waits.begin(session, root.as_ref().and_then(Value::as_str).unwrap_or(session))
        });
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
                    other,
                    at: kuvo_store::now_ms_u64(),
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
        let guard = Guard {
            asks: self.clone(),
            id,
        };
        let wrote = async {
            let Some(wait) = &wait else { return std::future::pending().await };
            wait.wrote().await;
            // (An answer they gave already counts, unless it falls through.)
            let mut changes = self.changes();
            while self.answering(&guard.id) {
                if changes.changed().await.is_err() { return; }
            }
        };
        tokio::select! {
            biased;
            reply=answer=>reply.unwrap_or_else(|_|json!({"type":"lost"})),
            ()=cancel.cancelled()=>json!({"type":"cancelled"}),
            ()=wrote=>json!({"type":"wrote"}),
            // A code is tied to a live challenge; sign-in and manual approval
            // remain available for the lifetime of their originating page.
            ()=tokio::time::sleep(CODE_WAITS), if params["kind"] == "code" =>json!({"type":"timedOut"}),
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
        } else {
            return;
        }
        // (What waited for this answer hears that it fell through.)
        self.asks.0.changes.send_modify(|revision| *revision += 1);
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

    #[tokio::test]
    async fn withdrawal_closes_only_the_callers_page_request_and_never_a_claimed_answer() {
        let home = tempfile::tempdir().unwrap();
        let asks = BrowserAsks::for_home(home.path());
        for kind in ["signIn", "code", "action"] {
            let mut changes = asks.changes();
            let waiting = tokio::spawn({
                let asks = asks.clone();
                async move {
                    asks.ask(json!({"kind":kind,"session":"ses_a","root":"ses_parent","host":"example.test",
                        "username":true,"instruction":"Help"}), &CancellationToken::new()).await
                }
            });
            changes.changed().await.unwrap();
            let id = asks.card_waiting()[0].id.clone();
            assert!(asks.has_open_for("ses_a"));
            assert!(asks.has_open_for("ses_parent"));
            assert!(!asks.has_open_for("ses_b"));
            assert!(!asks.withdraw("ses_b", &id));
            let claimed = asks.claim(&id).unwrap();
            assert!(asks.waiting_in("ses_a"));
            assert!(!asks.has_open_for("ses_a"));
            assert!(!asks.withdraw("ses_a", &id));
            drop(claimed);
            assert!(asks.withdraw(if kind == "code" { "ses_parent" } else { "ses_a" }, &id));
            assert!(!asks.answer(&id, json!({"type":"done"})));
            assert_eq!(waiting.await.unwrap(), json!({"type":"cancelled"}));
            assert!(!asks.has_open_for("ses_a"));
            assert!(asks.card_waiting().is_empty());
        }
    }

    #[tokio::test]
    async fn browser_sign_in_reaches_the_asking_conversation_without_a_passkey() {
        let home = tempfile::tempdir().unwrap();
        let asks = BrowserAsks::for_home(home.path());
        let mut changes = asks.changes();
        let pending = tokio::spawn({
            let asks = asks.clone();
            async move {
                asks.ask(json!({"kind":"signIn","session":"ses_growth","host":"x.com",
                    "username":true,"password":false,"prompt":"Check the status of the order."}), &CancellationToken::new()).await
            }
        });
        changes.changed().await.unwrap();
        let id = asks.pending()[0]["id"].as_str().unwrap().to_owned();
        assert!(asks.session_cards(&["ses_other".into()]).is_empty());
        assert_eq!(asks.session_cards(&["ses_growth".into()]).len(), 1);
        assert!(!asks.waiting_in("ses_other"));
        assert!(asks.waiting_in("ses_growth"));
        assert_eq!(asks.card_waiting()[0].id, id);
        asks.mark_passkey("x.com");
        let cards = asks.session_cards(&["ses_growth".into()]);
        let ExternalCard::SignIn(sign_in) = &cards[0].card else { panic!() };
        assert_eq!(sign_in.id, id);
        assert_eq!(sign_in.questions[0].key, "username");
        assert_eq!(json!(sign_in)["shown"]["why"], "Check the status of the order.");
        let answer = json!({"username":"fixture"});
        assert!(!asks.answer_card("ses_other", &id, ExternalDecision::Once, Some(&answer)));
        assert!(!asks.answer_card("ses_growth", &id, ExternalDecision::Once, Some(&json!({"password":"other"}))));
        assert!(asks.answer_card("ses_growth", &id, ExternalDecision::Once, Some(&answer)));
        assert_eq!(pending.await.unwrap(), json!({"type":"signIn","username":"fixture"}));
        assert!(asks.card_waiting().is_empty());
        assert!(!asks.waiting_in("ses_growth"));
    }

    /// What the person writes takes the card back, a subagent's as its conversation's: nothing given
    /// is told, and what they'd already answered still counts.
    #[tokio::test]
    async fn a_message_takes_back_the_cards_it_would_have_waited_for() {
        let home = tempfile::tempdir().unwrap();
        let asks = BrowserAsks::for_home(home.path());
        let waits = PersonWaits::default();
        asks.attach_person_waits(waits.clone());
        let ask = |kind: &'static str, session: &'static str| {
            let asks = asks.clone();
            tokio::spawn(async move {
                asks.ask(json!({"kind":kind,"host":"x.com","session":session,"root":"ses_lead"}), &CancellationToken::new()).await
            })
        };
        let shown = |count: usize| {
            let (asks, mut changes) = (asks.clone(), asks.changes());
            async move {
                while asks.pending().len() != count { changes.changed().await.unwrap(); }
                asks.pending()
            }
        };
        let (code, step) = (ask("code", "ses_lead"), ask("action", "ses_child"));
        assert!(shown(2).await.iter().all(|ask| ask["root"].is_null()), "the card says only who asks");
        waits.tell("ses_other");
        assert_eq!(asks.pending().len(), 2);
        waits.tell("ses_lead");
        for call in [code, step] {
            assert_eq!(call.await.unwrap(), json!({"type":"wrote"}));
        }
        assert!(asks.pending().is_empty());

        let answered = ask("code", "ses_lead");
        let id = shown(1).await[0]["id"].as_str().unwrap().to_owned();
        let claim = asks.claim(&id).unwrap();
        waits.tell("ses_lead");
        tokio::task::yield_now().await;
        assert!(!answered.is_finished());
        assert!(claim.answer(json!({"type":"code","code":"000000"})));
        assert_eq!(answered.await.unwrap()["type"], "code");

        let fell_through = ask("code", "ses_lead");
        let id = shown(1).await[0]["id"].as_str().unwrap().to_owned();
        let claim = asks.claim(&id).unwrap();
        waits.tell("ses_lead");
        tokio::task::yield_now().await;
        drop(claim);
        assert_eq!(fell_through.await.unwrap(), json!({"type":"wrote"}));
    }

    #[tokio::test]
    async fn passkey_cards_only_answer_the_matching_live_browser_request() {
        let home = tempfile::tempdir().unwrap();
        let asks = BrowserAsks::new(home.path().join("run"), broadcast::channel(8).0);
        let mut changes = asks.changes();
        let sessions = ["ses_fixture".to_string()];
        let start = |kind: &'static str| {
            let asks = asks.clone();
            tokio::spawn(async move {
                asks.ask(
                    json!({"kind":kind,"host":"fixture.test","session":"ses_fixture",
                    "instruction":"Finish signing in."}),
                    &CancellationToken::new(),
                )
                .await
            })
        };
        let action = start("action");
        changes.changed().await.unwrap();
        let title = |asks: &BrowserAsks| {
            let ExternalCard::Browser(card) = &asks.session_cards(&sessions)[0].card else { panic!() };
            card.title.clone()
        };
        asks.mark_passkey("other.test");
        assert_eq!(title(&asks), "Do one step on fixture.test");
        asks.mark_passkey("fixture.test");
        assert!(asks.session_cards(&["ses_elsewhere".into()]).is_empty());
        let id = asks.pending()[0]["id"].as_str().unwrap().to_string();
        let cards = asks.session_cards(&sessions);
        let ExternalCard::Browser(card) = &cards[0].card else {
            panic!()
        };
        let card = json!(card);
        assert_eq!(card["title"], "Finish signing in.");
        assert!(
            card["message"]
                .as_str()
                .unwrap()
                .contains("fixture.test asked for a passkey")
        );
        assert_eq!(card["choices"][0]["title"], "Done");
        assert_eq!(card["choices"][1]["title"], "Decline");
        assert!(!asks.answer_card("ses_elsewhere", &id, ExternalDecision::Once, None));
        assert!(asks.answer_card("ses_fixture", &id, ExternalDecision::Once, None));
        assert_eq!(action.await.unwrap()["type"], "done");
        assert!(asks.session_cards(&sessions).is_empty());
        assert!(!asks.answer_card("ses_fixture", &id, ExternalDecision::Once, None));

        changes.borrow_and_update();
        let pending = start("signIn");
        changes.changed().await.unwrap();
        let cards = asks.session_cards(&sessions);
        let ExternalCard::Browser(card) = &cards[0].card else {
            panic!()
        };
        assert_eq!(card.choices.len(), 1);
        assert_eq!(json!(card)["choices"][0]["title"], "Decline");
        assert!(!asks.answer_card("ses_fixture", &card.id, ExternalDecision::Once, None));
        assert!(asks.answer_card("ses_fixture", &card.id, ExternalDecision::Reject, None));
        assert_eq!(pending.await.unwrap()["type"], "declined");
    }

    /// A code or a step an agent needs shows in its conversation, with or without a passkey asked
    /// for there before: nobody else could give it, and the agent stood still until it ran out.
    #[tokio::test]
    async fn a_code_and_a_step_show_in_the_asking_conversation() {
        let home = tempfile::tempdir().unwrap();
        let asks = BrowserAsks::for_home(home.path());
        let mut changes = asks.changes();
        let sessions = ["ses_fixture".to_string()];
        for passkey in [false, true] {
            if passkey { asks.mark_passkey("shop.example"); }
            changes.borrow_and_update();
            let pending = tokio::spawn({
                let asks = asks.clone();
                async move { asks.ask(json!({"kind":"code","session":"ses_fixture","host":"shop.example","prompt":"The SMS to 42"}), &CancellationToken::new()).await }
            });
            changes.changed().await.unwrap();
            let cards = asks.session_cards(&sessions);
            let ExternalCard::SignIn(card) = &cards[0].card else { panic!("no field for the code") };
            let shown = json!(card)["shown"].clone();
            assert_eq!(shown["title"], "Enter the code shop.example sent you");
            assert_eq!((&shown["why"], &shown["yes"], &shown["no"]), (&json!("The SMS to 42"), &json!("Enter Code"), &json!("I Can’t Now")));
            assert_eq!(shown["until"].as_u64(), Some(cards[0].at + 900_000));
            assert_eq!(asks.card_waiting().len(), 1);
            assert!(!asks.answer_card("ses_fixture", &card.id, ExternalDecision::Once, Some(&json!({"code":""}))));
            assert!(asks.answer_card("ses_fixture", &card.id, ExternalDecision::Once, Some(&json!({"code":"123456"}))));
            assert_eq!(pending.await.unwrap(), json!({"type":"code","code":"123456"}));
        }
        changes.borrow_and_update();
        let pending = tokio::spawn({
            let asks = asks.clone();
            async move { asks.ask(json!({"kind":"action","session":"ses_fixture","host":"bank.example","instruction":"Approve it on your phone"}), &CancellationToken::new()).await }
        });
        changes.changed().await.unwrap();
        let cards = asks.session_cards(&sessions);
        let ExternalCard::Browser(card) = &cards[0].card else { panic!() };
        assert_eq!(json!(card)["shown"]["why"], "Approve it on your phone");
        assert!(asks.answer_card("ses_fixture", &card.id, ExternalDecision::Once, None));
        assert_eq!(pending.await.unwrap()["type"], "done");
    }

    /// A card says which page it's for, and goes with that page alone.
    #[tokio::test]
    async fn a_card_names_its_page_and_goes_with_it() {
        let home = tempfile::tempdir().unwrap();
        let asks = BrowserAsks::for_home(home.path());
        let sessions = ["ses_fixture".to_string()];
        for (kind, passkey) in [("action", false), ("code", false), ("signIn", false), ("action", true)] {
            if passkey { asks.mark_passkey("bank.example"); }
            let mut changes = asks.changes();
            let pending = tokio::spawn({
                let asks = asks.clone();
                async move { asks.ask(json!({"kind":kind,"session":"ses_fixture","host":"bank.example","instruction":"Approve it","password":true,"targetId":"BANK"}), &CancellationToken::new()).await }
            });
            changes.changed().await.unwrap();
            let shown = match &asks.session_cards(&sessions)[0].card {
                ExternalCard::Browser(card) => json!(card)["shown"].clone(),
                ExternalCard::SignIn(card) => json!(card)["shown"].clone(),
                _ => panic!(),
            };
            assert_eq!((&shown["page"], &shown["about"]), (&json!("BANK"), &json!("page")), "{kind}");
            asks.page_closed("NEWS");
            assert_eq!(asks.card_waiting().len(), 1);
            asks.page_closed("BANK");
            assert_eq!(pending.await.unwrap()["type"], "closed");
            assert!(asks.card_waiting().is_empty());
        }
    }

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
