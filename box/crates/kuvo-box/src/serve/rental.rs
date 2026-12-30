//! A rented resident renews its own lease and mirrors scheduled wake/check deadlines. This
//! also bootstraps a fresh computer through the existing installer.
use kuvo_wire::keys::{Identity, RentalHeartbeat, decode_exact, encode};
use kuvo_os::rental::{Blocked, Gate};
use kuvo_work::wakes::{self, Wakes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// The rented computers' plans, by key, from the account's rows.
pub(crate) fn plans(rows: &[kuvo_protocol::routes::types::GetKuvoComputersStatus200ComputersItemSandbox]) -> kuvo_peers::setup_lists::RentalPlans {
    rows.iter()
        .filter_map(|rental| match &rental.computer_key {
            Some(kuvo_protocol::json::Nullable::Value(key)) => Some((decode_exact::<32>(key)?, kuvo_peers::setup_lists::RentalPlan::of(rental))),
            _ => None,
        })
        .collect()
}

#[derive(Serialize, Deserialize)]
struct State {
    rental: String,
    computer: String,
    broker: String,
    nonce: u64,
    revision: u64,
    deadline: Option<u64>,
    demand_revision: u64,
    setup: Option<String>,
    #[serde(default)]
    enrolled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    invitation: Option<String>,
}

struct Guest {
    id: String,
    key: [u8; 32],
    computer: String,
    claim: Option<String>,
    url: reqwest::Url,
    http: reqwest::Client,
    file: PathBuf,
}

impl Guest {
    fn from_environment(home: &Path, key: [u8; 32]) -> Option<Self> {
        let id = std::env::var("KUVO_RENTAL_ID").ok()?;
        if !id.starts_with("sbx_")
            || id.len() > 80
            || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return None;
        }
        let mut url = reqwest::Url::parse(&std::env::var("KUVO_RENTAL_BROKER").ok()?).ok()?;
        if !(url.scheme() == "https"
            || (cfg!(debug_assertions)
                && url.scheme() == "http"
                && url.host_str() == Some("127.0.0.1")))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        // The configured origin points to the broker proxy, not an arbitrary URL from a reply.
        url.path_segments_mut()
            .ok()?
            .pop_if_empty()
            .extend(["v1", "rentals", &id]);
        let http = broker_client(home)?;
        Some(Self {
            id,
            key,
            computer: encode(&Identity::from_bytes(key, [0; 32]).public()),
            claim: std::env::var("KUVO_RENTAL_CLAIM").ok(),
            url,
            http,
            file: home.join("run/rental-broker.json"),
        })
    }

    async fn post(&self, route: &str, body: &Value) -> Option<Value> {
        let mut url = self.url.clone();
        url.path_segments_mut().ok()?.push(route);
        let mut response = self
            .http
            .post(url)
            .json(body)
            .send()
            .await
            .ok()?;
        if route == "heartbeat" && matches!(response.status().as_u16(), 401 | 403) {
            return Some(json!({"paid":false}));
        }
        response.error_for_status_ref().ok()?;
        let mut bytes = Vec::new();
        while let Some(part) = response.chunk().await.ok()? {
            if bytes.len() + part.len() > 96 * 1024 {
                return None;
            }
            bytes.extend_from_slice(&part);
        }
        serde_json::from_slice(&bytes).ok()
    }

    fn save(&self, state: &State) -> std::io::Result<()> {
        kuvo_store::files::write_secret(
            &self.file,
            &serde_json::to_vec(state).map_err(std::io::Error::other)?,
        )
    }

    async fn open(&mut self) -> Option<State> {
        // Do not overwrite a state from another enrollment or reset a nonce after corruption.
        match std::fs::read(&self.file) {
            Ok(bytes) => {
                let state: State = serde_json::from_slice(&bytes).ok()?;
                return (state.rental == self.id && state.computer == self.computer)
                    .then_some(state);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        let claim = self.claim.as_ref()?;
        let answer = self
            .post("claim", &json!({"claim":claim,"computerKey":self.computer}))
            .await?;
        let broker = answer["brokerKey"].as_str()?;
        decode_exact::<32>(broker)?;
        let state = State {
            rental: self.id.clone(),
            computer: self.computer.clone(),
            broker: broker.into(),
            nonce: 0,
            revision: 0,
            deadline: None,
            demand_revision: 0,
            setup: None,
            enrolled: false,
            invitation: None,
        };
        self.save(&state).ok()?;
        self.claim = None;
        Some(state)
    }

    async fn heartbeat(
        &self,
        state: &mut State,
        deadline: Option<u64>,
        setup: Option<String>,
        drained: bool,
        demand: Option<u64>,
        main: bool,
    ) -> Option<Value> {
        if deadline != state.deadline {
            let Some(revision) = state.revision.checked_add(1) else {
                return None;
            };
            state.revision = revision;
            state.deadline = deadline;
        }
        let Some(nonce) = state.nonce.checked_add(1) else {
            return None;
        };
        state.nonce = nonce;
        // A heartbeat requires a valid, representable wall time, not a clamped value.
        let Ok(at) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) else {
            return None;
        };
        let Ok(at) = u64::try_from(at.as_millis()) else {
            return None;
        };
        let message = RentalHeartbeat {
            nonce,
            at,
            revision: state.revision,
            deadline: state.deadline,
            drained,
            joined: setup.is_some() && setup == state.setup,
            demand_revision: demand.unwrap_or(state.demand_revision),
            // Whether it's its setup's main computer, on every heartbeat (so an old one replayed
            // can't stand): its disk isn't erased while it is.
            is_main: Some(main),
        };
        let Some(broker) = decode_exact(&state.broker) else {
            return None;
        };
        let Some(proof) = message.proof(&self.id, self.key, broker) else {
            return None;
        };
        // Persist the reservation before sending; even a lost response cannot reuse the nonce.
        if self.save(state).is_err() {
            return None;
        }
        let mut body = json!(message);
        body["proof"] = json!(proof);
        if let Some(answer) = self.post("heartbeat", &body).await {
            if let Some(revision) = answer["demandRevision"].as_u64() {
                state.demand_revision = revision;
            }
            if let Some(setup) = answer["setupId"].as_str() { state.setup = Some(setup.to_owned()); }
            // A roster confirmation may clear the broker copy before the installer finishes
            // activation. Keep the encrypted offer locally until the installer returns success.
            if !state.enrolled
                && let Some(invitation) = answer["invitation"].as_str()
            {
                state.invitation = Some(invitation.to_owned());
            }
            self.save(state).ok()?;
            return Some(answer);
        }
        None
    }
}

/// How it reaches its broker. (The broker sits behind a proxy that may turn away requests naming
/// no client.)
fn broker_client(home: &Path) -> Option<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .user_agent(kuvo_keeper::update_status::client_name(home))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .ok()
}

