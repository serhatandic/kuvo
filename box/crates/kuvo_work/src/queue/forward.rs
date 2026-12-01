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
use records::{Act, Method, Reply, Spool};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::{sync::broadcast, time::Instant};

pub(super) const AGENT_FEATURE: &str = "work-queue.forward.agent";

struct Outgoing {
    item: String,
    named: Option<String>,
    method: Method,
    action: Option<String>,
    area: Option<String>,
    body: Option<Value>,
    id: Option<String>,
    agent: Option<records::Agent>,
    released: bool,
    /// The paired device it's for, sent with its grant.
    device: Option<scoped::Device>,
}

pub(super) struct CallAgent {
    pub agent: records::Agent,
    pub undo: bool,
    pub body: Value,
    pub operation: Option<String>,
}

const RETRY: Duration = Duration::from_secs(5);
const WAIT: Duration = Duration::from_secs(20);

#[derive(Clone)]
pub(super) struct Forward {
    store: Store,
    owners: ownership::Handle,
    relay: Option<RelayHandle>,
    /// Held while an operation a client named is bound to its change (TypeScript's scope lock).
    pins: std::sync::Arc<std::sync::Mutex<()>>,
}

impl Forward {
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

    pub async fn call(
        &self,
        target: &super::peer_reads::QueueTarget,
        named: String,
        method: Method,
        action: Option<String>,
        body: Option<Value>,
        device: Option<scoped::Device>,
    ) -> Result<Value, Refusal> {
        self.request(
            target.key,
            target.computer.clone(),
            Outgoing {
                item: target.id.clone(),
                named: Some(named),
                method,
                action,
                area: None,
                body,
                id: None,
                agent: None,
                released: false,
                device,
            },
        )
        .await
    }

    pub async fn read_edit(
        &self,
        peer: ComputerKey,
        computer: Value,
        body: Value,
    ) -> Result<Value, Refusal> {
        self.request(
            peer,
            computer,
            Outgoing {
                item: "offline-edit".into(),
                named: None,
                method: Method::Get,
                action: None,
                area: Some("ownership".into()),
                body: Some(body),
                id: None,
                agent: None,
                released: false,
                device: None,
            },
        )
        .await
    }

