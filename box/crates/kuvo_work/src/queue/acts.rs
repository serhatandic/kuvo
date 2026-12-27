//! The act transport: a write or read sent to another computer as tracked mail, answered once
//! (`acted`), resent while it waits. The Work Queue's writes on the main (`main_call`), and the
//! Library, Marketplace, session-write, archive and computer acts, go this way.


pub(super) mod records;
pub(super) mod scoped;

use kuvo_os::timer_fires::{self, Timer};
use super::{
    routes::{internal, storage_refusal},
    store::Store,
};
use http::StatusCode;
use kuvo_peers::{
    directory::ComputerKey,
    ownership,
    relay::{RelayEvent, RelayHandle},
    work_queue_mails,
};
use kuvo_server::Refusal;
use records::{Act, Kept, Method, Reply, Spool};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{sync::broadcast, time::Instant};

struct Outgoing {
    item: String,
    named: Option<String>,
    method: Method,
    action: Option<String>,
    area: Option<String>,
    body: Option<Value>,
    id: Option<String>,
    operation: Option<String>,
    released: bool,
    /// The paired device it's for, sent with its grant.
    device: Option<scoped::Device>,
}

const RETRY: Duration = Duration::from_secs(5);
const WAIT: Duration = Duration::from_secs(20);

#[derive(Clone)]
pub(super) struct Acts {
    store: Store,
    owners: ownership::Handle,
    relay: Option<RelayHandle>,
    /// Held while an operation a client named is bound to its change (TypeScript's scope lock).
    pins: std::sync::Arc<std::sync::Mutex<()>>,
}

impl Acts {
    pub fn new(store: Store, owners: ownership::Handle, relay: Option<RelayHandle>) -> Self {
        Self {
            store,
            owners,
            relay,
            pins: Default::default(),
        }
    }

    pub fn admits(&self, peer: ComputerKey) -> bool {
        self.owners.work_queue_destination(peer).is_ok()
    }

    pub(crate) fn legacy_label_main(&self, main: &str) -> Option<(ComputerKey, Value)> {
        let peer = kuvo_wire::keys::decode_exact(main)?;
        let (view, _, _) = self.owners.work_queue_destination(peer).ok()?;
        if !view.advertises(&peer, "data.ownership") {
            return None;
        }
        let computer = view.roster.member(&peer)?;
        Some((
            peer,
            json!({"key":main,"name":computer.name,"kind":computer.kind}),
        ))
    }

    pub(crate) async fn owner_write(
        &self,
        peer: ComputerKey,
        computer: Value,
        path: &str,
        value: Value,
    ) -> Result<Value, Refusal> {
        self.request(
            peer,
            computer,
            Outgoing {
                item: path.into(),
                named: Some("This record".into()),
                method: Method::Post,
                action: None,
                area: Some("ownership".into()),
                body: Some(json!({"value":value})),
                id: None,
                operation: None,
                released: false,
                device: None,
            },
        )
        .await
    }

    /// Whether one of the main's deferred writes fits in peer mail. The same envelope
    /// `main_call` would send, checked before it is staged.
    pub(crate) fn main_write_fits_mail(&self, item: &str, body: &Value, id: &str, at: i64) -> bool {
        let act = Act {
            id: id.to_owned(),
            at,
            item: item.to_owned(),
            method: Method::Post,
            action: None,
            name: None,
            area: Some(super::items::MAIN_AREA.into()),
            body: Some(body.clone()),
            operation: None,
        };
        work_queue_mails(json!({"act": act}), at).is_some()
    }

    /// A write made on the main (#5340): the app's request or an agent's tool call (`item`), with
    /// its id kept for each resend. The main's answer, whatever it says, and the check of the queue
    /// with what was asked for in it, where the main says one (`Copies::reply`).
    pub(crate) async fn main_call(
        &self,
        main: ComputerKey,
        computer: Value,
        item: &str,
        body: Value,
        id: String,
    ) -> Result<(Reply, Option<String>), Refusal> {
        self.request_answer(
            main,
            computer,
            Outgoing {
                item: item.into(),
                named: Some("This change".into()),
                method: Method::Post,
                action: None,
                area: Some(super::items::MAIN_AREA.into()),
                body: Some(body),
                id: Some(id),
                operation: None,
                released: false,
                device: None,
            },
        )
        .await
    }

