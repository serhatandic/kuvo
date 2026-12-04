//! A provider's refused sign-in is remembered by credential ID, not by provider alone.
//! The engine's successful step clears it, and signing in with a different credential does
//! not inherit the old refusal. The TypeScript box reads and writes this same record.

use std::{
    collections::{BTreeSet, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::{StreamExt, stream};

use http::{Method, StatusCode};
use kuvo_protocol::routes::get_kuvo_accounts_ended as ended;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde_json::{Map, Value, json};

use crate::{
    Engine, api, disk,
    lifetime::{Demand, Lease},
    sessions,
};

const RECORD: &str = "run/ended-sign-ins.json";
const VERSION: &str = "/formatVersion";

fn read(path: &Path) -> Result<Map<String, Value>, kuvo_store::format::Error> {
    let mut entries: Map<String, Value> = std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let version = entries.remove(VERSION);
    kuvo_store::format::check_version("Ended sign-ins", version.as_ref(), 0, 1)?;
    entries.retain(|_, credential| credential.is_string());
    Ok(entries)
}

fn unavailable() -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "OpenCode isn't answering. Try again in a moment.",
    )
}

fn not_running() -> Refusal {
    Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode isn't running.")
}

fn active<'a>(integrations: &'a [Value], provider: &str) -> Option<(Option<&'a str>, &'a str)> {
    let rows = integrations.iter().find(|row| row["id"] == provider)?;
    let connection = rows["connections"]
        .as_array()?
        .iter()
        .find(|row| row["type"] == "credential")?;
    Some((connection["method"].as_str(), connection["id"].as_str()?))
}

async fn list(engine: &Engine, lease: &Lease, path: &str) -> Result<Vec<Value>, Refusal> {
    engine
        .call_raw(lease, Method::GET, path, None, api::WAIT)
        .await
        .ok()
        .and_then(|mut answer| match answer["data"].take() {
            Value::Array(rows) => Some(rows),
            _ => None,
        })
        .ok_or_else(unavailable)
}

impl Engine {
    /// Used by both Accounts and first run. Unknown newer formats are never overwritten
    /// or presented as if there were no ended sign-ins.
    pub async fn ended_sign_ins(&self) -> Result<Map<String, Value>, Refusal> {
        let path = self.home.join(RECORD);
        tokio::task::spawn_blocking(move || read(&path))
            .await
            .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
            .map_err(|error| Refusal::new(StatusCode::CONFLICT, error.to_string()))
    }

    async fn change_ended_sign_in(
        &self,
        provider: String,
        credential: Option<String>,
    ) -> Result<(), Refusal> {
        let path = self.home.join(RECORD);
        tokio::task::spawn_blocking(move || {
            let _lock = kuvo_store::locks::StaleLock::acquire(
                &path.with_extension("json.lock"),
                Duration::from_secs(10),
                Duration::from_secs(3),
                kuvo_store::locks::OnBusy::Refuse,
            )
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
            let mut entries = read(&path)
                .map_err(|error| Refusal::new(StatusCode::CONFLICT, error.to_string()))?;
            match credential {
                Some(credential) => {
                    entries.insert(provider, credential.into());
                }
                None => {
                    entries.remove(&provider);
                }
            }
            if entries.is_empty() {
                kuvo_store::files::remove_file_synced(&path)
            } else {
                entries.insert(VERSION.into(), 1.into());
                disk::write(&path, &entries)
            }
            .map_err(|_| unavailable())
        })
        .await
        .map_err(|_| unavailable())?
    }

