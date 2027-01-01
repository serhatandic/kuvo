use std::time::Duration;

use kuvo_wire::keys::{decode_exact, encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{sync::oneshot, time::Instant};

use super::{Owner, Response, replication::{AuthoritySendError, Tip}};
use crate::{
    Error, edits,
    lease::Action,
    model::{Role, safe_token},
    random,
};

pub(super) enum HandoverReply {
    Local(oneshot::Sender<Result<Response, Error>>),
    Member { key: String, request: String },
}

pub(super) struct Handover {
    /// Whose answer it waits for.
    target: String,
    /// Which computer is to lead.
    primary: String,
    epoch: u64,
    token: String,
    expires: Instant,
    submitter: edits::Submitter,
    /// Then the new main unlinks the old one, wiping it when true.
    unlink: Option<bool>,
    reply: HandoverReply,
}

impl Owner {
    pub(super) async fn receive_authority(
        &mut self,
        from: &str,
        value: &Value,
        received: tokio::time::Instant,
    ) -> Result<(), Error> {
        let setup = self.link.setup()?;
        if value.get("id").and_then(Value::as_str) != Some(&setup.position.id) {
            return Ok(());
        }
        let epoch = value.get("epoch").and_then(Value::as_u64);
        match value.get("kind").and_then(Value::as_str) {
            Some("available" | "relay-leadership") if setup.role == Role::Primary => {
                if let Some(peer) = self.host(from) {
                    let tip = epoch != Some(setup.position.epoch)
                        || value.get("wantsTip") == Some(&Value::Bool(true));
                    self.note_marketplace_reader(peer.key, value);
                    self.publish_to(peer.clone(), tip.then_some(Tip::Requested), self.link.marketplace_peer_sequence(value)).await?;
                    if value["skillFiles"] != true {
                        self.publish_inline(&peer, value).await?;
                    }
                }
            }
            Some("lease-changed")
                if setup.position.primary == from
                    || self
                        .lease
                        .seen
                        .as_ref()
                        .is_some_and(|seen| seen.holder == from) =>
            {
                let from_main = setup.role == Role::Member && setup.position.primary == from
                    && epoch == Some(setup.position.epoch);
                match value["usage"].as_u64() {
                    Some(at) => self.told_usage(from, epoch, Some(at)),
                    None => self.usage_told_by_silence(from),
                }
                let term = value["term"].as_u64().unwrap_or_default();
                let expires = value["expires"].as_u64().unwrap_or_default();
                if !self.lease.news(term, expires) {
                    return Ok(());
                }
                // The main's own word that it's still there puts off this member's next question
                // to the relay, and does all else that came with it. One already due is asked.
                let follows = from_main && self.next.is_none_or(|at| at > Instant::now());
                match follows.then(|| self.lease.vouch(&self.link, term, expires, received.elapsed())).flatten() {
                    Some(lease) => {
                        // (An earlier Kuvo doesn't say which library it has: it's asked each time.)
                        if value["marketplaceSequence"].as_u64() != Some(self.link.marketplace_reported()) {
                            self.say_available(false).await;
                        }
                        Box::pin(self.tick_with(Some(lease))).await?;
                    }
                    None => {
                        self.lease.ask_anew();
                        self.next = Some(Instant::now());
                    }
                }
            }
            Some("device-save") => self.receive_device_change(from, value).await?,
            Some("device-saved") => self.receive_device_result(from, value)?,
            Some("queue-label-save") => self.receive_queue_labels_save(from, value).await?,
            Some("queue-label-saved") => self.receive_queue_labels_saved(from, value)?,
            Some("model-star") => self.receive_model_star(from, value).await?,
            Some("model-star-saved") => self.receive_model_stars(from, value)?,
            Some("model-stars-copy") => self.receive_model_star_copy(from, value).await?,
            Some("handover-request")
                if setup.role == Role::Primary && epoch == Some(setup.position.epoch) =>
            {
                let request = value
                    .get("token")
                    .and_then(Value::as_str)
                    .filter(|id| safe_token(id, 22, 22));
                let target = value
                    .get("primary")
                    .and_then(Value::as_str)
                    .filter(|key| decode_exact::<32>(key).is_some());
                let submitter = value
                    .get("submitter")
                    .and_then(|value| serde_json::from_value(value.clone()).ok());
                if let (Some(request), Some(target), Some(submitter)) = (request, target, submitter)
                {
                    self.begin_handover(
                        target.into(),
                        epoch,
                        submitter,
                        unlink_of(value),
                        HandoverReply::Member {
                            key: from.into(),
                            request: request.into(),
                        },
                    )
                    .await;
                }
            }
            // (By now this computer may lead itself, as it was asked to.)
            Some("handover-reply") => {
                if self.forwarded_handover.as_ref().is_some_and(|pending| {
                    pending.target == from
                        && value.get("token").and_then(Value::as_str) == Some(&pending.token)
                        && value.get("proposedEpoch").and_then(Value::as_u64) == Some(pending.epoch)
                }) && let Some(pending) = self.forwarded_handover.take()
                {
                    let status = value
                        .get("status")
                        .and_then(Value::as_u64)
                        .and_then(|status| u16::try_from(status).ok());
                    let response = match status {
                        Some(status @ (200 | 202 | 403 | 404 | 409 | 503)) => Ok(Response {
                            status,
                            value: value["value"].clone(),
                        }),
                        _ => Err(Error::Conflict),
                    };
                    self.answer_handover(pending.reply, pending.epoch, response)
                        .await;
                }
            }
            Some("handover-ready")
                if setup.role == Role::Member
                    && setup.position.primary == from
                    && epoch == Some(setup.position.epoch)
                    && !self.provisional(&self.own()?.public)
                    && !self.link.disabled(&self.roster()?, &self.own()?.public)
                    && self.link.leadership.contains_key(&setup.position.epoch)
                    && self.marketplace_can_lead().await =>
            {
                // (Asked to unlink the main once it leads here, this computer keeps that first.)
                let unlink = unlink_of(value).or_else(|| {
                    let guarded = &value["marketplaceHandover"];
                    (guarded["sequence"].as_u64() == Some(self.link.marketplace_reported()))
                        .then(|| unlink_of(guarded)).flatten()
                });
                if let Some(wipe) = unlink {
                    let mut next = self.link.clone();
                    let position = &self.link.setup()?.position;
                    let intent = UnlinkAfterHandover {
                        setup: position.id.clone(),
                        epoch: position.epoch,
                        key: from.to_owned(),
                        wipe,
                        operation: None,
                        files: None,
                    };
                    next.extra.insert(UNLINK_AFTER.into(), json!(intent));
                    self.commit(next).await?;
                }
                self.send_authority(from, json!({
                    "kind": "handover-confirm", "token": value["token"], "sign": self.own()?.sign,
                    "marketplaceSequence": self.link.marketplace_reported(), "largeSkills": true, "skillFiles": true,
                })).await;
            }
            Some("handover-confirm")
                if setup.role == Role::Primary && epoch == Some(setup.position.epoch) =>
            {
                let sign = self
                    .roster()?
                    .boxes
                    .into_iter()
                    .find(|peer| peer.key == from)
                    .and_then(|peer| peer.sign);
                if self.pending_handover.as_ref().is_some_and(|pending| {
                    pending.target == from
                        && value.get("token").and_then(Value::as_str) == Some(&pending.token)
                        && pending.expires > Instant::now()
                }) && let Some(pending) = self.pending_handover.take()
                {
                    let result = if sign.as_deref() != value.get("sign").and_then(Value::as_str) {
                        Ok(Refused::SignChanged.response())
                    } else if !self.link.marketplace_ready(self.link.marketplace_peer_sequence(value)) {
                        Ok(Refused::Failed.response())
                    } else if pending.submitter.current(&self.link) {
                        self.finish_handover(&pending.target, pending.epoch, pending.unlink.is_some())
                            .await
                    } else {
                        Ok(handover_denied())
                    };
                    self.answer_handover(pending.reply, pending.epoch, result)
                        .await;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// The change this computer asked its main for is there, whether or not that one's answer is
    /// (it can come later, or be lost).
    pub(super) async fn answer_changed(&mut self) {
        let Ok(setup) = self.link.setup() else { return };
        let (primary, epoch) = (setup.position.primary.clone(), setup.position.epoch);
        let Some(pending) = self.forwarded_handover
            .take_if(|pending| pending.primary == primary && pending.epoch + 1 == epoch) else { return };
        let response = changed(&primary, epoch, pending.unlink.is_some());
        self.answer_handover(pending.reply, pending.epoch, Ok(response)).await;
    }

    pub(super) async fn expire_handover(&mut self) {
        let now = Instant::now();
        // The chosen computer didn't confirm in time, or (asked on a member) the main didn't answer.
        let due: Vec<_> = [
            &mut self.pending_handover,
            &mut self.forwarded_handover,
        ]
        .into_iter()
        .filter_map(|slot| {
            slot.as_ref()
                .is_some_and(|pending| pending.expires <= now)
                .then(|| slot.take())
                .flatten()
        })
        .collect();
        for pending in due {
            let name = self.roster().ok().and_then(|roster| roster.boxes.into_iter()
                .find(|peer| peer.key == pending.target)).map(|peer| crate::names::of(&crate::names::chosen(&self.link), &peer)).unwrap_or_default();
            let why = Refused::TimedOut(name);
            self.answer_handover(pending.reply, pending.epoch, Ok(why.response()))
                .await;
        }
    }

    async fn answer_handover(
        &self,
        reply: HandoverReply,
        epoch: u64,
        response: Result<Response, Error>,
    ) {
        // The same words wherever it was asked: never an error's own text.
        let response = response.unwrap_or_else(|error| Refused::from(&error).response());
        match reply {
            HandoverReply::Local(reply) => {
                let _ = reply.send(Ok(response));
            }
            HandoverReply::Member { key, request } => {
                self.send_authority(&key, json!({
                    "kind": "handover-reply", "token": request, "status": response.status,
                    "value": response.value, "proposedEpoch": epoch,
                })).await;
            }
        }
    }

    pub(super) async fn begin_handover(
        &mut self,
        target: String,
        expected_epoch: Option<u64>,
        submitter: edits::Submitter,
        unlink: Option<bool>,
        reply: HandoverReply,
    ) {
        let epoch = self.link.setup().map_or(0, |setup| setup.position.epoch);
        let result = self
            .prepare_handover(&target, expected_epoch, &submitter, unlink)
            .await;
        match result {
            Ok(HandoverStart::Answer(response)) => {
                self.answer_handover(reply, epoch, Ok(response)).await
            }
            Ok(HandoverStart::Check {
                peer,
                token,
                forwarded,
            }) => {
                let expires = Instant::now() + Duration::from_secs(if forwarded { 25 } else { 20 });
                let pending = Handover {
                    target: peer,
                    primary: target,
                    epoch,
                    token,
                    expires,
                    submitter,
                    unlink,
                    reply,
                };
                if forwarded {
                    self.forwarded_handover = Some(pending);
                } else {
                    self.pending_handover = Some(pending);
                }
            }
            Err(error) => self.answer_handover(reply, epoch, Err(error)).await,
        }
    }

    async fn prepare_handover(
        &self,
        target: &str,
        expected_epoch: Option<u64>,
        submitter: &edits::Submitter,
        unlink: Option<bool>,
    ) -> Result<HandoverStart, Error> {
        let refused = |why: Refused| Ok(HandoverStart::Answer(why.response()));
        let Ok(setup) = self.link.setup() else {
            return refused(Refused::NoSetup);
        };
        if !submitter.current(&self.link) {
            return Ok(HandoverStart::Answer(handover_denied()));
        }
        let unlink = unlink.map(|wipe| json!({"wipe": wipe}));
        if target == setup.position.primary && unlink.is_none() {
            return Ok(HandoverStart::Answer(Response::ok(
                json!({"primary": target, "epoch": setup.position.epoch}),
            )));
        }
        if expected_epoch.is_some_and(|epoch| epoch != setup.position.epoch) {
            return refused(Refused::Changed);
        }
        let token = encode(&random::<16>()?);
        let forwarded = setup.role == Role::Member;
        let peer = if forwarded {
            if self.forwarded_handover.is_some() {
                return refused(Refused::Busy);
            }
            let primary = &setup.position.primary;
            let mut request = json!({"kind": "handover-request", "token": token, "primary": target, "submitter": submitter});
            if let Some(unlink) = &unlink {
                request["unlink"] = unlink.clone();
            }
            if let Err(error) = self.deliver_authority(primary, request).await {
                return refused(Refused::from_delivery(error, Refused::MainUnreachable));
            }
            primary.clone()
        } else {
            self.can_write()?;
            if self.pending_handover.is_some() {
                return refused(Refused::Busy);
            }
            let chosen = self
                .roster()?
                .boxes
                .into_iter()
                .find(|peer| peer.key == target && peer.sign.is_some());
            let Some(chosen) = chosen.filter(|_| !self.provisional(target)) else {
                return Ok(HandoverStart::Answer(Response {
                    status: 404,
                    value: json!({"message": "Choose a member of this setup."}),
                }));
            };
            let mut ready = json!({"kind": "handover-ready", "token": token});
            if let Some(unlink) = unlink {
                if self.link.marketplace_ready(None) {
                    ready["unlink"] = unlink;
                } else {
                    // A released or stale member must not stage an unlink for a
                    // transfer that its Marketplace revision cannot confirm.
                    ready["marketplaceHandover"] = json!({
                        "sequence": self.link.marketplace_sequence(), "unlink": unlink,
                    });
                }
            }
            if let Err(error) = self.deliver_authority(target, ready).await {
                return refused(Refused::from_delivery(error, Refused::Unreachable(chosen.name)));
            }
            target.to_owned()
        };
        Ok(HandoverStart::Check {
            peer,
            token,
            forwarded,
        })
    }

    async fn finish_handover(
        &mut self,
        target: &str,
        epoch: u64,
        unlinking: bool,
    ) -> Result<Response, Error> {
        self.can_write()?;
        let setup = self.link.setup()?;
        if epoch != setup.position.epoch {
            return Ok(Refused::Changed.response());
        }
        let own = self.identity.as_ref().ok_or(Error::Fenced)?;
        let term = self.lease.seen.as_ref().ok_or(Error::Fenced)?.term;
        let result = self
            .lease
            .request(
                &self.files,
                &self.link,
                own,
                Action::Transfer,
                term,
                Some(target),
            )
            .await
            .unwrap_or_else(|error| {
                eprintln!("Changing the main computer: {error}");
                None
            });
        if result.is_some_and(|(lease, _)| lease.holder == target) {
            self.next = Some(Instant::now());
            self.refresh();
            let epoch = setup.position.epoch + 1;
            self.announce_lease().await;
            return Ok(changed(target, epoch, unlinking));
        }
        Ok(Refused::RelayRefused.response())
    }
}

fn changed(primary: &str, epoch: u64, unlinking: bool) -> Response {
    let mut value = json!({"primary": primary, "epoch": epoch});
    if unlinking {
        value["unlinking"] = json!(true);
    }
    Response { status: 202, value }
}

enum HandoverStart {
    Answer(Response),
    Check {
        peer: String,
        token: String,
        forwarded: bool,
    },
}

/// Why the main computer can't change now, in the words the handover sheet shows
/// (TypeScript `handover.ts`): never an error's own text.
enum Refused {
    NoSetup,
    Changed,
    Busy,
    MainUnreachable,
    Unreachable(String),
    TimedOut(String),
    Offline,
    SignChanged,
    RelayRefused,
    RelayDown,
    Failed,
}

impl Refused {
    fn from_delivery(error: AuthoritySendError, unknown_peer: Self) -> Self {
        use kuvo_peers::relay::Error as RelayError;
        match error {
            AuthoritySendError::UnknownPeer => unknown_peer,
            AuthoritySendError::Relay(RelayError::Offline | RelayError::Closed(_) |
                RelayError::WebSocket(_) | RelayError::WriteTimeout | RelayError::HeartbeatTimeout) => Self::Offline,
            AuthoritySendError::Relay(error) => {
                eprintln!("Sending the handover request: {error}");
                Self::Failed
            }
        }
    }

    fn response(self) -> Response {
        let (status, message) = match self {
            Self::NoSetup => (409, "This computer doesn't have an active setup.".to_owned()),
            Self::Changed => (409, "The main computer changed. Refresh your setup and try again.".to_owned()),
            Self::Busy => (409, "Your main computer is already changing. Try again in a moment.".to_owned()),
            Self::MainUnreachable => (503, "This computer can't reach your main computer.".to_owned()),
            Self::Unreachable(name) => {
                let name = if name.is_empty() { "The chosen computer" } else { name.as_str() };
                (503, format!("{name} isn't answering now (it may be asleep, off or offline). Try again once it's back."))
            }
            Self::TimedOut(name) => {
                let name = if name.is_empty() { "The other computer" } else { name.as_str() };
                (503, format!("{name} didn't answer in time. Look again in a moment."))
            }
            Self::Offline => (503, "This computer isn't connected to your other computers now. Try again in a moment.".to_owned()),
            Self::SignChanged => (409, "The chosen computer's signing key changed. Refresh your setup and try again.".to_owned()),
            Self::RelayRefused => (503, "The relay couldn't hand over to this computer. Try again in a moment.".to_owned()),
            // (Kuvo's relay can't be reached: the same words the setup says while it waits.)
            Self::RelayDown => (503, Error::Fenced.to_string()),
            Self::Failed => (503, "This computer couldn't change the main computer. Try again in a moment.".to_owned()),
        };
        Response { status, value: json!({"message": message}) }
    }
}

impl From<&Error> for Refused {
    fn from(error: &Error) -> Self {
        match error {
            Error::Conflict => Self::Changed,
            Error::Fenced => Self::RelayDown,
            other => {
                eprintln!("Changing the main computer: {other}");
                Self::Failed
            }
        }
    }
}

fn handover_denied() -> Response {
    Response {
        status: 403,
        value: json!({"message": "Use a client paired with this setup to change its leadership."}),
    }
}

/// Where the computer taking over keeps the old main's unlink until it leads
/// (TypeScript `unlinkAfterHandover`).
pub(super) const UNLINK_AFTER: &str = "unlinkAfterHandover";

#[derive(Deserialize, Serialize)]
pub(super) struct UnlinkAfterHandover {
    pub setup: String,
    pub epoch: u64,
    pub key: String,
    pub wipe: bool,
    /// The removal asked for here, where files only that computer has come first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<String>,
    /// How many files the person was told would be lost with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<u64>,
}

/// The unlink a handover asks for: whether the old main is wiped.
fn unlink_of(value: &Value) -> Option<bool> {
    value
        .get("unlink")
        .filter(|unlink| unlink.is_object())
        .map(|unlink| unlink["wipe"] == true)
}

impl Owner {
    /// The old main's unlink, once this computer leads at the next epoch; dropped once the setup
    /// moves on otherwise (TypeScript `unlinkPreviousMain`).
    pub(super) async fn unlink_previous_main(&mut self) -> Result<(), Error> {
        let Some(intent) = self.unlink_after() else { return Ok(()) };
        let setup = self.link.setup()?.clone();
        let same = setup.position.id == intent.setup;
        // (Another main with that number isn't the one that asked for it.)
        if same && setup.position.epoch == intent.epoch && setup.position.primary == intent.key {
            return Ok(());
        }
        if same && setup.position.epoch == intent.epoch + 1 && setup.role == Role::Primary {
            if self.can_write().is_err() {
                return Ok(());
            }
            let done = match self.still_here(&intent.key)? {
                true => self.unlink_computer(intent.key.clone(), intent.request(), edits::Submitter::Computer).await?,
                false => super::Response::ok(Value::Null),
            };
            // (What only it has is on its way here, or can't come and was said.)
            if done.value["removal"]["state"] == "handing-over" {
                return Ok(());
            }
            if done.status >= 300 && done.status != 404 {
                return Ok(());
            }
        }
        let mut next = self.link.clone();
        next.extra.remove(UNLINK_AFTER);
        self.commit(next).await
    }
}

#[cfg(test)]
#[path = "handover_tests.rs"]
mod tests;
