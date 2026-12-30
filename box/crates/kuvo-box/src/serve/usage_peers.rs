//! Plan snapshots on the authenticated peer-mail connection. Unlike log readers,
//! this only runs while a resident is linked, and never asks a provider on a timer.
use kuvo_os::timer_fires::{self, Timer};
use kuvo_peers::{
    directory::Member,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{Reader, View},
};
use kuvo_services::usage::{
    limits::{self, Service},
    limits_peers::Reading,
    plan_facts::Extra,
    resets::{PeerTransport, ResetMail, Resets},
};
use kuvo_setup::SetupHandle;
use kuvo_wire::{keys::{Host, encode}, mail::Envelope};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, time::Duration};

struct Told {
    at: u64,
    contents: Value,
    checked: Vec<Option<u64>>,
    scope: Option<String>,
}

impl Told {
    fn wait_until(
        &self,
        contents: &Value,
        checked: &[Option<u64>],
        scope: Option<&str>,
        now: u64,
    ) -> Option<u64> {
        let refresh = self.at.saturating_add(600_000);
        if now >= refresh {
            return None;
        }
        if &self.contents == contents {
            return Some(refresh);
        }
        let throttle = self.at.saturating_add(60_000);
        (self.checked == checked && self.scope.as_deref() == scope && now < throttle)
            .then_some(throttle)
    }
}
/// What another computer hears at once rather than within a minute: a maker's answer, about the
/// limits or about the resets left, and that a reset was used.
fn checks(service: &Service, snapshot: &Reading) -> Vec<Option<u64>> {
    let counted = |extra: &Extra| match extra {
        Extra::Resets { read, .. } => *read,
        _ => None,
    };
    snapshot
        .accounts
        .iter()
        .flat_map(|a| [a.facts.checked, a.facts.extras.iter().find_map(counted)])
        .chain(service.noticed(snapshot).into_iter().map(Some))
        .collect()
}
/// What makes a snapshot another one. How long ago a reset was used grows by itself.
fn contents(snapshot: &Reading) -> Value {
    let signs = snapshot.resets_used.iter().map(|(row, signs)| {
        (row, signs.iter().map(|(by, sign)| (by, sign.at)).collect::<BTreeMap<_, _>>())
    });
    json!([snapshot.accounts, snapshot.notice_setup, signs.collect::<BTreeMap<_, _>>()])
}
fn can_answer(last: Option<u64>, now: u64) -> bool {
    last.is_none_or(|at| now.saturating_sub(at) >= 60_000)
}
pub(super) async fn at_deadline(timer: Timer, at: Option<u64>) {
    if let Some(at) = at {
        timer_fires::sleep(
            timer,
            Duration::from_millis(at.saturating_sub(limits::now()).max(1)),
        )
        .await;
    } else {
        std::future::pending::<()>().await;
    }
}

// The age of a cached reading says nothing about the relay connection.
// Keep every member's readings, but only approach holders still within reach.
fn target(view: &View, member: &Member) -> Option<Host> {
    member.host().filter(|_| view.relay_connected && !view.away(&member.key))
}

fn targets(view: &View) -> BTreeMap<String, Host> {
    view.roster.members.iter().filter_map(|member| {
        target(view, member).map(|host| (encode(&member.key), host))
    }).collect()
}

fn target_by_id(view: &View, id: &str) -> Option<Host> {
    let member = view.roster.members.iter().find(|m| encode(&m.key) == id)?;
    target(view, member)
}

