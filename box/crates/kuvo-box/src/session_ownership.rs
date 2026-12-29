//! Adapt authenticated peer mail to the engine's own receipt and send handlers.

use std::{collections::{BTreeMap, BTreeSet}, time::Duration};

use http::StatusCode;
use kuvo_engine::{
    ComputerKey, DeviceAccess, Engine, LocalSessions, OwnedReply, OwnedRequest, OwnerScope,
    PeerReply, SessionOwner, SessionOwnership, Unanswered,
};
use kuvo_peers::ownership::{
    Admission, CustodyStatus, Error, Failed, Handle, IncomingRequests, PairingState, PeerOwner, Reply,
};
use kuvo_server::Refusal;
use serde_json::json;

pub(crate) struct OwnerPort(pub Handle);

fn refusal(error: Error) -> Refusal {
    let status = match error {
        Error::UnknownPeer => StatusCode::NOT_FOUND,
        Error::SetupChanged => StatusCode::CONFLICT,
        Error::Invalid => StatusCode::BAD_REQUEST,
        Error::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    };
    Refusal::new(status, error.to_string())
}

/// A request that got no answer, by whether it may have reached the other computer: any that
/// left here may be there, however it failed after.
fn unanswered(failed: Failed) -> Unanswered {
    match failed {
        Failed::Unsent(error) => Unanswered::Refused(refusal(error)),
        Failed::Unanswered(error) => Unanswered::Lost(refusal(error)),
        Failed::Custody(until) => Unanswered::Custody(until),
    }
}

fn owner(row: PeerOwner) -> SessionOwner {
    SessionOwner {
        key: row.key,
        name: row.name,
        local: row.local,
        reachable: row.reachable,
        features: row.features,
    }
}

impl SessionOwnership for OwnerPort {
    fn delivery_waiting(&self, newest: BTreeMap<ComputerKey, u64>) {
        self.0.delivery_waiting(newest);
    }
    fn delivery_away(&self, target: ComputerKey) -> bool {
        self.0.delivery_away(target)
    }
    fn delivery_pending(&self, pending: bool) {
        self.0.delivery_pending(pending);
    }
    fn changes(&self) -> Option<std::pin::Pin<Box<dyn futures_core::Stream<Item = ()> + Send>>> {
        Some(Box::pin(self.0.changes()))
    }
    fn read_excluded(&self) -> BTreeSet<String> {
        self.0.read_excluded()
    }
    fn scope(&self, session: &str, issuer: Option<ComputerKey>) -> Result<OwnerScope, Refusal> {
        let scope = self.0.scope(session, issuer).map_err(refusal)?;
        Ok(OwnerScope {
            setup: scope.setup,
            here: scope.here,
            owner: scope.owner.map(owner),
            receipt_issuer: scope.receipt_issuer,
            held: scope.held,
        })
    }

    fn members(&self) -> Vec<SessionOwner> {
        self.0.members().into_iter().map(owner).collect()
    }

    fn here(&self) -> Option<SessionOwner> {
        Some(owner(self.0.here()))
    }

    fn receipt_issuers(&self) -> BTreeMap<ComputerKey, ComputerKey> {
        self.0.receipt_issuers()
    }

    fn current_pairing(&self, key: &ComputerKey, pairing: &str) -> DeviceAccess {
        match self.0.current_pairing(key, pairing) {
            PairingState::Allowed => DeviceAccess::Allowed,
            PairingState::Revoked => DeviceAccess::Revoked,
            PairingState::Checking => DeviceAccess::Checking,
        }
    }

    fn hold(&self, target: ComputerKey, request: OwnedRequest, retry_before: Option<tokio::time::Instant>) -> PeerReply<'_> {
        Box::pin(async move {
            let request = serde_json::to_value(request).and_then(serde_json::from_value)
                .map_err(|_| refusal(Error::Invalid))?;
            Err(match self.0.hold_behind(target, &request, retry_before).await {
                CustodyStatus::Held(until) => Unanswered::Custody(until),
                CustodyStatus::Refused => Unanswered::Refused(refusal(Error::Unreachable)),
                CustodyStatus::Unknown => Unanswered::Lost(refusal(Error::Unreachable)),
            })
        })
    }
    fn resume_delivery(&self, target: ComputerKey, request: OwnedRequest, wait: Duration) -> PeerReply<'_> {
        Box::pin(async move {
            let request = serde_json::to_value(request).and_then(serde_json::from_value)
                .map_err(|_| refusal(Error::Invalid))?;
            let answer = self.0.resume_delivery(target, request, wait).await.map_err(unanswered)?;
            Ok(OwnedReply { status: answer.status, body: answer.body })
        })
    }

    fn request(&self, target: ComputerKey, request: OwnedRequest, wait: Duration) -> PeerReply<'_> {
        Box::pin(async move {
            let request = serde_json::to_value(request)
                .and_then(serde_json::from_value)
                .map_err(|_| refusal(Error::Invalid))?;
            let answer = self
                .0
                .request(target, request, wait)
                .await
                .map_err(unanswered)?;
            Ok(OwnedReply {
                status: answer.status,
                body: answer.body,
            })
        })
    }
}

pub(crate) async fn serve(
    handle: Handle,
    mut requests: IncomingRequests,
    engine: Engine,
    sessions: LocalSessions,
) {
    let mut active = tokio::task::JoinSet::new();
    loop {
        // Finishing unrelated requests must not cancel a take that is already
        // reading the relay's answer. Reap finished tasks between reads.
        while active.try_join_next().is_some() {}
        if active.len() >= 16 {
            active.join_next().await;
        }
        let Ok(incoming) = requests.recv().await else { break };
        let handle = handle.clone();
        let engine = engine.clone();
        let sessions = sessions.clone();
        let custody = incoming.is_custody();
        let job = async move {
            let refused = |status, message| Reply { status, body: json!({"message": message}) };
            let mut answer = match handle.admit(&incoming) {
                Ok(Admission::Allowed) => match serde_json::to_value(incoming.request()).and_then(serde_json::from_value) {
                    Ok(request) => {
                        let result = engine.answer_owner_request(&sessions, incoming.peer(), request).await;
                        Reply { status: result.status, body: result.body }
                    }
                    Err(_) => refused(400, "The owner request is invalid."),
                },
                Ok(Admission::OwnerChanged) => refused(409, "The conversation's owner changed. Check the conversation before sending again."),
                Ok(Admission::Revoked) => refused(403, "The submitting device no longer has access. Check the record before sending again."),
                Ok(Admission::Checking) => refused(503, "Checking the submitting device's access."),
                Ok(Admission::Listing) => refused(503, "This computer is still reading its conversations."),
                Err(_) => refused(409, "The accepted setup changed."),
            };
            // (The earlier Kuvo's receipt for a scoped submission names its digest.)
            if incoming.wants_digest()
                && let kuvo_peers::ownership::Action::Submit { draft } = &incoming.request().action
                && let Ok(submitter) = serde_json::to_value(&incoming.request().submitter)
                    .and_then(serde_json::from_value::<kuvo_engine::Submitter>)
            {
                answer.body["digest"] = kuvo_engine::submission_intent(
                    draft,
                    &submitter,
                    &kuvo_wire::keys::encode(&incoming.peer()),
                )
                .into();
            }
            let _ = handle.reply(&incoming, answer).await;
        };
        // Custody is one ordered lane. Don't take another held operation before this one settles.
        if custody { job.await; } else { active.spawn(job); }
    }
}
