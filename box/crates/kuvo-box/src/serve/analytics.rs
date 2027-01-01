//! Analytics on this computer: the sender, the setup-wide switch, and the routes the app uses
//! (`kuvo/analytics`). What's sent is `docs/telemetry.md`.

use std::{path::Path, sync::Arc, time::{Duration, Instant}};

use http::StatusCode;
use kuvo_keeper::build_stamp;
use kuvo_protocol::routes::{
    get_kuvo_analytics, get_kuvo_analytics_sent, post_kuvo_analytics_events, put_kuvo_analytics,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_setup::{AnalyticsChanged, AnalyticsHere, SetupAnalytics, SetupHandle, SharedAnalytics};
use kuvo_telemetry::{
    Analytics, Config, PendingOff, SetupSwitch,
    catalog::{
        BoxStarted, ComputerDisconnected, CrashPhase, DailyInventory, DisconnectReason,
        UpdateCode, UpdateStage, UpdateStep,
    },
    send::now_ms,
    values::{Count, Ms, Seconds, Version, Word as _},
};
use serde_json::{Map, json};

/// Where the first-launch note's link goes: the privacy page's part on usage data, which says what's
/// sent from the published list (docs/telemetry.md).
const LIST: &str = "https://kuvo.run/privacy#usage-data";

/// The first-launch note's words, as the app draws them: a small card at the window's corner that
/// closes by itself after `closesAfterMs` of being looked at (sharing stays on), or with its close.
const NOTE_TITLE: &str = "Anonymous usage data";
const NOTE_WORDS: &str = "Kuvo shares anonymous usage counts, never your prompts, code or files.";
const NOTE_MORE: &str = "Learn more →";
const NOTE_KEEP_ON: &str = "Keep On";
const NOTE_TURN_OFF: &str = "Turn Off";
const NOTE_CLOSES_AFTER_MS: u64 = 120_000;

/// Start this computer's sender. It records nothing until the first-launch note was shown.
pub(super) fn start(home: &Path) -> Option<Analytics> {
    let version = kuvo_store::home::Home::new(home.to_owned())
        .ok()
        .and_then(|home| kuvo_keeper::update_status::version(&home).ok().flatten())
        .filter(|version| Version::new(version).is_some())
        .unwrap_or_else(|| "0.0.0-dev".into());
    let live = kuvo_keeper::live_services::allows(kuvo_telemetry::send::ENDPOINT);
    let mut config = Config::for_resident(&version, live, |name| std::env::var(name).ok());
    config.commit = build_stamp::commit().map(str::to_owned);
    config.process_started = crate::PROCESS_STARTED.get().copied();
    let (analytics, _ended) = Analytics::start(home.join("run/analytics"), config);
    analytics.install();
    kuvo_telemetry::send::set_phase(CrashPhase::Startup);
    analytics.price_with(pricer(home.join("agents/usage/pricing")));
    let crash_home = home.to_owned();
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Never the message: only that it happened, with its fixed phase and run time, and only
        // once sending started.
        if let Some(analytics) = kuvo_telemetry::send::current().filter(|analytics| analytics.status().sending) {
            let phase = crash_phase(&crash_home);
            let uptime_s = crate::PROCESS_STARTED.get().map_or(0, |start| start.elapsed().as_secs());
            let mark = kuvo_telemetry::store::CrashMark {
                commit: build_stamp::commit().map(str::to_owned),
                phase: Some(phase.text().to_owned()),
                uptime_s: Some(uptime_s),
            };
            analytics.crashed(mark);
        }
        earlier(info);
    }));
    // The keeper runs apart: what it did since this computer last said, once sending starts.
    let (reading, home) = (analytics.clone(), home.to_owned());
    tokio::spawn(async move {
        reading.sending_starts().await;
        updates(&home, &reading);
    });
    Some(analytics)
}

/// What this process was doing when a panic hit: an update's own markers win, then what the
/// phases set while serving and running turns say.
fn crash_phase(home: &Path) -> CrashPhase {
    let run = home.join("run");
    if run.join("previous").exists()
        || run.join("keeper-update-step").exists()
        || run.join("update-trial").exists()
    {
        return CrashPhase::Update;
    }
    kuvo_telemetry::send::phase()
}

/// Price-list lookup for telemetry: reported names may go through hand-written alias rules to an
/// exact-listed entry (allowing a trailing 8-digit date), picked ids are exact/dated only, generic
/// words like `default`/`auto` and loose fuzzy matches never price.
fn pricer(prices: std::path::PathBuf) -> kuvo_telemetry::send::Pricer {
    let book = std::sync::OnceLock::new();
    Arc::new(move |model: &str, reported: bool, [input, cached, written, output]: [u64; 4]| {
        let pricing = book
            .get_or_init(|| kuvo_services::usage::pricing::Pricing::load(Some(&prices)).ok())
            .as_ref()?;
        let (listed, rates) = pricing.telemetry_listed(model, reported)?;
        let tokens = kuvo_services::usage::pricing::Tokens {
            input,
            output,
            cache_write_5m: written,
            cache_read: cached,
            ..Default::default()
        };
        Some((listed, Some(rates.cost(&tokens, true))))
    })
}

/// How long start-up's steps took, once the box serves. `start_ms` is from the process's start,
/// including work before the box's own start-up steps (`began`).
pub(super) fn started(analytics: &Analytics, steps: &[(&str, Instant)], began: Instant, process_began: Instant) {
    let since = |at: Instant| Ms::new(at.saturating_duration_since(began).as_millis() as u64);
    let at = |name: &str| steps.iter().find(|(step, _)| *step == name).and_then(|(_, at)| since(*at));
    analytics.record(BoxStarted {
        start_ms: Ms::new(Instant::now().saturating_duration_since(process_began).as_millis() as u64),
        home_ms: at("home"),
        engine_ms: at("engine"),
        link_ms: at("link"),
        agents_ms: at("agents"),
        server_ms: at("server"),
    });
}

