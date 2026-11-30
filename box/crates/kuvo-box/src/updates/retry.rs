//! A failed preparation is recorded against its signed target.

use std::io;

use http::StatusCode;
use kuvo_keeper::{
    fleet::{self, Candidate},
    update_status,
};
use kuvo_peers::directory::{CannotUpdate, PreparedRelease, UpdateFacts};
use kuvo_protocol::routes::post_kuvo_update_retry as route;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::{files, home::Home};
use tokio::sync::{mpsc, oneshot};

use super::{Check, Fleet};

pub(super) type Request = route::Request;
pub(super) type Answer = route::Status202;
const RECORD: &str = "fleet-cannot.json";
/// The keeper's refusal of a release that didn't start here.
const REFUSAL: &str = "update-cannot";
/// How long a failure waits before it's tried again by itself. A trial's waits longer: trying
/// it restarts the computer's box.
const PREPARE_WAIT: i64 = 15 * 60_000;
const TRIAL_WAIT: i64 = 60 * 60_000;

/// A failure as this computer keeps it: when, so it's tried again by itself.
#[derive(serde::Deserialize, serde::Serialize)]
struct Kept {
    #[serde(flatten)]
    failure: CannotUpdate,
    /// (Unix milliseconds; none from an earlier release: due at once.)
    #[serde(default)]
    at: i64,
}

pub(super) struct Failure {
    pub(super) record: CannotUpdate,
    attempted: bool,
    /// The release's files were held by another step (the keeper's repair, say): it waits.
    pub(super) busy: bool,
}

impl Failure {
    pub(super) fn download(release: PreparedRelease, error: io::Error) -> Self {
        Self::new(release, error, true, false)
    }

    pub(super) fn prepare(release: PreparedRelease, error: io::Error) -> Self {
        let busy = error.kind() == io::ErrorKind::WouldBlock;
        Self {
            busy,
            ..Self::new(release, error, true, true)
        }
    }

    pub(super) fn bad_archive(release: PreparedRelease) -> Self {
        Self::new(
            release,
            io::Error::other("The release's files aren't what it says."),
            true,
            false,
        )
    }

    /// (Every failure can be tried again: by itself once it has waited, or with Try Again.)
    fn new(release: PreparedRelease, error: io::Error, fixable: bool, attempted: bool) -> Self {
        let reason = kuvo_keeper::fleet::release_error_message(&error)
            .chars()
            .take(300)
            .collect();
        Self {
            record: CannotUpdate {
                release,
                reason,
                fixable,
            },
            attempted,
            busy: false,
        }
    }

    pub(super) fn save(&self, home: &Home, now: i64) -> io::Result<()> {
        let kept = Kept {
            failure: self.record.clone(),
            at: now,
        };
        files::write_secret(&home.run().join(RECORD), &serde_json::to_vec(&kept)?)
    }

    pub(super) fn outcome(self) -> update_status::Outcome {
        update_status::Outcome::Failed {
            version: self.attempted.then_some(self.record.release.version),
            message: self.record.reason,
        }
    }

    pub(super) fn for_release(
        home: &Home,
        release: &PreparedRelease,
    ) -> io::Result<Option<CannotUpdate>> {
        if let Some(reason) = update_status::trial_failure(home, &release.version, &release.sha256)
        {
            return Ok(Some(CannotUpdate {
                release: release.clone(),
                reason,
                fixable: true,
            }));
        }
        Ok(kept(home)?.map(|kept| CannotUpdate {
            fixable: true,
            ..kept.failure
        })
        .filter(|failure| &failure.release == release))
    }

    /// The release's failure forgotten once it has waited, so it's tried again: whether it was.
    pub(super) fn forget_when_due(
        home: &Home,
        release: &PreparedRelease,
        now: i64,
    ) -> io::Result<bool> {
        let trial = update_status::trial_failed_at(home, &release.version, &release.sha256)
            .map(|at| i64::try_from(at).unwrap_or(i64::MAX).saturating_add(TRIAL_WAIT));
        let prepared = kept(home)?
            .filter(|kept| &kept.failure.release == release)
            .map(|kept| kept.at.saturating_add(PREPARE_WAIT));
        match trial.or(prepared) {
            Some(due) if now >= due => Self::forget(home).map(|()| true),
            _ => Ok(false),
        }
    }

    /// Both records gone: the preparation's and the keeper's refusal of its trial.
    pub(super) fn forget(home: &Home) -> io::Result<()> {
        files::remove_file_synced(&home.run().join(RECORD))?;
        files::remove_file_synced(&home.run().join(REFUSAL))
    }
}

fn kept(home: &Home) -> io::Result<Option<Kept>> {
    Ok(files::read(&home.run().join(RECORD))?
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok()))
}

pub(super) fn register(routes: &mut Registry, checks: Option<mpsc::Sender<Check>>) {
    let off = || {
        Refusal::new(
            StatusCode::CONFLICT,
            "This computer has no update to retry.",
        )
    };
    routes.register_decoded::<route::Spec, _, _, _>(
        Access::Any,
        |body| {
            serde_json::from_slice::<Request>(body)
                .ok()
                .filter(|given| {
                    given.key.as_ref().is_none_or(|key| {
                        key.len() == 43 && kuvo_wire::keys::decode_exact::<32>(key).is_some()
                    })
                })
                .ok_or_else(|| {
                    Refusal::new(StatusCode::BAD_REQUEST, "Send the setup’s target version.")
                })
        },
        move |call| {
            let checks = checks.clone();
            async move {
                let checks = checks.ok_or_else(off)?;
                let (answer, reply) = oneshot::channel();
                checks
                    .try_send(Check::Retry(call.body, answer))
                    .map_err(|_| {
                        Refusal::new(StatusCode::CONFLICT, "A retry is already scheduled.")
                    })?;
                Ok(RouteReply::json::<202>(reply.await.map_err(|_| off())??))
            }
        },
    );
}

