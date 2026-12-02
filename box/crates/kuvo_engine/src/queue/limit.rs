use kuvo_os::timer_fires::{self, Timer};
use std::{io, path::Path, time::Duration};

use futures_util::StreamExt;
use jiff::Timestamp;
use kuvo_store::time_labels::display_zone;
pub use kuvo_store::time_labels::{reset_time, resets_in};
use regex::Regex;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{LimitStop, drain, inbox};
use crate::{Engine, disk};

#[derive(Clone)]
pub(super) struct Classifier {
    usage: Regex,
}

impl Classifier {
    pub(super) fn new() -> Self {
        Self {
            usage: Regex::new(r"(?i)\b429\b|rate.?limit|usage limit|limit (?:was |has been )?reached|reached (?:its|your|the) (?:usage )?limit|quota|too many requests|resets? in|try again in").unwrap(),
        }
    }

    pub(super) fn classify(&self, value: &Value, at: u64) -> Option<LimitStop> {
        let kind = value["type"].as_str().unwrap_or_default();
        let mut message = value["message"].as_str().unwrap_or_default().trim();
        if kind == "provider.auth" {
            return None;
        }
        let details = &value["limit"];
        let explicit = matches!(details["scope"].as_str(), Some("model" | "provider"));
        let limited = match kind {
            "provider.quota"
            | "provider.budget-limit"
            | "provider.free-limit"
            | "provider.rate-limit"
            | "provider.model-budget-limit"
            | "limit" => true,
            "" | "provider.unknown" => {
                let lower = message.to_ascii_lowercase();
                self.usage.is_match(message)
                    && !lower.contains("overloaded")
                    && !lower.contains("capacity")
            }
            _ => false,
        };
        if !explicit && !limited {
            return None;
        }
        let absolute = details["resetsAt"].as_u64();
        if absolute.is_some()
            && message.ends_with('.')
            && let Some((reason, _)) = message.rsplit_once(" It resets at ")
        {
            message = reason;
        }
        Some(LimitStop {
            message: if message.is_empty() {
                "The model reached a usage limit.".to_owned()
            } else {
                message.to_owned()
            },
            resets_at: absolute.or_else(|| resets_in(message, at)).or_else(|| {
                kuvo_store::time_labels::printed_claude_reset(
                    message,
                    at,
                    jiff::tz::TimeZone::system(),
                )
            }),
            stopped_at: Some(at),
            model_scoped: details["scope"] == "model",
            releasing: false,
        })
    }
}

/// Whether a turn's `error` is a usage limit (an account's or a model's), as its stop would be.
pub(crate) fn is_limit(error: &Value) -> bool {
    static CLASSIFIER: std::sync::LazyLock<Classifier> = std::sync::LazyLock::new(Classifier::new);
    CLASSIFIER.classify(error, 0).is_some()
}

impl LimitStop {
    pub(super) fn due(&self, now: u64) -> bool {
        self.resets_at.is_some_and(|reset| reset <= now)
    }
}

pub(super) fn line(home: &Path, stop: &LimitStop) -> String {
    if stop.due(disk::now()) {
        return "The limit’s reset time has passed.".into();
    }
    let message = if stop.resets_at.is_some() {
        stop.message
            .split_once(" · resets ")
            .map_or(stop.message.as_str(), |(reason, _)| reason)
    } else {
        stop.message.as_str()
    };
    match stop.resets_at.and_then(|at| reset_time(home, at)) {
        Some(time) => format!("{message} It resets at {time}."),
        None if stop.message.contains(" · resets ") => stop.message.clone(),
        None => format!("{} The provider didn't say when it resets.", stop.message),
    }
}

/// The reset itself and the date boundary before it can change its words.
pub(super) fn next_display_change(home: &Path, stop: &LimitStop) -> Option<u64> {
    let zone = display_zone(home);
    let now = Timestamp::now().to_zoned(zone.clone());
    let deadline = stop.resets_at?;
    if stop.due(disk::now()) {
        return None;
    }
    let reset = Timestamp::from_millisecond(i64::try_from(deadline).ok()?)
        .ok()?
        .to_zoned(zone.clone());
    let date = if now.date() < reset.date() {
        reset.date()
    } else if now.date() == reset.date() {
        reset.date().checked_add(jiff::Span::new().days(1)).ok()?
    } else {
        return None;
    };
    u64::try_from(
        date.at(0, 0, 0, 0)
            .to_zoned(zone)
            .ok()?
            .timestamp()
            .as_millisecond(),
    )
    .ok()
    .map(|midnight| deadline.min(midnight))
}

static WORDS: std::sync::LazyLock<Classifier> = std::sync::LazyLock::new(Classifier::new);

/// Whether an error's words say a model's limit was reached (a plan's window, a rate limit, a 429),
/// which resets, rather than that it's busy, overloaded or at capacity.
pub fn limit_reached(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    WORDS.usage.is_match(message) && !lower.contains("overloaded") && !lower.contains("capacity")
}