pub(super) struct Runtime {
    guest: Guest,
    state: State,
    gate: Gate,
}

/// How long it stays idle before it drains, as its broker's heartbeat answer says
/// (`idleSleepSeconds`): a number of seconds (a minute at least), or null for never. An older
/// broker says nothing, and that's an hour; so is anything it can't mean.
fn idle_of(answer: &Value) -> Option<Duration> {
    const LEAST: Duration = Duration::from_secs(60);
    match answer.get("idleSleepSeconds") {
        Some(Value::Null) => None,
        Some(seconds) => Some(seconds.as_u64().map_or(kuvo_os::rental::IDLE, |seconds| Duration::from_secs(seconds).max(LEAST))),
        None => Some(kuvo_os::rental::IDLE),
    }
}

/// How long before a plan that won't renew ends a sandbox that's main hands main back.
const HAND_BACK_BEFORE: Duration = Duration::from_secs(30 * 60);

fn wake_near(deadline: Option<u64>, now_ms: u64) -> bool {
    deadline.is_some_and(|at| at <= now_ms.saturating_add(120_000))
}

fn grant(gate: &Gate, answer: &Value, elapsed: Duration, sent_drained: bool) -> bool {
    let lease = answer["paidUntil"].as_u64().zip(answer["serverAt"].as_u64())
        .and_then(|(until, now)| until.checked_sub(now))
        .map(Duration::from_millis).and_then(|remaining| remaining.checked_sub(elapsed));
    if answer["paid"] == true && let Some(lease) = lease && !lease.is_zero()
        && let Some(demand) = answer["demandRevision"].as_u64() {
        gate.set_idle(idle_of(answer));
        if answer["mayWork"] == true { gate.authorize_heartbeat(lease, demand, sent_drained); }
        else { gate.keep_fenced(lease); }
        true
    } else { gate.revoke(); false }
}

