//! The limits routes: reading, refreshing and following them.
use super::*;

pub(super) struct Get;
impl RouteSpec for Get {
    type Body = ();
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
        paths: &[],
        method: "GET",
        path: "kuvo/agents/api/kuvo/limits",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: None,
    };
}
impl JsonStatus<200> for Get {
    type Body = Value;
}
struct RingPin;
impl RouteSpec for RingPin {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
        paths: &[],
        method: "PUT",
        path: "kuvo/agents/api/kuvo/limits/ring-pin",
        feature: "",
        answers: &[
            (200, &Shape::Primitive(Primitive::Any)),
            (202, &Shape::Primitive(Primitive::Any)),
        ],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for RingPin {
    type Body = Value;
}
impl JsonStatus<202> for RingPin {
    type Body = Value;
}
pub(super) struct Refresh;
impl RouteSpec for Refresh {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
        paths: &[],
        method: "POST",
        path: "kuvo/agents/api/kuvo/limits/refresh",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for Refresh {
    type Body = Value;
}
/// A client that woke or regained focus. Separate from the manual route so
/// an older computer cannot mistake an attention signal for a CLI refresh.
pub(super) struct Attention;
impl RouteSpec for Attention {
    type Body = Value;
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
        paths: &[],
        method: "POST",
        path: "kuvo/agents/api/kuvo/limits/attention",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: Some(&Shape::Primitive(Primitive::Any)),
    };
}
impl JsonStatus<200> for Attention {
    type Body = Value;
}
pub(super) struct Events;
impl RouteSpec for Events {
    type Body = ();
    const ROUTE: &'static Route = &Route {
        relay: kuvo_protocol::RelaySize::Bytes(100 * 4096),
        paths: &[],
        method: "GET",
        path: "kuvo/agents/api/kuvo/limits/events",
        feature: "",
        answers: &[(200, &Shape::Primitive(Primitive::Any))],
        body: None,
    };
}
impl JsonStatus<200> for Events {
    type Body = Value;
}
pub fn register_refresh<F, Fut, V, Checked>(
    routes: &mut Registry,
    service: Service,
    read: F,
    verify: V,
) where
    V: Fn() -> Checked + Send + Sync + 'static,
    Checked: std::future::Future<Output = ()> + Send + 'static,
    F: Fn(Option<String>, bool) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = bool> + Send + 'static,
{
    let read = Arc::new(read);
    follow_local_refreshes(service.clone(), read.clone());
    service.follow_counts(read.clone());
    let mut passive = service.peer_passive_refresh.subscribe();
    let peer_service = service.clone();
    let peer_reader = read.clone();
    tokio::spawn(async move {
        while passive.changed().await.is_ok() {
            let guard = peer_service.refreshing.clone().lock_owned().await;
            // Only due accounts, not an explicit refresh, and never fan this
            // request back out to peers.
            passive.borrow_and_update();
            launch_read(
                &peer_service,
                peer_reader.clone(),
                true,
                false,
                None,
                false,
                guard,
            );
        }
    });
    let mut turns = service.turn_refresh.subscribe();
    for provider in service.codex_changes.lock().expect("Codex changes").iter() {
        service.refresh_after_turn(provider);
    }
    let turn_service = service.clone();
    let turn_reader = read.clone();
    tokio::spawn(async move {
        loop {
            use tokio::sync::broadcast::error::{RecvError, TryRecvError};
            let first = match turns.recv().await {
                Ok(provider) => Some(provider),
                Err(RecvError::Lagged(_)) => None,
                Err(RecvError::Closed) => return,
            };
            let guard = turn_service.refreshing.clone().lock_owned().await;
            let mut providers = first.map(|provider| BTreeSet::from([provider]));
            loop {
                match turns.try_recv() {
                    Ok(provider) => {
                        if let Some(ids) = &mut providers {
                            ids.insert(provider);
                        }
                    }
                    Err(TryRecvError::Lagged(_)) => providers = None,
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
            if let Some(providers) = providers {
                // Claude's complete read is a short-lived CLI; only a turn
                // or a manual request may start it, never passive demand.
                let reads = providers.into_iter().map(|provider| {
                    let read = turn_reader.clone();
                    async move {
                        let native_claude = kuvo_agents::accounts::Provider::parse(&provider)
                            .is_some_and(|p| p.kind == kuvo_agents::accounts::AgentKind::Claude);
                        read(Some(provider), native_claude).await
                    }
                });
                futures_util::future::join_all(reads).await;
            } else {
                turn_reader(None, false).await;
            }
            drop(guard);
            turn_service.changes.send_modify(|n| *n = n.wrapping_add(1));
        }
    });
    let mut clients = routes.client_activity();
    let connected_service = service.clone();
    let connected_reader = read.clone();
    tokio::spawn(async move {
        use std::time::Duration;
        loop {
            if let Some(()) = clients.wait_for(|n| *n > 0).await.ok().map(|_| ()) {
                // Do not keep a periodic wake when the final client leaves, and don't read
                // just because a brief startup/request probe was connected for a moment.
                let mut next = tokio::time::Instant::now() + Duration::from_secs(60);
                loop {
                    tokio::select! {
                        changed=clients.changed()=>{
                            if changed.is_err(){return;}
                            if *clients.borrow()==0 {break;}
                        },
                        _=timer_fires::sleep_until(Timer::UsageClientDemand, next)=>{
                            if *clients.borrow()==0 {break;}
                            start_read(&connected_service,connected_reader.clone(),false,false,None,false);
                            next=tokio::time::Instant::now()+Duration::from_secs(60);
                        }
                    }
                }
            } else {
                return;
            }
        }
    });

    let menu_service = service.clone();
    let menu_reader = read.clone();
    let mut requested = service.menu.requests();
    tokio::spawn(async move {
        while requested.changed().await.is_ok() {
            start_read(
                &menu_service,
                menu_reader.clone(),
                false,
                false,
                None,
                false,
            );
        }
    });
    let deadlines = service.clone();
    let deadline_reader = read.clone();
    tokio::spawn(async move {
        let mut changes = deadlines.changes.subscribe();
        let mut attempted = BTreeMap::<String, u64>::new();
        let mut projected_through = now();
        loop {
            let next = {
                let state = deadlines.state.lock().expect("limits lock");
                let book = deadlines.peer_book.lock().expect("peer limits");
                let read = state
                    .entries
                    .values()
                    .flat_map(|entry| {
                        let ended = engine_subscription_ended(&entry.account, Some(&entry.facts), &book);
                        let last = attempted.get(&entry.account.provider).copied();
                        entry.trails.values().filter_map(|trail| trail.check_at())
                            .filter(move |at| last.is_none_or(|last| *at > last))
                            .chain((entry.account.account.is_none() && ended).then(|| {
                                // A read that couldn't admit credentials or return a batch
                                // leaves facts.next unchanged. Keep trying, not in a busy loop.
                                let every = super::super::readings::REFRESH_INTERVAL_MS;
                                entry.facts.next.unwrap_or_else(|| {
                                    entry.facts.checked.unwrap_or(0).saturating_add(every)
                                }).max(last.map_or(0, |at| at.saturating_add(every)))
                            }))
                            .map(|at| (entry.account.provider.clone(), at))
                    })
                    .min_by_key(|(_, at)| *at)
                    .map(|(provider, at)| (Some(provider), at));
                // A reset or the end of an observation's lifetime withdraws its ring,
                // whether or not the maker can be asked again yet.
                let reset = state
                    .entries
                    .values()
                    .flat_map(|entry| {
                        entry.trails.values().flat_map(|trail| {
                            [
                                trail.current.resets_at,
                                trail.current.age_deadline(),
                                Some(trail.current.fresh_until()),
                            ]
                            .into_iter()
                            .flatten()
                        }).chain(entry.plan_deadline())
                            .chain(count_until(&entry.account.service, &entry.facts))
                    })
                    .chain(
                        book.peers
                            .iter()
                            .filter(|(key, peer)| {
                                book.roster.contains_key(*key)
                                    && book.scope.is_some()
                                    && peer.setup == book.scope
                            })
                            .flat_map(|(_, peer)| {
                                peer.accounts.iter().flat_map(|account| {
                                    account.windows.iter().flat_map(|window| {
                                        [
                                            window.resets_at,
                                            window.age_deadline(),
                                            Some(window.fresh_until()),
                                        ]
                                        .into_iter()
                                        .flatten()
                                    }).chain(count_until(&account.service, &account.facts))
                                })
                            }),
                    )
                    .filter(|at| *at > projected_through)
                    .min()
                    .map(|at| (None, at));
                read.into_iter()
                    .chain(reset)
                    .min_by_key(|(provider, at)| (*at, provider.is_some()))
            };
            if let Some((provider, at)) = next {
                tokio::select! {
                    result=changes.changed()=>{if result.is_err(){return;}},
                    _=timer_fires::sleep(Timer::UsageResetDeadline, std::time::Duration::from_millis(at.saturating_sub(now())))=>{
                        if let Some(provider) = provider {
                            // A wall-clock reset has not happened merely because
                            // its monotonic timer woke a little early.
                            if now() < at { continue; }
                            if start_read(&deadlines,deadline_reader.clone(),true,false,Some(provider.clone()),false) {
                                attempted.insert(provider, now().max(at));
                            } else if changes.changed().await.is_err(){return;}
                        } else {
                            // Timer and wall clocks can disagree by a tick. Never
                            // consume the deadline until the wall clock reaches it.
                            if !mark_projection_due(&mut projected_through, at, now()) {
                                continue;
                            }
                            let service = deadlines.clone();
                            let _ = tokio::task::spawn_blocking(move || service.answer(projected_through)).await;
                            deadlines.changes.send_modify(|n| *n = n.wrapping_add(1));
                        }
                    }
                }
            } else if changes.changed().await.is_err() {
                return;
            }
        }
    });
    let reader = read.clone();
    let manual = service.clone();
    let attention = service.clone();
    let attention_reader = read.clone();
    let verify = Arc::new(verify);
    let verify_attention = verify.clone();
    routes.register::<Attention, _, _>(Access::Any, move |_| {
        let (service, read) = (attention.clone(), attention_reader.clone());
        let verify = verify_attention();
        async move {
            verify.await;
            let queued = tokio::spawn({
                let service = service.clone();
                async move {
                    let guard = service.refreshing.clone().lock_owned().await;
                    let providers = sign_ins(&service);
                    let reads = providers.into_keys().map(|provider| {
                        let read = read.clone();
                        async move { read(Some(provider), false).await }
                    });
                    futures_util::future::join_all(reads).await;
                    drop(guard);
                    service.changes.send_modify(|n| *n = n.wrapping_add(1));
                    let _ = service.remote_refresh.send(false);
                }
            });
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), queued).await;
            Ok(RouteReply::json::<200>(service.answer(now())))
        }
    });
    routes.register::<Refresh, _, _>(Access::Any, move |_| {
        let (service, read) = (manual.clone(), reader.clone());
        let verify = verify();
        async move {
            use std::sync::atomic::Ordering::Relaxed;
            verify.await;
            let sign_ins = sign_ins(&service);
            let round = service.explicit_round.load(Relaxed);
            if !start_read(&service, read.clone(), true, true, None, true)
                && (round % 2 == 0 || !sampled(&service, &sign_ins))
            {
                // A passive or peer-selected read is not a full manual round.
                // Honor the press after it, unless another client round did.
                // Keep this request even if the current read takes longer than
                // the HTTP reply budget. Another full round can satisfy it.
                let queued = tokio::spawn({
                    let service = service.clone();
                    async move {
                        let guard = service.refreshing.clone().lock_owned().await;
                        if service.explicit_round.load(Relaxed) == round
                            || !sampled(&service, &sign_ins)
                        {
                            launch_read(&service, read, true, true, None, true, guard);
                        }
                    }
                });
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), queued).await;
            }
            let _ =
                tokio::time::timeout(std::time::Duration::from_secs(2), service.refreshing.lock())
                    .await;
            let answer = tokio::task::spawn_blocking(move || service.answer(now()))
                .await
                .map_err(|e| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Ok(RouteReply::json::<200>(answer))
        }
    });
    routes.register::<Events,_,_>(Access::Any, move |call| {
        let (service,read)=(service.clone(),read.clone());
        async move {
            let mut changed=service.changes.subscribe();
            let mut setup=service.settings.setup_handle();
            // (A cap typed on another computer moves what a conversation's card says, as a reading does.)
            let settings=service.settings.clone();
            let shared=move || (settings.ring_pins().ok(), settings.pause_caps());
            let mut known=shared();
            let mut follow_setup=true;
            let mut heartbeat=timer_fires::interval(Timer::UsageLimitHeartbeat, std::time::Duration::from_secs(15));
            let mut demand=timer_fires::interval(Timer::UsageDemand, std::time::Duration::from_secs(60));
            heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            demand.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let stream=async_stream::try_stream!{
                yield kuvo_server::JsonLine::new(json!({"changed":true}))?;
                loop {
                    tokio::select!{
                        _=call.cancel.cancelled()=>break,
                        update=changed.changed()=>{
                            if update.is_err(){break;}
                            yield kuvo_server::JsonLine::new(json!({"changed":true}))?;
                        }
                        watching=setup.changed(), if follow_setup=>{
                            follow_setup=watching;
                            let current=shared();
                            if current!=known {
                                known=current;
                                yield kuvo_server::JsonLine::new(json!({"changed":true}))?;
                            }
                        },
                        _=heartbeat.tick()=>yield kuvo_server::JsonLine::new(json!({"heartbeat":true}))?,
                        _=demand.tick()=>{start_read(&service,read.clone(),false,false,None,false);},
                    }
                }
            };
            Ok(RouteReply::ndjson::<200>(stream))
        }
    });
}
/// Reads this computer's sign-ins another computer asked to refresh (the circle it shows is
/// held here). A listener that fell behind lost which ones were asked, so it reads them all
/// rather than stopping: a stopped listener would leave those circles unrefreshed for good.
pub(super) fn follow_local_refreshes<F, Fut>(
    service: Service,
    read: Arc<F>,
) -> tokio::task::JoinHandle<()>
where
    F: Fn(Option<String>, bool) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = bool> + Send + 'static,
{
    use tokio::sync::broadcast::error::RecvError;
    let mut requests = service.local_refresh.subscribe();
    tokio::spawn(async move {
        loop {
            let mut asked = match requests.recv().await {
                Ok(ids) => Some(ids.into_iter().collect::<BTreeSet<_>>()),
                Err(RecvError::Lagged(_)) => None,
                Err(RecvError::Closed) => return,
            };
            // A peer request is demand, not a periodic tick. Wait for a
            // running reader rather than losing the request at its lock.
            let guard = service.refreshing.clone().lock_owned().await;
            // All requests received during the preceding read can share this
            // round. A lagged queue means we must read every local sign-in.
            loop {
                use tokio::sync::broadcast::error::TryRecvError;
                match requests.try_recv() {
                    Ok(ids) => {
                        if let Some(asked) = &mut asked {
                            asked.extend(ids);
                        }
                    }
                    Err(TryRecvError::Lagged(_)) => asked = None,
                    Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                }
            }
            let provider = {
                let state = service.state.lock().expect("limits lock");
                let mut local = state
                    .entries
                    .values()
                    .filter(|entry| {
                        asked
                            .as_ref()
                            .is_none_or(|ids| ids.contains(&entry.account.row(&service.key)))
                    })
                    .map(|entry| entry.account.provider.clone())
                    .collect::<Vec<_>>();
                // The sending computer may still know the old account ID
                // of a replaced sign-in. Read current sign-ins if any target
                // is no longer here, instead of losing that request.
                (local.len() == 1 && asked.as_ref().is_some_and(|ids| ids.len() == 1))
                    .then(|| local.remove(0))
            };
            launch_read(&service, read.clone(), true, true, provider, false, guard);
        }
    })
}
pub(super) fn start_read<F, Fut>(
    service: &Service,
    read: Arc<F>,
    manual: bool,
    explicit: bool,
    provider: Option<String>,
    fanout: bool,
) -> bool
where
    F: Fn(Option<String>, bool) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = bool> + Send + 'static,
{
    if let Ok(guard) = service.refreshing.clone().try_lock_owned() {
        launch_read(service, read, manual, explicit, provider, fanout, guard);
        true
    } else {
        false
    }
}