    /// COMPAT(2027-03-11): Renames one of the machines a released Mac keeps, there.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub async fn released_rename(
        &self,
        mac: ComputerKey,
        computer: Value,
        renamed: (String, String, String),
        paired: bool,
    ) -> Result<Value, Refusal> {
        let (named, key, name) = renamed;
        let display = computer["name"].as_str().unwrap_or_default().to_owned();
        let takes = self
            .owners
            .released_destination(mac)
            .is_ok_and(|(view, _)| view.advertises(&mac, "computers.manage"));
        if !takes {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                format!("{display} needs a newer version of Kuvo to rename your machines. It updates by itself: try again once it has."),
            ));
        }
        // COMPAT(2027-03-11): A released Mac takes no scoped grants, so a paired device's change waits for its update.
        // Goes once no supported upgrade, repair or rollback can reach this older installation.
        if paired {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                format!("{display} needs a newer version of Kuvo to take this change from a paired device. It updates by itself: try again once it has."),
            ));
        }
        self.request(
            mac,
            computer,
            Outgoing {
                item: key,
                named: Some(named),
                method: Method::Patch,
                action: None,
                area: Some("computers".into()),
                body: Some(json!({"name":name})),
                id: None,
                operation: None,
                released: true,
                device: None,
            },
        )
        .await
    }

    /// COMPAT(2027-03-11): Where an action goes: a member of the accepted setup (with that
    /// setup's id) or, outside any setup, a released Mac.
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    fn destination(
        &self,
        peer: ComputerKey,
        released: bool,
    ) -> Result<(std::sync::Arc<kuvo_peers::setup_lists::View>, Option<String>, kuvo_wire::keys::Host), ownership::Error> {
        if released {
            let (view, host) = self.owners.released_destination(peer)?;
            return Ok((view, None, host));
        }
        let (view, setup, host) = self.owners.work_queue_destination(peer)?;
        Ok((view, Some(setup), host))
    }

    pub(crate) fn pairing_state(&self, key: &ComputerKey, pairing: &str) -> ownership::PairingState {
        self.owners.current_pairing(key, pairing)
    }

    async fn request(
        &self,
        peer: ComputerKey,
        computer: Value,
        outgoing: Outgoing,
    ) -> Result<Value, Refusal> {
        Ok(self.request_answer(peer, computer, outgoing).await?.0.value)
    }

    async fn request_answer(
        &self,
        peer: ComputerKey,
        computer: Value,
        outgoing: Outgoing,
    ) -> Result<(Reply, Option<String>), Refusal> {
        let Outgoing {
            item,
            named,
            method,
            action,
            area,
            body,
            id,
            operation,
            released,
            device,
        } = outgoing;
        let display = computer["name"].as_str().unwrap_or_default();
        let named = named.as_deref().unwrap_or(&item);
        let failed = |status, reason: String| {
            Refusal::json(status, json!({"message":reason,"computer":computer}))
        };
        let (view, setup, host) = self.destination(peer, released).map_err(|_| {
            failed(
                StatusCode::CONFLICT,
                format!("{named} is on {display}, which can’t be reached from here now, so it wasn’t changed. Try again in a moment."),
            )
        })?;
        // It went out, so it may have been done there: never told as a change that wasn't made.
        let unsure = |reason: String| {
            Refusal::json(StatusCode::SERVICE_UNAVAILABLE, json!({"message":reason,"computer":computer,"sent":true}))
        };
        let session_write =
            area.as_deref() == Some("ownership") && records::session_write(&item).is_some();
        let feature = match area.as_deref() {
            Some("computers") => "computers.manage",
            Some("marketplace") => "marketplace",
            Some("library") => "library",
            Some("ownership") if records::session_write(&item).is_some() => "data.ownership",
            Some(area) if area == super::items::MAIN_AREA => super::copies::FEATURE,
            _ => "work-queue.forward",
        };
        // A member's durable copy proves that this same setup's main kept
        // the queue before restarting. Don't reject a write just because
        // its feature announcement has not arrived yet.
        let known_main = feature == super::copies::FEATURE && !view.lacks(&peer, feature)
            && super::copies::files::read_mark(&self.store).is_some_and(|mark|
                setup.as_deref() == Some(mark.setup.as_str())
                    && mark.main == kuvo_wire::keys::encode(&peer));
        if !view.advertises(&peer, feature) && !known_main {
            return Err(failed(
                StatusCode::CONFLICT,
                format!("{display} needs a newer version of Kuvo to change {named} from here. It updates by itself: try again once it has."),
            ));
        }
        if device.is_some() && !view.advertises(&peer, scoped::FEATURE) {
            return Err(failed(
                StatusCode::CONFLICT,
                format!("{display} needs a newer version of Kuvo to take this change from a paired device. It updates by itself: try again once it has."),
            ));
        }
        let away = || {
            if view.wakes_by_itself(&peer) {
                return failed(StatusCode::SERVICE_UNAVAILABLE,
                    format!("Kuvo couldn't reach {display}, so nothing was changed there. Try again in a moment."));
            }
            failed(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "{display} isn't answering now (it may be asleep, off or offline), so nothing was changed there. Try again once it's back."
                ),
            )
        };
        // The conversation-list copy can be quiet during startup even when
        // the main is taking queue mail. Route queue writes by actual relay
        // reach, as copy replication and the waiting writer do.
        let known_away = if feature == super::copies::FEATURE {
            view.away(&peer)
        } else {
            view.standing(peer, kuvo_store::now_ms()).away()
        };
        // A direct edit (including a session's queue or wake-ups) needs the owner
        // even during the list's grace period. Background sync mustn't wake it.
        let direct = !released && feature != super::copies::FEATURE && !matches!(method, Method::Get);
        let host = if direct && view.relay_connected && self.owners.sleeping_rental(&peer) {
            if !self.owners.wake_and_wait(peer, &[feature], ownership::WakeStatus::WORK_WAITS).await {
                return Err(away());
            }
            self.destination(peer, released).ok()
                .filter(|(_, current, _)| *current == setup)
                .map(|(_, _, host)| host).ok_or_else(away)?
        } else if known_away {
            return Err(away());
        } else { host };
        let relay = self.relay.as_ref().ok_or_else(away)?;
        let mut events = relay.subscribe().ok_or_else(away)?;
        if !view.relay_connected {
            let here = &view.roster.name;
            return Err(failed(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "{here} isn't connected to your other computers now, so nothing was changed on {display}. Try again in a moment."
                ),
            ));
        }
        let id = match id {
            Some(id) => id,
            None => {
                let mut random = [0; 16];
                getrandom::fill(&mut random).map_err(internal)?;
                format!("wqa_{}", kuvo_wire::keys::encode(&random))
            }
        };
        let at = kuvo_store::now_ms();
        let spool = Spool {
            to: kuvo_wire::keys::encode(&peer),
            act: Act {
                id: id.clone(),
                at,
                item,
                method,
                action,
                name: None,
                area,
                body,
                operation,
            },
        };
        let too_big = || {
            failed(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("That change is too big to send to {display}."),
            )
        };
        // A paired device's change goes with its grant, and only as a replay of what was decided
        // once the device lost access here. Each send is new mail, as the keeper may not have taken
        // the last one in yet (it was still checking the device).
        let (mails, scoped) = match &device {
            None => {
                let act = if view.advertises(&peer, super::copies::STEPS) {
                    spool.act.mailed()
                } else {
                    serde_json::to_value(&spool.act)
                };
                (work_queue_mails(json!({"act":act.map_err(internal)?}), at).ok_or_else(too_big)?, None)
            }
            Some(device) => {
                let scoped = |replay: bool| json!({"scopedAct":{
                    "act":spool.act,"grant":device.grant(&id),"owner":spool.to,"replayOnly":replay,
                }});
                work_queue_mails(scoped(false), at).ok_or_else(too_big)?;
                (Vec::new(), Some((scoped(false), scoped(true))))
            }
        };
        if let Some(device) = device.as_ref().filter(|device| device.operation.is_some()) {
            let run = self.store.root.parent().expect("Work Queue under run").to_owned();
            let grant = device.grant(&id);
            let to = spool.to.clone();
            let listed_by = view.roster.here.map(|key| kuvo_wire::keys::encode(&key)).unwrap_or_default();
            let act = serde_json::to_value(&spool.act).map_err(internal)?;
            let pins = self.pins.clone();
            let pinned = tokio::task::spawn_blocking(move || scoped::pin(&run, &pins, &grant, &to, &listed_by, act))
                .await
                .map_err(internal)?
                .map_err(|_| failed(StatusCode::SERVICE_UNAVAILABLE, format!("{} couldn't send it to {display}. Try again in a moment.", view.roster.name)))?;
            if !pinned {
                return Err(failed(StatusCode::CONFLICT, scoped::BOUND.to_owned()));
            }
        }
        // (A read changes nothing, so nothing has to know that it's on its way.)
        let kept = (!matches!(spool.act.method, Method::Get)).then(|| spool.act.kept());
        if kept.is_some() {
            let store = self.store.clone();
            tokio::task::spawn_blocking(move || spool.write(&store))
                .await
                .map_err(internal)?
                .map_err(storage_refusal)?;
        }
        let _sending = kept.map(|kept| Sending { store: self.store.clone(), id: id.clone(), kept });
        let deadline = Instant::now() + WAIT;
        let mut retry = timer_fires::interval(Timer::NumberForwardWait, RETRY);
        retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => {
                    let here = &view.roster.name;
                    return Err(unsure(format!("{display} didn't answer in time, so {here} can't tell whether it was done there. Look again in a moment.")));
                }
                _ = retry.tick() => {
                    if self.destination(peer, released).is_err() { return Err(away()); }
                    let sending = match (&device, &scoped) {
                        (Some(device), Some((live, replay))) => match self.owners.current_pairing(&device.key, &device.pairing) {
                            ownership::PairingState::Allowed => work_queue_mails(live.clone(), kuvo_store::now_ms()),
                            ownership::PairingState::Revoked => work_queue_mails(replay.clone(), kuvo_store::now_ms()),
                            ownership::PairingState::Checking => None,
                        },
                        _ => Some(mails.clone()),
                    };
                    for mail in sending.iter().flatten() { if relay.sender.mail(host.clone(), mail.clone()).await.is_err() { break; } }
                }
                event = events.recv() => match event {
                    Ok(event) => match event.as_ref() {
                        RelayEvent::Unreachable(address) if *address == host.address => {
                            let here = &view.roster.name;
                            return Err(unsure(format!("{display} stopped answering, so {here} can't tell whether it was done there. Look again once it's back.")));
                        }
                        RelayEvent::Mail { key, envelope, .. } if key == &peer => {
                            let Some(queue) = envelope.0.get("workQueue") else { continue; };
                            let Some(value) = queue.get("acted") else { continue; };
                            if value["id"] != id { continue; }
                            if self.destination(peer, released).ok().is_none_or(|(_, current, _)| current != setup) { return Err(away()); }
                            let Ok(reply) = serde_json::from_value::<Reply>(value.clone()) else { continue; };
                            if let Some(kept) = kept {
                                let store = self.store.clone(); let sender = kuvo_wire::keys::encode(&peer); let value = value.clone();
                                tokio::task::spawn_blocking(move || records::keep_answer(&store, &sender, &value, kept)).await.map_err(internal)?.map_err(storage_refusal)?;
                            }
                            if matches!(feature, "marketplace" | "library") || feature == super::copies::FEATURE || session_write {
                                return Ok((reply, super::copies::last_check(queue)));
                            }
                            if reply.status != 200 {
                                let mut value = if reply.value.is_object() { reply.value } else { json!({}) };
                                value["computer"] = computer;
                                return Err(Refusal::json(StatusCode::from_u16(reply.status).unwrap_or(StatusCode::BAD_GATEWAY), value));
                            }
                            return Ok((reply, None));
                        }
                        _ => {}
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Err(away()),
                }
            }
        }
    }
}

