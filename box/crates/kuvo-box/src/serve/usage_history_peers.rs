//! Seat history and Insight pages use the same authenticated relay as limits.
//! No work is scheduled for an isolated computer, and heartbeats don't re-read
//! or price the source logs.
use kuvo_os::timer_fires::Timer;
use kuvo_peers::{
    PeerMailParts,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{Reader, View},
    usage_peer_mails,
};
use kuvo_services::usage::{
    history_peers::Snapshot,
    insight_mail::{Cursor, Mail, Scope},
    insights::Service,
    limits,
};
use kuvo_setup::SetupHandle;
use kuvo_wire::keys::{Host, encode};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
struct Sent {
    digest: Option<String>,
    fallback_revision: Option<String>,
    at: i64,
    asked: i64,
    read_for: i64,
}
async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Box<dyn std::error::Error>> + Send + 'static,
) -> Option<T> {
    match tokio::task::spawn_blocking(move || f().map_err(|e| e.to_string())).await {
        Ok(Ok(value)) => Some(value),
        error => {
            let note = match error {
                Ok(Err(error)) => error,
                Err(error) => error.to_string(),
                _ => unreachable!(),
            };
            eprintln!("Couldn't exchange usage: {note}");
            None
        }
    }
}
async fn send(relay: &RelayHandle, host: Host, payload: Value, at: i64) -> bool {
    let Some(frames) = usage_peer_mails(payload, at) else {
        return false;
    };
    for frame in frames {
        if relay.sender.mail(host.clone(), frame).await.is_err() {
            return false;
        }
    }
    true
}
async fn send_insight(relay: &RelayHandle, host: Host, mail: Mail, at: i64) -> bool {
    let Ok(mut body) = serde_json::to_value(mail) else {
        return false;
    };
    body["kind"] = json!("insights");
    send(relay, host, body, at).await
}
async fn snapshot(service: &Service, now: i64) -> Option<Snapshot> {
    let service = service.clone();
    blocking(move || service.history_snapshot(now)).await
}
async fn ask(
    service: &Service,
    relay: &RelayHandle,
    id: &str,
    host: Host,
    refresh: bool,
    at: i64,
) -> bool {
    let service = service.clone();
    let id = id.to_owned();
    let Some(Some(cursor)) = blocking(move || service.peer_cursor(&id)).await else {
        return false;
    };
    send_insight(relay, host, Mail::Pull { cursor, refresh }, at).await
}
async fn page(
    service: &Service,
    relay: &RelayHandle,
    id: &str,
    host: Host,
    cursor: Cursor,
    remember: bool,
    at: i64,
) -> bool {
    let service = service.clone();
    let id = id.to_owned();
    let Some(Some(mail)) = blocking(move || service.peer_page(&id, cursor, remember)).await else {
        return false;
    };
    send_insight(relay, host, mail, at).await
}

/// How soon after it was read a change reads this computer's usage again (ms). The TypeScript box
/// tells it after each round, five minutes apart.
const REBUILD_SPACING: i64 = 60_000;

pub(super) fn scope(view: &View, setup: &SetupHandle) -> Scope {
    let scope_id = setup.config_receipt_scope().map(|(id, _)| id);
    let names = view
        .roster
        .members
        .iter()
        .map(|m| (encode(&m.key), m.name.clone()))
        .collect::<BTreeMap<_, _>>();
    Scope {
        setup: scope_id.clone(),
        own: view.roster.here.as_ref().map(|key| encode(key)),
        peers: if scope_id.is_some() {
            names
        } else {
            BTreeMap::new()
        },
        historical: setup.insight_origins(),
        connected: view
            .pending("usage.insights", |_| false)
            .into_iter()
            .map(|c| c.id)
            .collect(),
    }
}