/// Authorize before constructing agents or starting any automatic work. A guest whose identity
/// or entitlement cannot be verified does not run an ordinary, unmetered resident instead.
pub(super) async fn authorize(
    home: &Path,
    key: [u8; 32],
    setup: &kuvo_setup::SetupHandle,
) -> Option<Runtime> {
    let mut guest = Guest::from_environment(home, key)?;
    let mut state = guest.open().await?;
    let accepted = setup.queue_setup()?.id;
    if !state.enrolled || state.setup.as_deref() != Some(accepted.as_str()) { return None; }
    let gate = Gate::new();
    let started = std::time::Instant::now();
    let deadline = state.deadline;
    let main = setup.main_here();
    let answer = guest.heartbeat(&mut state, deadline, Some(accepted), false, None, main).await?;
    let paid = grant(&gate, &answer, started.elapsed(), false) && gate.blocked().is_none();
    // Its plan has ended, but it's still its owner's main computer: its broker started it only for
    // it to hand main to one of their computers. Its identity was proven by the heartbeat; it runs
    // fenced (its gate refuses all work) and only hands main over.
    let handing_over = !paid && main && gate.blocked() == Some(Blocked::Unpaid) && answer["paid"] == false;
    if !(paid || handing_over) || !kuvo_os::rental::activate(gate.clone()) { return None; }
    Some(Runtime { guest, state, gate })
}