/// The setup's switch as it stands on this computer now, held there once this returns.
async fn hand_on(analytics: &Analytics, setup: &SetupHandle) {
    let here = setup.analytics_here();
    let switch = switch_of(setup, &here);
    if here.heard {
        analytics.setup_switch(switch).await;
    } else {
        analytics.setup_unheard(switch).await;
    }
}

fn switch_of(setup: &SetupHandle, here: &AnalyticsHere) -> SetupSwitch {
    match setup.analytics() {
        // A member may already have its own switch from before it joined. Until
        // the shared ID arrives, only the original main can vouch for its own.
        SharedAnalytics::Local if setup.usage_setup().is_some_and(|s| !s.primary || s.epoch != 1) => SetupSwitch::Unconfirmed,
        SharedAnalytics::Local => SetupSwitch::Local,
        SharedAnalytics::Kept(kept) => SetupSwitch::Kept {
            enabled: kept.enabled,
            noted: kept.noted,
            setup_id: kept.setup_id,
            setup_since: kept.setup_since,
            revision: kept.revision,
            taken: here.taken,
            epoch: here.epoch,
        },
        SharedAnalytics::Unreadable => SetupSwitch::Unreadable,
    }
}

/// This computer's own switch, offered to the setup where it has no value yet (or when the main
/// computer backfills the setup's date for a setup created before `setupSince` existed).
fn local(analytics: &Analytics) -> SetupAnalytics {
    let status = analytics.status();
    let setup_id = status
        .identity
        .map(|identity| identity.setup)
        .or_else(|| kuvo_telemetry::store::random_id().ok())
        .unwrap_or_default();
    let setup_since = Some(
        analytics
            .store()
            .identity_created_day()
            .unwrap_or_else(kuvo_telemetry::store::today_utc),
    );
    SetupAnalytics { enabled: status.enabled, noted: status.noted, setup_id, setup_since, revision: 0, by: None, taken: None }
}

/// How soon a pending "off" is passed to the main computer again after it couldn't take it, at
/// first and at most.
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(60);
/// How long turning it off waits to be the setup's before it's answered. It holds here anyway.
const PASSED_ON: Duration = Duration::from_secs(5);

/// What the keeper did since this computer last said: it runs apart, so the next run says it
/// from the append-only steps log (`run/update-steps.jsonl`).
pub(super) fn updates(home: &Path, analytics: &Analytics) {
    // (Read and noted only while sharing is on, and never while turning it off clears the note.)
    analytics.while_sending(|store| read_updates(home, store.folder(), analytics));
}

fn read_updates(home: &Path, folder: &Path, analytics: &Analytics) {
    let run = home.join("run");
    let seen_file = folder.join("update-seen");
    let journal = kuvo_store::files::read(&run.join("update-steps.jsonl")).ok().flatten().unwrap_or_default();
    // No offset yet (a fresh start, or sharing was off): what is already in the log was written
    // while sharing wasn't on, so start from its end and skip it.
    let Some(mut seen) = kuvo_store::files::text_of(&seen_file).and_then(|text| text.trim().parse::<usize>().ok()) else {
        let _ = kuvo_store::files::write_atomic_unflushed(&seen_file, journal.len().to_string().as_bytes());
        return;
    };
    if seen > journal.len() {
        // The log was rotated or replaced: read it from the start.
        seen = 0;
    }
    let version = |step: &serde_json::Value, keys: &[&str]| keys.iter().find_map(|key| step[*key].as_str().and_then(Version::new));
    let mut at = seen;
    for line in journal[seen..].split_inclusive(|byte| *byte == b'\n') {
        if !line.ends_with(b"\n") {
            break;
        }
        at += line.len();
        let Ok(step) = serde_json::from_slice::<serde_json::Value>(line) else { continue };
        let stage = match step["step"].as_str() {
            Some("prepared") => UpdateStage::Prepared,
            Some("switched") => UpdateStage::Switched,
            Some("health_failed") => UpdateStage::HealthFailed,
            Some("rolled_back") => UpdateStage::RolledBack,
            Some("failed") => UpdateStage::Failed,
            _ => continue,
        };
        let code = step["code"].as_str().and_then(|code| code.parse::<UpdateCode>().ok());
        analytics.record(UpdateStep {
            step: Some(stage),
            code,
            from_version: version(&step, &["from", "from_version"]),
            to_version: version(&step, &["to", "to_version", "version"]),
        });
    }
    if at != seen {
        let _ = kuvo_store::files::write_atomic_unflushed(&seen_file, at.to_string().as_bytes());
    }
}

/// The day's inventory: how many computers there are.
/// The day's inventory: your computers, bots, wake-ups waiting and agent accounts, and which of
/// Kuvo's own settings you've changed (each one's file is written only when you change it).
pub(super) fn inventory(
    analytics: &Analytics,
    setup: &SetupHandle,
    home: &Path,
    agents: Option<kuvo_agents::resident::ResidentAgents>,
) {
    use kuvo_store::settings_store;
    use kuvo_telemetry::{catalog::Setting, values::List};
    let (rosters, setup, home) = (setup.rosters(), setup.clone(), home.to_owned());
    analytics.inventory(Arc::new(move || {
        let computers = rosters.borrow().as_ref().map_or(1, |roster| roster.members.len() as u64 + 1);
        let accounts = agents.as_ref().map(|agents| agents.roster().all().len() as u64);
        let bots = kuvo_work::wakes::folder::names(&home.join("bots")).len() as u64;
        let wake_ups = kuvo_work::wakes::Places::of(&home).waiting().ok().map(|(wakes, _)| wakes as u64);
        let set = |path: &str| home.join(path).exists();
        let mut changed: Vec<Setting> = [
            ("box/conversation-compaction.json", Setting::Compaction),
            ("box/git.json", Setting::Git),
            ("agents/usage/settings.json", Setting::UsageDisplay),
        ]
        .into_iter()
        .filter(|(path, _)| set(path))
        .map(|(_, setting)| setting)
        .collect();
        if kuvo_agents::program_updates::notices::chosen_agent_updates(&home).is_ok_and(|chosen| chosen.is_some()) {
            changed.push(Setting::AgentsUpdate);
        }
        if settings_store::read(&home, settings_store::BROWSER).is_ok_and(|chosen| !chosen.is_empty()) {
            changed.push(Setting::Browser);
        }
        if setup.time_zone().is_some() {
            changed.push(Setting::TimeZone);
        }
        Box::pin(async move {
            DailyInventory {
                computers: Count::new(computers),
                bots: Count::new(bots),
                wake_ups: wake_ups.and_then(Count::new),
                agent_accounts: accounts.and_then(Count::new),
                changed_settings: Some(List(changed)),
            }
            .into()
        })
    }));
}

