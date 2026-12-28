//! Seat history and Insight pages use the same authenticated relay as limits.
//! No work is scheduled for an isolated computer, and heartbeats don't re-read
//! or price the source logs.
use kuvo_os::timer_fires::Timer;
use kuvo_peers::{
    PeerMailParts,
    directory::Announcement,
    relay::{RelayEvent, RelayHandle},
    setup_lists::{Reader, View, USAGE_FALLBACK_REVISION, USAGE_ON_DEMAND},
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
use std::{collections::{BTreeMap, BTreeSet}, sync::Arc};

#[derive(Default)]
struct Sent {
    digest: Option<String>,
    fallback_revision: Option<String>,
    at: i64,
    asked: i64,
    read_for: i64,
    // The next pull acknowledges this page. A local change before
    // then must not replay it from the last acknowledged cursor.
    awaiting_pull: bool,
    pending: Option<Cursor>,
    summary: Option<Value>,
    screen: Option<String>,
    separate_copy: bool,
    next_page: i64,
    // Only another screen read can request a continuation at screen speed.
    more: bool,
    copy_at: i64,
    copying: bool,
    // A legacy receiver ignores check. Give it one offer from the
    // last cursor it acknowledged if it doesn't request a page.
    resume: Option<i64>,
    // Its last pull said it reads packed pages. A release before them never says so.
    packed: bool,
    // Until when what this computer counts afresh is sent to one that asked for a new count, and
    // otherwise asks itself.
    counts_until: i64,
}
// Lagged leaves the inbox full. An expensive response to that error can
// itself guarantee another overrun before even one message has been read.
#[derive(Default)]
struct Repair {
    lagged: bool,
    next: i64,
}
impl Repair {
    fn due(&mut self, now: i64) -> bool {
        if !self.lagged || now < self.next {
            return false;
        }
        self.lagged = false;
        self.next = now.saturating_add(60_000);
        true
    }
}

fn probe(
    sent: &Sent,
    snapshot: &Snapshot,
    now: i64,
    missing: bool,
    refresh: bool,
    peer: &Announcement,
) -> Value {
    // Resume with a delta if the local copy changed while offline.
    // Older readers only know fallback flags from a whole copy.
    let flags_changed = sent.fallback_revision.as_ref() != Some(&snapshot.fallback_revision);
    let mut mail = if flags_changed && peer.supports(USAGE_FALLBACK_REVISION) {
        snapshot.probe(now)
    } else if flags_changed {
        snapshot.full(now, false, false)
    } else if sent.digest.as_ref().is_some_and(|old| old != &snapshot.digest) {
        snapshot.recent(now)
    } else {
        snapshot.probe(now)
    };
    mail["check"] = json!(true);
    if missing {
        mail["ask"] = json!(true);
    }
    if refresh {
        mail["refresh"] = json!(true);
    }
    mail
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
async fn send_insight(relay: &RelayHandle, host: Host, mail: Mail, packed: bool, at: i64) -> bool {
    let Ok(body) = mail.into_wire(packed) else {
        return false;
    };
    send(relay, host, body, at).await
}
// The reader alone knows the committed cursor. A sender's last served cursor
// can trail by a full page. Start at the reader's position, and only advance
// after its commit. These messages never schedule another wake or refresh.
async fn receive_closing(service: &Service, relay: &RelayHandle, host: Host, value: Value) {
    let Some(token) = value["closing"].as_str().filter(|token| token.len() == 16).map(str::to_owned)
        else { return };
    let id = encode(&host.key);
    let worker = service.clone();
    let reply = blocking(move || {
        let cursor = if value["action"] == "closing" {
            worker.peer_cursor(&id)?
        } else {
            match Mail::from_wire(value) {
                Some((page @ Mail::Page { more: true, .. }, _)) => worker.take_page(&id, page)?,
                Some((page @ Mail::Page { more: false, .. }, _)) => {
                    if worker.take_last_page(&id, page)? {
                        return Ok(Some(json!({"kind":"insights","action":"closed"})));
                    }
                    None
                }
                _ => None,
            }
        };
        Ok(cursor.map(|cursor| Mail::Pull { cursor, refresh: false }.into_wire(false)).transpose()?)
    }).await;
    if let Some(Some(mut reply)) = reply {
        reply["closing"] = json!(token);
        send(relay, host, reply, limits::now() as i64).await;
    }
}

/// Called under the rental gate's drain fence and a single short deadline.
/// This temporary subscription owns no work beyond that deadline.
pub(super) async fn before_sleep(service: &Service, directory: &Reader, relay: &RelayHandle) {
    let view = directory.view();
    if !view.relay_connected { return; }
    let mut readers = BTreeMap::new();
    for peer in &view.roster.members {
        let id = encode(&peer.key);
        if view.advertises(&peer.key, "rental.guest") || view.peer_is_away(&id, directory.now())
            || !view.confirmed_announcement(&id).is_some_and(|said|
                said.supports("sandbox.work") && said.supports("usage.insights"))
        {
            continue;
        }
        if let Some(host) = peer.host() {
            readers.insert(id, (host, None::<Cursor>, false));
        }
    }
    if readers.is_empty() { return; }
    let mut random = [0; 12];
    if getrandom::fill(&mut random).is_err() { return; }
    let token = encode(&random);
    service.recount().await;
    let Some(mut inbox) = relay.subscribe() else { return };
    for (host, _, _) in readers.values() {
        send(relay, host.clone(), json!({"kind":"insights","action":"closing","closing":token}), directory.now()).await;
    }
    let mut parts = PeerMailParts::default();
    while !readers.is_empty() {
        let Ok(event) = inbox.recv().await else { break };
        let RelayEvent::Mail { key, envelope, .. } = event.as_ref() else { continue };
        let id = encode(key);
        let Some((host, expected, sent_last)) = readers.get_mut(&id) else { continue };
        let Some(value) = parts.take(&id, envelope) else { continue };
        if value["kind"] != "insights" || value["closing"] != token { continue; }
        if *sent_last {
            if value["action"] == "closed" { readers.remove(&id); }
            continue;
        }
        let Some((Mail::Pull { cursor, refresh: false }, _)) = Mail::from_wire(value) else { continue };
        if expected.as_ref().is_some_and(|next| *next != cursor) { continue; }
        let current = directory.view();
        if !current.relay_connected || current.away(key) || current.roster.member(key).is_none() { break; }
        let worker = service.clone();
        let Some(Some(page)) = blocking(move || worker.peer_page(&id, cursor, false)).await else { continue };
        let Mail::Page { more, next, epoch, .. } = &page else { continue };
        *expected = Some(Cursor { after: *next, epoch: Some(epoch.clone()) });
        *sent_last = !more;
        let Ok(mut wire) = page.into_wire(true) else { continue };
        wire["closing"] = json!(token);
        send(relay, host.clone(), wire, directory.now()).await;
    }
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
    history: bool,
    summary: Option<Value>,
    at: i64,
) -> bool {
    let service = service.clone();
    let id = id.to_owned();
    let read = blocking(move || Ok((service.peer_cursor(&id)?, history.then(|| service.history_revision(&id))))).await;
    let Some((Some(cursor), history)) = read else {
        return false;
    };
    let Ok(mut body) = (Mail::Pull { cursor, refresh }).into_wire(false) else {
        return false;
    };
    if let Some(summary) = summary {
        body["summary"] = summary;
    }
    if let Some(history) = history {
        body["usage"] = history;
    }
    send(relay, host, body, at).await
}
async fn page(
    service: &Service,
    relay: &RelayHandle,
    id: &str,
    host: Host,
    cursor: Cursor,
    remember: bool,
    at: i64,
    sent: &mut Sent,
) {
    let service = service.clone();
    let id = id.to_owned();
    if remember && let Some(request) = sent.summary.take() {
        let reader = service.clone();
        let peer = id.clone();
        let after = cursor.after;
        if let Some(Some(reply)) = blocking(move || reader.peer_summary(&peer, request, after)).await {
            send(relay, host, reply, at).await;
            return;
        }
    }
    let Some(Some(mail)) = blocking(move || service.peer_page(&id, cursor, remember)).await else {
        return;
    };
    // A lost page recovers from the reader's committed cursor. A later
    // pull acknowledges progress even if the screen closed in between.
    let advancing = matches!(&mail, Mail::Page { after, next, reset, .. } if *reset || next > after);
    // A full history can span thousands of pages. Pace only multi-page
    // catch-up, leaving the event loop free to drain other relay mail.
    if matches!(&mail, Mail::Page { more: true, .. }) {
        sent.next_page = at.saturating_add(NEXT_PAGE);
    }
    sent.awaiting_pull = send_insight(relay, host, mail, sent.packed, at).await && advancing;
}

// The Insights screen reads every two seconds while updating and every
// twenty seconds once caught up. Neither interval schedules a pull here.
const NEXT_PAGE: i64 = 2_000;
const LOOK_AGAIN: i64 = 15_000;
// A daily copy drains a backlog at most one hundred records per minute.
const COPY_PAGE: i64 = 60_000;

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
    let now = limits::now() as i64;
    let standby: BTreeSet<_> = view.roster.members.iter()
        .filter(|m| view.on_standby(&m.key, now)).map(|m| encode(&m.key)).collect();
    let connected: BTreeSet<_> = view
        .pending("usage.insights", |_| false)
        .into_iter()
        .map(|c| c.id)
        .filter(|id| !standby.contains(id))
        .collect();
    let unsupported = view
        .roster
        .members
        .iter()
        .filter(|m| m.address.is_some() && !view.away(&m.key))
        .map(|m| encode(&m.key))
        .filter(|key| !connected.contains(key) && !standby.contains(key))
        .collect();
    Scope {
        setup: scope_id.clone(),
        own: view.roster.here.as_ref().map(|key| encode(key)),
        peers: if scope_id.is_some() {
            names
        } else {
            BTreeMap::new()
        },
        historical: setup.insight_origins(),
        rentals: view.roster.members.iter().filter(|peer| view.wakes_by_itself(&peer.key))
            .map(|peer| encode(&peer.key)).collect(),
        on_demand: connected.iter().filter(|id| on_demand(view, id)).cloned().collect(),
        connected,
        unsupported,
        cut_off: !view.relay_connected,
    }
}

/// COMPAT(2027-06-25): 0.8.0-beta.103 and earlier don't ask for usage and are sent each change.
/// Goes when all supported peers and rollback releases name it.
fn on_demand(view: &View, id: &str) -> bool {
    view.announcement(id).is_some_and(|peer| peer.supports(USAGE_ON_DEMAND))
}

/// What tells the usage service which computers there are and which it reaches. By itself, as all
/// else here can wait for the index, for as long as a first count or a migration takes, and what
/// Insights says of the others goes by this.
#[derive(Clone)]
struct Names {
    service: Service,
    directory: Reader,
    setup: SetupHandle,
    // Whether the relay was reached when they were last told. One at a time, each as it is then.
    reached: Arc<tokio::sync::Mutex<Option<bool>>>,
}
impl Names {
    async fn tell(&self) {
        let mut reached = self.reached.lock().await;
        let view = self.directory.view();
        if reached.replace(view.relay_connected) != Some(view.relay_connected) {
            self.service.reach_changed(limits::now() as i64);
        }
        let (service, scope) = (self.service.clone(), scope(&view, &self.setup));
        let _ = blocking(move || service.peer_roster(scope)).await;
    }

    async fn follow(self) {
        const AGAIN: u64 = 60_000;
        let (mut directory, mut rosters, mut setup) = (self.directory.clone(), self.setup.rosters(), self.setup.clone());
        let mut ages = tokio::task::JoinSet::new();
        let mut again = None::<u64>;
        loop {
            self.tell().await;
            let read;
            (read, again) = reads_ages(self.service.peer_ages_due(), !ages.is_empty(), again, limits::now());
            if read {
                let service = self.service.clone();
                ages.spawn(blocking(move || service.peer_ages()));
            }
            tokio::select! {
                changed = directory.changed() => if changed.is_err() { return },
                changed = rosters.changed() => if changed.is_err() { return },
                changed = setup.changed() => if !changed { return },
                Some(read) = ages.join_next(), if !ages.is_empty() => if !matches!(read, Ok(Some(()))) {
                    again = Some(limits::now() + AGAIN);
                },
                _ = super::usage_peers::at_deadline(Timer::UsageHistoryDeadline, again), if again.is_some() => {}
            }
        }
    }
}

/// Whether the ages are read now, and when to look again after a read that failed: never with
/// nothing due, and never at a time that's over.
fn reads_ages(due: bool, reading: bool, again: Option<u64>, now: u64) -> (bool, Option<u64>) {
    let waits = again.filter(|at| due && *at > now);
    (due && !reading && waits.is_none(), waits)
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
    let names = Names { service: service.clone(), directory: directory.clone(), setup: setup.clone(), reached: Arc::default() };
    let mut naming = tokio::task::JoinSet::new();
    naming.spawn(names.clone().follow());
    let mut updates = service.subscribe_index();
    let mut manual = service.subscribe_manual();
    let mut looks = service.subscribe_looks();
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
    let mut next_push = 0;
    let mut repair = Repair::default();
    let mut force = false;
    let mut looking = false;
    loop {
        let view = directory.view();
        let now = limits::now() as i64;
        let scope = scope(&view, &setup);
        let scope_id = scope.setup.clone();
        let hosts = view
            .roster
            .members
            .iter()
            .filter(|m| !view.on_standby(&m.key, now))
            .filter_map(|m| Some((encode(&m.key), m.host()?)))
            .filter(|(id, _)| scope.peers.contains_key(id))
            .collect::<BTreeMap<_, _>>();
        if scope != last_scope {
            names.tell().await;
            if scope_id != last_scope.setup || scope.historical != last_scope.historical {
                told.clear();
                pulled.clear();
                tell_pages = true;
            }
            told.retain(|key, sent| {
                if hosts.contains_key(key) { return true; }
                if !scope.rentals.contains(key) || !scope.peers.contains_key(key) { return false; }
                // Forget pending requests when the guest leaves. Remember what it
                // already received so reconnecting needn't replay a snapshot.
                *sent = Sent {
                    digest: sent.digest.take(),
                    fallback_revision: sent.fallback_revision.take(),
                    at: sent.at,
                    ..Default::default()
                };
                true
            });
            pulled.retain(|key, _| hosts.contains_key(key));
            parts.retain(|key| hosts.contains_key(key));
            last_scope = scope;
        }
        if view.relay_connected && !connected {
            // Each receiver asks from its durable cursor. A push from the
            // sender's last observation can be a page behind after a drop.
            for id in hosts.keys() {
                let sent = told.entry(id.clone()).or_default();
                sent.resume = Some(now.saturating_add(5_000));
                sent.pending = None;
                sent.at = 0;
            }
            pulled.clear();
            tell_pages = false;
            repair = Repair::default();
        }
        connected = view.relay_connected;
        let mut deadline = None;
        let mut wake = |at: i64| deadline = Some(deadline.map_or(at, |old: i64| old.min(at)));
        let looked = looks.borrow().clone();
        let on_demand: BTreeSet<_> = hosts.keys().filter(|id| on_demand(&view, id)).cloned().collect();
        if connected && !hosts.is_empty() {
            if repair.due(now) {
                for sent in told.values_mut() {
                    sent.at = 0;
                }
                pulled.clear();
            }
            if repair.lagged {
                wake(repair.next);
            }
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
            // (Those that ask for it get it as they ask.)
            let unasked = on_demand.len() < hosts.len();
            if unasked && (cached.is_none() || force || dirty && due.is_none_or(|at| at <= now)) {
                cached = snapshot(&service, now).await;
                built = Some(now);
                dirty = false;
            } else if unasked && dirty && let Some(at) = due {
                wake(at);
            }
            if let Some(snapshot) = cached.as_ref().filter(|_| unasked) {
                for (id, host) in hosts.iter().filter(|(id, _)| !on_demand.contains(*id)) {
                    let sent = told.entry(id.clone()).or_default();
                    let mail = if sent.at == 0 {
                        // The directory wakes us on first announcement. Until
                        // then we can still answer explicit requests below.
                        let Some(peer) = view.confirmed_announcement(id) else { continue };
                        if view.away(&host.key) { continue; }
                        Some(probe(sent, snapshot, now, !service.has_history(id), force, peer))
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
                        let asked = mail["ask"] == true;
                        if send(&relay, host.clone(), mail, now).await {
                            if asked {
                                sent.asked = now;
                            }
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
            } else if unasked {
                wake(now.saturating_add(60_000));
            }
            // Coalesce index notifications independently from requested pages.
            let push = tell_pages && (force || now >= next_push);
            if push {
                next_push = now.saturating_add(5_000);
                tell_pages = false;
            } else if tell_pages {
                wake(next_push);
            }
            for (id, host) in &hosts {
                let sent = told.entry(id.clone()).or_default();
                let interval = if sent.more { NEXT_PAGE } else { LOOK_AGAIN };
                let due = pulled.get(id).is_none_or(|at| now.saturating_sub(*at) >= interval);
                let different = sent.screen.as_deref() != looked.summary_key();
                if (force || looking && looked.includes(id) && (due || different)) && !view.away(&host.key) {
                    sent.screen = looked.summary_key().map(str::to_owned);
                    pulled.insert(id.clone(), now);
                    if sent.screen.is_none() { sent.copying = false; }
                    // Don't ask twice at the same cursor if this page is
                    // slow. Only an advancing answer enables the fast pace.
                    sent.more = false;
                    let summary = if looking { service.summary_pull(id, &looked) } else { None };
                    if ask(&service, &relay, id, host.clone(), force, looked.at_history(now), summary, now).await {
                        service.asked(id, limits::now() as i64);
                    }
                }
                if on_demand.contains(id) {
                    // A screen read takes priority. Never include account
                    // hours or request a recount in the daily cursor probe.
                    if !view.away(&host.key) && view.confirmed_announcement(id).is_some() {
                        let recent = if sent.separate_copy { 0 } else {
                            pulled.get(id).copied().unwrap_or(0).saturating_add(LOOK_AGAIN)
                        };
                        if now >= sent.copy_at.max(recent) {
                            let worker = service.clone();
                            let peer = id.clone();
                            if let Some((at, cursor)) = blocking(move || worker.daily_copy(&peer, now)).await {
                                sent.copy_at = at;
                                if let Some(cursor) = cursor {
                                    let mail = Mail::Pull { cursor, refresh: false };
                                    sent.copying = send_insight(&relay, host.clone(), mail, false, now).await;
                                    sent.more = false;
                                    pulled.insert(id.clone(), now);
                                }
                            } else {
                                sent.copy_at = now.saturating_add(COPY_PAGE);
                            }
                        }
                        wake(sent.copy_at.max(recent));
                    }
                    if sent.pending.is_some() && now < sent.next_page {
                        wake(sent.next_page);
                    } else if let Some(cursor) = sent.pending.take() {
                        page(&service, &relay, id, host.clone(), cursor, true, now, sent).await;
                    } else if push && now < sent.counts_until && !sent.awaiting_pull {
                        let worker = service.clone();
                        let id_copy = id.clone();
                        if let Some(Some(cursor)) = blocking(move || worker.served_cursor(&id_copy)).await {
                            page(&service, &relay, id, host.clone(), cursor, false, now, sent).await;
                        }
                    }
                    continue;
                }
                // An absent computer cannot advance its cursor. Replaying the
                // same page on every local change only fills the relay.
                if sent.pending.is_none() && view.confirmed_announcement(id).is_none() {
                    continue;
                }
                if let Some(at) = sent.resume.filter(|at| *at > now) {
                    wake(at);
                    continue;
                }
                let resume = sent.resume.take().is_some();
                if sent.pending.is_some() && now < sent.next_page {
                    wake(sent.next_page);
                } else if let Some(cursor) = sent.pending.take() {
                    page(&service, &relay, id, host.clone(), cursor, true, now, sent).await;
                } else if (resume || push && !sent.awaiting_pull) && !view.away(&host.key) {
                    let worker = service.clone();
                    let id_copy = id.clone();
                    if let Some(Some(cursor)) =
                        blocking(move || worker.served_cursor(&id_copy)).await
                    {
                        page(&service, &relay, id, host.clone(), cursor, false, now, sent).await;
                    }
                }
            }
        }
        force = false;
        looking = false;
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
            changed=updates.changed()=>{if changed.is_err(){break;}dirty=true;tell_pages=true;
                // What was counted afresh for another computer goes with its next question.
                let now=limits::now() as i64;
                if told.values().any(|sent|now<sent.counts_until){built=None;}
            },
            changed=limit_updates.changed()=>{if changed.is_err(){break;}},
            changed=looks.changed()=>{if changed.is_err(){break;} looking=true;},
            request=manual.recv()=>{if request.is_ok(){force=true;dirty=true;built=None;tell_pages=true;}},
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
                            let check=value["check"]==true;
                            let refresh=value["refresh"]==true;
                            let worker=service.clone();let id_copy=id.clone();
                            let Some(Some(missing))=blocking(move||worker.take_history(&id_copy,&value,now)).await else{continue;};
                            let entry=told.entry(id.clone()).or_default();
                            if refresh&&now.saturating_sub(entry.read_for)>=60_000{
                                entry.read_for=now;
                                let worker=service.clone();
                                tokio::spawn(async move{worker.refresh_usage().await;});
                            }
                            // A sender can reconnect while we remain online.
                            // Ask at our committed offset even if its last
                            // page was lost before this check.
                            if check && pulled.get(&id).is_some_and(|at| now.saturating_sub(*at) > 2_000) {
                                pulled.remove(&id);
                            }
                            let ask = missing && now.saturating_sub(entry.asked) >= 60_000;
                            if ask_back || ask || check {
                                if cached.is_none(){cached=snapshot(&service,now).await;built=Some(now);}
                                if let Some(snapshot)=&cached{
                                    let mut reply = if ask_back {
                                        snapshot.full(now, false, false)
                                    } else {
                                        snapshot.heartbeat(now)
                                    };
                                    if ask { reply["ask"] = json!(true); }
                                    if send(&relay,host,reply,now).await {
                                        if ask { entry.asked = now; }
                                        if ask_back {
                                            entry.digest = Some(snapshot.digest.clone());
                                            entry.fallback_revision = Some(snapshot.fallback_revision.clone());
                                            entry.at = now;
                                        }
                                    }
                                }
                            }
                        }
                        Some("insights") if value.get("closing").is_some() => {
                            // Guest pulls and receipts go exclusively to the bounded drain
                            // subscription. Never feed them to the normal daily copier too.
                            if view.wakes_by_itself(key) && view.advertises(key, "sandbox.work") {
                                receive_closing(&service, &relay, host, value).await;
                            }
                        }
                        Some("insights")=>{
                            if value["action"] == "summary" {
                                let sent = told.entry(id.clone()).or_default();
                                if !sent.screen.as_ref().is_some_and(|key| value["key"] == *key) { continue; }
                                let worker = service.clone();
                                if let Some(ready) = blocking(move || worker.take_summary(&id, value, now)).await {
                                    sent.more = !ready;
                                    sent.separate_copy = true;
                                }
                                continue;
                            }
                            let summary=value.get("summary").cloned();
                            let hours=value.get("usage").cloned();
                            let Some((mail,packed))=Mail::from_wire(value)else{continue;};
                            let now=limits::now() as i64;
                            if let Some(has)=hours {
                                if cached.is_none() || dirty && built.is_none_or(|at|at.saturating_add(LOOK_AGAIN)<=now) {
                                    cached=snapshot(&service,now).await;built=Some(now);dirty=false;
                                }
                                if let Some(snapshot)=&cached {
                                    send(&relay,host.clone(),snapshot.since(&has,now),now).await;
                                }
                            }
                            match mail{
                                Mail::Pull{cursor,refresh}=>{
                                    // One pending request per authenticated computer.
                                    let entry=told.entry(id.clone()).or_default();
                                    entry.pending = Some(cursor);
                                    entry.summary = summary;
                                    entry.packed = packed;
                                    entry.resume = None;
                                    if refresh{
                                        if now.saturating_sub(entry.read_for)>=60_000{
                                            entry.read_for=now;
                                            entry.counts_until=now.saturating_add(60_000);
                                            let worker=service.clone();tokio::spawn(async move{worker.recount().await;});
                                        }
                                    }
                                }
                                mail@Mail::Page{more,..}=>{
                                    let worker=service.clone();let id_copy=id.clone();
                                    let sent = told.entry(id).or_default();
                                    let next = std::mem::take(&mut sent.copying).then(|| now.saturating_add(COPY_PAGE));
                                    // The last nonempty page already confirms freshness.
                                    // An extra pull would only get an empty answer.
                                    if let Some(Some(_)) = blocking(move || worker.take_page_for_copy(&id_copy, mail, next)).await {
                                        if next.is_none() {
                                            sent.separate_copy = false;
                                            sent.more = more;
                                        }
                                        if more && let Some(at) = next {
                                            sent.copy_at = at;
                                        }
                                    }
                                }
                            }
                        }
                        _=>{}
                    }
                },
                // A busy inbox may have dropped any kind of mail. Recheck
                // cursors and digests once instead of flooding it with copies.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>{repair.lagged=true;},
                Err(tokio::sync::broadcast::error::RecvError::Closed)=>break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_services::usage::history_peers::{Book, Told, bounded, digest, fallback_revision};
    use tokio::sync::broadcast::{channel, error::TryRecvError};

    fn current_peer() -> Announcement {
        Announcement {
            features: Some(vec![USAGE_FALLBACK_REVISION.into()]),
            ..Default::default()
        }
    }

    #[test]
    fn a_failed_read_of_the_ages_is_tried_once_a_minute_and_only_while_any_are_due() {
        let (now, later) = (1_000, 61_000);
        assert_eq!(reads_ages(true, false, None, now), (true, None));
        assert_eq!(reads_ages(true, true, None, now), (false, None));
        assert_eq!(reads_ages(true, false, Some(later), now), (false, Some(later)));
        assert_eq!(reads_ages(true, false, Some(later), later), (true, None));
        // All of it came meanwhile: nothing is left to wake for, now or when the minute is over.
        assert_eq!(reads_ages(false, false, Some(later), now), (false, None));
        assert_eq!(reads_ages(false, false, Some(later), later), (false, None));
    }

    #[test]
    fn the_first_offer_after_restart_updates_an_older_receivers_fallback_prices() {
        let now = 1_794_916_800_000i64;
        let slot = now / 900_000;
        let account: Told = serde_json::from_value(json!({
            "provider":"fixture", "service":"fixture",
            "slots":{"models":["a"],"used":[[slot,0,100,0.5]],"fallback":[[slot,0]]}
        })).unwrap();
        let accounts = bounded(vec![account], now);
        let snapshot = Snapshot {
            digest: digest(&accounts),
            fallback_revision: fallback_revision(&accounts),
            accounts,
        };
        let mut old = snapshot.full(now, false, false);
        old["accounts"][0]["slots"].as_object_mut().unwrap().remove("fallback");
        let mut receiver = Book::default();
        receiver.roster(&BTreeMap::from([("worker".into(), "Worker".into())]));
        assert_eq!(receiver.take("worker", &old, now), Some(false));
        let check = probe(&Sent::default(), &snapshot, now, false, false, &current_peer());
        assert!(check.get("accounts").is_none());
        assert_eq!(receiver.take("worker", &check, now), Some(true));
        // A receiver before fallbackRevision understands flags only in a copy.
        let mut offer = probe(&Sent::default(), &snapshot, now, false, false, &Announcement::default());
        offer.as_object_mut().unwrap().remove("fallbackRevision");
        assert_eq!(receiver.take("worker", &offer, now), Some(false));
        assert_eq!(receiver.take("worker", &snapshot.probe(now), now), Some(false));
    }

    #[test]
    fn a_reconnect_with_a_full_inbox_settles_without_replaying_the_same_six_parts() {
        // A busy minute had 604 pulls for four computers, about six
        // parts per pull. Use 35 days of real slot encoding and a relay
        // subscriber which fell behind while handling the reconnect.
        let now = 1_794_916_800_000i64;
        let slot = now / 900_000;
        let used = (0..2950)
            .flat_map(|i| [0, 1].map(move |model| (slot - 2950 + i, model, 1_234_567, 1.234567)))
            .collect::<Vec<_>>();
        let account: Told = serde_json::from_value(json!({
            "provider":"fixture", "service":"fixture",
            "slots":{"models":["a","b"],"used":used}
        }))
        .unwrap();
        let accounts = bounded(vec![account], now);
        let snapshot = Snapshot {
            digest: digest(&accounts),
            fallback_revision: fallback_revision(&accounts),
            accounts,
        };
        let mut receiver = Book::default();
        receiver.roster(&BTreeMap::from([("worker".into(), "Worker".into())]));
        let remote = kuvo_wire::keys::Identity::from_bytes([2; 32], [0; 32]).public();
        let measure = |body| {
            let frames = usage_peer_mails(body, now).unwrap();
            let bytes = frames
                .iter()
                .map(|frame| frame.seal(&[1; 32], &remote).unwrap().len() + 17)
                .sum::<usize>();
            (frames.len(), bytes)
        };
        let full = snapshot.full(now, true, false);
        let (parts, bytes) = measure(full.clone());
        assert_eq!(parts, 6);
        let startup = probe(&Sent::default(), &snapshot, now, false, false, &current_peer());
        assert_eq!(measure(startup.clone()).0, 1);
        assert_eq!(receiver.take("worker", &startup, now), Some(true));
        // Reconnect after a successful send. The receiver may have missed it.
        let sent = Sent {
            digest: Some(snapshot.digest.clone()),
            fallback_revision: Some(snapshot.fallback_revision.clone()),
            ..Default::default()
        };
        assert_eq!(
            receiver.take("worker", &probe(&sent, &snapshot, now, true, false, &current_peer()), now),
            Some(true)
        );
        assert_eq!(receiver.take("worker", &full, now), Some(false));
        assert_eq!(receiver.take("worker", &startup, now), Some(false));

        let (relay, mut inbox) = channel(128);
        for _ in 0..129 {
            relay.send(()).unwrap();
        }
        let mut repair = Repair::default();
        let mut old_copies = 0;
        let mut probes = 0;
        // The old loop cleared all four send records on every Lagged.
        // With one incoming response before the next recv it stayed full.
        for round in 0..151 {
            let at = now + round * 395;
            assert!(matches!(inbox.try_recv(), Err(TryRecvError::Lagged(_))));
            old_copies += 4;
            repair.lagged = true;
            if repair.due(at) {
                probes += 4;
            }
            relay.send(()).unwrap();
        }
        // Stop adding mail, drain the backlog and run the scheduled repair.
        while inbox.try_recv().is_ok() {}
        assert!(repair.due(now + 60_000));
        assert!(!repair.due(now + 120_000));
        assert_eq!(probes, 4);
        let check = probe(&sent, &snapshot, now, false, false, &Announcement::default());
        assert_ne!(check["ask"], true);
        assert_eq!(receiver.take("worker", &check, now), Some(false));
        let (frames, size) = measure(check);
        eprintln!(
            "backlogged minute, usage alone: {} parts / {} bytes before, {} probes / {} bytes after",
            parts * old_copies,
            bytes * old_copies,
            probes * frames,
            probes * size
        );
        assert_eq!(frames, 1);
        assert!(size < 512);
    }
}
