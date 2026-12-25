//! A tool's call that changes something, with its operation id (`operation`, or the
//! `x-kuvo-operation` header), done once however many times it's sent
//! (`kuvo_store::messages::done`). It's claimed on disk before anything is done, what it got to is
//! kept as it goes, so one cut short goes on from there, and its answer is kept and given again.

use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex, PoisonError, Weak},
    time::Duration,
};

use http::{HeaderMap, StatusCode};
use kuvo_server::Refusal;
use kuvo_store::{messages::{Messages, done::{self, Claim, Made, TOOL}}, now_ms};
use serde_json::{Value, json};
use tokio::sync::OwnedMutexGuard;

/// How long one waits for the same call under way.
const WAIT: Duration = Duration::from_secs(35);

/// The tools a call of which, cut short, is gone on with rather than refused.
const RECOVERS: &[&str] = &["send_message", "start_session"];
/// The tools whose call, cut short, may have run its command.
const COMMANDS: &[&str] = &["schedule_wake_up", "watch_for_change", "cancel_wake_up", "user_at_computer", "kuvo-wake"];

/// The calls being done now, by key: the same one meanwhile waits for it.
#[derive(Clone, Default)]
pub struct InHand {
    calls: Arc<Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>>,
}

impl InHand {
    async fn take(&self, key: &str) -> Option<OwnedMutexGuard<()>> {
        let call = {
            let mut calls = self.calls.lock().unwrap_or_else(PoisonError::into_inner);
            calls.retain(|_, call| call.strong_count() > 0);
            let known = calls.get(key).and_then(Weak::upgrade);
            known.unwrap_or_else(|| {
                let call = Arc::default();
                calls.insert(key.to_owned(), Arc::downgrade(&call));
                call
            })
        };
        tokio::time::timeout(WAIT, call.lock_owned()).await.ok()
    }
}

/// What a call's claim says.
pub enum Claimed {
    /// It's this caller's to do, or to go on with. Nobody else does it while this is held.
    Do(OwnedMutexGuard<()>),
    Answered(Value),
    /// It was cut short, and may have been done.
    NotKnown,
}

pub struct Operation {
    pub key: String,
    digest: String,
    tool: String,
    made: Made,
    messages: Arc<Messages>,
}

fn refusal(status: StatusCode, message: &str) -> Refusal {
    Refusal::json(status, json!({ "message": message }))
}

fn digest(value: &Value) -> String {
    kuvo_wire::keys::encode(&kuvo_wire::json::digest(value))
}

/// An interrupted operation might have written its reserved message before
/// keeping an outcome. An explicit prior refusal establishes that it did not;
/// an interrupted write without that evidence must remain uncertain.
pub(super) fn pending_send(got: &Value, target: &str) -> Option<kuvo_engine::SendResult> {
    match serde_json::from_value::<kuvo_engine::SendResult>(got["sendResult"].clone()) {
        Ok(result) if result.outcome == kuvo_engine::SendOutcome::Sent => Some(result),
        Ok(_) => None,
        Err(_) if got["left"] == true => Some(kuvo_engine::SendResult::on_its_way(target)),
        Err(_) if got["message"].is_string() || got["letter"].is_string() => Some(kuvo_engine::SendResult::pending(target)),
        Err(_) => None,
    }
}

impl Operation {
    /// The call's operation, if it names one: its key, from the conversation calling and the id.
    pub fn of(
        messages: &Arc<Messages>,
        headers: &HeaderMap,
        given: &Value,
        name: &str,
    ) -> Result<Option<Self>, Refusal> {
        let invalid = || refusal(StatusCode::BAD_REQUEST, "Invalid tool operation id.");
        let header = headers
            .get("x-kuvo-operation")
            .map(|value| value.to_str().map(str::to_owned).map_err(|_| invalid()))
            .transpose()?;
        let field = given
            .get("operation")
            .map(|value| value.as_str().map(str::to_owned).ok_or_else(invalid))
            .transpose()?;
        if header.is_some() && field.is_some() && header != field {
            return Err(invalid());
        }
        let Some(nonce) = header.or(field) else {
            return Ok(None);
        };
        if !(1..=80).contains(&nonce.len())
            || !nonce
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        {
            return Err(invalid());
        }
        let scope = json!(["tool", "kuvo/agent-tools", given["session"]]).to_string();
        Ok(Some(Self {
            key: digest(&json!([scope, nonce])),
            digest: digest(given),
            tool: name.to_owned(),
            made: Made::of(&nonce),
            messages: messages.clone(),
        }))
    }