/// When a count of resets is too old to offer, or its first one expires.
fn count_until(service: &Provider, facts: &super::super::plan_facts::Facts) -> Option<u64> {
    counts::Count::of(service, facts).map(|count| count.until())
}

fn sign_ins(service: &Service) -> BTreeMap<String, String> {
    service
        .state
        .lock()
        .expect("limits lock")
        .entries
        .iter()
        .map(|(provider, entry)| (provider.clone(), entry.account.sign_in.clone()))
        .collect()
}

fn sampled(service: &Service, sign_ins: &BTreeMap<String, String>) -> bool {
    *service.explicit_sign_ins.lock().expect("manual sign-ins") == *sign_ins
}

fn launch_read<F, Fut>(
    service: &Service,
    read: Arc<F>,
    manual: bool,
    explicit: bool,
    provider: Option<String>,
    fanout: bool,
    guard: tokio::sync::OwnedMutexGuard<()>,
) where
    F: Fn(Option<String>, bool) -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = bool> + Send + 'static,
{
    use std::sync::atomic::Ordering::Relaxed;
    if explicit && fanout {
        *service.explicit_sign_ins.lock().expect("manual sign-ins") = sign_ins(service);
        service.ask_counts(now());
        service.explicit_round.fetch_add(1, Relaxed);
    }
    let service = service.clone();
    tokio::spawn(async move {
        let before = explicit.then(|| service.checked_times());
        let transport_failed = read(provider, explicit).await;
        if let Some(before) = before {
            let failed = service.round_failed(&before, transport_failed);
            service.refresh_failed.store(failed, Relaxed);
            if !failed {
                service.refresh_completed.store(now(), Relaxed);
            }
            if fanout {
                service.explicit_round.fetch_add(1, Relaxed);
            }
        }
        drop(guard);
        // Only the initiating client round asks peers, after local sign-ins
        // and their readings are known. A peer asked to read never fans out.
        if fanout || !manual {
            let _ = service.remote_refresh.send(fanout);
        }
        let _ = tokio::task::spawn_blocking({
            let service = service.clone();
            move || service.answer(now())
        })
        .await;
        service.changes.send_modify(|n| *n = n.wrapping_add(1));
    });
}

