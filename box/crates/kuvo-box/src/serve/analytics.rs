//! Analytics on this computer: the sender, the setup-wide switch, and the routes the app uses
//! (`kuvo/analytics`). What's sent is `docs/telemetry.md`.

use std::{path::Path, sync::Arc, time::{Duration, Instant}};

use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_analytics, get_kuvo_analytics_sent, post_kuvo_analytics_events, put_kuvo_analytics,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_setup::{SetupAnalytics, SetupHandle, SharedAnalytics};
use kuvo_telemetry::{
    Analytics, Config, SetupSwitch,
    catalog::{BoxStarted, DailyInventory, SystemCrashed, SystemUncleanExit, UpdateStage, UpdateStep},
    send::now_ms,
    values::{Commit, Count, Ms, Version},
};
use serde_json::{Map, json};

/// The commit a release was built from, where its build said.
const COMMIT: Option<&str> = option_env!("KUVO_BUILD_COMMIT");

/// Start this computer's sender; `None` only where its folder can't be written.
pub(super) fn start(home: &Path) -> Option<Analytics> {
    let version = kuvo_store::home::Home::new(home.to_owned())
        .ok()
        .and_then(|home| kuvo_keeper::update_status::version(&home).ok().flatten())
        .filter(|version| Version::new(version).is_some())
        .unwrap_or_else(|| "0.0.0-dev".into());
    let config = Config::from_env(&version, |name| std::env::var(name).ok());
    let (analytics, _ended) = match Analytics::start(home.join("run/analytics"), config) {
        Ok(started) => started,
        Err(error) => {
            eprintln!("Kuvo's analytics couldn't start: {error}");
            return None;
        }
    };
    analytics.install();
    let prices = home.join("agents/usage/pricing");
    let book = std::sync::OnceLock::new();
    analytics.price_with(Arc::new(move |model: &str, [input, cached, written, output]: [u64; 4]| {
        let pricing = book
            .get_or_init(|| kuvo_services::usage::pricing::Pricing::load(Some(&prices)).ok())
            .as_ref()?;
        let rates = pricing.resolve(model)?;
        let tokens = kuvo_services::usage::pricing::Tokens {
            input,
            output,
            cache_write_5m: written,
            cache_read: cached,
            ..Default::default()
        };
        Some((pricing.canonical_name(model).to_owned(), Some(rates.cost(&tokens, true))))
    }));
    let store = analytics.store();
    if store.folder().join("crashed").exists() {
        analytics.record(SystemCrashed { commit: COMMIT.and_then(Commit::new) });
        let _ = std::fs::remove_file(store.folder().join("crashed"));
    }
    match store.began(&version) {
        Ok(Some(previous)) => analytics.record(SystemUncleanExit { previous_version: Version::new(previous.trim()) }),
        Ok(None) => {}
        Err(error) => eprintln!("Kuvo's analytics couldn't mark this run: {error}"),
    }
    let crashed = store.folder().join("crashed");
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Never the message: only that it happened, sent with the version and commit.
        let _ = std::fs::write(&crashed, b"");
        kuvo_telemetry::record(SystemCrashed { commit: COMMIT.and_then(Commit::new) });
        earlier(info);
    }));
    Some(analytics)
}

/// How long start-up's steps took, once the box serves.
pub(super) fn started(analytics: &Analytics, steps: &[(&str, Instant)], began: Instant) {
    let since = |at: Instant| Ms::new(at.saturating_duration_since(began).as_millis() as u64);
    let at = |name: &str| steps.iter().find(|(step, _)| *step == name).and_then(|(_, at)| since(*at));
    analytics.record(BoxStarted {
        start_ms: since(Instant::now()),
        home_ms: at("home"),
        engine_ms: at("engine"),
        link_ms: at("link"),
        agents_ms: at("agents"),
        server_ms: at("server"),
    });
}

fn switch_of(shared: SharedAnalytics) -> SetupSwitch {
    match shared {
        SharedAnalytics::Local => SetupSwitch::Local,
        SharedAnalytics::Kept(kept) => SetupSwitch::Kept { enabled: kept.enabled, setup_id: kept.setup_id },
        SharedAnalytics::Unreadable => SetupSwitch::Unreadable,
    }
}

