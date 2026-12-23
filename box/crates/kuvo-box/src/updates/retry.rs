//! A failed preparation is recorded against its signed target.

use std::io;

use http::StatusCode;
use kuvo_keeper::{fleet::Candidate, update_status};
use kuvo_peers::directory::{CannotUpdate, PreparedRelease, UpdateFacts};
use kuvo_protocol::routes::post_kuvo_update_retry as route;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::{files, home::Home};
use tokio::sync::{mpsc, oneshot};

use super::Check;

const RECORD: &str = "fleet-cannot.json";
/// The keeper's refusal of a release that didn't start here.
/// A failure as this computer keeps it: when, so it's tried again by itself.
#[derive(serde::Deserialize, serde::Serialize)]
struct Kept {
    #[serde(flatten)]
    failure: CannotUpdate,
    /// (Unix milliseconds; none from an earlier release: due at once.)
    #[serde(default)]
    at: i64,
}

pub(super) struct Failure;

impl Failure {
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
                refused: true,
            }));
        }
        Ok(kept(home)?
            .map(|kept| CannotUpdate {
                fixable: true,
                ..kept.failure
            })
            .filter(|failure| &failure.release == release))
    }
}

fn kept(home: &Home) -> io::Result<Option<Kept>> {
    Ok(files::read(&home.run().join(RECORD))?
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok()))
}

pub(super) fn register(routes: &mut Registry) {
    routes.register::<route::Spec, _, _>(Access::Any, move |_| async move {
        Err(Refusal::new(
            StatusCode::CONFLICT,
            "The keeper retries updates on its own.",
        ))
    });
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
                    Err(Refusal::new(
                        StatusCode::NOT_FOUND,
                        "No machine is waiting to finish updating by that name.",
                    ))
                }
            }
        },
    );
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