/// COMPAT(2027-03-11): Marketplace uses the same tracked, authenticated act mail as the TypeScript box.
/// Goes once no supported upgrade, repair or rollback can reach this older installation.
#[derive(Clone)]
pub struct MarketplaceForward(pub(super) Acts);

impl MarketplaceForward {
    pub async fn call(
        &self,
        peer: ComputerKey,
        computer: Value,
        act: kuvo_services::marketplace::routes::PeerAct,
    ) -> (u16, Value) {
        use http_body_util::BodyExt;
        let method = match act.method.as_str() {
            "GET" => Method::Get,
            "POST" => Method::Post,
            _ => return (400, json!({"message":"That isn't a Marketplace operation."})),
        };
        let result = self.0
            .request_answer(
                peer,
                computer,
                Outgoing {
                    item: act.item,
                    named: Some("Marketplace".into()),
                    method,
                    action: None,
                    area: Some("marketplace".into()),
                    body: Some(act.body),
                    id: None,
                    operation: None,
                    released: false,
                    device: None,
                },
            )
            .await;
        match result {
            Ok((answer, _)) => (answer.status, answer.value),
            Err(error) => {
                let reply = error.reply();
                let status = reply.status.as_u16();
                let value = match reply.body.collect().await {
                    Ok(body) => serde_json::from_slice(&body.to_bytes()).unwrap_or_default(),
                    Err(_) => json!({"message":"Marketplace couldn’t complete that action. Try again."}),
                };
                (status, value)
            }
        }
    }
}