/// Try Again on a machine still joining (`kuvo/computers/joining/retry`): its next try at once.
pub(super) fn register_joining(routes: &mut Registry, checks: Option<mpsc::Sender<Check>>) {
    use kuvo_protocol::routes::post_kuvo_computers_joining_retry as joining;
    routes.register_decoded::<joining::Spec, _, _, _>(
        Access::DesktopOrPaired,
        |body| {
            serde_json::from_slice::<joining::Request>(body)
                .ok()
                .filter(|given| !given.id.is_empty() && given.id.len() <= 300)
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Send the machine’s id."))
        },
        move |call| {
            let checks = checks.clone();
            async move {
                let busy = || Refusal::new(StatusCode::CONFLICT, "Its try is already starting.");
                let checks = checks.ok_or_else(busy)?;
                let (answer, reply) = oneshot::channel();
                checks
                    .try_send(Check::JoiningRetry(call.body.id, answer))
                    .map_err(|_| busy())?;
                if reply.await.map_err(|_| busy())? {
                    Ok(RouteReply::json::<202>(joining::Status202 {}))
                } else {
                    Err(Refusal::new(StatusCode::NOT_FOUND, "No machine is waiting to finish updating by that name."))
                }
            }
        },
    );
}

fn changed() -> Refusal {
    Refusal::new(StatusCode::CONFLICT, "The setup’s target version changed.")
}

fn file_error(error: io::Error) -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        format!("Couldn’t schedule the retry: {error}"),
    )
}

pub(super) fn signed_failure<'a>(
    facts: &'a UpdateFacts,
    candidate: &Candidate,
) -> Option<&'a CannotUpdate> {
    facts.cannot.as_ref().filter(|failure| {
        failure.release.version == candidate.version()
            && facts.switching.as_ref() != Some(&failure.release)
            && candidate.newer_than(facts.kuvo.as_deref())
            && facts
                .release_target
                .as_deref()
                .is_some_and(|target| candidate.matches_pack(target, &failure.release.sha256))
    })
}

impl Fleet {
    pub(super) async fn retry(&mut self, given: Request) -> Result<Answer, Refusal> {
        let reader = self.peers.reader();
        let view = reader.view();
        let digest = given.target_sha256.as_deref();
        let Some(key) = given
            .key
            .as_deref()
            .and_then(kuvo_wire::keys::decode_exact::<32>)
            .filter(|key| view.roster.here != Some(*key))
        else {
            return self.retry_local(&given.target, digest);
        };
        let peer = view.roster.member(&key).ok_or_else(|| {
            Refusal::new(StatusCode::NOT_FOUND, "That isn’t one of your computers.")
        })?;
        let (_, candidate) = self.retry_target(&given.target)?;
        let (away, facts) = view.peer_updates(&key, reader.now());
        let failure = signed_failure(&facts, &candidate)
            .filter(|failure| !away && failure.fixable)
            .ok_or_else(|| {
                Refusal::new(
                    StatusCode::CONFLICT,
                    format!("{} has no update to retry.", peer.name),
                )
            })?;
        if digest.is_some_and(|hash| hash != failure.release.sha256) {
            return Err(changed());
        }
        let unavailable = || {
            Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "{} can’t be reached right now. Try again once it’s connected.",
                    peer.name
                ),
            )
        };
        let (mail, host) = self
            .mail
            .as_ref()
            .zip(peer.host())
            .ok_or_else(unavailable)?;
        mail.request_retry(&host, &failure.release)
            .await
            .map_err(|_| unavailable())?;
        Ok(failure.row(facts.kuvo.clone(), facts.installed_sha256.clone(), false))
    }

    pub(super) fn retry_local(
        &mut self,
        version: &str,
        digest: Option<&str>,
    ) -> Result<Answer, Refusal> {
        let (current, candidate) = self.retry_target(version)?;
        if !candidate.newer_than(current.as_deref()) {
            return Err(changed());
        }
        let target = candidate.local().map_err(file_error)?;
        if digest.is_some_and(|hash| hash != target.sha256) {
            return Err(changed());
        }
        let selected = target.target().map_err(file_error)?;
        let on_trial = fleet::trial_release(&self.home)
            .map_err(file_error)?
            .as_ref()
            == Some(&selected);
        let prepared = PreparedRelease {
            version: target.version,
            sha256: target.sha256,
        };
        let failure = Failure::for_release(&self.home, &prepared)
            .map_err(file_error)?
            .filter(|_| !on_trial)
            .ok_or_else(|| {
                Refusal::new(
                    StatusCode::CONFLICT,
                    "This computer has no update to retry.",
                )
            })?;
        let answer = failure.row(current, None, false);
        Failure::forget(&self.home).map_err(file_error)?;
        self.attempted = None;
        Ok(answer)
    }

    fn retry_target(&self, version: &str) -> Result<(Option<String>, Candidate), Refusal> {
        let (current, running) = fleet::installed(&self.home).map_err(file_error)?;
        let candidate = Candidate::kept(&self.home, &self.key)
            .filter(|candidate| {
                candidate.newer_than(current.as_deref())
                    || Some(candidate.version()) == current.as_deref()
            })
            .or_else(|| {
                let envelope = fleet::installed_envelope(&self.home, &running?)?;
                Candidate::verify(envelope, &self.key).ok()
            })
            .filter(|candidate| candidate.version() == version)
            .ok_or_else(changed)?;
        Ok((current, candidate))
    }
}
