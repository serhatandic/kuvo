//! Private to this computer. A draft and its retry key survive closing the sheet or restarting.
//! Only an explicit send reaches the account service. No account or analytics identifier is used.
use kuvo_peers::setup_lists::Reader;
use kuvo_protocol::{
    feedback::{Draft, Environment, Outcome, State},
    routes::{get_kuvo_feedback, post_kuvo_feedback},
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_services::proposals::Later;
use kuvo_store::{files, home::Home};
use kuvo_work::work::ReportPort;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Deserialize, Serialize)]
struct Local {
    format: u8,
    install: String,
    key: String,
    last_sent: Option<String>,
    draft: Draft,
}

fn random() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| io::Error::other("Feedback ID unavailable"))?;
    Ok(format!("{:032x}", u128::from_le_bytes(bytes)))
}

struct Form {
    path: PathBuf,
    /// None while this computer's version can't be read.
    environment: Option<Environment>,
    endpoint: Option<(reqwest::Client, reqwest::Url)>,
}

impl Form {
    fn read(&self) -> io::Result<Local> {
        Ok(match files::read_json::<Local>(&self.path)? {
            Some(local) if local.format == 1 => local,
            Some(_) => return Err(io::Error::other("Newer feedback format")),
            None => Local {
                format: 1,
                install: random()?,
                key: random()?,
                last_sent: None,
                draft: Draft::default(),
            },
        })
    }

    async fn keep(&self, local: &Local) -> io::Result<()> {
        let path = self.path.clone();
        let bytes = serde_json::to_vec(local)?;
        tokio::task::spawn_blocking(move || files::write_secret(&path, &bytes))
            .await
            .map_err(io::Error::other)?
    }

    async fn submit(&self, mut draft: Draft, send: bool, attempt: Option<String>) -> io::Result<Outcome> {
        let mut local = self.read()?;
        let outcome = |state| Outcome {
            state,
            retry_after_seconds: None,
        };
        // The desktop may have lost the reply after this computer cleared the draft.
        if send && attempt.is_some() && local.last_sent == attempt {
            return Ok(outcome(State::Sent));
        }
        // What runs here now, whatever ran as it was written. (None where an app from before
        // 0.8.0-beta.105 was told to leave them out.)
        if draft.environment.is_some() {
            draft.environment.clone_from(&self.environment);
        }
        if draft != local.draft {
            // The same words are the same message, also once Kuvo has updated between two tries.
            if (&draft.message, &draft.reply_email) != (&local.draft.message, &local.draft.reply_email) {
                local.key = random()?;
            }
            local.draft = draft;
            self.keep(&local).await?;
        }
        if !send {
            return Ok(outcome(State::Saved));
        }
        if !local.draft.valid() {
            return Ok(outcome(State::Invalid));
        }
        let Some((client, url)) = &self.endpoint else {
            return Ok(outcome(State::Unavailable));
        };
        let sent = post(client, url, &local.install, &local.key, &local.draft).await;
        if sent.state == State::Sent {
            local.draft = Draft::default();
            local.last_sent = attempt;
            self.keep(&local).await?;
        }
        Ok(sent)
    }

    /// Sends a report the person said yes to on its card. Their own draft stays as it is.
    async fn report(&self, report: Draft, key: String) -> io::Result<Outcome> {
        let local = self.read()?;
        if !self.path.exists() {
            self.keep(&local).await?;
        }
        Ok(match &self.endpoint {
            Some((client, url)) => post(client, url, &local.install, &key, &report).await,
            None => Outcome { state: State::Unavailable, retry_after_seconds: None },
        })
    }
}

