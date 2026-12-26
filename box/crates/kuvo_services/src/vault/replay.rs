//! Keep an operation's identity and the masked answer across resident restarts.
use std::{
    collections::HashMap,
    future::Future,
    path::Path,
    sync::{Arc, Mutex},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use kuvo_store::messages::{Messages, done::{self, Made, VAULT}};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use super::{Error, Result, signed, tools::Answer};

pub(super) struct Ledger {
    messages: Arc<Messages>,
    running: Mutex<HashMap<String, Live>>,
}

struct Live {
    digest: String,
    received: watch::Receiver<Option<Answer>>,
}

#[derive(Serialize, Deserialize)]
struct Recorded {
    status: u16,
    value: Answer,
}

enum Admission {
    Recorded(Answer),
    Wait(watch::Receiver<Option<Answer>>),
    Run {
        key: String,
        digest: String,
        made: Made,
        publisher: watch::Sender<Option<Answer>>,
        received: watch::Receiver<Option<Answer>>,
    },
}

impl Ledger {
    pub fn new(home: &Path) -> Self {
        Self {
            messages: Messages::of(home),
            running: Mutex::default(),
        }
    }

    fn admit(&self, path: &str, given: &Map<String, Value>, nonce: &str) -> Result<Admission> {
        let scope = serde_json::json!(["tool", path, given.get("session")]);
        let key = hash(&serde_json::json!([signed::stringify(&scope), nonce]));
        let digest = hash(&ordered(&Value::Object(given.clone())));
        let mut running = self.running.lock().map_err(|_| stopped())?;
        if let Some(live) = running.get(&key) {
            if live.digest != digest {
                return Err(reused());
            }
            return Ok(Admission::Wait(live.received.clone()));
        }
        let (asked, as_what, made) = (key.clone(), digest.clone(), Made::of(nonce));
        let claimed = self.messages.change_blocking(move |db| done::claim(db, VAULT, &asked, Some(&as_what), made))
            .map_err(|error| Error::refused(503, format!("Nothing was done: {}", done::not_begun(&error))))?;
        match claimed {
            done::Claim::New => {
                let (publisher, received) = watch::channel(None);
                running.insert(key.clone(), Live { digest: digest.clone(), received: received.clone() });
                Ok(Admission::Run { key, digest, made, publisher, received })
            }
            done::Claim::Other => Err(reused()),
            done::Claim::Refused(why) => Err(Error::refused(409, why)),
            done::Claim::Known(row) => {
                let answer = row.answer.map(serde_json::from_value::<Recorded>).transpose().map_err(|_| stopped())?;
                if let Some(answer) = answer.filter(|answer| answer.status == 200) {
                    return Ok(Admission::Recorded(answer.value));
                }
                Err(Error::refused(
                    409,
                    "The owner has claimed this operation. Check the record before trying again.",
                ))
            }
        }
    }

    pub async fn answer(
        self: &std::sync::Arc<Self>,
        path: &str,
        given: &Map<String, Value>,
        nonce: &str,
        run: impl Future<Output = Answer> + Send + 'static,
    ) -> Result<Answer> {
        // Admission and the run's start go together in a task of their own, so a caller that
        // stops waiting can never leave a claim with no run behind it. Admission is short disk
        // work that never waits on the runtime: the blocking pool.
        let (ledger, path, given, nonce) = (self.clone(), path.to_owned(), given.clone(), nonce.to_owned());
        let admitted = tokio::spawn(async move {
            let admitting = ledger.clone();
            let decision = tokio::task::spawn_blocking(move || admitting.admit(&path, &given, &nonce))
                .await
                .map_err(|_| stopped())??;
            Ok::<_, Error>(match decision {
                Admission::Recorded(answer) => Err(answer),
                Admission::Wait(received) => Ok(received),
                Admission::Run {
                    key,
                    digest,
                    made,
                    publisher,
                    received,
                } => {
                    tokio::spawn(async move {
                        #[cfg(debug_assertions)]
                        kuvo_store::test_stop::at("vault-claimed");
                        let answer = run.await;
                        #[cfg(debug_assertions)]
                        kuvo_store::test_stop::at("vault-done");
                        let recorded = serde_json::to_value(Recorded { status: 200, value: answer.clone() }).expect("vault answer serializes");
                        let at = kuvo_store::now_ms();
                        let _ = tokio::task::spawn_blocking(move || {
                            let row = key.clone();
                            let kept = ledger.messages.change_blocking(move |db| done::answer(db, VAULT, &row, Some(&digest), &recorded, at, made));
                            match kept {
                                Ok(()) => { publisher.send_replace(Some(answer)); }
                                Err(error) => eprintln!("A vault tool's answer couldn't be kept: {error}"),
                            }
                            if let Ok(mut running) = ledger.running.lock() {
                                running.remove(&key);
                            }
                        })
                        .await;
                    });
                    Ok(received)
                }
            })
        });
        let mut received = match admitted.await.map_err(|_| stopped())?? {
            Err(answer) => return Ok(answer),
            Ok(received) => received,
        };
        let found = received
            .wait_for(Option::is_some)
            .await
            .map_err(|_| stopped())?;
        found.clone().ok_or_else(stopped)
    }
}

fn ordered(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let mut keys: Vec<_> = object.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            Value::Object(
                keys.into_iter()
                    .map(|key| (key.clone(), ordered(&object[key])))
                    .collect(),
            )
        }
        Value::Array(values) => Value::Array(values.iter().map(ordered).collect()),
        other => other.clone(),
    }
}

fn hash(value: &Value) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(signed::stringify(value).as_bytes()))
}

fn stopped() -> Error {
    Error::refused(503, "Couldn't keep the vault's operation.")
}

fn reused() -> Error {
    Error::refused(409, "That operation id is already in use.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_store::age;

    #[tokio::test]
    async fn a_call_too_old_or_from_ahead_is_refused_and_says_so() {
        let home = tempfile::tempdir().unwrap();
        let ledger = Arc::new(Ledger::new(home.path()));
        let given = serde_json::json!({ "session": "ses_a" });
        let call = |made: i64| {
            let hex = format!("{made:012x}");
            let nonce = format!("{}-{}-7abc-8def-0123456789ab", &hex[..8], &hex[8..]);
            let (ledger, given) = (ledger.clone(), given.as_object().unwrap().clone());
            async move { ledger.answer("vault", &given, &nonce, async { Answer::failure("Ran.") }).await }
        };
        let now = kuvo_store::now_ms();
        assert!(call(now - 29 * 86_400_000).await.is_ok());
        let refused = call(now - 31 * 86_400_000).await.err().expect("it isn't run");
        assert_eq!(refused.message, age::TOO_OLD);
        let refused = call(now + 2 * 86_400_000).await.err().expect("it isn't run");
        assert_eq!(refused.message, age::AHEAD);
    }
}