    pub fn legacy_label_main(&self, main: &str) -> Option<(ComputerKey, Value)> {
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

    pub async fn owner_write(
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
                agent: None,
                released: false,
                device: None,
            },
        )
        .await
    }

    pub async fn agent_change(
        &self,
        peer: ComputerKey,
        computer: Value,
        item: String,
        action: CallAgent,
    ) -> Result<Value, Refusal> {
        let CallAgent {
            agent,
            undo,
            body,
            operation,
        } = action;
        let (method, directive) = match agent.tool {
            records::Tool::Remove if undo => (Method::Post, Some("restore".into())),
            records::Tool::Remove => (Method::Delete, None),
            records::Tool::Update | records::Tool::Hand => (Method::Patch, None),
        };
        let id = operation
            .as_deref()
            .map(|key| format!("wqa_tool_{}", &key[..key.len().min(32)]));
        self.request(
            peer,
            computer,
            Outgoing {
                item,
                named: None,
                method,
                action: directive,
                area: Some("queue-agent".into()),
                body: Some(body),
                id,
                agent: Some(agent),
                released: false,
                device: None,
            },
        )
        .await
    }

    /// Renames one of the machines a released Mac keeps, there.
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
                format!("{display} needs a newer Kuvo Code to rename your machines. Update it, then try again."),
            ));
        }
        // A released Mac takes no scoped grants, so a paired device's change waits for its update.
        if paired {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                format!("Update {display} before forwarding this operation from a paired device."),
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
                agent: None,
                released: true,
                device: None,
            },
        )
        .await
    }

    /// Where an action goes: a member of the accepted setup (with that
    /// setup's id) or, outside any setup, a released Mac.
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

    pub fn pairing_state(&self, key: &ComputerKey, pairing: &str) -> ownership::PairingState {
        self.owners.current_pairing(key, pairing)
    }

    async fn request(
        &self,
        peer: ComputerKey,
        computer: Value,
        outgoing: Outgoing,
    ) -> Result<Value, Refusal> {
        Ok(self.request_answer(peer, computer, outgoing).await?.value)
    }

    async fn request_answer(
        &self,
        peer: ComputerKey,
        computer: Value,
        outgoing: Outgoing,
    ) -> Result<Reply, Refusal> {
        let Outgoing {
            item,
            named,
            method,
            action,
            area,
            body,
            id,
            agent,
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
                format!("{named} is on {display}: change it there."),
            )
        })?;
        let feature = match area.as_deref() {
            Some("computers") => "computers.manage",
            Some("marketplace") => "marketplace",
            Some("library") => "library",
            _ => "work-queue.forward",
        };
        if !view.advertises(&peer, feature) {
            return Err(failed(
                StatusCode::CONFLICT,
                format!("{named} is on {display}: change it there."),
            ));
        }
        if device.is_some() && !view.advertises(&peer, scoped::FEATURE) {
            return Err(failed(
                StatusCode::CONFLICT,
                format!("Update {display} before forwarding this operation from a paired device."),
            ));
        }
        let away = || {
            failed(
                StatusCode::SERVICE_UNAVAILABLE,
                format!(
                    "{display} isn't answering now (it may be asleep, off or offline), so nothing was changed there. Try again once it's back."
                ),
            )
        };
        if view
            .standing(peer, jiff::Timestamp::now().as_millisecond())
            .away()
        {
            return Err(away());
        }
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
        let at = jiff::Timestamp::now().as_millisecond();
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
                agent,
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
            None => (work_queue_mails(json!({"act":spool.act}), at).ok_or_else(too_big)?, None),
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
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || spool.write(&store))
            .await
            .map_err(internal)?
            .map_err(storage_refusal)?;
        let _kept = Sending {
            store: self.store.clone(),
            id: id.clone(),
        };
        let deadline = Instant::now() + WAIT;
        let mut retry = timer_fires::interval(Timer::NumberForwardWait, RETRY);
        retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = tokio::time::sleep_until(deadline) => {
                    let here = &view.roster.name;
                    return Err(failed(StatusCode::SERVICE_UNAVAILABLE, format!("{display} didn't answer in time, so {here} can't tell whether it was done there. Look again in a moment.")));
                }
                _ = retry.tick() => {
                    if self.destination(peer, released).is_err() { return Err(away()); }
                    let sending = match (&device, &scoped) {
                        (Some(device), Some((live, replay))) => match self.owners.current_pairing(&device.key, &device.pairing) {
                            ownership::PairingState::Allowed => work_queue_mails(live.clone(), jiff::Timestamp::now().as_millisecond()),
                            ownership::PairingState::Revoked => work_queue_mails(replay.clone(), jiff::Timestamp::now().as_millisecond()),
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
                            return Err(failed(StatusCode::SERVICE_UNAVAILABLE, format!("{display} stopped answering, so {here} can't tell whether it was done there. Look again once it's back.")));
                        }
                        RelayEvent::Mail { key, envelope, .. } if key == &peer => {
                            let Some(value) = envelope.0.get("workQueue").and_then(|value| value.get("acted")) else { continue; };
                            if value["id"] != id { continue; }
                            if self.destination(peer, released).ok().is_none_or(|(_, current, _)| current != setup) { return Err(away()); }
                            let Ok(reply) = serde_json::from_value::<Reply>(value.clone()) else { continue; };
                            let store = self.store.clone(); let sender = kuvo_wire::keys::encode(&peer); let value = value.clone();
                            tokio::task::spawn_blocking(move || records::keep_answer(&store, &sender, &value)).await.map_err(internal)?.map_err(storage_refusal)?;
                            if matches!(feature, "marketplace" | "library") {
                                return Ok(reply);
                            }
                            if reply.status != 200 {
                                let mut value = if reply.value.is_object() { reply.value } else { json!({}) };
                                value["computer"] = computer;
                                return Err(Refusal::json(StatusCode::from_u16(reply.status).unwrap_or(StatusCode::BAD_GATEWAY), value));
                            }
                            return Ok(reply);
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

/// Marketplace uses the same tracked, authenticated act mail as the TypeScript box.
#[derive(Clone)]
pub struct MarketplaceForward(pub(super) Forward);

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
                    agent: None,
                    released: false,
                    device: None,
                },
            )
            .await;
        match result {
            Ok(answer) => (answer.status, answer.value),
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
pub struct LibraryForward(pub(super) Forward);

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
                    agent: None,
                    released: false,
                    device: None,
                },
            )
            .await;
        match result {
            Ok(answer) => Ok((answer.status, answer.value)),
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
}

impl Drop for Sending {
    fn drop(&mut self) {
        records::forget(&self.store, &self.id);
    }
}

impl kuvo_services::settings::ArchiveForward for Forward {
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
                    agent: None,
                    released: false,
                    device,
                },
            )
            .await?;
            Ok(())
        })
    }
}