/// One message to the Kuvo team. The same `key` again is the same message.
async fn post(client: &reqwest::Client, url: &reqwest::Url, install: &str, key: &str, draft: &Draft) -> Outcome {
    let outcome = |state| Outcome { state, retry_after_seconds: None };
    let response = client
        .post(url.clone())
        .header("Kuvo-Feedback-Install", install)
        .header("Idempotency-Key", key)
        .json(draft)
        .send()
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error) if error.is_connect() => {
            use std::error::Error;
            let mut cause = error.source();
            while let Some(source) = cause {
                if let Some(err) = source.downcast_ref::<io::Error>()
                    && matches!(err.kind(), io::ErrorKind::NetworkUnreachable | io::ErrorKind::HostUnreachable)
                {
                    return outcome(State::Offline);
                }
                cause = source.source();
            }
            return outcome(State::Unavailable);
        }
        Err(_) => return outcome(State::Uncertain),
    };
    match response.status().as_u16() {
        202 => {
            let accepted = response.json::<serde_json::Value>().await.ok().is_some_and(|body| body["accepted"] == true);
            outcome(if accepted { State::Sent } else { State::Uncertain })
        }
        400 | 413 => outcome(State::Invalid),
        429 => Outcome {
            state: State::Limited,
            retry_after_seconds: response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok()?.parse().ok()),
        },
        _ => outcome(State::Unavailable),
    }
}

/// The way agents' reports go, once the person says yes.
struct Reports {
    form: Arc<dyn Fn() -> Form + Send + Sync>,
    writes: Arc<tokio::sync::Mutex<()>>,
}

impl ReportPort for Reports {
    fn environment(&self) -> Environment {
        (self.form)().environment.unwrap_or_else(|| Environment { version: "dev".into(), os: os().into() })
    }

    fn send(&self, report: Draft, key: String) -> Later<'_, io::Result<Outcome>> {
        Box::pin(async move {
            let _guard = self.writes.lock().await;
            (self.form)().report(report, key).await
        })
    }
}

fn os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macOS",
        "windows" => "Windows",
        _ => "Linux",
    }
}

fn internal(_: impl std::fmt::Display) -> Refusal {
    Refusal::new(http::StatusCode::INTERNAL_SERVER_ERROR, "Couldn’t access the feedback draft.")
}

pub(super) fn register(
    home: &Path,
    peers: Reader,
    account: &super::account_plans::Account,
    work: &kuvo_work::work::Work,
    routes: &mut Registry,
) -> io::Result<()> {
    let home = Home::new(home.to_owned())?;
    let path = home.run().join("feedback").join("local.json");
    let endpoint = account.feedback_endpoint();
    let form = Arc::new(move || Form {
        path: path.clone(),
        endpoint: endpoint.clone(),
        environment: peers
            .view()
            .running_version()
            .map(str::to_owned)
            .or_else(|| Some(kuvo_keeper::update_status::version(&home).ok()?.unwrap_or_else(|| "dev".into())))
            .map(|version| Environment { version, os: os().into() }),
    });
    let read = form.clone();
    routes.register::<get_kuvo_feedback::Spec, _, _>(Access::LocalApp, move |_| {
        let form = read();
        async move {
            let draft = form.read().map_err(internal)?.draft;
            let mut answer = json!({"draft": draft});
            if let Some(Environment { version, os }) = form.environment {
                answer["version"] = json!(version);
                answer["os"] = json!(os);
            }
            serde_json::from_value(answer)
                .map(RouteReply::json::<200>)
                .map_err(internal)
        }
    });
    let writes = Arc::new(tokio::sync::Mutex::new(()));
    work.propose_reports(Arc::new(Reports { form: form.clone(), writes: writes.clone() }));
    routes.register::<post_kuvo_feedback::Spec, _, _>(Access::LocalApp, move |call| {
        let form = form.clone();
        let writes = writes.clone();
        async move {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Input {
                send: bool,
                attempt: Option<String>,
                draft: Draft,
            }
            let input: Input = serde_json::from_slice(&call.request.body)
                .map_err(|_| Refusal::new(http::StatusCode::BAD_REQUEST, "Invalid feedback."))?;
            if input
                .attempt
                .as_ref()
                .is_some_and(|id| id.is_empty() || id.len() > 128 || !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
            {
                return Err(Refusal::new(http::StatusCode::BAD_REQUEST, "Invalid attempt."));
            }
            // Keep the write ordered through a disconnect, including the clear after acceptance.
            let guard = writes.lock_owned().await;
            let result = tokio::spawn(async move {
                let _guard = guard;
                form().submit(input.draft, input.send, input.attempt).await
            })
            .await
            .map_err(internal)?
            .map_err(internal)?;
            serde_json::from_value(json!(result))
                .map(RouteReply::json::<200>)
                .map_err(internal)
        }
    });
    Ok(())
}
