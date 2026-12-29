//! Ownership facts and authenticated transport supplied by the peers runtime.

use std::{collections::{BTreeMap, BTreeSet}, future::Future, pin::Pin, sync::Arc, time::Duration};

use http::StatusCode;
use kuvo_server::{Caller, Pairing, Refusal, Transport};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub type ComputerKey = [u8; 32];
pub type PeerReply<'a> = Pin<Box<dyn Future<Output = Result<OwnedReply, Unanswered>> + Send + 'a>>;

/// A request to another computer that got no answer, by whether any of it can be there.
pub enum Unanswered {
    /// It never reached that computer (it wasn't sent, or the relay couldn't hand it on), or that
    /// computer refused it: nothing of it is there.
    Refused(Refusal),
    /// It went, and no answer came back: it may be there.
    Lost(Refusal),
    /// The relay durably accepted the operation, not the owner.
    Custody(tokio::time::Instant),
}

impl From<Refusal> for Unanswered {
    fn from(refusal: Refusal) -> Self {
        Self::Refused(refusal)
    }
}
pub type OwnershipChanges = Pin<Box<dyn futures_util::Stream<Item = ()> + Send>>;

#[derive(Clone)]
pub struct OwnerScope {
    pub setup: Option<String>,
    pub here: Option<ComputerKey>,
    pub owner: Option<SessionOwner>,
    pub receipt_issuer: Option<ComputerKey>,
    pub held: bool,
}

impl OwnerScope {
    pub(crate) fn owner_key(&self) -> Option<ComputerKey> {
        self.owner
            .as_ref()
            .and_then(|owner| owner.key)
            .or(self.here)
    }
}

#[derive(Clone)]
pub struct SessionOwner {
    pub key: Option<ComputerKey>,
    pub name: String,
    pub local: bool,
    pub reachable: bool,
    pub features: Vec<String>,
}

/// How a computer takes the messages held for its conversations, as its features say.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OwnerMail {
    /// Owner requests and replies, as on this release.
    Requests,
    /// The earlier Kuvo's scoped mail, which it answers with receipts.
    Scoped,
    /// Neither: it needs the update first.
    Neither,
}

/// What a computer on this release says of itself: it takes owner requests.
pub const OWNER_REQUESTS: &str = "data.owner-request";

