//! A failed agent probe does not invalidate a previously seen sign-in.

use std::{future::Future, io, path::Path, time::Duration};

use futures_util::future::{BoxFuture, FutureExt, Shared};
use tokio::{sync::Mutex, time::Instant};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AccountStatus {
    pub installed: bool,
    pub signed_in: bool,
    pub label: Option<String>,
    pub identity: Option<String>,
    pub label_describes_method: bool,
    pub message: Option<String>,
    pub ended: bool,
    pub unchecked: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CheckFailure {
    TimedOut,
    Failed(String),
}

/// A missing file is a normal signed-out state. A file the agent is
/// rewriting, or one we can't read, says nothing about the login.
pub(crate) fn read_record<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some)
            .map_err(|_| io::Error::other("The agent’s sign-in couldn’t be read.")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl From<io::Error> for CheckFailure {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::TimedOut => Self::TimedOut,
            _ => Self::Failed(error.to_string()),
        }
    }
}

type Answer = Result<AccountStatus, CheckFailure>;
type Probe = Shared<BoxFuture<'static, Answer>>;

pub struct KnownAccount {
    keep: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    generation: u64,
    seen_signed_in: bool,
    serial: u64,
    active: Option<Probe>,
    known: Option<(Instant, AccountStatus)>,
    failure: Option<(Instant, CheckFailure)>,
}

impl KnownAccount {
    pub fn new(keep: Duration) -> Self {
        Self {
            keep,
            state: Mutex::new(State::default()),
        }
    }

    pub async fn read<F, Fut>(&self, fresh: bool, check: F) -> Answer
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Answer> + Send + 'static,
    {
        loop {
            let (generation, serial, probe) = {
                let mut state = self.state.lock().await;
                if !fresh
                    && state.failure.is_none()
                    && let Some((at, known)) = &state.known
                    && at.elapsed() < self.keep
                {
                    return Ok(known.clone());
                }
                if !fresh
                    && let Some((at, failure)) = &state.failure
                    && at.elapsed() < Duration::from_secs(30)
                {
                    return unchecked(state.known.as_ref(), failure);
                }
                if state.active.is_none() {
                    state.serial += 1;
                    // Bound the probe itself so every caller, including a
                    // prompt waiting for the same check, gets an answer.
                    let probe = tokio::time::timeout(Duration::from_secs(10), check());
                    state.active = Some(probe.map(|answer| answer.unwrap_or(Err(CheckFailure::TimedOut))).boxed().shared());
                }
                (
                    state.generation,
                    state.serial,
                    state.active.clone().expect("active probe"),
                )
            };
            let result = probe.await;
            let mut state = self.state.lock().await;
            if generation != state.generation {
                continue;
            }
            if serial == state.serial && state.active.take().is_some() {
                match &result {
                    Ok(account) => {
                        state.seen_signed_in |= account.signed_in && !account.unchecked;
                        state.known = Some((Instant::now(), account.clone()));
                        state.failure = None;
                    }
                    Err(failure) => state.failure = Some((Instant::now(), failure.clone())),
                }
            }
            return match result {
                Ok(account) => Ok(account),
                Err(failure) => unchecked(state.known.as_ref(), &failure),
            };
        }
    }

    pub async fn seen_signed_in(&self) -> bool {
        self.state.lock().await.seen_signed_in
    }

    /// A current reading, without starting an agent probe. Help uses this
    /// rather than waking a program merely to explain where its sign-in lives.
    pub async fn current(&self) -> Option<AccountStatus> {
        let state = self.state.lock().await;
        let (at, known) = state.known.as_ref()?;
        (state.failure.is_none() && at.elapsed() < self.keep && !known.unchecked)
            .then(|| known.clone())
    }

    /// For a last-seen label only. A credential change clears this along with
    /// the current reading, while a slow refresh leaves the identity intact.
    pub(crate) async fn last_sign_in(&self) -> Option<AccountStatus> {
        let state = self.state.lock().await;
        let (_, known) = state.known.as_ref()?;
        (known.signed_in && !known.unchecked && !known.ended).then(|| known.clone())
    }

    /// Keep the last answer while asking again after a program update.
    pub async fn stale(&self) {
        let mut state = self.state.lock().await;
        if let Some((at, _)) = &mut state.known {
            *at -= self.keep;
        }
    }

    /// A sign-in change invalidates any probe started with the old credential.
    pub async fn reset(&self) {
        let mut state = self.state.lock().await;
        *state = State {
            generation: state.generation + 1,
            seen_signed_in: state.seen_signed_in,
            ..State::default()
        };
    }
}

fn unchecked(known: Option<&(Instant, AccountStatus)>, failure: &CheckFailure) -> Answer {
    if let Some((_, account)) = known {
        return Ok(AccountStatus {
            unchecked: true,
            ..account.clone()
        });
    }
    if *failure == CheckFailure::TimedOut {
        return Ok(AccountStatus {
            installed: true,
            signed_in: true,
            unchecked: true,
            label: None,
            identity: None,
            label_describes_method: false,
            message: None,
            ended: false,
        });
    }
    Err(failure.clone())
}
