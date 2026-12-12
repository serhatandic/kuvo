//! Reading OpenCode's providers for Accounts: every request at once shares one read, and the list
//! last confirmed is kept in memory to show, marked as being read again, while a read takes long.
//! What's kept is this computer's own list as OpenCode answered it, never words written for one
//! client. A change to a sign-in supersedes the read under way: its answer is never used.

use serde_json::{Value, json};
use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::{
    sync::watch,
    time::{Instant, timeout_at},
};

pub(super) type Answer = Result<Vec<Value>, Value>;

/// A completed answer nobody took is too old to give after this.
const UNREAD: Duration = Duration::from_secs(60);

#[derive(Clone, Default)]
pub(super) struct ProviderReads(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    /// The read under way, or one that answered after everyone waiting for it had gone: the next
    /// request takes its answer.
    reading: Option<Arc<Reading>>,
    /// The providers OpenCode last listed, with the sign-ins removed since taken out.
    confirmed: Option<Vec<Value>>,
    /// A sign-in that `confirmed` doesn't show may have been added since.
    missing: bool,
}

/// One read, known by its address: its outcome, once it has one.
type Reading = watch::Sender<Option<Outcome>>;

#[derive(Clone)]
enum Outcome {
    Answered(Instant, Answer),
    /// A sign-in changed while it read.
    Superseded,
}

/// The providers as last confirmed, not as they are now.
pub(super) struct Known {
    pub accounts: Vec<Value>,
    /// Every sign-in known of is among them.
    pub complete: bool,
}

impl ProviderReads {
    /// OpenCode's providers as it lists them now, asked with `ask` unless a read is already under
    /// way. None where that takes longer than `wait`: it goes on, and the next request gets it.
    pub async fn read<F>(&self, wait: Duration, ask: impl Fn() -> F) -> Option<Answer>
    where
        F: Future<Output = Answer> + Send + 'static,
    {
        let until = Instant::now() + wait;
        loop {
            let reading = self.join(&ask);
            let mut outcome = reading.subscribe();
            let outcome = match timeout_at(until, outcome.wait_for(Option::is_some)).await {
                Ok(Ok(outcome)) => outcome.clone(),
                // (`reading` is held here, so it isn't closed.)
                Ok(Err(_)) | Err(_) => return None,
            };
            if let Some(Outcome::Answered(at, answer)) = outcome {
                self.taken(&reading);
                if at.elapsed() < UNREAD {
                    return Some(answer);
                }
            }
        }
    }

    /// The providers last confirmed, to show as being read again. None before the first answer.
    pub fn known(&self) -> Option<Known> {
        let state = self.state();
        Some(Known { accounts: state.confirmed.clone()?, complete: !state.missing })
    }

    /// A sign-in changed (`provider`'s, where it's known which): reads from here on ask OpenCode
    /// again, and the read under way is forgotten.
    pub fn changed(&self, provider: Option<&str>) {
        let mut state = self.state();
        let shown = provider.is_some_and(|provider| {
            state.confirmed.iter().flatten().any(|account| {
                account["id"] == provider && account["connections"].as_array().is_some_and(|each| !each.is_empty())
            })
        });
        state.missing |= !shown;
        state.supersede();
    }

    /// `provider`'s saved sign-ins are gone, as OpenCode confirmed: they're not shown again.
    pub fn signed_out(&self, provider: &str) {
        let mut state = self.state();
        for account in state.confirmed.iter_mut().flatten().filter(|account| account["id"] == provider) {
            if let Some(connections) = account["connections"].as_array_mut() {
                // (One from the computer's environment stays.)
                connections.retain(|connection| connection["type"] != "credential");
            }
        }
        state.supersede();
    }

    fn join<F>(&self, ask: &impl Fn() -> F) -> Arc<Reading>
    where
        F: Future<Output = Answer> + Send + 'static,
    {
        let mut state = self.state();
        if let Some(reading) = &state.reading {
            return reading.clone();
        }
        let reading = Arc::new(Reading::new(None));
        state.reading = Some(reading.clone());
        let (reads, answering, asked) = (self.clone(), reading.clone(), ask());
        tokio::spawn(async move {
            // (In a task of its own, so one that panics still answers.)
            let answer = tokio::spawn(asked).await.unwrap_or_else(|_| {
                Err(json!({ "message": "The accounts couldn’t be read. Try again." }))
            });
            reads.answered(&answering, answer);
        });
        reading
    }