/// Whether this computer is in a setup (outside one, there's no main computer to take an "off").
fn in_setup(setup: &SetupHandle) -> bool {
    setup.rosters().borrow().is_some()
}

/// The main computer's answer to a pending "off" passed on: whether it was taken (then the
/// sender holds it until the setup's value here has that change).
async fn taken(analytics: &Analytics, pending: &PendingOff, changed: &AnalyticsChanged) -> bool {
    match changed.kept.as_ref().filter(|_| changed.setup_wide) {
        Some(taken) => {
            analytics.taken(pending.id, taken.clone()).await;
            true
        }
        None => false,
    }
}

/// Follow the setup's switch; on the main computer, give the setup its value the first time; and
/// pass an "off" made here to the main computer until it's taken (it holds here meanwhile).
pub(super) fn follow(analytics: Analytics, mut setup: SetupHandle) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        // The sender starts, and clears, nothing until it has the setup's switch.
        hand_on(&analytics, &setup).await;
        let mut status = analytics.watch_status();
        // The pending "off" last passed on without needing another try, and when to try again.
        let mut passed: Option<u64> = None;
        let (mut retry, mut due) = (FIRST_RETRY, None::<tokio::time::Instant>);
        // The setup's value as last seen, and the pending "off" last said couldn't be passed on.
        let mut seen = (setup.analytics(), setup.analytics_here());
        let mut logged: Option<u64> = None;
        loop {
            // A note shown here before the setup kept a value, or an older setup value without
            // `setupSince`: the main computer fills it in (a member is a local no-op here and waits
            // for the main's value).
            let needs_setup_value = match setup.analytics() {
                SharedAnalytics::Local => analytics.status().noted,
                SharedAnalytics::Kept(kept) => kept.setup_since.is_none(),
                SharedAnalytics::Unreadable => false,
            };
            if needs_setup_value {
                let _ = setup.change_analytics(None, false, local(&analytics)).await;
            }
            hand_on(&analytics, &setup).await;
            let pending = analytics.status().pending_off;
            match &pending {
                Some(off)
                    if off.taken.is_none()
                        && passed != Some(off.id)
                        && due.is_none_or(|due| due <= tokio::time::Instant::now()) =>
                {
                    let noted = analytics.status().noted;
                    let answer = setup.change_analytics(Some(false), noted, local(&analytics)).await;
                    let failed = match answer {
                        Ok(changed) if taken(&analytics, off, &changed).await => None,
                        // Outside a setup: passed on again when it joins one.
                        Ok(_) if !in_setup(&setup) => None,
                        Ok(_) => Some("your main computer doesn't read it yet".to_owned()),
                        Err(message) => Some(message),
                    };
                    match failed {
                        None => (passed, retry, due) = (Some(off.id), FIRST_RETRY, None),
                        Some(message) => {
                            if logged.replace(off.id) != Some(off.id) {
                                eprintln!("analytics off, for all computers, tried again until taken: {message}");
                            }
                            due = Some(tokio::time::Instant::now() + retry);
                            retry = (retry * 2).min(LAST_RETRY);
                        }
                    }
                }
                Some(_) => {}
                None => (passed, retry, due) = (None, FIRST_RETRY, None),
            }
            tokio::select! {
                changed = setup.changed() => {
                    if !changed {
                        return;
                    }
                    // The setup's value changed (joined, or a change from the main computer): an
                    // "off" still not taken is passed on now.
                    let now = (setup.analytics(), setup.analytics_here());
                    if std::mem::replace(&mut seen, now.clone()) != now {
                        (passed, retry, due) = (None, FIRST_RETRY, None);
                    }
                }
                () = pending_changes(&mut status, &pending) => {}
                () = tokio::time::sleep_until(due.unwrap_or_else(tokio::time::Instant::now)), if due.is_some() => {}
            }
        }
    })
}

/// Resolves when the pending "off" here is no longer `was`.
async fn pending_changes(status: &mut tokio::sync::watch::Receiver<kuvo_telemetry::Status>, was: &Option<PendingOff>) {
    loop {
        if status.changed().await.is_err() {
            return std::future::pending().await;
        }
        if status.borrow_and_update().pending_off != *was {
            return;
        }
    }
}

fn answer(analytics: &Analytics) -> serde_json::Value {
    let status = analytics.status();
    let mut value = json!({
        "enabled": status.enabled, "noted": status.noted, "noteDue": status.note_due(), "sending": status.sending && !status.waiting, "setupWide": status.setup_wide,
        "log": analytics.store().log_path().display().to_string(),
        // What's sent, in plain words, for the first-launch note's link.
        "list": LIST,
        "note": {
            "title": NOTE_TITLE, "words": NOTE_WORDS, "more": NOTE_MORE, "keepOn": NOTE_KEEP_ON, "turnOff": NOTE_TURN_OFF,
            "closesAfterMs": NOTE_CLOSES_AFTER_MS,
        },
    });
    if let Some(why) = status.why {
        value["why"] = json!(why.word());
    }
    value
}

fn internal(error: impl std::fmt::Display) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

