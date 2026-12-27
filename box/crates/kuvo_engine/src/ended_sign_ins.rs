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

pub(crate) const RECORD: &str = "run/ended-sign-ins.json";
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

fn unconfirmed() -> Refusal {
    Refusal::new(
        StatusCode::BAD_GATEWAY,
        "OpenCode couldn’t confirm which sign-ins belong to this provider. Refresh Accounts and try again.",
    )
}

// Deserialize just the identity fields. An ambiguous ID must never be sent
// to DELETE, even when one of its rows matches the selected provider.
async fn credential_ids(lease: &Lease, provider: &str) -> Result<Vec<String>, Refusal> {
    #[derive(serde::Deserialize)]
    struct Entry {
        id: String,
        #[serde(rename = "integrationID")]
        integration: Option<String>,
    }
    let credentials: Vec<Entry> = lease
        .get_data("api/credential", &http::HeaderMap::new(), api::WAIT)
        .await
        .map_err(|_| unconfirmed())?;
    let mut seen = BTreeSet::new();
    let mut ids = Vec::new();
    for row in credentials {
        if !seen.insert(row.id.clone()) {
            return Err(unconfirmed());
        }
        if row.integration.as_deref() == Some(provider) {
            if row.id.is_empty()
                || !row
                    .id
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-'))
            {
                return Err(unconfirmed());
            }
            ids.push(row.id);
        }
    }
    Ok(ids)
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
            let _lock = kuvo_store::locks::file_lock_within(
                &path.with_extension("edit.lock"),
                Duration::from_secs(3),
            )
            .map_err(|_| unavailable())?;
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

    /// A cold server can list some plugins before the one we're checking. The credential
    /// inventory is independent of plugin loading. While a saved sign-in is still there,
    /// wait for its provider to describe it, within the caller's account read deadline.
    pub async fn confirm_provider(&self, provider: &str, plans: &mut Vec<Value>) -> Result<(), Refusal> {
        if active(plans, provider).is_some() {
            return Ok(());
        }
        let lease = self.opencode(Demand::Existing).await.ok_or_else(not_running)?;
        if credential_ids(&lease, provider).await?.is_empty() {
            return Ok(());
        }
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let next = list(self, &lease, "api/integration").await?;
            if active(&next, provider).is_some() {
                plans.retain(|row| row["id"] != provider);
                plans.extend(next.into_iter().filter(|row| row["id"] == provider));
                return Ok(());
            }
        }
    }

    /// Disconnect a provider: remove only the credentials for that plan. A change you asked for,
    /// so OpenCode starts for it where it has stopped since its plans were read.
    pub async fn forget_plan(&self, provider: &str) -> Result<(), Refusal> {
        let _turn = self.turn("provider-credentials").await;
        let lease = self.opencode(Demand::Start).await.ok_or_else(not_running)?;
        self.ended_sign_ins().await?;
        let legacy = self.legacy_sign_ins().await?;
        let remove_old = legacy
            .as_ref()
            .map(|old| old.check(provider))
            .transpose()?
            .unwrap_or(false);
        // The HTTP listener can be ready before the provider plugins, especially
        // after idle shutdown. A missing provider then isn't a definitive 404.
        let until = tokio::time::Instant::now() + Duration::from_secs(3);
        let plan = loop {
            let plans = list(self, &lease, "api/integration").await?;
            if let Some(plan) = plans.into_iter().find(|plan| plan["id"] == provider) {
                if plan["metadata"]["source"] == "mcp" {
                    return Err(Refusal::new(
                        StatusCode::NOT_FOUND,
                        "This sign-in belongs to an MCP server. Disconnect it in MCP settings.",
                    ));
                }
                break Some(plan);
            }
            if tokio::time::Instant::now() >= until {
                if remove_old
                    && crate::legacy_sign_ins::OLDER_PROVIDERS
                        .iter()
                        .any(|&(id, _)| id == provider)
                {
                    break None;
                }
                return Err(Refusal::new(
                    StatusCode::NOT_FOUND,
                    "OpenCode couldn’t find this provider. Refresh Accounts and try again.",
                ));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        let ids = credential_ids(&lease, provider).await?;
        // A missing plugin may only be used to forget an older entry.
        // Conversely a live connection must have an identifiable v2 row.
        let reports_credential = plan.as_ref().is_some_and(|plan| {
            plan["connections"].as_array().is_some_and(|rows| {
                rows.iter().any(|row| row["type"] == "credential")
            })
        });
        if (plan.is_none() && !ids.is_empty()) || (ids.is_empty() && (!remove_old || reports_credential)) {
            return Err(unconfirmed());
        }
        if !ids.is_empty() {
            for id in ids {
                // Never forward a credential API error body. Even after a transport
                // failure the server may have applied the change. Verify below.
                let result = lease
                    .request(
                        Method::DELETE,
                        &format!("api/credential/{}", api::segment(&id)),
                    )
                    .timeout(api::WAIT)
                    .send()
                    .await;
                match result {
                    Err(_) => eprintln!("OpenCode didn’t answer a credential deletion request."),
                    Ok(reply) if !reply.status().is_success() => eprintln!(
                        "OpenCode credential deletion returned HTTP {}.",
                        reply.status().as_u16()
                    ),
                    Ok(_) => {}
                }
            }
            self.provider_credentials_changed().await;
            let remaining = credential_ids(&lease, provider).await.map_err(|_| {
                Refusal::new(
                    StatusCode::BAD_GATEWAY,
                    "OpenCode couldn’t confirm the disconnect. Check Accounts before trying again.",
                )
            })?;
            if !remaining.is_empty() {
                return Err(Refusal::new(
                    StatusCode::BAD_GATEWAY,
                    if remaining.len() == 1 {
                        "OpenCode didn't remove a sign-in. Try again.".into()
                    } else {
                        format!(
                            "OpenCode didn't remove {} sign-ins. Try again.",
                            remaining.len()
                        )
                    },
                ));
            }
        }
        if let Some(old) = legacy.filter(|_| remove_old) {
            old.remove(provider).await?;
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
            let bytes = answer.checked_body("GET", "kuvo/accounts/ended").await;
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
        let bytes = answer.checked_body("GET", "kuvo/accounts/ended").await;
        assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), json!({"providers":["openai"]}));
    }

    #[tokio::test]
    async fn ended_accounts_are_listed_with_opencode_stopped_and_the_model_picker_names_opencode() {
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
        let bytes = refused.checked_body("GET", "kuvo/models/offered").await;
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