    /// Claimed for this call, on disk: its answer where it was answered already; refused where the
    /// id is another call's, or one cut short that can't be gone on with.
    pub async fn claim(&self, in_hand: &InHand) -> Result<Claimed, Refusal> {
        let again = |message: &str| Refusal::json(StatusCode::SERVICE_UNAVAILABLE, json!({ "retryToolCall": true, "message": message }));
        let conflict = |message| Err(refusal(StatusCode::CONFLICT, message));
        let hold = in_hand.take(&self.key).await.ok_or_else(|| again("This call is still under way. Ask again in a moment for its answer."))?;
        let (key, digest, made) = (self.key.clone(), self.digest.clone(), self.made);
        // (One whose row went with a damaged database is taken for new.)
        let claimed = self.messages.change(move |db| done::claim(db, TOOL, &key, Some(&digest), made)).await;
        let row = match claimed {
            Ok(Claim::New) => return Ok(Claimed::Do(hold)),
            Ok(Claim::Known(row)) => row,
            Ok(Claim::Other) => return conflict("That operation id is already in use."),
            Ok(Claim::Refused(why)) => return conflict(why),
            Err(error) => {
                let why = format!("Nothing was done: {}", done::not_begun(&error));
                return Err(match error.kind() {
                    io::ErrorKind::WouldBlock => again(&why),
                    _ => refusal(StatusCode::INTERNAL_SERVER_ERROR, &why),
                });
            }
        };
        match row.answer {
            Some(answer) => Ok(Claimed::Answered(answer)),
            None if row.at.is_some() => conflict("This was done before, and Kuvo no longer has how it went. Check before trying again."),
            None if RECOVERS.contains(&self.tool.as_str()) => Ok(Claimed::Do(hold)),
            None if COMMANDS.contains(&self.tool.as_str()) => Ok(Claimed::NotKnown),
            None => conflict("The owner has claimed this operation. Check the record before trying again."),
        }
    }

    /// Answered: kept to give again, and what it got to let go.
    pub async fn finish(&self, answer: &Value) {
        let (key, digest, answer, made) = (self.key.clone(), self.digest.clone(), answer.clone(), self.made);
        let kept = self.messages.change(move |db| done::answer(db, TOOL, &key, Some(&digest), &answer, now_ms(), made)).await;
        if let Err(error) = kept {
            // (Its claim stays: asked again, it isn't done again.)
            eprintln!("The answer of {} couldn't be kept: {error}", self.tool);
        }
    }

    /// What the call got to, as it was kept.
    pub async fn progress(&self) -> io::Result<Value> {
        let key = self.key.clone();
        let row = self.messages.read(move |db| done::find(db, TOOL, &key)).await?;
        Ok(row.and_then(|row| row.progress).unwrap_or_else(|| json!({})))
    }

    pub async fn keep(&self, progress: Value) -> io::Result<()> {
        let key = self.key.clone();
        self.messages.change(move |db| done::progress(db, TOOL, &key, &progress)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_store::age;

    fn call(messages: &Arc<Messages>, key: String) -> Operation {
        Operation { key, digest: "x".repeat(4000), tool: "set_job".into(), made: Made::Unknown, messages: messages.clone() }
    }

    #[tokio::test]
    async fn on_a_full_disk_nothing_is_begun_and_it_says_so() {
        let home = tempfile::tempdir().unwrap();
        let (messages, in_hand) = (Messages::of(home.path()), InHand::default());
        messages.change(|db| {
            let pages: i64 = db.query_row("PRAGMA page_count", [], |row| row.get(0))?;
            Ok(db.query_row(&format!("PRAGMA max_page_count = {}", pages + 2), [], |_| Ok(()))?)
        }).await.unwrap();
        let mut full = None;
        for n in 0..50 {
            let call = call(&messages, format!("key-{n}"));
            if let Err(refusal) = call.claim(&in_hand).await {
                full = Some((call, refusal));
                break;
            }
        }
        let (call, refusal) = full.expect("it never got full");
        let said = crate::work::watch::tools::refusal_words(refusal).await;
        assert_eq!(said, "Nothing was done: the computer's disk is full. Ask again once there's room on it.");
        let key = call.key.clone();
        assert_eq!(messages.read(move |db| done::find(db, TOOL, &key)).await.unwrap(), None);
        messages.change(|db| Ok(db.query_row("PRAGMA max_page_count = 100000", [], |_| Ok(()))?)).await.unwrap();
        assert!(matches!(call.claim(&in_hand).await, Ok(Claimed::Do(_))));
    }

    /// A call that isn't known here is done by what its ID says of when it was made. One that says
    /// nothing, like an earlier Kuvo's that waited while it was updated, is taken as new.
    #[tokio::test]
    async fn one_too_old_or_from_ahead_is_refused_and_one_without_a_time_is_new() {
        const DAY: i64 = 86_400_000;
        let home = tempfile::tempdir().unwrap();
        let (messages, in_hand) = (Messages::of(home.path()), InHand::default());
        let made = |days: i64| {
            let hex = format!("{:012x}", now_ms() + days * DAY);
            format!("{}-{}-7abc-8def-0123456789ab", &hex[..8], &hex[8..])
        };
        for (id, refused) in [
            (age::operation(), None),
            (made(-29), None),
            (made(-31), Some(age::TOO_OLD)),
            (made(2), Some(age::AHEAD)),
            ("0191e2f0-1c2d-4abc-8def-0123456789ab".into(), None),
        ] {
            let given = json!({ "session": "ses_a", "operation": id });
            let call = Operation::of(&messages, &HeaderMap::new(), &given, "set_job").ok().flatten().unwrap();
            let said = match call.claim(&in_hand).await {
                Ok(Claimed::Do(_)) => None,
                Ok(_) => panic!("{id} is known"),
                Err(refusal) => Some(crate::work::watch::tools::refusal_words(refusal).await),
            };
            assert_eq!(said.as_deref(), refused, "{id}");
        }
    }
}