pub(super) fn register(analytics: Analytics, setup: SetupHandle, routes: &mut Registry) {
    let reading = analytics.clone();
    routes.register::<get_kuvo_analytics::Spec, _, _>(Access::Any, move |_| {
        std::future::ready(serde_json::from_value(answer(&reading)).map(RouteReply::json::<200>).map_err(internal))
    });
    let setting = analytics.clone();
    routes.register::<put_kuvo_analytics::Spec, _, _>(Access::Any, move |call| {
        let (analytics, setup) = (setting.clone(), setup.clone());
        async move {
            let (enabled, noted) = (call.body.enabled, call.body.noted.is_some());
            if enabled.is_none() && !noted {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say whether analytics are on, or that the note was shown."));
            }
            // Here first, so turning it off holds even while the main computer can't be reached:
            // an "off" stays pending here, and `follow` passes it on until the setup takes it.
            // (Applied here even where it couldn't be written: said after it's passed on.)
            let written = analytics.change(enabled, noted).await;
            match analytics.status().pending_off.filter(|_| enabled == Some(false)) {
                // (Passed on by `follow` alone: twice, the second could undo an "on" made between.)
                Some(off) if in_setup(&setup) => {
                    let mut status = analytics.watch_status();
                    let _ = tokio::time::timeout(PASSED_ON, status.wait_for(|status| {
                        status.pending_off.as_ref().is_none_or(|now| now.id != off.id || now.taken.is_some())
                    })).await;
                }
                _ => if let Err(message) = setup.change_analytics(enabled, noted, local(&analytics)).await {
                    eprintln!("analytics switch for all computers: {message}");
                },
            }
            hand_on(&analytics, &setup).await;
            written.map_err(internal)?;
            serde_json::from_value(answer(&analytics)).map(RouteReply::json::<200>).map_err(internal)
        }
    });
    let log = analytics.clone();
    routes.register::<get_kuvo_analytics_sent::Spec, _, _>(Access::Any, move |_| {
        let events = log.store().sent(now_ms());
        std::future::ready(serde_json::from_value(json!({"events": events})).map(RouteReply::json::<200>).map_err(internal))
    });
    routes.register::<post_kuvo_analytics_events::Spec, _, _>(Access::Any, move |call| {
        let analytics = analytics.clone();
        async move {
            let events = call
                .body
                .events
                .into_iter()
                .take(100)
                .map(|event| (event.name, event.properties.into_iter().collect::<Map<_, _>>()))
                .collect();
            let taken = analytics
                .record_app(events)
                .map_err(|error| Refusal::new(StatusCode::BAD_REQUEST, error))?;
            serde_json::from_value(json!({"taken": taken})).map(RouteReply::json::<202>).map_err(internal)
        }
    });
}