    async fn ended_providers(&self) -> Result<Vec<String>, Refusal> {
        let ended = self.ended_sign_ins().await?;
        if ended.is_empty() {
            return Ok(Vec::new());
        }
        // A passive account read must not start OpenCode. While it runs, use
        // the live credential list; otherwise use its local active credential
        // records. Never attribute a refusal to an unverified replacement credential.
        let integrations = match self.opencode(Demand::Passive).await {
            Some(lease) => list(self, &lease, "api/integration").await.ok(),
            None => None,
        };
        let active_on_disk = if integrations.is_none() {
            let home = self.home.clone();
            tokio::task::spawn_blocking(move || crate::models::kept::active_credential_ids(&home))
                .await.ok().flatten()
        } else {
            None
        };
        let mut providers = ended.into_iter().filter_map(|(provider, credential)| {
            let matches = if let Some(integrations) = &integrations {
                active(integrations, &provider).is_some_and(|(_, id)| credential == id)
            } else if let Some(ids) = &active_on_disk {
                credential.as_str().is_some_and(|id| ids.contains(&(provider.clone(), id.to_owned())))
            } else {
                false
            };
            matches.then_some(provider)
        }).collect::<Vec<_>>();
        providers.sort();
        Ok(providers)
    }

    /// Disconnect a provider: remove only the credentials for that plan. A change you asked for,
    /// so OpenCode starts for it where it has stopped since its plans were read.
    pub async fn forget_plan(&self, provider: &str) -> Result<(), Refusal> {
        let _turn = self.turn("provider-credentials").await;
        let lease = self
            .opencode(Demand::Start)
            .await
            .ok_or_else(not_running)?;
        let (plans, credentials) = tokio::try_join!(
            list(self, &lease, "api/integration"),
            list(self, &lease, "api/credential"),
        )?;
        if !plans
            .iter()
            .any(|plan| plan["id"] == provider && plan["metadata"]["source"] != "mcp")
        {
            return Err(Refusal::json(StatusCode::NOT_FOUND, json!({})));
        }
        self.suppress_own_provider_key(provider).await?;
        self.ended_sign_ins().await?;
        let mut refused = 0;
        for credential in credentials
            .iter()
            .filter(|row| row["integrationID"] == provider)
        {
            let Some(id) = credential["id"].as_str() else {
                continue;
            };
            let answer = lease
                .request(
                    Method::DELETE,
                    &format!("api/credential/{}", api::segment(id)),
                )
                .timeout(api::WAIT)
                .send()
                .await;
            if !answer.is_ok_and(|answer| {
                answer.status().is_success() || answer.status() == StatusCode::NOT_FOUND
            }) {
                refused += 1;
            }
        }
        self.provider_credentials_changed().await;
        if refused != 0 {
            return Err(Refusal::new(
                StatusCode::BAD_GATEWAY,
                if refused == 1 {
                    "OpenCode didn't remove a sign-in. Try again.".into()
                } else {
                    format!("OpenCode didn't remove {refused} sign-ins. Try again.")
                },
            ));
        }
        self.change_ended_sign_in(provider.to_owned(), None).await
    }

    async fn note_sign_in(&self, session: &str, note: Note<'_>) {
        let Some(lease) = self.opencode(Demand::Existing).await else {
            return;
        };
        let Ok(record) = self
            .call::<Value>(&lease, Method::GET, &sessions::path(session), None)
            .await
        else {
            return;
        };
        let Some(provider) = record["model"]["providerID"].as_str() else {
            return;
        };
        let credential = match note {
            Note::Failure => {
                let Ok(integrations) = list(self, &lease, "api/integration").await else {
                    return;
                };
                let Some((Some("oauth"), id)) = active(&integrations, provider) else {
                    return;
                };
                if id.is_empty() {
                    return;
                }
                Some(id.to_owned())
            }
            Note::SuccessfulStep(ended) => {
                if !ended.contains_key(provider) {
                    return;
                }
                None
            }
        };
        if let Err(error) = self
            .change_ended_sign_in(provider.to_owned(), credential)
            .await
        {
            eprintln!("Ended sign-ins: {}", error.status());
        }
    }
}

enum Note<'a> {
    Failure,
    SuccessfulStep(&'a Map<String, Value>),
}