pub(super) fn start(
    runtime: Runtime,
    wakes: Wakes,
    setup: kuvo_setup::SetupHandle,
    engine: kuvo_engine::Engine,
    local: kuvo_engine::LocalSessions,
    runs: Option<kuvo_agents::session_runs::SessionRuns>,
    terminals: kuvo_services::terminals::Terminals,
    resident_peers: std::sync::Arc<kuvo_peers::setup_lists::ResidentPeers>,
    mut updates: Option<crate::updates::RentalWake>,
    insights: kuvo_services::usage::insights::Service,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Runtime { guest, mut state, gate } = runtime;
        let peers = resident_peers.reader();
        if let Some(updates) = &mut updates { updates.woke(); }
        resident_peers.refresh_after_wake().await;
        // Only a debug process fixture can shorten the clock or supply a non-Linux process
        // census. Real guests always require their private service cgroup, and wait the idle
        // time their broker gives (an hour where it says none).
        #[cfg(debug_assertions)]
        let fixture_idle = (std::env::var("KUVO_TEST_PATH_ONLY").as_deref() == Ok("1"))
            .then(|| std::env::var("KUVO_TEST_RENTAL_IDLE_MS").ok()?.parse::<u64>().ok())
            .flatten().map(|ms| Duration::from_millis(ms.max(1)));
        // (Or the idle time its broker gives, with no census: "broker".)
        #[cfg(debug_assertions)]
        let fixture_broker = std::env::var("KUVO_TEST_PATH_ONLY").as_deref() == Ok("1")
            && std::env::var("KUVO_TEST_RENTAL_IDLE_MS").as_deref() == Ok("broker");
        let mut changes = wakes.changes();
        let mut timer = tokio::time::interval(Duration::from_secs(5));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut last = None;
        let mut was_drained = false;
        let mut offered_usage = false;
        let mut last_reason = None;
        let mut revoked = false;
        let mut last_handover = None;
        let mut said_main = None;
        // When its plan ends where it won't renew (a scheduled cancel), as its broker last said.
        let mut ends_at: Option<u64> = None;
        loop {
            let changed = tokio::select! {
                _ = timer.tick() => false,
                result = changes.changed() => if result.is_err() { break } else { true },
            };
                let looked = wakes.clone();
                let deadline = tokio::task::spawn_blocking(move || looked.next().map(|at| at.max(0) as u64 * 1000)).await;
            let Ok(deadline) = deadline else { continue; };
            let accepted = setup.queue_setup().map(|scope| scope.id);
            if accepted != state.setup { gate.revoke(); }
            // A main hands its role to one of the owner's other computers that answers when it's
            // idle, so that it can sleep, and when its plan has ended, so that the setup keeps a
            // main once it's gone: then busy or not, and asked again sooner. It stays awake while
            // such a computer answers, until it has heard that one took over (asleep before, it
            // would wake still thinking it's main, and never take the lapsed lease again). With
            // none answering, it stays main, and may sleep as main: whichever computer wakes next
            // takes over once its lease has lapsed, as when any main is off.
            let (main, successor) = {
                let view = peers.view();
                let successor = view.roster.members.iter().any(|member| {
                    Some(member.key) != view.roster.here && !view.away(&member.key)
                        && view.advertises(&member.key, super::account_plans::FEATURE)
                });
                (view.roster.here == view.roster.main, successor)
            };
            // Its plan has ended, or ends within half an hour without renewing: the provider stops
            // it the minute after, and it can't be woken then to hand main back.
            let ending = gate.blocked() == Some(Blocked::Unpaid)
                || ends_at.is_some_and(|at| at <= (wakes::now() as u64 + HAND_BACK_BEFORE.as_secs()) * 1000);
            let near = wake_near(deadline, kuvo_store::now_ms_u64());
            let mut busy = if near { Some("wake or watch due soon") }
            else if terminals.has_live() { Some("running terminal") }
            else if !engine.running_sessions().is_empty() { Some("running agent turn") }
            else if engine.rental_delivery_pending().await { Some("message delivery pending or unreadable") }
            else if let Some(runs) = &runs {
                match tokio::time::timeout(Duration::from_secs(3), runs.rental_busy()).await {
                    Ok(Ok(false)) => None,
                    Ok(Ok(true)) => Some("agent work, command or queued input"),
                    Ok(Err(_)) => Some("agent state unreadable"),
                    Err(_) => Some("agent check timed out"),
                }
            } else { Some("agent service unavailable") };
            let again = Duration::from_secs(if ending { 10 } else { 60 });
            if main && (busy.is_none() || ending) && last_handover.is_none_or(|at: std::time::Instant| at.elapsed() >= again) {
                last_handover = Some(std::time::Instant::now());
                let _ = setup.rental_handover(&peers).await;
            }
            // (And awake until its broker has heard that it's no longer main, once it has handed main
            // over: a sandbox asleep that last said it's main is kept past its plan.)
            if main && successor || said_main.is_some_and(|said| said != main) {
                busy.get_or_insert("main handover");
            }
            #[cfg(debug_assertions)]
            let census = {
                if let Some(idle) = fixture_idle { gate.set_idle(Some(idle)); }
                fixture_idle.is_none() && !fixture_broker
            };
            #[cfg(not(debug_assertions))]
            let census = true;
            let mut sampled = true;
            if busy.is_none() && census {
                let home = updates.as_ref().map(crate::updates::RentalWake::home);
                let checking = gate.clone();
                busy = match tokio::task::spawn_blocking(move || {
                    let updater = home.as_ref().and_then(kuvo_keeper::rental_updater);
                    checking.process_sample(|| kuvo_os::rental::service_has_other_processes(updater))
                }).await {
                    Ok(None) => { sampled = false; None }
                    Ok(Some(Ok(false))) => None,
                    Ok(Some(Ok(true))) => Some("running service process"),
                    Ok(Some(Err(reason))) => Some(reason),
                    Err(_) => Some("process check failed"),
                };
            }
            let decision = if sampled {
                gate.drain(busy, |overdue| updates.as_mut().is_none_or(|worker| worker.can_sleep(overdue)))
            } else {
                Err("checking storage")
            };
            let drained = decision.is_ok();
            if !drained { offered_usage = false; }
            if gate.blocked() == Some(Blocked::Unpaid) && !revoked {
                revoked = true;
                terminals.stop_all();
                if let Some(runs) = &runs {
                    if let Ok(ids) = runs.rental_revoke().await {
                        for session in ids { let _ = engine.pause_for_user(&session, false).await; }
                    }
                }
            }
            let heartbeat_every = if gate.blocked() == Some(Blocked::Sleeping) { Duration::from_secs(5) } else { Duration::from_secs(60) };
            #[cfg(debug_assertions)]
            let heartbeat_every = if fixture_idle.is_some() || fixture_broker { Duration::from_secs(5) } else { heartbeat_every };
            // (Whether it's main is told as soon as that changes.)
            if !changed && !drained && drained == was_drained && said_main == Some(main) && last.is_some_and(|sent: std::time::Instant| sent.elapsed() < heartbeat_every) { continue; }
            if drained && !was_drained {
                if tokio::time::timeout(Duration::from_secs(3), local.flush()).await.is_err() { continue; }
                // One bounded handoff per drain. A missing reader or a failed
                // heartbeat must never hold this lease or start a second transfer.
                if !offered_usage && let Some(relay) = resident_peers.relay_handle() {
                    offered_usage = true;
                    let _ = tokio::time::timeout(Duration::from_secs(3),
                        super::usage_history_peers::before_sleep(&insights, &peers, &relay)).await;
                }
                let disk = guest.file.clone();
                if !tokio::task::spawn_blocking(move || kuvo_os::files::sync_file_system(&disk)).await.is_ok_and(|result| result.is_ok()) { continue; }
            }
            let started = std::time::Instant::now();
            if let Some(answer) = guest.heartbeat(&mut state, deadline, accepted.clone(), drained, Some(gate.demand_generation()), main).await {
                // Fixed reasons only. No request paths, process arguments or heartbeat contents.
                if drained != was_drained || last_reason != decision.err() {
                    let reason = decision.err().unwrap_or("idle window complete");
                    eprintln!("Rental heartbeat drained={drained} ({reason})");
                    last_reason = decision.err();
                }
                // A drained guest whose lease lapsed reports Unpaid until the
                // next grant. It must release the same standby locks on wake.
                let was_blocked = gate.blocked().is_some();
                if accepted.is_some() && accepted == state.setup && grant(&gate, &answer, started.elapsed(), drained) {
                    revoked = false;
                    if was_blocked && gate.blocked().is_none() {
                        if let Some(updates) = &mut updates { updates.woke(); }
                        resident_peers.refresh_after_wake().await;
                    }
                }
                last = Some(started);
                was_drained = drained;
                said_main = Some(main);
                ends_at = answer["endsAt"].as_u64();
            }
        }
    })
}