/// Library item changes use tracked acts, not the read-only memory lane.
#[derive(Clone)]
pub struct LibraryForward(pub(super) Acts);

impl LibraryForward {
    pub async fn hide(
        &self,
        peer: ComputerKey,
        computer: Value,
        item: String,
        body: Option<Value>,
    ) -> Result<(u16, Value), (u16, String)> {
        use http_body_util::BodyExt;
        let result = self
            .0
            .request_answer(
                peer,
                computer,
                Outgoing {
                    item,
                    named: Some("The Library".into()),
                    method: Method::Post,
                    action: None,
                    area: Some("library".into()),
                    body,
                    id: None,
                    operation: None,
                    released: false,
                    device: None,
                },
            )
            .await;
        match result {
            Ok((answer, _)) => Ok((answer.status, answer.value)),
            Err(error) => {
                let reply = error.reply();
                let status = reply.status.as_u16();
                let value: Value = match reply.body.collect().await {
                    Ok(body) => serde_json::from_slice(&body.to_bytes()).unwrap_or_default(),
                    Err(_) => Value::Null,
                };
                Err((status, value["message"].as_str().unwrap_or("This computer’s Library can’t be read right now. Try again in a moment.").into()))
            }
        }
    }
}

struct Sending {
    store: Store,
    id: String,
    kept: Kept,
}

