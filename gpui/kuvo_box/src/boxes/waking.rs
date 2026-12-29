//! A rented computer that sleeps, woken for what's asked of it (PROTOCOL.md, "Rented computers"):
//! the one step every request takes ([`BoxClient::send`]), so no screen has one of its own.
//!
//! - Something done there wakes it: it waits, then goes once. Starts are few and shared by
//!   everyone, so all that's asked meanwhile waits on one wake, and one that failed isn't asked
//!   for again until the user does something again.
//! - Looking never does: a read, a followed list, a reconnect, what the app does by itself
//!   ([`works`]). Where something opened by the user isn't kept here, its screen asks
//!   ([`BoxClient::wake`]).
//!
//! The nearest box decides and starts it; it's told only which computer, never what for.

use std::time::{Duration, Instant};

use serde_json::json;

use super::{Boxes, State};
use crate::client::BoxClient;
use crate::error::{Error, Refusal, Result};
use crate::transport::{Request, Response};

/// Why nothing was sent, as a word (`{"reason"}`): the computer it was for didn't wake.
pub const WAKE_FAILED: &str = "wakeFailed";

/// The nearest box holds the ask until the computer works again (`connect?wait=work`), and says
/// from what's kept here where something on it can move (`kuvo/moves/places?from=`).
pub const WAITS_FOR_WORK: &str = "sandbox.work";

/// How long after it's said to be up its row may still say it sleeps, without another ask.
const READY_FOR: Duration = Duration::from_secs(30);

/// How long its way there may take to be known, once it's up.
const BOUND_WITHIN: Duration = Duration::from_secs(10);

/// How long a box from before [`WAITS_FOR_WORK`], which answers at once, is given to bring it back.
const CONNECTED_WITHIN: Duration = Duration::from_secs(120);

/// How long a wake may take before it counts as failed, whatever the nearest box does with the ask:
/// longer than a box itself gives one (90 seconds), or [`CONNECTED_WITHIN`].
const ENDS_WITHIN: Duration = Duration::from_secs(150);

/// Whether `request` does something on its computer, so it's woken for it. What only reads by
/// POST, what the app says by itself (that something was read, how it's followed), and what has
/// nothing left to stop on a computer that sleeps, don't.
pub(crate) fn works(request: &Request) -> bool {
    if request.method.eq_ignore_ascii_case("GET") {
        return false;
    }
    let route: Vec<&str> = request.route().trim_matches('/').split('/').collect();
    !matches!(
        route[..],
        ["kuvo", "git", "changes" | "branches"]
            | ["kuvo", "messages", "parts"]
            | ["kuvo", "work-queue", "refs" | "seen"]
            | ["kuvo", "agents", "api", "kuvo", "limits", "refresh" | "attention"]
            | ["kuvo", "line", "watch"]
            | ["kuvo", "sessions", "read"]
            | ["kuvo", "sessions", _, "read"]
            | ["kuvo", "bots", _, "seen"]
            | ["kuvo", "group_chats", _, "viewed"]
            | ["kuvo", "help", "seen"]
            | ["kuvo", "setup", "notices", "seen"]
            | ["kuvo", "app-settings"]
            | ["kuvo", "at-computer", "app"]
            | ["kuvo", "devices", "pair"]
            | ["kuvo", "sessions", _, "stop"]
            | ["kuvo", "bots", _, "stop-all"]
            | ["kuvo", "shell", _, "stop"]
            | ["kuvo", "sessions", _, "queue", _, "ack"]
            | ["kuvo", "sessions", _, "queue", _, "edit", "renew"]
    ) && !(route.starts_with(&["api", "pty"]) && route.len() > 2)
}

/// Whether nothing was sent because the computer didn't wake: asked again, it's woken again, and
/// nothing is done twice.
pub fn wake_failed(error: &Error) -> bool {
    error.refusal().is_some_and(|refusal| refusal.reason.as_deref() == Some(WAKE_FAILED))
}

/// `why` nothing was sent to `name`, in the box's words where it has some.
pub(crate) fn failed(name: &str, why: Option<Refusal>) -> Error {
    let message = why.as_ref().filter(|refusal| refusal.has_words()).map_or_else(|| format!("Couldn’t wake {name}."), |refusal| refusal.message.clone());
    let retry_after = why.and_then(|refusal| refusal.retry_after);
    Error::Refused(Refusal { status: 503, message, title: None, reason: Some(WAKE_FAILED.into()), field: None, older_box: false, action: None, until: None, retry_after })
}