fn local(analytics: &Analytics) -> SetupAnalytics {
    let status = analytics.status();
    SetupAnalytics { enabled: status.enabled, setup_id: status.identity.setup }
}

/// What the keeper did since this computer last said: it runs apart, so the next run says it.
pub(super) fn updates(home: &Path, analytics: &Analytics) {
    let run = home.join("run");
    let seen_file = analytics.store().folder().join("update-seen");
    let seen: i64 = kuvo_store::files::text_of(&seen_file).and_then(|text| text.trim().parse().ok()).unwrap_or(0);
    let mut newest = seen;
    let state: serde_json::Value = kuvo_store::files::read(&run.join("update.json"))
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let last = &state["last"];
    if let Some(at) = last["at"].as_i64().filter(|at| *at > seen) {
        let version = |key: &str| last[key].as_str().and_then(Version::new);
        let stage = match last["result"].as_str() {
            Some("updated") => Some(UpdateStage::Switched),
            Some("waiting") => Some(UpdateStage::Prepared),
            Some("failed") => Some(UpdateStage::HealthFailed),
            _ => None,
        };
        if let Some(step) = stage {
            analytics.record(UpdateStep {
                step: Some(step),
                from_version: version("from"),
                to_version: version("to").or_else(|| version("version")),
                duration_ms: None,
            });
        }
        newest = at;
    }
    let refused = std::fs::metadata(run.join("update-cannot"))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|at| at.as_millis() as i64);
    if let Some(at) = refused.filter(|at| *at > seen) {
        analytics.record(UpdateStep { step: Some(UpdateStage::RolledBack), ..Default::default() });
        newest = newest.max(at);
    }
    if newest > seen {
        let _ = kuvo_store::files::write_atomic_unflushed(&seen_file, newest.to_string().as_bytes());
    }
}

/// The day's inventory: how many computers there are.
pub(super) fn inventory(analytics: &Analytics, setup: &SetupHandle) {
    let rosters = setup.rosters();
    analytics.inventory(Arc::new(move || {
        let computers = rosters.borrow().as_ref().map_or(1, |roster| roster.members.len() as u64 + 1);
        Box::pin(async move {
            DailyInventory { computers: Count::new(computers), ..Default::default() }.into()
        })
    }));
}

/// Follow the setup's switch; on the main computer, give the setup its value the first time.
pub(super) fn follow(analytics: Analytics, mut setup: SetupHandle) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let shared = setup.analytics();
            if shared == SharedAnalytics::Local {
                // Outside a setup it answers at once; a member waits for the main's value.
                let _ = setup.change_analytics(None, local(&analytics)).await;
            }
            analytics.setup_switch(switch_of(setup.analytics()));
            if !setup.changed().await {
                return;
            }
        }
    })
}

fn answer(analytics: &Analytics) -> serde_json::Value {
    let status = analytics.status();
    let mut value = json!({
        "enabled": status.enabled, "sending": status.sending, "setupWide": status.setup_wide,
        "log": analytics.store().log_path().display().to_string(),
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
            let enabled = call.body.enabled;
            // Here first, so turning it off holds even while the main computer can't be reached.
            analytics.set(enabled).await.map_err(internal)?;
            if let Err(message) = setup.change_analytics(Some(enabled), local(&analytics)).await {
                eprintln!("analytics switch for all computers: {message}");
            }
            analytics.setup_switch(switch_of(setup.analytics()));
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

/// At shutdown: what waits goes, for at most 3 seconds, and this run is marked clean.
pub(super) async fn finish(analytics: &Analytics) {
    let _ = tokio::time::timeout(Duration::from_secs(3), analytics.flush()).await;
    analytics.store().ended();
    // A crash it lived through went out as it happened.
    let _ = std::fs::remove_file(analytics.store().folder().join("crashed"));
}

/// The stall watch runs while any agent's turn is under way.
pub(super) fn watch_stalls(mut running: tokio::sync::watch::Receiver<Arc<std::collections::BTreeSet<String>>>) {
    let (busy, watching) = tokio::sync::watch::channel(false);
    tokio::spawn(kuvo_telemetry::steps::watch(watching));
    tokio::spawn(async move {
        loop {
            busy.send_if_modified(|now| {
                let next = !running.borrow_and_update().is_empty();
                std::mem::replace(now, next) != next
            });
            if running.changed().await.is_err() {
                return;
            }
        }
    });
}