impl Drop for Sending {
    fn drop(&mut self) {
        records::forget(&self.store, &self.id, self.kept);
    }
}

impl kuvo_engine::SessionWriteForward for Acts {
    fn forward<'a>(
        &'a self,
        session: &'a str,
        request: &'a kuvo_server::DispatchRequest,
        dispatcher: kuvo_server::Dispatcher,
        owner_peer: bool,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Option<kuvo_server::Reply>, Refusal>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let path = request.path.split('?').next().unwrap_or_default();
            if records::session_write(path).is_none_or(|(id, _)| id != session) {
                return Ok(None);
            }
            let scope = self.owners.scope(session, None).map_err(|error| {
                Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string())
            })?;
            if owner_peer {
                if request
                    .caller
                    .pairing()
                    .is_some_and(|pairing| !pairing.is_current())
                {
                    return Err(Refusal::new(
                        StatusCode::FORBIDDEN,
                        kuvo_peers::forward_ledger::REVOKED,
                    ));
                }
                if !scope.held && scope.owner.is_some_and(|owner| owner.local) {
                    return Ok(None);
                }
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "This computer couldn’t confirm it owns that record.",
                ));
            }
            let Some(owner) = scope.owner else {
                return Ok(None);
            };
            if owner.local {
                // Named writes must share their receipt when a client reconnects to the owner itself.
                let body = serde_json::from_slice::<Value>(&request.body).ok();
                let operation =
                    scoped::operation(&request.headers, body.as_ref()).map_err(|_| {
                        Refusal::new(StatusCode::BAD_REQUEST, "Send a valid operation id.")
                    })?;
                let Some(operation) = operation else {
                    return Ok(None);
                };
                if !super::routes::work_queue_client(&request.caller)
                    && !matches!(
                        request.caller,
                        kuvo_server::Caller::Local(kuvo_server::Transport::Ssh { .. })
                    )
                {
                    return Ok(None);
                }
                if scope.held {
                    return Err(Refusal::new(
                        StatusCode::CONFLICT,
                        "This record is held while its owner changes.",
                    ));
                }
                let mut body = body.unwrap_or(serde_json::Value::Null);
                if let Some(fields) = body.as_object_mut() {
                    fields.remove("operation");
                }
                let run = self.store.root.parent().expect("Work Queue under run");
                let mutation = std::sync::Arc::new(records::Mutation::new(
                    run,
                    scope.setup.as_deref().unwrap_or_default(),
                    &operation,
                    path,
                    &body,
                ));
                let copy = mutation.clone();
                if let Some(answer) = tokio::task::spawn_blocking(move || copy.claim())
                    .await
                    .map_err(internal)?
                    .map_err(storage_refusal)?
                {
                    return Ok(Some(kuvo_server::Reply::json(
                        StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY),
                        answer.value,
                    )));
                }
                let mut request = request.clone();
                request.headers.remove("x-kuvo-operation");
                request.body = serde_json::to_vec(&body).map_err(internal)?.into();
                let mut extensions = http::Extensions::new();
                extensions.insert(kuvo_engine::OwnerWriteHere);
                let reply = dispatcher
                    .dispatch_scoped(
                        request,
                        tokio_util::sync::CancellationToken::new(),
                        extensions,
                    )
                    .await;
                use http_body_util::BodyExt;
                let status = reply.status;
                let bytes = reply.body.collect().await.map_err(internal)?.to_bytes();
                let value = serde_json::from_slice(&bytes).map_err(internal)?;
                let answer = Reply {
                    status: status.as_u16(),
                    value,
                };
                let saved = answer.clone();
                tokio::task::spawn_blocking(move || {
                    mutation.decide(&saved, kuvo_store::now_ms())
                })
                .await
                .map_err(internal)?
                .map_err(storage_refusal)?;
                return Ok(Some(kuvo_server::Reply::json(status, answer.value)));
            }
            let Some(peer) = owner.key else {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    format!("Open this record on {} to change it.", owner.name),
                ));
            };
            let computer = json!({"key":kuvo_wire::keys::encode(&peer),"name":owner.name});
            let body = if request.body.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&request.body).map_err(|_| {
                    Refusal::new(StatusCode::BAD_REQUEST, "Send a valid request body.")
                })?
            };
            let operation = scoped::operation(&request.headers, Some(&body))
                .map_err(|_| Refusal::new(StatusCode::BAD_REQUEST, "Send a valid operation id."))?;
            if operation.is_some()
                && !owner
                    .features
                    .iter()
                    .any(|feature| feature == "data.mutation-identity")
            {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    format!(
                        "{} needs a newer version of Kuvo to take this change again from another computer. It updates by itself: try again once it has.",
                        owner.name
                    ),
                ));
            }
            let device = match &request.caller {
                kuvo_server::Caller::Local(
                    kuvo_server::Transport::Ssh { .. }
                    | kuvo_server::Transport::Http {
                        origin: kuvo_server::LocalOrigin::App | kuvo_server::LocalOrigin::Mac,
                        ..
                    },
                ) => None,
                kuvo_server::Caller::Local(_) => {
                    return Err(Refusal::json(
                        StatusCode::CONFLICT,
                        json!({"computer":kuvo_wire::keys::encode(&peer),
                        "message":format!("Open this record on {} to change it.", owner.name)}),
                    ));
                }
                caller => {
                    let pairing = caller
                        .pairing()
                        .filter(|pairing| pairing.is_current())
                        .ok_or_else(|| Refusal::new(StatusCode::FORBIDDEN, scoped::NO_GRANT))?;
                    let setup = scope
                        .setup
                        .ok_or_else(|| Refusal::new(StatusCode::CONFLICT, scoped::NO_GRANT))?;
                    Some(scoped::Device {
                        setup,
                        key: pairing.key,
                        pairing: pairing.id.clone(),
                        operation: operation.clone(),
                    })
                }
            };
            let (answer, _) = self
                .request_answer(
                    peer,
                    computer,
                    Outgoing {
                        item: path.into(),
                        named: Some("This record".into()),
                        method: Method::Post,
                        action: None,
                        area: Some("ownership".into()),
                        body: Some(json!({"value":body})),
                        id: None,
                        operation: operation.clone(),
                        released: false,
                        device,
                    },
                )
                .await?;
            Ok(Some(kuvo_server::Reply::json(
                StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY),
                answer.value,
            )))
        })
    }
}