    fn answered(&self, reading: &Arc<Reading>, answer: Answer) {
        let mut state = self.state();
        if !state.is_reading(reading) {
            return;
        }
        if let Ok(accounts) = &answer {
            state.confirmed = Some(accounts.clone());
            state.missing = false;
        }
        reading.send_replace(Some(Outcome::Answered(Instant::now(), answer)));
    }

    fn taken(&self, reading: &Arc<Reading>) {
        let mut state = self.state();
        if state.is_reading(reading) {
            state.reading = None;
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn is_reading(&self, reading: &Arc<Reading>) -> bool {
        self.reading.as_ref().is_some_and(|current| Arc::ptr_eq(current, reading))
    }

    /// Those waiting ask again with whoever comes next. The old read finishes by itself, since it
    /// may still be starting OpenCode.
    fn supersede(&mut self) {
        if let Some(reading) = self.reading.take() {
            reading.send_replace(Some(Outcome::Superseded));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use tokio::sync::oneshot;

    /// Long enough never to pass, and short enough to wait out on a read that's held.
    const LONG: Duration = Duration::from_secs(30);
    const SHORT: Duration = Duration::from_millis(20);

    /// OpenCode answering only when told: each read it's asked for, in order.
    #[derive(Clone, Default)]
    struct OpenCode(Arc<Mutex<VecDeque<oneshot::Sender<Answer>>>>);

    impl OpenCode {
        fn ask(&self) -> impl Future<Output = Answer> + Send + use<> {
            let (answer, asked) = oneshot::channel();
            self.0.lock().unwrap().push_back(answer);
            async move { asked.await.expect("the read was answered") }
        }

        fn asked(&self) -> usize {
            self.0.lock().unwrap().len()
        }

        /// Its oldest unanswered read, once it has one.
        async fn next(&self) -> oneshot::Sender<Answer> {
            loop {
                if let Some(read) = self.0.lock().unwrap().pop_front() {
                    return read;
                }
                tokio::task::yield_now().await;
            }
        }
    }

    fn provider(id: &str, signed_in: bool) -> Value {
        let connections = if signed_in { json!([{"type": "credential", "id": format!("cred_{id}"), "method": "key"}]) } else { json!([]) };
        json!({"id": id, "connections": connections})
    }

    fn start(reads: &ProviderReads, engine: &OpenCode) -> tokio::task::JoinHandle<Option<Answer>> {
        let (reads, engine) = (reads.clone(), engine.clone());
        tokio::spawn(async move { reads.read(LONG, || engine.ask()).await })
    }

    /// A list OpenCode has confirmed.
    async fn confirmed(accounts: Vec<Value>) -> (ProviderReads, OpenCode) {
        let (reads, engine) = (ProviderReads::default(), OpenCode::default());
        let read = start(&reads, &engine);
        engine.next().await.send(Ok(accounts.clone())).unwrap();
        assert_eq!(read.await.unwrap(), Some(Ok(accounts)));
        (reads, engine)
    }

    #[tokio::test]
    async fn requests_at_once_share_one_read_and_the_next_asks_again() {
        let (reads, engine) = (ProviderReads::default(), OpenCode::default());
        let asked = || engine.ask();
        let answer = async {
            let read = engine.next().await;
            assert_eq!(engine.asked(), 0, "one read for every request");
            read.send(Ok(vec![provider("openai", true)])).unwrap();
        };
        let (one, two, three, ()) = tokio::join!(reads.read(LONG, asked), reads.read(LONG, asked), reads.read(LONG, asked), answer);
        for each in [one, two, three] {
            assert_eq!(each, Some(Ok(vec![provider("openai", true)])));
        }
        // Signed out outside Kuvo: the next request sees it, never the answer before.
        let later = start(&reads, &engine);
        engine.next().await.send(Ok(vec![provider("openai", false)])).unwrap();
        assert_eq!(later.await.unwrap(), Some(Ok(vec![provider("openai", false)])));
    }

    #[tokio::test]
    async fn a_slow_read_keeps_what_was_confirmed_and_the_next_request_gets_its_answer() {
        let reads = ProviderReads::default();
        let engine = OpenCode::default();
        assert_eq!(reads.read(SHORT, || engine.ask()).await, None);
        assert!(reads.known().is_none(), "nothing is known before the first answer");
        engine.next().await.send(Ok(vec![provider("openai", true)])).unwrap();
        assert_eq!(reads.read(LONG, || engine.ask()).await, Some(Ok(vec![provider("openai", true)])));
        assert_eq!(engine.asked(), 0, "the slow read's own answer was taken");

        assert_eq!(reads.read(SHORT, || engine.ask()).await, None);
        let known = reads.known().unwrap();
        assert_eq!(known.accounts, [provider("openai", true)]);
        assert!(known.complete);
        // A failure is said as one, and confirms nothing.
        engine.next().await.send(Err(json!({"message": "No."}))).unwrap();
        assert_eq!(reads.read(LONG, || engine.ask()).await, Some(Err(json!({"message": "No."}))));
        assert_eq!(reads.known().unwrap().accounts, [provider("openai", true)]);
    }

    #[tokio::test]
    async fn a_sign_out_supersedes_the_read_under_way_and_its_late_answer_changes_nothing() {
        let (reads, engine) = confirmed(vec![provider("openai", true), provider("xai", true)]).await;
        let waiting = start(&reads, &engine);
        let before = engine.next().await;
        reads.signed_out("openai");
        let known = reads.known().unwrap();
        assert_eq!(known.accounts, [provider("openai", false), provider("xai", true)]);
        assert!(known.complete, "a confirmed sign-out leaves nothing unsaid");
        // The request already waiting asks again by itself.
        let after = engine.next().await;
        before.send(Ok(vec![provider("openai", true), provider("xai", true)])).unwrap();
        after.send(Ok(vec![provider("openai", false), provider("xai", true)])).unwrap();
        let now = vec![provider("openai", false), provider("xai", true)];
        assert_eq!(waiting.await.unwrap(), Some(Ok(now.clone())));
        assert_eq!(reads.known().unwrap().accounts, now);
    }

    #[tokio::test]
    async fn the_older_answer_coming_last_never_replaces_the_newer() {
        let (reads, engine) = confirmed(vec![provider("openai", false)]).await;
        let waiting = start(&reads, &engine);
        let before = engine.next().await;
        reads.changed(Some("openai"));
        engine.next().await.send(Ok(vec![provider("openai", true)])).unwrap();
        assert_eq!(waiting.await.unwrap(), Some(Ok(vec![provider("openai", true)])));
        before.send(Ok(vec![provider("openai", false)])).unwrap();
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(reads.known().unwrap().accounts, [provider("openai", true)]);
        let next = start(&reads, &engine);
        engine.next().await.send(Ok(vec![provider("openai", true)])).unwrap();
        assert_eq!(next.await.unwrap(), Some(Ok(vec![provider("openai", true)])));
    }

    #[tokio::test]
    async fn a_new_sign_in_is_said_to_be_missing_until_it_is_read() {
        let (reads, engine) = confirmed(vec![provider("openai", false), provider("xai", true)]).await;
        reads.changed(Some("xai"));
        assert!(reads.known().unwrap().complete, "a key replaced is still in its row");
        reads.changed(Some("openai"));
        assert!(!reads.known().unwrap().complete);
        let read = start(&reads, &engine);
        engine.next().await.send(Ok(vec![provider("openai", true), provider("xai", true)])).unwrap();
        assert!(read.await.unwrap().is_some());
        assert!(reads.known().unwrap().complete);
        reads.changed(None);
        assert!(!reads.known().unwrap().complete, "one that isn't named may be any");
    }

    #[tokio::test]
    async fn one_computers_providers_are_never_anothers() {
        let (studio, _) = confirmed(vec![provider("openai", true)]).await;
        let (lab, engine) = (ProviderReads::default(), OpenCode::default());
        assert_eq!(lab.read(SHORT, || engine.ask()).await, None);
        assert!(lab.known().is_none());
        assert!(studio.known().is_some());
    }

    #[tokio::test]
    async fn a_sign_out_keeps_what_the_environment_gives() {
        let both = json!({"id": "openai", "connections": [
            {"type": "credential", "id": "cred_openai"}, {"type": "env", "name": "OPENAI_API_KEY"}]});
        let (reads, _) = confirmed(vec![both]).await;
        reads.signed_out("openai");
        assert_eq!(reads.known().unwrap().accounts[0]["connections"], json!([{"type": "env", "name": "OPENAI_API_KEY"}]));
    }
}