/// A wake under way, to wait for: shared by everything asked of that computer meanwhile.
pub struct Wake {
    told: async_channel::Receiver<Result<()>>,
    /// How long a thread waits for one a test must end: a wait on the thread that would end it
    /// fails the test, rather than stopping it for good.
    #[cfg(feature = "stand-in")]
    test_waits: Option<Duration>,
}

impl Wake {
    /// One a stand-in says the end of.
    #[cfg(feature = "stand-in")]
    pub fn stand_in(told: async_channel::Receiver<Result<()>>) -> Wake {
        Wake { told, test_waits: Some(Duration::from_secs(20)) }
    }

    fn told_by(told: async_channel::Receiver<Result<()>>) -> Wake {
        Wake {
            told,
            #[cfg(feature = "stand-in")]
            test_waits: None,
        }
    }

    /// Once it's up; what failed otherwise ([`wake_failed`]).
    pub async fn ready(self) -> Result<()> {
        self.told.recv().await.unwrap_or_else(|_| Err(stopped()))
    }

    /// The same, on a thread that may wait.
    pub(crate) fn wait(self) -> Result<()> {
        #[cfg(feature = "stand-in")]
        if let Some(limit) = self.test_waits {
            let began = Instant::now();
            while self.told.is_empty() && !self.told.is_closed() {
                assert!(began.elapsed() < limit, "A request waited {limit:?} for a wake nothing ended: was it sent on the window's thread?");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        self.told.recv_blocking().unwrap_or_else(|_| Err(stopped()))
    }
}

fn stopped() -> Error {
    Error::Unreachable("Stopped.".into())
}

/// What `ask` gives within `limit`, or that it stopped: it's no longer waited for then.
fn ends_within(limit: Duration, ask: impl FnOnce() -> Result<Response> + Send + 'static) -> Result<Response> {
    let (tell, told) = std::sync::mpsc::channel();
    let asks = std::thread::Builder::new().name("kuvo-boxes-wake-ask".into()).spawn(move || tell.send(ask()).ok());
    if asks.is_err() {
        return Err(stopped());
    }
    told.recv_timeout(limit).unwrap_or_else(|_| Err(stopped()))
}

impl State {
    fn sleeps(&self, key: &str) -> bool {
        self.list.iter().any(|computer| computer.key == key && computer.reach != "connected" && computer.sandbox.as_ref().is_some_and(|rental| rental.state == "ready"))
            && self.ready.get(key).is_none_or(|since| since.elapsed() >= READY_FOR)
    }
}

impl Boxes {
    pub(super) fn sleeps(&self, key: &str) -> bool {
        self.state().sleeps(key)
    }

    pub(super) fn rented(&self, key: &str) -> bool {
        self.state().list.iter().any(|computer| computer.key == key && computer.sandbox.is_some())
    }

    pub(super) fn is_waking(&self, key: &str) -> bool {
        self.state().waking.contains_key(key)
    }

    /// Wakes the computer `key` if it sleeps, for something the user asked (none: it's up, or it
    /// isn't one that sleeps). One wake however many ask.
    pub(super) fn wake_for_work(&self, key: &str, name: &str) -> Option<Wake> {
        self.wake_if(key, name, |state| state.sleeps(key))
    }

    /// The same for one the nearest box has just said is on standby, which counts over the list.
    pub(super) fn wake_from_standby(&self, key: &str, name: &str) -> Option<Wake> {
        self.wake_if(key, name, |_| true)
    }

    fn wake_if(&self, key: &str, name: &str, sleeps: impl FnOnce(&State) -> bool) -> Option<Wake> {
        let nearest = self.nearest().or_else(|| self.lister())?;
        let (tell, told) = async_channel::bounded(1);
        {
            let mut state = self.state();
            if let Some(waiting) = state.waking.get_mut(key) {
                waiting.push(tell);
                return Some(Wake::told_by(told));
            }
            if !sleeps(&state) {
                return None;
            }
            state.waking.insert(key.to_owned(), vec![tell]);
        }
        self.notify();
        let request = Request::post(format!("kuvo/computers/{}/connect?wait=work", crate::paths::segment(key)), json!({}));
        let (key, name) = (key.to_owned(), name.to_owned());
        let boxes = self.clone();
        let asked = (key.clone(), name.clone());
        let started = std::thread::Builder::new().name("kuvo-boxes-wake".into()).spawn(move || {
            let answer = ends_within(ENDS_WITHIN, {
                let (boxes, key) = (boxes.clone(), asked.0.clone());
                move || boxes.ask_awake(&nearest, &request, &key)
            });
            boxes.woken(&asked.0, &asked.1, answer);
        });
        if started.is_err() {
            self.woken(&key, &name, Err(stopped()));
        }
        Some(Wake::told_by(told))
    }

    fn ask_awake(&self, nearest: &BoxClient, request: &Request, key: &str) -> Result<Response> {
        let holds = nearest.has_feature(WAITS_FOR_WORK)?;
        let answer = nearest.send(request)?;
        if !answer.is_success() {
            return Ok(answer);
        }
        // (An older box answers at once: it's up once the list says so.)
        let within = if holds { BOUND_WITHIN } else { CONNECTED_WITHIN };
        let began = Instant::now();
        let mut state = self.state();
        loop {
            let up = state.linked.contains_key(key) && (holds || state.list.iter().any(|computer| computer.key == key && computer.reach == "connected"));
            let left = within.saturating_sub(began.elapsed());
            if up || (holds && left.is_zero()) {
                return Ok(answer);
            }
            if left.is_zero() || state.stopped {
                return Err(stopped());
            }
            state = self.inner.woken.wait_timeout(state, left).unwrap_or_else(|poisoned| poisoned.into_inner()).0;
        }
    }

    /// Its wake ended: everything that waited is told, and it's asked how it stands.
    fn woken(&self, key: &str, name: &str, answer: Result<Response>) {
        let outcome = match answer {
            Ok(response) if response.is_success() => Ok(()),
            Ok(response) => Err(failed(name, Some(Refusal::from_answer(response.status, &response.body)))),
            // Its ask never came to anything, so nothing was sent.
            Err(_) => Err(failed(name, None)),
        };
        let waiting = {
            let mut state = self.state();
            if outcome.is_ok() {
                state.ready.insert(key.to_owned(), Instant::now());
                // (Asked how it stands at once, whatever it last said.)
                state.checked.remove(key);
                state.failing.remove(key);
            }
            state.waking.remove(key).unwrap_or_default()
        };
        for tell in waiting {
            let _ = tell.try_send(outcome.clone());
        }
        self.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wake_nothing_answers_ends() {
        let (never, answered) = std::sync::mpsc::channel::<Response>();
        let ended = ends_within(Duration::from_millis(20), move || answered.recv().map_err(|_| stopped()));
        assert!(ended.is_err());
        drop(never);
        let answer = ends_within(Duration::from_secs(20), || Ok(Response { status: 202, content_type: None, body: Vec::new() }));
        assert!(answer.is_ok_and(|answer| answer.is_success()));
    }

    #[test]
    fn what_is_done_there_wakes_it_and_looking_does_not() {
        let post = |path: &str| Request::post(path, json!({}));
        for request in [
            post("kuvo/sessions"),
            post("kuvo/sessions/ses_a/send"),
            post("kuvo/sessions/ses_a/archive"),
            post("kuvo/moves"),
            post("api/pty"),
            post("kuvo/git/commit"),
            Request::put("kuvo/bots/bot_a/memory", json!({})),
            Request::delete("kuvo/sessions/ses_a"),
        ] {
            assert!(works(&request), "{request:?}");
        }
        for request in [
            Request::get("kuvo/sessions/ses_a/open?limit=50"),
            Request::get("kuvo/folders?path=/srv"),
            post("kuvo/sessions/ses_a/read"),
            post("kuvo/sessions/read?project=/srv"),
            post("kuvo/bots/bot_a/seen?visit=1"),
            post("kuvo/git/changes"),
            post("kuvo/line/watch"),
            Request::put("api/pty/pty_1", json!({})),
            Request::delete("api/pty/pty_1"),
        ] {
            assert!(!works(&request), "{request:?}");
        }
    }
}