impl kuvo_services::settings::ArchiveForward for Acts {
    fn write<'a>(
        &'a self,
        peer: [u8; 32],
        computer: Value,
        session: &'a str,
        action: &'a str,
        revision: &'a str,
        request: &'a kuvo_server::DispatchRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), Refusal>> + Send + 'a>> {
        Box::pin(async move {
            let refused = |message: String| Err(Refusal::new(StatusCode::CONFLICT, message));
            // A paired device's change goes on with its grant (TypeScript `sendOwnerWrite`).
            let device = match &request.caller {
                kuvo_server::Caller::Local(_) => None,
                caller => {
                    let Some(pairing) = caller.pairing().filter(|pairing| pairing.is_current()) else {
                        return refused(format!("Open this record on {} to change it.", computer["name"].as_str().unwrap_or_default()));
                    };
                    let body = serde_json::from_slice(&request.body).ok();
                    let setup = self.owners.work_queue_destination(peer).ok().map(|(_, setup, _)| setup);
                    let (Some(setup), Ok(operation)) = (setup, scoped::operation(&request.headers, body.as_ref())) else {
                        return refused(scoped::NO_GRANT.into());
                    };
                    Some(scoped::Device { setup, key: pairing.key, pairing: pairing.id.clone(), operation })
                }
            };
            self.request(
                peer,
                computer.clone(),
                Outgoing {
                    item: format!("kuvo/peer-archive/{session}/{action}"),
                    named: Some("This record".into()),
                    method: Method::Post,
                    action: None,
                    area: Some("ownership".into()),
                    body: Some(json!({"value":{"was":revision}})),
                    id: None,
                    operation: None,
                    released: false,
                    device,
                },
            )
            .await?;
            Ok(())
        })
    }
}