pub(super) fn watch(engine: Engine, stop: CancellationToken) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        stop.run_until_cancelled(async {
            let mut changes = engine.queues.changes.subscribe();
            let mut plans = engine.agent_models.as_ref().and_then(|source| source.plan_limit_changes());
            let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            let run = engine.home.join("run");
            files.set_targets(vec![run.join("queues.json"), run.join("fleet-engine-hold.json")], vec![(run.join("moves"), false), (run.join("waiting"), false)]);
            loop {
                changes.borrow_and_update();
                if let Some(plans) = &mut plans { plans.borrow_and_update(); }
                let mut next = None;
                let mut due = Vec::new();
                let now = disk::now();
                if let Ok(index) = engine.queues.index().await {
                    for (session, queue) in index {
                        let Some(stop) = queue.limit_stop else { continue; };
                        if let Some(reset) = stop.resets_at {
                            if reset > now { next = Some(next.map_or(reset, |at: u64| at.min(reset))); }
                        }
                        if stop.due(now) {
                            due.push(session);
                        } else if let Some(reset) = plan_reset(&engine, &session, &stop).await
                            && (reset <= disk::now() || stop.resets_at.is_none()) {
                            due.push(session);
                        }
                    }
                }
                if !due.is_empty() {
                    futures_util::stream::iter(due)
                        .for_each_concurrent(8, |session| {
                            let engine = &engine;
                            async move { let _ = release(engine, &session).await; }
                        }).await;
                    // A refused prompt or unfinished removal remains actual work to retry.
                    let retry = disk::now().saturating_add(1000);
                    next = Some(next.map_or(retry, |at| at.min(retry)));
                }
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return; },
                    _ = files.changed() => {},
                    changed = async {
                        match &mut plans {
                            Some(plans) => plans.changed().await,
                            None => std::future::pending().await,
                        }
                    } => if changed.is_err() { plans = None; },
                    _ = async { match next {
                        Some(at) => timer_fires::sleep(Timer::EngineQueueLimit, Duration::from_millis(at.saturating_sub(disk::now()).max(1))).await,
                        None => std::future::pending().await,
                    } } => {},
                }
            }
        }).await;
    })
}

/// Called with the conversation's turn lock and move admission held.
pub(crate) async fn release_ready(
    engine: &Engine,
    target: super::Target<'_>,
    session: &str,
    saved: &super::Queue,
) -> io::Result<bool> {
    let Some(stop) = &saved.limit_stop else {
        return Ok(false);
    };
    if !stop.due(disk::now()) {
        let evidence = plan_reset(engine, session, stop).await;
        // The advertised reset may have passed while the optional reading was being checked.
        if !stop.due(disk::now()) {
            let Some(reset) = evidence else {
                return Ok(false);
            };
            if reset > disk::now() {
                if stop.resets_at.is_none() {
                    engine
                        .queues
                        .put(session, |state| {
                            if let Some(stop) = state.limit_stop.as_mut() {
                                stop.resets_at = Some(reset);
                            }
                        })
                        .await?;
                }
                return Ok(false);
            }
        }
    }
    engine.queues.verify_waiting(saved).await?;
    let now = disk::now();
    let saved = engine
        .queues
        .put(session, |state| {
            if state.user_paused != Some(true)
                && let Some(stop) = state.limit_stop.as_mut()
            {
                state.paused = false;
                if !stop.releasing {
                    state.resumed = Some(now);
                    state.resumed_limit_at = Some(now);
                }
                stop.resets_at = Some(now.min(stop.resets_at.unwrap_or(now)));
                stop.releasing = true;
            }
        })
        .await?;
    if !saved.limit_stop.as_ref().is_some_and(|stop| stop.releasing) {
        return Ok(false);
    }
    let rows = inbox(engine, target, session)
        .await
        .map_err(io::Error::other)?;
    if drain(engine, target, session, &saved, &rows).await? {
        engine
            .queues
            .put(session, |state| {
                if state.limit_stop.as_ref().is_some_and(|stop| stop.releasing) {
                    state.limit_stop = None;
                }
            })
            .await?;
    }
    Ok(true)
}

async fn plan_reset(engine: &Engine, session: &str, stop: &LimitStop) -> Option<u64> {
    if engine.agent_models.is_none() && !stop.message.contains(" · resets ") {
        return None;
    }
    // This evidence is optional, and must not delay a known deadline or a letter that is waiting.
    let source = engine.agent_source()?;
    let context = tokio::time::timeout(Duration::from_secs(1), source.plan_limit_context(session))
        .await
        .ok()?
        .ok()??;
    let at = stop.stopped_at.or(context.ended_at)?;
    let printed = kuvo_store::time_labels::printed_claude_reset(
        &stop.message,
        at,
        jiff::tz::TimeZone::system(),
    );
    if printed.is_some_and(|reset| reset <= disk::now()) {
        return printed;
    }
    // The selected provider must name the account. Virtual model selections don't establish
    // which plan the failed attempt ran on, but their explicitly named reset still works.
    let reading = engine.agent_models.as_ref().and_then(|source| {
        source.plan_limit_reset(&context.provider, &context.model, at, stop.model_scoped)
    });
    if reading.is_some_and(|reset| reset <= disk::now()) {
        return reading;
    }
    printed.or(reading)
}

async fn release(engine: &Engine, session: &str) -> io::Result<()> {
    let _turn = engine.turn(session).await;
    let saved = engine.queues.get(session).await?;
    if saved.limit_stop.is_none() {
        return Ok(());
    }
    let Ok(_admitted) = crate::session_move::admit(engine, session, None).await else {
        return Ok(());
    };
    let Ok(place) = super::command_target(engine, session).await else {
        return Ok(());
    };
    release_ready(engine, place.target(), session, &saved).await?;
    Ok(())
}