async fn read_limits(service: Service) -> Result<Value, Refusal> {
    tokio::task::spawn_blocking(move || service.answer(now()))
        .await
        .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

pub fn register<F, Fut>(routes: &mut Registry, service: Service, verify: F)
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let service_pin = service.clone();
    let verify = Arc::new(verify);
    let verify_pin = verify.clone();
    routes.register::<RingPin, _, _>(Access::Any, move |call| {
        let service = service_pin.clone();
        let verify = verify_pin();
        async move {
            let body = call.body;
            let agent = body["agent"].as_str()
                .filter(|name| view::ring_provider(name))
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Choose a provider."))?;
            let based = body.get("based").filter(|v| v.is_string() || v.is_null())
                .ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, "Read the usage card before changing its ring."))?;
            let row = match body.get("row") {
                Some(Value::Null) => None,
                Some(Value::String(row)) => Some(row.as_str()),
                _ => return Err(Refusal::new(StatusCode::BAD_REQUEST, "Choose an account, or clear the choice.")),
            };
            verify.await;
            if let Some(row) = row {
                let limits = read_limits(service.clone()).await?;
                let allowed = limits["data"]["rows"].as_array().is_some_and(|rows| {
                    rows.iter().any(|r| view::rail_key(r) == agent && r["id"] == row && view::pin_allowed(r))
                });
                if !allowed {
                    return Err(Refusal::new(StatusCode::NOT_FOUND, "This account is no longer available. Read the usage card and choose again."));
                }
            }
            if let Some(receipt) = service.settings.set_ring_pin(agent, row, based).await? {
                return Ok(RouteReply::json::<202>(json!({"data":receipt})));
            }
            service.changes.send_modify(|n| *n = n.wrapping_add(1));
            read_limits(service).await.map(RouteReply::json::<200>)
        }
    });
    routes.register::<Get, _, _>(Access::Any, move |_| {
        let service = service.clone();
        let verify = verify();
        async move {
            verify.await;
            read_limits(service).await.map(RouteReply::json::<200>)
        }
    });
}