pub async fn follow_limits(
    service: Service,
    mut directory: Reader,
    relay: RelayHandle,
    setup: SetupHandle,
    resets: Resets,
) {
    let Some(mut mail) = relay.subscribe() else {
        return;
    };
    let mut changes = service.subscribe();
    let mut refreshes = service.remote_refreshes();
    let mut told = BTreeMap::<String, Told>::new();
    let mut answered = BTreeMap::<String, u64>::new();
    // A returning resident announces its directory before it starts reading
    // limits. Its initial reading asks for ours. Sending at the first directory
    // packet can both lose the change and duplicate the answer.
    let mut waiting = BTreeMap::<String, Option<u64>>::new();
    let mut reset_told = BTreeMap::<(String, String), (u64, u64)>::new();
    let mut connected = false;
    loop {
        let view = directory.view();
        let scope = setup.config_receipt_scope().map(|(id, _)| id);
        let names = view
            .roster
            .members
            .iter()
            .map(|m| (encode(&m.key), m.name.clone()))
            .collect::<BTreeMap<_, _>>();
        service.peer_roster(&names, scope.as_deref(), limits::now());
        told.retain(|id, _| names.contains_key(id));
        let mut hosts = targets(&view);
        answered.retain(|id, _| hosts.contains_key(id));
        if view.relay_connected && !connected {
            told.clear();
            answered.clear();
            waiting.clear();
            reset_told.clear();
        }
        reset_told.retain(|(computer, _), _| names.contains_key(computer));
        connected = view.relay_connected;
        let mut deadline = None;
        let mut wake = |at: u64| deadline = Some(deadline.map_or(at, |old: u64| old.min(at)));
        if connected {
            // A lost first reading must not block the ordinary refresh forever.
            let now = limits::now();
            waiting.retain(|id, deadline| {
                if !names.contains_key(id) {
                    return false;
                }
                if !hosts.contains_key(id) {
                    *deadline = None;
                    return true;
                }
                let until = *deadline.get_or_insert_with(|| now.saturating_add(60_000));
                if until <= now {
                    return false;
                }
                wake(until);
                true
            });
            if let Some(at) = service.peer_expiry(now) {
                wake(at);
            }
            hosts.retain(|id, _| !waiting.contains_key(id));
            let decisions = resets.decisions().await;
            for (id, host) in &hosts {
                for decision in &decisions {
                    let mark = (id.clone(), decision.row.clone());
                    let now = limits::now();
                    if let Some((_, sent)) = reset_told.get(&mark).filter(|(at, sent)| {
                        *at == decision.at && now.saturating_sub(*sent) < 600_000
                    }) {
                        wake(sent.saturating_add(600_000));
                        continue;
                    }
                    if send_reset(&relay, host.clone(), ResetMail::decision(decision.clone())).await
                    {
                        let sent = limits::now();
                        reset_told.insert(mark, (decision.at, sent));
                        wake(sent.saturating_add(600_000));
                    } else {
                        wake(now.saturating_add(60_000));
                    }
                }
            }
        }
        if !hosts.is_empty() {
            let at = limits::now();
            let snapshot = service.peer_snapshot(scope.clone(), at);
            let contents = contents(&snapshot);
            let checked = checks(&service, &snapshot);
            for (id, host) in hosts {
                let old = told.get(&id);
                if let Some(when) =
                    old.and_then(|old| old.wait_until(&contents, &checked, scope.as_deref(), at))
                {
                    wake(when);
                    continue;
                }
                let mut snapshot = snapshot.clone();
                snapshot.ask = old.is_none();
                if send(&relay, host, snapshot).await {
                    told.insert(
                        id,
                        Told {
                            at,
                            contents: contents.clone(),
                            checked: checked.clone(),
                            scope: scope.clone(),
                        },
                    );
                    wake(at.saturating_add(600_000));
                } else {
                    wake(at.saturating_add(60_000));
                }
            }
        }
        tokio::select! {
            changed=changes.changed()=>{if changed.is_err(){break;}},
            changed=directory.changed()=>{if changed.is_err(){break;}},
            _=at_deadline(Timer::UsagePeerHeartbeat, deadline)=>{service.answer(limits::now());},
            result=refreshes.recv()=>{
                let manual=match result {
                    Ok(manual)=>manual,
                    // Lost messages may have included a manual request.
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>true,
                    Err(tokio::sync::broadcast::error::RecvError::Closed)=>break,
                };
                let view=directory.view();
                let scope=setup.config_receipt_scope().map(|(id,_)|id);
                let now=limits::now();
                let hosts = targets(&view);
                let available = |id: &str| hosts.contains_key(id) && !waiting.contains_key(id);
                let mut refresh=service.peer_refresh_targets_for(now, !manual, available);
                let mut counts=service.peer_count_asks(now, manual, available);
                for (id, host) in hosts {
                    if refresh.contains_key(&id) || counts.contains_key(&id) {
                        let mut snapshot=service.peer_snapshot(scope.clone(),now);
                        snapshot.refresh=refresh.remove(&id).unwrap_or_default();
                        snapshot.count_within=counts.remove(&id).unwrap_or_default();
                        snapshot.passive_refresh=!manual;
                        send(&relay,host,snapshot).await;
                    }
                }
            },
            event=mail.recv()=>match event {
                Ok(event)=> if let RelayEvent::Gone{address,replaced:false,..}=event.as_ref() {
                    if let Some(peer) = directory.view().roster.at_address(*address) {
                        let id = encode(&peer.key);
                        answered.remove(&id);
                        waiting.insert(id, None);
                    }
                } else if let RelayEvent::Mail{key,envelope,..}=event.as_ref() {
                    let view=directory.view();
                    let Some(member)=view.roster.member(key) else {continue;};
                    if let Some(value)=envelope.0.get(kuvo_peers::parts::PEER_MAIL).filter(|value|value["kind"]=="reset") {
                        let Ok(given)=serde_json::from_value::<ResetMail>(value.clone()) else{continue;};
                        let from=encode(key);
                        if let Some(answer)=given.answer {resets.take_answer(&from,answer);}
                        else if let Some(decision)=given.always {if resets.take_decision(&from,decision).await.is_err(){eprintln!("Couldn't keep peer reset permission.");}}
                        else if let Some(ask)=given.ask && let Some(host)=member.host(){let resets=resets.clone();let relay=relay.clone();tokio::spawn(async move{let answer=resets.take_ask(&from,ask).await;send_reset(&relay,host,ResetMail::answer(answer)).await;});}
                        continue;
                    }
                    let Some(value)=envelope.0.get("limits") else {continue;};
                    let scope=setup.config_receipt_scope().map(|(id,_)|id);
                    let now=limits::now();
                    let Some(reading)=Reading::from(value, now, scope.as_deref()) else {continue;};
                    let id=encode(key);
                    waiting.remove(&id);
                    let ask=reading.ask;
                    let counts=reading.count_within.clone();
                    service.take_peer(&id,&member.name,reading,now);
                    // It asks for a count only while what it has won't do: one this computer has
                    // already may never have reached it.
                    let missed=service.counts_settled(&counts,now);
                    if (missed || ask && can_answer(answered.get(&id).copied(),now)) && let Some(host)=member.host() {
                        let snapshot=service.peer_snapshot(scope.clone(),now);
                        let contents=contents(&snapshot);
                        let checked=checks(&service,&snapshot);
                        if send(&relay,host,snapshot).await {
                            answered.insert(id.clone(),now);
                            told.insert(id,Told{at:now,contents,checked,scope});
                        }
                    }
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>told.clear(),
                Err(tokio::sync::broadcast::error::RecvError::Closed)=>break,
            },
        }
    }
}

async fn send(relay: &RelayHandle, host: Host, snapshot: Reading) -> bool {
    let envelope = Envelope(Map::from_iter([
        ("limits".into(), snapshot.wire()),
        ("at".into(), json!(snapshot.at)),
    ]));
    relay.sender.mail(host, envelope).await.is_ok()
}

#[derive(Clone)]
pub struct ResetTransport {
    pub directory: Reader,
    pub relay: RelayHandle,
}
impl PeerTransport for ResetTransport {
    fn known(&self) -> bool {
        self.directory.view().roster.here.is_some()
    }
    fn member(&self, key: &str) -> bool {
        self.directory
            .view()
            .roster
            .members
            .iter()
            .any(|m| encode(&m.key) == key)
    }
    fn reachable(&self, key: &str) -> bool {
        target_by_id(&self.directory.view(), key).is_some()
    }
    fn send<'a>(
        &'a self,
        key: &'a str,
        mail: ResetMail,
    ) -> futures_core::future::BoxFuture<'a, bool> {
        Box::pin(async move {
            match target_by_id(&self.directory.view(), key) {
                Some(host) => send_reset(&self.relay, host, mail).await,
                None => false,
            }
        })
    }
}
async fn send_reset(relay: &RelayHandle, host: Host, mail: ResetMail) -> bool {
    let at = mail.at;
    let Ok(value) = serde_json::to_value(mail) else {
        return false;
    };
    let envelope = Envelope(Map::from_iter([
        (kuvo_peers::parts::PEER_MAIL.into(), value),
        ("at".into(), json!(at)),
    ]));
    relay.sender.mail(host, envelope).await.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_unchanged_peer_heartbeats_or_throttled_actual_changes_have_deadlines() {
        let told = Told {
            at: 1000,
            contents: json!(["old"]),
            checked: vec![Some(1000)],
            scope: Some("setup".into()),
        };
        assert_eq!(
            told.wait_until(&json!(["old"]), &[Some(1000)], Some("setup"), 2000),
            Some(601_000)
        );
        assert_eq!(
            told.wait_until(&json!(["changed"]), &[Some(1000)], Some("setup"), 2000),
            Some(61_000)
        );
        assert_eq!(
            told.wait_until(&json!(["changed"]), &[Some(2000)], Some("setup"), 2000),
            None
        );
        assert_eq!(
            told.wait_until(&json!(["changed"]), &[Some(1000)], Some("new-setup"), 2000),
            None
        );
        assert_eq!(
            told.wait_until(&json!(["old"]), &[Some(1000)], Some("setup"), 601_000),
            None
        );
    }
    #[test]
    fn a_peer_ask_is_answered_at_most_once_per_minute() {
        assert!(can_answer(None, 1000));
        assert!(!can_answer(Some(1000), 1000));
        assert!(!can_answer(Some(1000), 60999));
        assert!(can_answer(Some(1000), 61000));
    }
}