/// When this computer's relay link was up, for `computer_disconnected`.
static RELAY_SINCE: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// Follow this computer's relay link and send `computer_disconnected` when it drops.
pub(super) fn follow_relay(
    analytics: Analytics,
    relay: Option<kuvo_peers::relay::RelayHandle>,
    connected: bool,
) {
    if connected {
        *RELAY_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
    let Some(mut events) = relay.and_then(|relay| relay.subscribe()) else { return };
    tokio::spawn(async move {
        loop {
            match events.recv().await {
                Ok(event) => match &*event {
                    kuvo_peers::relay::RelayEvent::Connected(_) => {
                        *RELAY_SINCE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
                    }
                    // (Nobody was lost: there's no other computer.)
                    kuvo_peers::relay::RelayEvent::Disconnected(reason) if reason == kuvo_peers::relay::ALONE => {
                        RELAY_SINCE.lock().unwrap_or_else(|e| e.into_inner()).take();
                    }
                    kuvo_peers::relay::RelayEvent::Disconnected(reason) => {
                        let reason = disconnect_reason(reason);
                        let since = RELAY_SINCE.lock().unwrap_or_else(|e| e.into_inner()).take();
                        if let Some(since) = since {
                            record_disconnected(&analytics, reason, since.elapsed());
                        }
                    }
                    _ => {}
                },
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });
}

fn disconnect_reason(message: &str) -> DisconnectReason {
    let message = message.to_ascii_lowercase();
    if message.contains("resumed") {
        DisconnectReason::Sleep
    } else if message.contains("closed")
        || message.contains("timeout")
        || message.contains("timed out")
        || message.contains("websocket")
        || message.contains("offline")
        || message.contains("unreachable")
    {
        DisconnectReason::Network
    } else {
        DisconnectReason::Other
    }
}

fn record_disconnected(analytics: &Analytics, reason: DisconnectReason, connected: Duration) {
    analytics.record(ComputerDisconnected {
        reason: Some(reason),
        connected_s: Seconds::new(connected.as_secs()),
    });
}

fn shutdown_reason(home: &Path) -> DisconnectReason {
    if kuvo_store::fence::superseded() {
        return DisconnectReason::Kicked;
    }
    let run = home.join("run");
    if run.join("previous").exists() || run.join("next-resident.json").exists() {
        DisconnectReason::Update
    } else {
        DisconnectReason::Quit
    }
}

/// The box was replaced by another one: send its link drop, then stop.
pub(super) async fn replaced() {
    let Some(analytics) = kuvo_telemetry::send::current() else { return };
    if let Some(since) = RELAY_SINCE.lock().unwrap_or_else(|e| e.into_inner()).take() {
        record_disconnected(analytics, DisconnectReason::Kicked, since.elapsed());
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), analytics.flush()).await;
}

/// At shutdown: what waits goes, for at most 3 seconds, and this run is marked clean.
pub(super) async fn finish(analytics: &Analytics, home: &Path) {
    if let Some(since) = RELAY_SINCE.lock().unwrap_or_else(|e| e.into_inner()).take() {
        record_disconnected(analytics, shutdown_reason(home), since.elapsed());
    }
    let _ = tokio::time::timeout(Duration::from_secs(3), analytics.flush()).await;
    analytics.store().ended();
    // A crash it lived through went out as it happened.
    analytics.store().clear_crash();
}

/// The stall watch runs while any agent's turn is under way.
pub(super) fn watch_stalls(mut running: tokio::sync::watch::Receiver<Arc<std::collections::BTreeSet<String>>>) {
    let (busy, watching) = tokio::sync::watch::channel(false);
    tokio::spawn(kuvo_telemetry::steps::watch_in(kuvo_telemetry::catalog::StallArea::Agents, watching));
    tokio::spawn(async move {
        loop {
            let busy_now = !running.borrow_and_update().is_empty();
            busy.send_if_modified(|now| std::mem::replace(now, busy_now) != busy_now);
            if busy_now {
                kuvo_telemetry::send::set_phase(CrashPhase::Turn);
            } else if kuvo_telemetry::send::phase() == CrashPhase::Turn {
                kuvo_telemetry::send::set_phase(CrashPhase::Idle);
            }
            if running.changed().await.is_err() {
                return;
            }
        }
    });
}

/// Your computers as this one hears them: each the first time it's heard this run
/// (`computer_connected`, always through the relay); and, on the main computer, when all of them
/// run the same version, how long that took from the first one on it (`setup_current`).
/// Computers first heard while sharing is off are still noted in memory so turning sharing on
/// later does not send a stale `connect_ms`.
pub(super) fn follow_computers(analytics: Analytics, mut peers: kuvo_peers::setup_lists::Reader) {
    use kuvo_telemetry::catalog::SetupCurrent;
    let began = Instant::now();
    tokio::spawn(async move {
        let mut heard = std::collections::BTreeSet::new();
        loop {
            let view = peers.view();
            let announced = view
                .member_versions()
                .into_iter()
                .filter_map(|(key, _)| view.has_announcement(&key).then_some(key));
            note_announced_computers(&analytics, &mut heard, began, announced);
            if view.leads() {
                let versions: Vec<Option<String>> = std::iter::once(view.running_version().map(str::to_owned))
                    .chain(view.member_versions().into_iter().map(|(_, version)| version.map(str::to_owned)))
                    .collect();
                if let Some((spread, computers)) =
                    analytics.while_sending(|store| current(store.folder(), &versions)).flatten()
                {
                    analytics.record(SetupCurrent { spread_ms: Ms::new(spread), computers: Count::new(computers) });
                }
            }
            if peers.changed().await.is_err() {
                return;
            }
        }
    });
}

fn note_announced_computers(
    analytics: &Analytics,
    heard: &mut std::collections::BTreeSet<kuvo_peers::directory::ComputerKey>,
    began: Instant,
    announced: impl IntoIterator<Item = kuvo_peers::directory::ComputerKey>,
) {
    use kuvo_telemetry::catalog::ComputerConnected;
    let sending = analytics.status().sending;
    for key in announced {
        if heard.insert(key) && sending {
            analytics.record(ComputerConnected {
                connect_ms: Ms::new(began.elapsed().as_millis() as u64),
            });
        }
    }
}

/// When each version was first seen in the setup, and the last one all its computers reached:
/// `Some((spread, computers))` the first time they all run one new version.
fn current(folder: &Path, versions: &[Option<String>]) -> Option<(u64, u64)> {
    #[derive(Default, serde::Serialize, serde::Deserialize)]
    struct Seen {
        first: std::collections::BTreeMap<String, u64>,
        current: Option<String>,
    }
    let path = folder.join(kuvo_telemetry::store::VERSIONS);
    let mut seen: Seen = kuvo_store::files::read(&path).ok().flatten().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
    let now = now_ms();
    let mut changed = false;
    for version in versions.iter().flatten() {
        if !seen.first.contains_key(version) {
            seen.first.insert(version.clone(), now);
            changed = true;
        }
    }
    let all: Option<Vec<&String>> = versions.iter().map(Option::as_ref).collect();
    let one = all.as_ref().and_then(|all| all.first().filter(|first| all.iter().all(|v| v == *first)).copied());
    let mut answer = None;
    if let Some(version) = one.filter(|version| seen.current.as_ref() != Some(*version)) {
        if seen.current.is_some() && versions.len() > 1 {
            answer = Some((now.saturating_sub(seen.first[version]), versions.len() as u64));
        }
        seen.current = Some(version.clone());
        changed = true;
    }
    seen.first.retain(|version, _| versions.iter().flatten().any(|v| v == version) || seen.current.as_ref() == Some(version));
    if changed {
        let _ = serde_json::to_vec(&seen).map(|bytes| kuvo_store::files::write_atomic_unflushed(&path, &bytes));
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::sync::Mutex;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    async fn capture_server() -> (Arc<Mutex<Vec<Value>>>, String) {
        let events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "http://127.0.0.1:{}/analytics/v1/batch",
            listener.local_addr().unwrap().port()
        );
        let kept = events.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let kept = kept.clone();
                tokio::spawn(async move {
                    let mut bytes = Vec::new();
                    let mut buffer = [0u8; 8192];
                    let body = loop {
                        let Ok(read) = stream.read(&mut buffer).await else { return };
                        if read == 0 {
                            return;
                        }
                        bytes.extend_from_slice(&buffer[..read]);
                        let text = String::from_utf8_lossy(&bytes).to_string();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length: usize = head
                                .lines()
                                .find_map(|line| {
                                    line.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .map(|n| n.trim().parse().unwrap())
                                })
                                .unwrap_or(0);
                            if body.len() >= length {
                                break body[..length].to_owned();
                            }
                        }
                    };
                    let batch: Value = serde_json::from_str(&body).unwrap();
                    if let Some(list) = batch["events"].as_array() {
                        kept.lock().unwrap().extend(list.iter().cloned());
                    }
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 202 Accepted\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
                        )
                        .await;
                });
            }
        });
        (events, url)
    }

    fn test_config(url: &str) -> Config {
        let url = url.to_owned();
        Config::from_env("0.8.1", move |name| match name {
            "KUVO_TEST_ANALYTICS_URL" => Some(url.clone()),
            "KUVO_TEST_ANALYTICS_BATCH_MS" => Some("0".into()),
            _ => None,
        })
    }

    #[tokio::test]
    async fn pricer_applies_alias_rules_only_to_reported_models_strips_dates_and_rejects_generic_words() {
        let (events, url) = capture_server().await;
        let home = tempfile::tempdir().unwrap();
        let (analytics, _) = Analytics::start(home.path().join("run/analytics"), test_config(&url));
        analytics.price_with(pricer(home.path().join("agents/usage/pricing")));
        analytics.change(None, true).await.unwrap();

        use kuvo_telemetry::{
            catalog::{Agent, Provider, StartedBy, TurnEnd, TurnFinished},
            values::{Model, Tokens},
        };
        let turn = |agent: Agent, provider: Provider, model: Model| TurnFinished {
            agent: Some(agent),
            provider: Some(provider),
            model: Some(model),
            started_by: Some(StartedBy::User),
            end: Some(TurnEnd::Completed),
            tokens_input: Tokens::new(100_000),
            tokens_output: Tokens::new(50_000),
            ..Default::default()
        };
        // 1. Picked alias `opus` (agent silent) -> `other`, no cost (never fuzzy-matched).
        analytics.record(turn(Agent::Claude, Provider::Anthropic, Model::priced("opus")));
        // 2. Cursor-reported name -> goes through hand-written alias rules to `grok-4.7`.
        analytics.record(turn(Agent::Cursor, Provider::Cursor, Model::reported("cursor-grok-4.7-high")));
        // 3. Cursor prose router label -> goes through alias rules to `claude-opus-5-5`.
        analytics.record(turn(Agent::Cursor, Provider::Cursor, Model::reported("Opus 5.5 (Auto Balanced)")));
        // 4. Same Cursor alias when only picked (not reported) -> `other`, no cost.
        analytics.record(turn(Agent::Cursor, Provider::Cursor, Model::priced("cursor-grok-4.7-high")));
        // 5. Dated model name where only the undated name is listed -> drops `-YYYYMMDD`.
        analytics.record(turn(
            Agent::Claude,
            Provider::Anthropic,
            Model::reported("claude-sonnet-5-5-20261201"),
        ));
        // 6. Generic words `default` and `auto` stay `other` with no cost even when reported.
        analytics.record(turn(Agent::Cursor, Provider::Cursor, Model::reported("default")));
        analytics.record(turn(Agent::Cursor, Provider::Cursor, Model::reported("auto")));
        analytics.flush().await;

        let turns: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event["name"] == "turn_finished")
            .cloned()
            .collect();
        assert_eq!(turns.len(), 7);
        assert_eq!(turns[0]["properties"]["model"], "other");
        assert!(turns[0]["properties"].get("cost_usd").is_none());

        assert_eq!(turns[1]["properties"]["model"], "grok-4.7");
        assert_eq!(turns[1]["properties"]["cost_usd"], 0.5);

        assert_eq!(turns[2]["properties"]["model"], "claude-opus-5-5");
        assert_eq!(turns[2]["properties"]["cost_usd"], 1.4);

        assert_eq!(turns[3]["properties"]["model"], "other");
        assert!(turns[3]["properties"].get("cost_usd").is_none());

        assert_eq!(turns[4]["properties"]["model"], "claude-sonnet-5-5");
        assert_eq!(turns[4]["properties"]["cost_usd"], 0.7);

        assert_eq!(turns[5]["properties"]["model"], "other");
        assert!(turns[5]["properties"].get("cost_usd").is_none());

        assert_eq!(turns[6]["properties"]["model"], "other");
        assert!(turns[6]["properties"].get("cost_usd").is_none());
    }

    #[tokio::test]
    async fn computers_heard_before_sharing_starts_send_no_connect_event() {
        let (events, url) = capture_server().await;
        let home = tempfile::tempdir().unwrap();
        let (analytics, _) = Analytics::start(home.path().join("run/analytics"), test_config(&url));
        assert!(!analytics.status().sending);

        let began = Instant::now();
        let mut heard = std::collections::BTreeSet::new();
        let peer_a = [1u8; 32];
        let peer_b = [2u8; 32];

        // Peer A is first heard while sharing is off: noted in memory, sends nothing.
        note_announced_computers(&analytics, &mut heard, began, [peer_a]);
        assert!(heard.contains(&peer_a));
        assert!(!home.path().join("run/analytics").exists());

        // Sharing turns on later; hearing Peer A again sends nothing.
        analytics.change(None, true).await.unwrap();
        assert!(analytics.status().sending);
        note_announced_computers(&analytics, &mut heard, began, [peer_a]);
        analytics.flush().await;
        assert!(
            events
                .lock()
                .unwrap()
                .iter()
                .all(|event| event["name"] != "computer_connected"),
            "peer first heard before sharing began must not send computer_connected"
        );

        // Peer B is first heard while sharing is on: sends one computer_connected event.
        note_announced_computers(&analytics, &mut heard, began, [peer_a, peer_b]);
        analytics.flush().await;
        let connected: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event["name"] == "computer_connected")
            .cloned()
            .collect();
        assert_eq!(connected.len(), 1);
        assert!(connected[0]["properties"]["connect_ms"].is_u64());
    }

    #[tokio::test]
    async fn update_steps_come_once_from_the_keeper_journal_with_all_their_versions() {
        use kuvo_keeper::update_status::{Outcome, note_check, note_last, note_prepared, note_rollback};
        let (events, url) = capture_server().await;
        let dir = tempfile::tempdir().unwrap();
        let home_path = dir.path().join(".kuvo-code");
        std::fs::create_dir_all(home_path.join("run")).unwrap();
        let home = kuvo_store::home::Home::new(home_path.clone()).unwrap();
        let (analytics, ended) =
            Analytics::start(home_path.join("run/analytics"), test_config(&url));
        let steps = || {
            events
                .lock()
                .unwrap()
                .iter()
                .filter(|event| event["name"] == "update_step")
                .cloned()
                .collect::<Vec<_>>()
        };
        let seen_file = home_path.join("run/analytics/update-seen");

        // While sharing is off nothing is read or written, even when update steps wait.
        note_prepared(&home, 1_700_000_000_000, "0.8.0-beta.60", "0.8.0-beta.61").unwrap();
        updates(&home_path, &analytics);
        analytics.flush().await;
        assert!(steps().is_empty());
        assert!(!seen_file.exists(), "nothing written while sharing is off");

        // Turning sharing on skips lines written while it was off, then reads new ones.
        analytics.change(None, true).await.unwrap();
        updates(&home_path, &analytics);
        analytics.flush().await;
        assert!(steps().is_empty(), "lines from while sharing was off are not sent");
        assert_eq!(std::fs::read_to_string(&seen_file).unwrap().trim(), std::fs::metadata(home_path.join("run/update-steps.jsonl")).unwrap().len().to_string());

        // Failed feed checks and failed staging attempts are not update steps.
        note_check(
            &home,
            None,
            1_700_000_001_000,
            Some("1"),
            Some(Outcome::Failed {
                version: None,
                message: "Could not reach release feed.".into(),
            }),
        )
        .unwrap();
        note_last(
            &home,
            1_700_000_002_000,
            Outcome::Failed {
                version: Some("0.8.0-beta.62".into()),
                message: "Staging failed.".into(),
            },
        )
        .unwrap();
        updates(&home_path, &analytics);
        analytics.flush().await;
        assert!(steps().is_empty(), "failed feed check and staging send nothing");

        // Prepared, switched and rolled back steps are kept even when later feed checks overwrite
        // `update.json`'s single last outcome; each goes out once.
        note_prepared(&home, 1_700_000_003_000, "0.8.0-beta.61", "0.8.0-beta.62").unwrap();
        note_check(
            &home,
            Some("0.8.0-beta.62"),
            1_700_000_004_000,
            Some("2"),
            Some(Outcome::Current { version: "0.8.0-beta.62".into() }),
        )
        .unwrap();
        note_last(
            &home,
            1_700_000_005_000,
            Outcome::Updated { from: "0.8.0-beta.61".into(), to: "0.8.0-beta.62".into() },
        )
        .unwrap();
        note_check(
            &home,
            Some("0.8.0-beta.62"),
            1_700_000_006_000,
            Some("3"),
            Some(Outcome::Current { version: "0.8.0-beta.62".into() }),
        )
        .unwrap();
        note_rollback(&home, "0.8.0-beta.62", "0.8.0-beta.63").unwrap();
        updates(&home_path, &analytics);
        updates(&home_path, &analytics);
        analytics.flush().await;
        let got = steps();
        assert_eq!(
            got.iter()
                .map(|event| (
                    event["properties"]["step"].as_str().unwrap().to_owned(),
                    event["properties"]["from_version"].as_str().unwrap().to_owned(),
                    event["properties"]["to_version"].as_str().unwrap().to_owned(),
                ))
                .collect::<Vec<_>>(),
            vec![
                ("prepared".into(), "0.8.0-beta.61".into(), "0.8.0-beta.62".into()),
                ("switched".into(), "0.8.0-beta.61".into(), "0.8.0-beta.62".into()),
                ("health_failed".into(), "0.8.0-beta.62".into(), "0.8.0-beta.63".into()),
                ("rolled_back".into(), "0.8.0-beta.62".into(), "0.8.0-beta.63".into()),
            ]
        );

        // Turning sharing off clears the offset, and lines added while it's off are skipped when
        // it comes back on; only lines appended after that are sent.
        analytics.change(Some(false), false).await.unwrap();
        assert!(!seen_file.exists(), "turning sharing off clears update-seen");
        note_prepared(&home, 1_700_000_007_000, "0.8.0-beta.63", "0.8.0-beta.64").unwrap();
        updates(&home_path, &analytics);
        assert!(!seen_file.exists(), "nothing written while sharing is off");
        analytics.change(Some(true), false).await.unwrap();
        // The startup reader has finished. A later step can arrive as soon as sharing resumes.
        let boundary = std::fs::metadata(home_path.join("run/update-steps.jsonl")).unwrap().len();
        assert_eq!(std::fs::read_to_string(&seen_file).ok(), Some(boundary.to_string()));
        analytics.flush().await;
        assert_eq!(steps().len(), 4, "a line written while off is not sent later");
        note_prepared(&home, 1_700_000_008_000, "0.8.0-beta.64", "0.8.0-beta.65").unwrap();
        drop(analytics);
        ended.wait().await;
        let (analytics, _) = Analytics::start(home_path.join("run/analytics"), test_config(&url));
        analytics.setup_switch(SetupSwitch::Local).await;
        analytics.sending_starts().await;
        updates(&home_path, &analytics);
        updates(&home_path, &analytics);
        analytics.flush().await;
        let got = steps();
        assert_eq!(got.len(), 5);
        assert_eq!(
            (&got[4]["properties"]["step"], &got[4]["properties"]["from_version"], &got[4]["properties"]["to_version"]),
            (&json!("prepared"), &json!("0.8.0-beta.64"), &json!("0.8.0-beta.65"))
        );
    }

    #[test]
    fn setup_current_is_sent_once_when_every_computer_reaches_a_new_version() {
        let dir = tempfile::tempdir().unwrap();
        let v = |text: &str| Some(text.to_owned());
        let one = [v("0.8.0-beta.65"), v("0.8.0-beta.65")];
        assert_eq!(current(dir.path(), &one), None, "the first shared version is the baseline");
        let mixed = [v("0.8.0-beta.66"), v("0.8.0-beta.65")];
        assert_eq!(current(dir.path(), &mixed), None);
        let all = [v("0.8.0-beta.66"), v("0.8.0-beta.66")];
        assert_eq!(current(dir.path(), &all).map(|(_, computers)| computers), Some(2));
        assert_eq!(current(dir.path(), &all), None, "sent once");
        assert_eq!(current(dir.path(), &[v("0.8.0-beta.66"), None]), None);
    }

    #[tokio::test]
    async fn box_started_measures_total_startup_from_process_start() {
        let (events, url) = capture_server().await;
        let home = tempfile::tempdir().unwrap();
        let (analytics, _) = Analytics::start(home.path().join("run/analytics"), test_config(&url));
        analytics.change(None, true).await.unwrap();
        let process_began = Instant::now() - Duration::from_millis(500);
        let began = process_began + Duration::from_millis(50);
        let steps = [("home", process_began + Duration::from_millis(60)), ("server", process_began + Duration::from_millis(140))];
        started(&analytics, &steps, began, process_began);
        analytics.flush().await;
        let event = events
            .lock()
            .unwrap()
            .iter()
            .find(|event| event["name"] == "box_started")
            .cloned()
            .expect("box_started");
        assert_eq!(event["properties"]["home_ms"], 10);
        assert_eq!(event["properties"]["server_ms"], 90);
        assert!(event["properties"]["start_ms"].as_u64().unwrap() >= 400, "{event}");
        assert_ne!(event["properties"]["start_ms"], event["properties"]["server_ms"]);
    }

    #[tokio::test]
    async fn update_failures_and_rollbacks_carry_their_fixed_codes() {
        use kuvo_keeper::update_status::{note_failure, note_rollback};
        let (events, url) = capture_server().await;
        let dir = tempfile::tempdir().unwrap();
        let home_path = dir.path().join(".kuvo-code");
        std::fs::create_dir_all(home_path.join("run")).unwrap();
        let home = kuvo_store::home::Home::new(home_path.clone()).unwrap();
        let (analytics, _) = Analytics::start(home_path.join("run/analytics"), test_config(&url));
        analytics.change(None, true).await.unwrap();
        updates(&home_path, &analytics);
        note_failure(&home, 1_700_000_020_000, Some("0.8.0-beta.70"), Some("0.8.0-beta.71"), UpdateCode::Stage).unwrap();
        note_rollback(&home, "0.8.0-beta.70", "0.8.0-beta.71").unwrap();
        updates(&home_path, &analytics);
        analytics.flush().await;
        let steps: Vec<_> = events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event["name"] == "update_step")
            .cloned()
            .collect();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0]["properties"]["step"], "failed");
        assert_eq!(steps[0]["properties"]["code"], "stage");
        assert_eq!(steps[0]["properties"]["from_version"], "0.8.0-beta.70");
        assert_eq!(steps[0]["properties"]["to_version"], "0.8.0-beta.71");
        assert_eq!(steps[1]["properties"]["step"], "health_failed");
        assert_eq!(steps[1]["properties"]["code"], "health_check");
        assert_eq!(steps[2]["properties"]["step"], "rolled_back");
        assert_eq!(steps[2]["properties"]["code"], "health_check");
        assert_eq!(update_status_failure("network"), "network");
        assert_eq!(
            kuvo_keeper::update_status::failure_code(
                &std::io::Error::new(std::io::ErrorKind::InvalidData, "Its signature doesn't match."),
                kuvo_keeper::update_status::FailureStage::Download,
            ),
            UpdateCode::Signature
        );
        assert_eq!(
            kuvo_keeper::update_status::failure_code(
                &std::io::Error::new(std::io::ErrorKind::Other, "No space left on device"),
                kuvo_keeper::update_status::FailureStage::Staging,
            ),
            UpdateCode::DiskFull
        );
        assert_eq!(
            kuvo_keeper::update_status::failure_code(
                &std::io::Error::new(std::io::ErrorKind::Other, "local naming failed"),
                kuvo_keeper::update_status::FailureStage::Start,
            ),
            UpdateCode::StartFailed
        );
    }

    fn update_status_failure(message: &str) -> &'static str {
        use kuvo_telemetry::values::Word as _;
        kuvo_keeper::update_status::failure_code(
            &std::io::Error::new(std::io::ErrorKind::TimedOut, message),
            kuvo_keeper::update_status::FailureStage::Download,
        )
        .text()
    }

    #[tokio::test]
    async fn computer_disconnected_reports_sleep_network_and_connected_time() {
        let (events, url) = capture_server().await;
        let home = tempfile::tempdir().unwrap();
        let (analytics, _) = Analytics::start(home.path().join("run/analytics"), test_config(&url));
        analytics.change(None, true).await.unwrap();
        record_disconnected(&analytics, DisconnectReason::Sleep, Duration::from_secs(42));
        analytics.flush().await;
        let event = events
            .lock()
            .unwrap()
            .iter()
            .find(|event| event["name"] == "computer_disconnected")
            .cloned()
            .expect("computer_disconnected");
        assert_eq!(event["properties"]["reason"], "sleep");
        assert_eq!(event["properties"]["connected_s"], 42);
        assert_eq!(disconnect_reason("computer resumed"), DisconnectReason::Sleep);
        assert_eq!(disconnect_reason("relay heartbeat timed out"), DisconnectReason::Network);
        assert_eq!(disconnect_reason("relay event queue has closed"), DisconnectReason::Network);
        assert_eq!(disconnect_reason("something else"), DisconnectReason::Other);
    }

    #[test]
    fn crash_phase_names_update_markers_and_process_phase() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::create_dir_all(home.join("run")).unwrap();
        kuvo_telemetry::send::set_phase(CrashPhase::Turn);
        assert_eq!(crash_phase(home), CrashPhase::Turn);
        std::fs::write(home.join("run/keeper-update-step"), b"downloading").unwrap();
        assert_eq!(crash_phase(home), CrashPhase::Update);
        std::fs::remove_file(home.join("run/keeper-update-step")).unwrap();
        kuvo_telemetry::send::set_phase(CrashPhase::Idle);
        assert_eq!(crash_phase(home), CrashPhase::Idle);
    }

    #[tokio::test]
    async fn local_setup_since_reads_identity_file_date_else_today() {
        let (_events, url) = capture_server().await;
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join("run/analytics");
        let (analytics, _) = Analytics::start(folder.clone(), test_config(&url));

        // Before identity.json exists: falls back to today (UTC YYYY-MM-DD).
        assert_eq!(local(&analytics).setup_since, Some(kuvo_telemetry::store::today_utc()));

        // When identity.json exists with an older date: reads that date.
        analytics.store().identity().unwrap();
        let day = "2026-10-05";
        let ts = std::time::UNIX_EPOCH
            + std::time::Duration::from_millis(
                kuvo_telemetry::store::parse_utc_day(day).unwrap() as u64
                    * kuvo_telemetry::store::DAY_MS
                    + 3_600_000,
            );
        std::fs::OpenOptions::new()
            .write(true)
            .open(folder.join("identity.json"))
            .unwrap()
            .set_modified(ts)
            .unwrap();
        assert_eq!(local(&analytics).setup_since, Some(day.into()));
    }
}