/// The User-Agent `client` sends, read by a one-request loopback server (tests).
#[cfg(test)]
pub(super) async fn user_agent_of(client: reqwest::Client) -> Option<String> {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut request = Vec::new();
        let mut buffer = [0; 1024];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut buffer).unwrap();
            if n == 0 { break; }
            request.extend_from_slice(&buffer[..n]);
        }
        socket.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").unwrap();
        String::from_utf8_lossy(&request).lines()
            .find_map(|line| line.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("user-agent")).map(|(_, value)| value.trim().to_owned()))
    });
    client.post(url).body("{}").send().await.unwrap();
    server.join().unwrap()
}

/// The broker carries two kinds of mail to a boot key. The installer checks
/// the sender of an activation against the roster it already adopted.
fn rental_mail(input: &str, setup: &str, key: &[u8; 32]) -> Option<([u8; 32], kuvo_wire::mail::Envelope)> {
    let mail = serde_json::from_str::<Value>(input).ok()?;
    let from = decode_exact::<32>(mail["from"].as_str()?)?;
    let sealed = kuvo_wire::keys::decode(mail["sealed"].as_str()?)?;
    let (kuvo_wire::frames::Kind::Mail, 0, body) = kuvo_wire::frames::read_frame(&sealed)? else { return None };
    let envelope = kuvo_wire::mail::Envelope::open(body, key, &from).ok()?;
    (envelope.0.get("setup")?.as_str()? == setup).then_some((from, envelope))
}