pub async fn follow(
    service: Service,
    limits: limits::Service,
    mut directory: Reader,
    relay: RelayHandle,
    mut setup: SetupHandle,
) {
    let Some(mut inbox) = relay.subscribe() else {
        return;
    };
    let mut updates = service.subscribe_index();
    let mut manual = service.subscribe_manual();
    let mut limit_updates = limits.subscribe();
    let mut rosters = setup.rosters();
    let mut usage_settings = setup.usage_setup();
    let worker = service.clone();
    let mut fallback = blocking(move || Ok(worker.fallback())).await;
    let mut parts = PeerMailParts::default();
    let mut told = BTreeMap::<String, Sent>::new();
    let mut pulled = BTreeMap::<String, i64>::new();
    let mut connected = false;
    let mut last_scope = Scope::default();
    let mut last_identities = BTreeMap::<String, String>::new();
    let mut cached = None::<Snapshot>;
    // When `cached` was built (ms).
    let mut built = None::<i64>;
    let mut dirty = true;
    let mut tell_pages = true;
    let mut force = false;
    loop {
        let view = directory.view();
        let now = limits::now() as i64;
        let scope = scope(&view, &setup);
        let scope_id = scope.setup.clone();
        let hosts = view
            .roster
            .members
            .iter()
            .filter_map(|m| Some((encode(&m.key), m.host()?)))
            .filter(|(id, _)| scope.peers.contains_key(id))
            .collect::<BTreeMap<_, _>>();
        if scope != last_scope {
            let next = scope.clone();
            let worker = service.clone();
            let _ = blocking(move || worker.peer_roster(next)).await;
            if scope_id != last_scope.setup || scope.historical != last_scope.historical {
                told.clear();
                pulled.clear();
                tell_pages = true;
            }
            told.retain(|key, _| hosts.contains_key(key));
            pulled.retain(|key, _| hosts.contains_key(key));
            parts.retain(|key| hosts.contains_key(key));
            last_scope = scope;
        }
        if view.relay_connected && !connected {
            told.clear();
            pulled.clear();
            tell_pages = true;
        }
        connected = view.relay_connected;
        let mut deadline = None;
        let mut wake = |at: i64| deadline = Some(deadline.map_or(at, |old: i64| old.min(at)));
        if connected && !hosts.is_empty() {
            let identities = limits
                .peer_snapshot(None, now as u64)
                .accounts
                .into_iter()
                .filter_map(|a| Some((a.provider, a.identity?)))
                .collect::<BTreeMap<_, _>>();
            if identities != last_identities {
                dirty = true;
                // Account admission changes are not ordinary log growth.
                built = None;
                last_identities = identities;
            }
            // What this computer's accounts used, read again after a change at most once a
            // `REBUILD_SPACING` (agents at work change it all the time, and reading it is a long
            // query); at once when asked.
            let due = built.map(|at| at.saturating_add(REBUILD_SPACING));
            if cached.is_none() || force || dirty && due.is_none_or(|at| at <= now) {
                cached = snapshot(&service, now).await;
                built = Some(now);
                dirty = false;
            } else if dirty && let Some(at) = due {
                wake(at);
            }
            if let Some(snapshot) = &cached {
                for (id, host) in &hosts {
                    let sent = told.entry(id.clone()).or_default();
                    // A request to refresh the other computer is independent of
                    // delivering our own changed history. Never record a new digest
                    // as sent when the mail contained only a heartbeat.
                    let mail = if sent.digest.is_none() {
                        Some(snapshot.full(now, true, force))
                    } else if sent.fallback_revision.as_ref() != Some(&snapshot.fallback_revision)
                        || force && sent.digest.as_ref() != Some(&snapshot.digest)
                    {
                        Some(snapshot.full(now, false, force))
                    } else if sent.digest.as_ref() != Some(&snapshot.digest) {
                        Some(snapshot.recent(now))
                    } else if force {
                        let mut mail = snapshot.heartbeat(now);
                        mail["refresh"] = json!(true);
                        Some(mail)
                    } else if now.saturating_sub(sent.at) >= 600_000 {
                        Some(snapshot.heartbeat(now))
                    } else {
                        None
                    };
                    if let Some(mail) = mail {
                        if send(&relay, host.clone(), mail, now).await {
                            sent.digest = Some(snapshot.digest.clone());
                            sent.fallback_revision = Some(snapshot.fallback_revision.clone());
                            sent.at = now;
                            wake(now.saturating_add(600_000));
                        } else {
                            wake(now.saturating_add(60_000));
                        }
                    } else {
                        wake(sent.at.saturating_add(600_000));
                    }
                }
            } else {
                wake(now.saturating_add(60_000));
            }
            for (id, host) in &hosts {
                // Cursor retry on a connection/roster change, while an initial
                // index is pending, or at the ordinary ten-minute heartbeat.
                let delay = if last_scope.connected.contains(id) {
                    300_000
                } else {
                    600_000
                };
                if force
                    || pulled
                        .get(id)
                        .is_none_or(|at| now.saturating_sub(*at) >= delay)
                {
                    if ask(&service, &relay, id, host.clone(), force, now).await {
                        pulled.insert(id.clone(), now);
                        wake(now.saturating_add(delay));
                    } else {
                        wake(now.saturating_add(60_000));
                    }
                } else if let Some(at) = pulled.get(id) {
                    wake(at.saturating_add(delay));
                }
                // An absent computer cannot advance its cursor. Replaying the
                // same page on every local change only fills the relay.
                if tell_pages && !view.away(&host.key) {
                    let worker = service.clone();
                    let id_copy = id.clone();
                    if let Some(Some(cursor)) =
                        blocking(move || worker.served_cursor(&id_copy)).await
                    {
                        page(&service, &relay, id, host.clone(), cursor, false, now).await;
                    }
                }
            }
        }
        tell_pages = false;
        force = false;
        tokio::select! {
            changed=directory.changed()=>{if changed.is_err(){break;}},
            changed=rosters.changed()=>{if changed.is_err(){break;}},
            changed=setup.changed()=>{
                if !changed {break;}
                let next=setup.usage_setup();
                if next!=usage_settings {
                    usage_settings=next;
                    let worker=service.clone();
                    let next=blocking(move||Ok(worker.fallback())).await;
                    if next!=fallback {fallback=next;dirty=true;built=None;}
                }
            },
            changed=updates.changed()=>{if changed.is_err(){break;}dirty=true;tell_pages=true;},
            changed=limit_updates.changed()=>{if changed.is_err(){break;}},
            request=manual.recv()=>{if request.is_ok(){force=true;dirty=true;tell_pages=true;}},
            _=super::usage_peers::at_deadline(Timer::UsageHistoryDeadline, deadline.and_then(|at|u64::try_from(at).ok()))=>{},
            event=inbox.recv()=>match event{
                Ok(event)=>if let RelayEvent::Mail{key,envelope,..}=event.as_ref(){
                    let id=encode(key);
                    let Some(host)=hosts.get(&id).cloned() else{continue;};
                    if !connected{continue;}
                    let Some(value)=parts.take(&id,envelope)else{continue;};
                    match value["kind"].as_str(){
                        Some("usage")=>{
                            let now=limits::now() as i64;
                            let ask_back=value["ask"]==true;
                            let refresh=value["refresh"]==true;
                            let worker=service.clone();let id_copy=id.clone();
                            let Some(Some(missing))=blocking(move||worker.take_history(&id_copy,&value,now)).await else{continue;};
                            let entry=told.entry(id.clone()).or_default();
                            if refresh&&now.saturating_sub(entry.read_for)>=60_000{
                                entry.read_for=now;
                                let worker=service.clone();
                                tokio::spawn(async move{worker.refresh_usage().await;});
                            }
                            if ask_back||missing&&now.saturating_sub(entry.asked)>=60_000{
                                if cached.is_none(){cached=snapshot(&service,now).await;built=Some(now);}
                                if let Some(snapshot)=&cached{
                                    let ask=missing&&!ask_back;
                                    if ask{entry.asked=now;}
                                    if send(&relay,host,snapshot.full(now,ask,false),now).await{entry.digest=Some(snapshot.digest.clone());entry.fallback_revision=Some(snapshot.fallback_revision.clone());entry.at=now;}
                                }
                            }
                        }
                        Some("insights")=>{
                            let Ok(mail)=serde_json::from_value::<Mail>(value)else{continue;};
                            let now=limits::now() as i64;
                            match mail{
                                Mail::Pull{cursor,refresh}=>{
                                    page(&service,&relay,&id,host,cursor,true,now).await;
                                    if refresh{
                                        let entry=told.entry(id.clone()).or_default();
                                        if now.saturating_sub(entry.read_for)>=60_000{
                                            entry.read_for=now;
                                            let worker=service.clone();tokio::spawn(async move{worker.recount().await;});
                                        }
                                    }
                                }
                                mail@Mail::Page{..}=>{
                                    let worker=service.clone();let id_copy=id.clone();
                                    if let Some(Some(cursor))=blocking(move||worker.take_page(&id_copy,mail)).await{
                                        send_insight(&relay,host,Mail::Pull{cursor,refresh:false},now).await;
                                        pulled.insert(id,now);
                                    }
                                }
                            }
                        }
                        _=>{}
                    }
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>{told.clear();pulled.clear();},
                Err(tokio::sync::broadcast::error::RecvError::Closed)=>break,
            }
        }
    }
}