/// A series of successful steps may be coalesced: they only clear failures, so their
/// order with one another does not matter. An authentication failure is a barrier: nothing
/// that follows it may clear a sign-in before it is recorded, even in another session
/// using that provider.
enum Pending {
    Steps(BTreeSet<String>),
    Failure(String),
}

#[derive(Default)]
struct PendingEvents(VecDeque<Pending>);

impl PendingEvents {
    fn push(&mut self, ended: bool, session: String) {
        if ended {
            self.0.push_back(Pending::Failure(session));
        } else if let Some(Pending::Steps(sessions)) = self.0.back_mut() {
            sessions.insert(session);
        } else {
            self.0.push_back(Pending::Steps(BTreeSet::from([session])));
        }
    }
}

pub(crate) struct Observer {
    pending: Arc<Mutex<PendingEvents>>,
    /// One wake-up is enough, however many events are waiting.
    wake: tokio::sync::mpsc::Sender<()>,
}

impl Observer {
    pub(crate) fn hear(&self, kind: &str, data: &Value) {
        let Some((ended, session)) = event(kind, data) else {
            return;
        };
        self.pending
            .lock()
            .expect("sign-in events")
            .push(ended, session);
        let _ = self.wake.try_send(());
    }
}

/// Never make the catalog's event listener wait for the engine. While a read is underway,
/// keep at most one successful step per session between failures; process those independent
/// reads together, with bounded concurrency, before taking the next failure.
pub(crate) fn watch(engine: Engine) -> Observer {
    let pending = Arc::new(Mutex::new(PendingEvents::default()));
    let queued = pending.clone();
    let (wake, mut events) = tokio::sync::mpsc::channel(1);
    tokio::spawn(async move {
        while events.recv().await.is_some() {
            loop {
                let next = queued.lock().expect("sign-in events").0.pop_front();
                match next {
                    Some(Pending::Failure(session)) => {
                        engine.note_sign_in(&session, Note::Failure).await
                    }
                    Some(Pending::Steps(sessions)) => {
                        let Ok(ended) = engine.ended_sign_ins().await else {
                            continue;
                        };
                        if ended.is_empty() {
                            continue;
                        }
                        stream::iter(sessions)
                            .map(|session| {
                                let (engine, ended) = (&engine, &ended);
                                async move {
                                    engine
                                        .note_sign_in(&session, Note::SuccessfulStep(ended))
                                        .await
                                }
                            })
                            .buffer_unordered(8)
                            .for_each(|()| async {})
                            .await;
                    }
                    None => break,
                }
            }
        }
    });
    Observer { pending, wake }
}