/// Runs before the template's keeper, not while a resident holds the enrollment home lock.
pub(crate) async fn bootstrap(
    home: &kuvo_store::home::Home,
) -> Result<(), Box<dyn std::error::Error>> {
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Rental bootstrap is not configured for this computer",
        )
    };
    let key_file = home.root().join("run/rental-boot-key");
    if let Some((key, setup)) = kuvo_setup::installer::rental_setup_identity(home) {
        let guest = Guest::from_environment(home.root(), key).ok_or_else(invalid)?;
        let state: State = serde_json::from_slice(&std::fs::read(&guest.file)?)?;
        if state.rental != guest.id || state.computer != guest.computer {
            return Err(invalid().into());
        }
        if state.enrolled && state.setup.as_deref() == Some(setup.as_str()) {
            if key_file.is_file() {
                std::fs::remove_file(&key_file)?;
            }
            return Ok(());
        }
        if !key_file.is_file() {
            return Err(invalid().into());
        }
    }
    let key = match std::fs::read_to_string(&key_file) {
        Ok(stored) => decode_exact::<32>(stored.trim()).ok_or_else(invalid)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let mut key = [0; 32];
            getrandom::fill(&mut key).map_err(std::io::Error::other)?;
            if Guest::from_environment(home.root(), key).is_none() {
                return Err(invalid().into());
            }
            kuvo_store::files::write_secret(&key_file, encode(&key).as_bytes())?;
            key
        }
        Err(error) => return Err(error.into()),
    };
    let mut guest = Guest::from_environment(home.root(), key).ok_or_else(invalid)?;
    let mut state = None;
    loop {
        if state.is_none() {
            state = guest.open().await;
        }
        if let Some(saved) = state.as_mut()
            && let Some(answer) = guest.heartbeat(saved, None, None, false, None, false).await
        {
            if answer["paid"] != true {
                return Err(std::io::Error::other("Rental entitlement ended").into());
            }
            if let Some(setup) = answer["setupId"].as_str()
                && let Some(invitation) = saved.invitation.as_deref()
                && let Some((_, envelope)) = rental_mail(invitation, setup, &key)
                && let Some(code) = envelope.0.get("code").and_then(Value::as_str)
            {
                // The name its owner's main computer gave it ("Sandbox", "Sandbox 2"…); a main
                // from before names none, and it joins under its host name as it did.
                let given = envelope.0.get("name").and_then(Value::as_str).map(str::trim)
                    .filter(|name| !name.is_empty() && name.chars().count() <= 64 && !name.chars().any(char::is_control));
                let name = match given { Some(name) => name.to_owned(), None => hostname::get()?.to_string_lossy().into_owned() };
                let witness = answer["activation"].as_str()
                    .and_then(|receipt| rental_mail(receipt, setup, &key))
                    .filter(|(_, receipt)| receipt.0.get("activated").and_then(Value::as_bool) == Some(true))
                    .map(|(from, _)| from);
                if kuvo_setup::installer::join_rental(home, name, code, setup, key, witness)
                    .await
                    .is_ok()
                {
                    saved.enrolled = true;
                    saved.invitation = None;
                    guest.save(saved)?;
                    std::fs::remove_file(&key_file)?;
                    return Ok(());
                }
            }
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wake_exactly_two_minutes_away_prevents_drain() {
        assert!(wake_near(Some(123_456), 3_456));
        assert!(!wake_near(Some(123_457), 3_456));
    }

    fn paid(more: Value) -> Value {
        let mut answer = json!({"paid": true, "mayWork": true, "paidUntil": 3_600_000u64, "serverAt": 0, "demandRevision": 1});
        answer.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        answer
    }

    #[tokio::test]
    async fn it_names_itself_to_its_broker() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(user_agent_of(broker_client(home.path()).unwrap()).await.as_deref(), Some("Kuvo/0.0.0-dev"));
        std::fs::create_dir_all(home.path().join("bin")).unwrap();
        std::fs::write(home.path().join("bin/box-version"), "0.8.1\n").unwrap();
        assert_eq!(user_agent_of(broker_client(home.path()).unwrap()).await.as_deref(), Some("Kuvo/0.8.1"));
    }

    #[test]
    fn the_idle_time_comes_from_the_heartbeat_answer() {
        let gate = Gate::new();
        assert!(grant(&gate, &paid(json!({"idleSleepSeconds": 60})), Duration::ZERO, false));
        assert_eq!(gate.idle(), Some(Duration::from_secs(60)));
        assert!(grant(&gate, &paid(json!({"idleSleepSeconds": null})), Duration::ZERO, false));
        assert_eq!(gate.idle(), None, "null: never drains");
        assert!(grant(&gate, &paid(json!({})), Duration::ZERO, false));
        assert_eq!(gate.idle(), Some(Duration::from_secs(3600)), "missing: an hour, as an older broker gets");
        assert!(grant(&gate, &paid(json!({"idleSleepSeconds": 5})), Duration::ZERO, false));
        assert_eq!(gate.idle(), Some(Duration::from_secs(60)), "a minute at least");
        assert!(grant(&gate, &paid(json!({"idleSleepSeconds": "soon"})), Duration::ZERO, false));
        assert_eq!(gate.idle(), Some(Duration::from_secs(3600)));
        // An unpaid answer leaves the last idle time as it was.
        gate.set_idle(None);
        assert!(!grant(&gate, &json!({"paid": false, "idleSleepSeconds": 60}), Duration::ZERO, false));
        assert_eq!(gate.idle(), None);
    }
}
