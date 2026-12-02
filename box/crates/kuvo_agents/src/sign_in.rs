//! Sign-in attempts are scoped to the initiating provider and live in the resident.

pub mod command;
pub(crate) mod outside;

use std::{collections::HashMap, io, sync::Arc, time::Duration};

use serde::Serialize;
use tokio::{sync::{Notify, OnceCell}, time::Instant};
use tokio_util::sync::CancellationToken;

use crate::{accounts::Provider, runtime::AdapterCall};

const LIFETIME: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Auto,
    Code,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub url: String,
    pub instructions: String,
    pub mode: Mode,
    pub accepts_code: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user_code: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum Status {
    Pending {
        #[serde(flatten)]
        page: Page,
    },
    Complete,
    Failed {
        message: String,
    },
    Expired,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub remote: bool,
    pub browser_return: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Started {
    #[serde(rename = "attemptID")]
    pub id: String,
    #[serde(flatten)]
    pub page: Page,
    pub time: Time,
}

#[derive(Serialize)]
pub struct Time {
    pub created: u64,
    pub expires: u64,
}

impl Time {
    pub(crate) fn now() -> Self {
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        Self {
            created,
            expires: created.saturating_add(LIFETIME.as_millis() as u64),
        }
    }
}

pub trait Attempt: Send + Sync {
    /// A page may arrive after the program has been downloaded and launched.
    fn status(&self) -> Status;
    /// Finish without a client having to poll. Native adapters notify when their attempt ends.
    fn terminal(&self) -> AdapterCall<'_, Status> {
        Box::pin(std::future::pending())
    }
    fn submit_code(&self, code: String) -> AdapterCall<'_, ()>;
    fn cancel(&self);
}

/// Wait for a status stored under a lock, without missing a notification
/// between the read and parking the future.
pub(crate) async fn wait_for_terminal(changed: &Notify, status: impl Fn() -> Status) -> io::Result<Status> {
    loop {
        let wake = changed.notified();
        tokio::pin!(wake);
        wake.as_mut().enable();
        let now = status();
        if !matches!(now, Status::Pending { .. }) {
            return Ok(now);
        }
        wake.await;
    }
}

/// Status requests and the resident's completion watcher share one processing gate.
#[derive(Clone, Default)]
pub(crate) struct Completion {
    pub(crate) stop: CancellationToken,
    pub(crate) processed: Arc<OnceCell<()>>,
}

struct Pending {
    provider: Provider,
    method: Method,
    deadline: Instant,
    attempt: Arc<dyn Attempt>,
    completion: Completion,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.completion.stop.cancel();
    }
}

#[derive(Default)]
pub struct SignIns {
    attempts: HashMap<String, Pending>,
}

impl SignIns {
    pub fn track(
        &mut self,
        provider: Provider,
        attempt: Arc<dyn Attempt>,
        now: Instant,
        method: Method,
    ) -> io::Result<String> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(io::Error::other)?;
        let id = format!("att_{}", hex::encode(random));
        signed_in(&provider, kuvo_telemetry::catalog::SignInStep::Started, Some(method));
        self.attempts.insert(
            id.clone(),
            Pending {
                provider,
                method,
                deadline: now + LIFETIME,
                attempt,
                completion: Completion::default(),
            },
        );
        Ok(id)
    }

    pub(crate) fn completion(&self, provider: &Provider, id: &str) -> Option<Completion> {
        self.attempts.get(id).filter(|entry| entry.provider == *provider).map(|entry| entry.completion.clone())
    }

    pub fn waiting(&self, now: Instant) -> bool {
        self.attempts.values().any(|entry| {
            now < entry.deadline && matches!(entry.attempt.status(), Status::Pending { .. })
        })
    }

    pub fn status(&mut self, provider: &Provider, id: &str, now: Instant) -> Option<Status> {
        let entry = self
            .attempts
            .get(id)
            .filter(|entry| entry.provider == *provider)?;
        let method = entry.method;
        if now >= entry.deadline {
            self.cancel(provider, id);
            signed_in(provider, kuvo_telemetry::catalog::SignInStep::Failed, Some(method));
            return Some(Status::Expired);
        }
        let status = entry.attempt.status();
        if !matches!(status, Status::Pending { .. }) {
            self.attempts.remove(id);
            let step = match status {
                Status::Complete => kuvo_telemetry::catalog::SignInStep::Succeeded,
                _ => kuvo_telemetry::catalog::SignInStep::Failed,
            };
            signed_in(provider, step, Some(method));
        }
        Some(status)
    }

    /// Clone the adapter handle before awaiting the code submission so the
    /// resident can still answer status and cancellation requests.
    pub fn for_code(
        &self,
        provider: &Provider,
        id: &str,
        now: Instant,
    ) -> io::Result<Arc<dyn Attempt>> {
        let entry = self
            .attempts
            .get(id)
            .filter(|entry| entry.provider == *provider && now < entry.deadline)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "That sign-in is over. Start it again.",
                )
            })?;
        if let Status::Pending { page } = entry.attempt.status()
            && (page.mode == Mode::Code || page.accepts_code)
        {
            return Ok(entry.attempt.clone());
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "This sign-in finishes in the browser.",
        ))
    }

    pub fn cancel(&mut self, provider: &Provider, id: &str) -> bool {
        if self
            .attempts
            .get(id)
            .is_some_and(|entry| entry.provider == *provider)
            && let Some(entry) = self.attempts.remove(id)
        {
            entry.attempt.cancel();
            return true;
        }
        false
    }

    pub fn expire(&mut self, now: Instant) {
        self.attempts.retain(|_, entry| {
            if now < entry.deadline + Duration::from_secs(60) {
                return true;
            }
            entry.attempt.cancel();
            false
        });
    }

    pub fn next_expiry(&self) -> Option<Instant> {
        self.attempts.values().map(|entry| entry.deadline + Duration::from_secs(60)).min()
    }
}

impl Drop for SignIns {
    fn drop(&mut self) {
        for entry in self.attempts.values() {
            entry.attempt.cancel();
        }
    }
}

/// How a sign-in went, as analytics count it: the way, and whether it's a plan or a key.
#[derive(Clone, Copy, Debug)]
pub struct Method {
    pub kind: kuvo_telemetry::catalog::SignInMethod,
    pub plan: kuvo_telemetry::catalog::Plan,
}

/// A sign-in method its agent names for paying by key (Claude Code's `console`, say), else a plan.
pub(crate) fn plan_of(method: &str) -> kuvo_telemetry::catalog::Plan {
    let method = method.to_ascii_lowercase();
    if ["console", "api", "key"].iter().any(|word| method.contains(word)) {
        kuvo_telemetry::catalog::Plan::ApiKey
    } else {
        kuvo_telemetry::catalog::Plan::Subscription
    }
}

/// A step of signing an agent in or out: the agent, the step and how, never the account.
pub(crate) fn signed_in(provider: &Provider, step: kuvo_telemetry::catalog::SignInStep, method: Option<Method>) {
    kuvo_telemetry::record(kuvo_telemetry::catalog::AgentSignIn {
        agent: kuvo_telemetry::classify::agent(provider.kind.name()),
        step: Some(step),
        method: method.map(|method| method.kind),
        plan: method.map(|method| method.plan),
    });
}