fn event(kind: &str, data: &Value) -> Option<(bool, String)> {
    let ended = kind == "session.execution.failed";
    if ended {
        if data["error"]["type"] != "provider.auth"
            || !data["error"]["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("Request failed"))
        {
            return None;
        }
    } else if kind != "session.step.ended" {
        return None;
    }
    Some((ended, data["sessionID"].as_str()?.to_owned()))
}

pub(crate) fn register(engine: &Engine, routes: &mut Registry) {
    let here = engine.clone();
    routes.register::<ended::Spec, _, _>(Access::Any, move |_| {
        let here = here.clone();
        async move {
            Ok(RouteReply::json::<200>(sessions::typed(
                json!({"providers": here.ended_providers().await?}),
            )?))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ended_accounts_are_listed_with_opencode_stopped() {
        use http_body_util::BodyExt;
        use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Transport};
        let home = tempfile::tempdir().unwrap();
        let env = [("HOME".into(), home.path().as_os_str().to_owned()),
            ("USERPROFILE".into(), home.path().as_os_str().to_owned())].into_iter().collect();
        let engine = Engine::new(home.path().to_owned(), env).unwrap();
        let path = home.path().join(RECORD);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut routes = Registry::new();
        engine.register(&mut routes);
        let dispatcher = routes.build(LineTiming::default());
        for (record, providers) in [
            (json!({}), json!([])),
            (json!({"/formatVersion":1,"openai":"credential-one","anthropic":"credential-two"}), json!([])),
        ] {
            std::fs::write(&path, record.to_string()).unwrap();
            let answer = dispatcher.dispatch(DispatchRequest {
                method: Method::GET,
                path: "kuvo/accounts/ended".into(),
                headers: Default::default(),
                body: Default::default(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            }, tokio_util::sync::CancellationToken::new()).await;
            assert_eq!(answer.status, StatusCode::OK);
            let bytes = answer.body.collect().await.unwrap().to_bytes();
            assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"providers":providers}));
        }
        // A provider that signed in again with a different credential must not
        // inherit the previous credential's refusal even with OpenCode stopped.
        let db = home.path().join("data/opencode/opencode.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let database = rusqlite::Connection::open(db).unwrap();
        database.execute_batch(
            "CREATE TABLE credential (id TEXT, integration_id TEXT, active INTEGER);
            INSERT INTO credential VALUES ('credential-one', 'openai', 1);
            INSERT INTO credential VALUES ('credential-two', 'anthropic', 0);
            INSERT INTO credential VALUES ('replacement', 'anthropic', 1);"
        ).unwrap();
        let answer = dispatcher.dispatch(DispatchRequest {
            method: Method::GET,
            path: "kuvo/accounts/ended".into(),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        }, tokio_util::sync::CancellationToken::new()).await;
        assert_eq!(answer.status, StatusCode::OK);
        let bytes = answer.body.collect().await.unwrap().to_bytes();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"providers":["openai"]}));
    }

    #[tokio::test]
    async fn ended_accounts_are_listed_with_opencode_stopped_and_the_model_picker_names_opencode() {
        use http_body_util::BodyExt;
        use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Transport};
        let home = tempfile::tempdir().unwrap();
        let env = [("HOME".into(), home.path().as_os_str().to_owned()),
            ("USERPROFILE".into(), home.path().as_os_str().to_owned())].into_iter().collect();
        let engine = Engine::new(home.path().to_owned(), env).unwrap();
        let mut routes = Registry::new();
        engine.register(&mut routes);
        let dispatcher = routes.build(LineTiming::default());
        let refused = dispatcher.dispatch(DispatchRequest {
            method: Method::GET,
            path: "kuvo/models/offered".into(),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        }, tokio_util::sync::CancellationToken::new()).await;
        assert_eq!(refused.status, StatusCode::SERVICE_UNAVAILABLE);
        let bytes = refused.body.collect().await.unwrap().to_bytes();
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap()["message"], "OpenCode isn't running.");
    }

    #[test]
    fn repeated_steps_share_a_lookup_but_auth_failures_stay_between_them() {
        let mut waiting = PendingEvents::default();
        for _ in 0..1000 {
            waiting.push(false, "ses_unrelated".into());
        }
        waiting.push(false, "ses_other".into());
        waiting.push(true, "ses_refused".into());
        for _ in 0..1000 {
            waiting.push(false, "ses_unrelated".into());
        }
        waiting.push(false, "ses_refused".into());
        waiting.push(true, "ses_refused".into());
        assert!(
            matches!(waiting.0.pop_front(), Some(Pending::Steps(sessions)) if sessions == BTreeSet::from(["ses_other".into(), "ses_unrelated".into()]))
        );
        assert!(
            matches!(waiting.0.pop_front(), Some(Pending::Failure(session)) if session == "ses_refused")
        );
        assert!(
            matches!(waiting.0.pop_front(), Some(Pending::Steps(sessions)) if sessions == BTreeSet::from(["ses_refused".into(), "ses_unrelated".into()]))
        );
        assert!(
            matches!(waiting.0.pop_front(), Some(Pending::Failure(session)) if session == "ses_refused")
        );
        assert!(waiting.0.is_empty());
    }
}