impl OwnerMail {
    pub fn of(features: &[String]) -> Self {
        let has = |name: &str| features.iter().any(|each| each == name);
        // (One not heard from yet is taken as on this release; each computer on it from before
        // it said so says `data.library-change-copy`.)
        if features.is_empty() || has(OWNER_REQUESTS) || has("data.library-change-copy") {
            Self::Requests
        } else if has("typed.delivery") && has("data.queued-device-authority") {
            Self::Scoped
        } else {
            Self::Neither
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum DeviceAccess {
    Allowed,
    Revoked,
    Checking,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Submitter {
    Computer,
    Paired {
        #[serde(with = "text_key")]
        key: ComputerKey,
        pairing: String,
    },
    Ssh {
        #[serde(with = "text_key")]
        key: ComputerKey,
    },
}

impl Submitter {
    pub(crate) fn from_request(caller: &Caller) -> Result<Self, Refusal> {
        crate::typed::author(caller)?;
        crate::consent::current(caller, &tokio_util::sync::CancellationToken::new())?;
        Ok(match caller.pairing() {
            Some(pair) => Self::Paired {
                key: pair.key,
                pairing: pair.id.clone(),
            },
            None => Self::Computer,
        })
    }

    pub(crate) fn author_matches(&self, reader: &Self) -> bool {
        match (self, reader) {
            (Self::Paired { key, .. }, Self::Paired { key: other, .. }) => key == other,
            (left, right) => left == right,
        }
    }

    pub(crate) fn authorize(&self, authority: &dyn SessionOwnership) -> Result<(), Refusal> {
        if let Self::Paired { key, pairing } = self {
            return match authority.current_pairing(key, pairing) {
                DeviceAccess::Allowed => Ok(()),
                DeviceAccess::Revoked => Err(Refusal::new(
                    StatusCode::FORBIDDEN,
                    "The submitting device no longer has access. Check the record before sending again.",
                )),
                DeviceAccess::Checking => Err(Refusal::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Checking the submitting device's access.",
                )),
            };
        }
        Ok(())
    }

    pub(crate) fn caller(&self, authority: Arc<dyn SessionOwnership>, desktop: bool) -> Caller {
        if let Self::Paired { key, pairing } = self {
            let key = *key;
            let id = pairing.clone();
            return Caller::Paired {
                transport: Transport::Relay,
                pairing: Pairing::verified(
                    key,
                    pairing.clone(),
                    String::new(),
                    desktop,
                    move || authority.current_pairing(&key, &id) == DeviceAccess::Allowed,
                ),
            };
        }
        Caller::Local(Transport::Ssh { internal: true })
    }
}

#[derive(Clone, Deserialize, Serialize)]
pub struct OwnedRequest {
    pub setup: String,
    pub session: String,
    pub operation: String,
    pub submitter: Submitter,
    pub action: OwnerAction,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OwnerAction {
    Submit {
        draft: Value,
    },
    Outcome {
        #[serde(with = "text_key")]
        issuer: ComputerKey,
        query: Value,
    },
    Deliver {
        message: Value,
    },
}

pub struct OwnedReply {
    pub status: u16,
    pub body: Value,
}

pub trait SessionOwnership: Send + Sync {
    fn scope(&self, session: &str, issuer: Option<ComputerKey>) -> Result<OwnerScope, Refusal>;
    /// Relevant owner, reach, admission or grant changes. A port without a change source may
    /// retry a real outstanding delivery, but the resident supplies a native event stream.
    fn changes(&self) -> Option<OwnershipChanges> { None }
    /// The current ownership view's moving/departed local conversations, for a list projection.
    /// An actual mutation still checks the durable fence.
    fn read_excluded(&self) -> BTreeSet<String> { BTreeSet::new() }
    /// A durable remote outbox has work waiting; reconnect promptly until it drains.
    fn delivery_pending(&self, _pending: bool) {}
    /// An ordinary owner known to be away. The relay reports its return.
    fn delivery_away(&self, _target: ComputerKey) -> bool { false }
    /// Local publication number of the newest draft per computer, including drafts
    /// waiting behind an earlier message in the same conversation.
    fn delivery_waiting(&self, _newest: BTreeMap<ComputerKey, u64>) {}
    fn members(&self) -> Vec<SessionOwner> {
        Vec::new()
    }
    /// This computer as its setup knows it (on a Mac, its key and name are never in a file).
    fn here(&self) -> Option<SessionOwner> {
        None
    }
    fn receipt_issuers(&self) -> BTreeMap<ComputerKey, ComputerKey> {
        BTreeMap::new()
    }
    fn current_pairing(&self, key: &ComputerKey, pairing: &str) -> DeviceAccess;
    fn request(&self, target: ComputerKey, request: OwnedRequest, wait: Duration) -> PeerReply<'_>;
    /// The durable operation was already tried. Its owner may have
    /// answered while the sender was offline.
    fn resume_delivery(&self, target: ComputerKey, request: OwnedRequest, wait: Duration) -> PeerReply<'_> {
        self.request(target, request, wait)
    }
    /// Only hand off to the relay, never bypass an earlier held operation by sending direct.
    /// On a retry, recover the previous hold before the earlier operation expires.
    fn hold(&self, _target: ComputerKey, _request: OwnedRequest, _retry_before: Option<tokio::time::Instant>) -> PeerReply<'_> {
        Box::pin(async { Err(Unanswered::Refused(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "Custody unavailable."))) })
    }
}

impl crate::Engine {
    pub fn with_session_ownership(mut self, authority: Arc<dyn SessionOwnership>) -> Self {
        self.ownership = Some(authority);
        self
    }
}

/// A forwarded queue or wake-up change is answered by the same routes on its owner.
#[derive(Clone)]
pub struct OwnerWriteHere;

pub trait SessionWriteForward: Send + Sync {
    fn forward<'a>(
        &'a self,
        session: &'a str,
        request: &'a kuvo_server::DispatchRequest,
        dispatcher: kuvo_server::Dispatcher,
        owner_peer: bool,
    ) -> Pin<Box<dyn Future<Output = Result<Option<kuvo_server::Reply>, Refusal>> + Send + 'a>>;
}

impl crate::Engine {
    pub fn attach_session_writes(&self, forward: Arc<dyn SessionWriteForward>) {
        let _ = self.session_writes.set(forward);
    }

    pub async fn forward_session_write<R: kuvo_protocol::RouteSpec>(
        &self,
        session: &str,
        call: &kuvo_server::RouteCall<R::Body>,
    ) -> Result<Option<kuvo_server::RouteReply<R>>, Refusal> {
        let Some(port) = self.session_writes.get() else {
            return Ok(None);
        };
        port.forward(
            session,
            &call.request,
            call.dispatcher(),
            call.extension::<OwnerWriteHere>().is_some(),
        )
        .await
        .map(|reply| reply.map(kuvo_server::RouteReply::forwarded))
    }
}

pub(crate) mod text_key {
    use super::ComputerKey;
    use kuvo_wire::keys::{decode_exact, encode};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(key: &ComputerKey, output: S) -> Result<S::Ok, S::Error> {
        output.serialize_str(&encode(key))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(input: D) -> Result<ComputerKey, D::Error> {
        let text = String::deserialize(input)?;
        decode_exact(&text)
            .filter(|key| encode(key) == text)
            .ok_or_else(|| serde::de::Error::custom("Invalid computer key"))
    }
}
