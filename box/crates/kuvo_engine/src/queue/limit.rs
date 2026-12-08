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
            provider: None,
            model: None,
            account: None,
            pays: false,
            tries: 0,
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

/// How long a message may wait at a limit and still go by itself when it resets.
pub(crate) const OLD: u64 = 7 * 24 * 3_600_000;

/// Without a known reset, when to look again after each try that ended at the limit again: never
/// sooner than a quarter of an hour, then less often, up to every four hours.
const CHECKS: [u64; 5] = [15, 30, 60, 120, 240];

impl LimitStop {
    pub(super) fn due(&self, now: u64) -> bool {
        self.resets_at.is_some_and(|reset| reset <= now)
    }

    /// When a try goes by itself where its reset isn't known; none for an account that may cost
    /// money to try, which waits for the person.
    pub(super) fn check_at(&self) -> Option<u64> {
        if self.resets_at.is_some() || self.pays || self.releasing {
            return None;
        }
        let minutes = CHECKS[(self.tries as usize).min(CHECKS.len() - 1)];
        Some(self.stopped_at?.saturating_add(minutes * 60_000))
    }
}

/// The limit as a client draws it (`limit` on a held queue): when it stopped, its reset or the
/// next look, and how it goes on: by itself at the reset (`reset`) or at the look (`check`), or
/// once the person sends (`you`).
pub(super) fn shown(stop: &LimitStop) -> Value {
    let mut shown = serde_json::json!({
        "scope": if stop.model_scoped { "model" } else { "plan" },
        "goesOn": if stop.resets_at.is_some() { "reset" } else if stop.check_at().is_some() { "check" } else { "you" },
    });
    if let Some(at) = stop.stopped_at {
        shown["since"] = at.into();
    }
    if let Some(at) = stop.resets_at {
        shown["resetsAt"] = at.into();
    }
    if let Some(at) = stop.check_at() {
        shown["checkAt"] = at.into();
    }
    if let Some(account) = &stop.account {
        shown["account"] = account.clone().into();
    }
    shown
}

/// Why what waited isn't sent by itself, in words (for clients before `waitsForYou`).
pub(super) fn waits_line(reason: super::WaitReason) -> &'static str {
    match reason {
        super::WaitReason::Folder => "The limit reset, but this conversation’s folder is gone, so nothing was sent.",
        super::WaitReason::Old => "The limit reset, but these messages waited over a week, so nothing was sent.",
    }
}

/// The stop as it's kept: the conversation's account and model, what Usage calls the account
/// and whether trying may cost money, and the tries made before it (`probes`).
pub(super) async fn describe(engine: &Engine, session: &str, stop: &mut LimitStop, probes: u32) {
    stop.tries = probes;
    stop.pays = true;
    let Some(source) = engine.agent_source() else { return };
    let Ok(Ok(Some(context))) = tokio::time::timeout(Duration::from_secs(1), source.plan_limit_context(session)).await else {
        return;
    };
    if let Some(account) = engine.agent_models.as_ref().and_then(|models| models.plan_account(&context.provider)) {
        stop.account = Some(account.title);
        stop.pays = account.pays;
    }
    stop.provider = Some(context.provider);
    stop.model = Some(context.model);
}

/// Why what waits shouldn't go by itself now: its conversation's folder is gone, or the oldest
/// waited too long.
async fn held_back(engine: &Engine, session: &str, saved: &super::Queue) -> Option<super::WaitReason> {
    let now = disk::now();
    if saved.waiting.iter().map(|row| row.at).filter(|at| *at > 0).min().is_some_and(|at| now.saturating_sub(at) > OLD) {
        return Some(super::WaitReason::Old);
    }
    let folder = match engine.agent_models.as_ref() {
        Some(models) => tokio::time::timeout(Duration::from_secs(2), models.session_folder(session)).await.ok()?.ok()??,
        None => return None,
    };
    match tokio::fs::metadata(&folder).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Some(super::WaitReason::Folder),
        _ => None,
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
                        if let Some(reset) = stop.resets_at.or(stop.check_at()) {
                            if reset > now { next = Some(next.map_or(reset, |at: u64| at.min(reset))); }
                        }
                        if stop.due(now) || stop.check_at().is_some_and(|at| at <= now) {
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
    let mut probe = None;
    if !stop.due(disk::now()) {
        let evidence = plan_reset(engine, session, stop).await;
        // The advertised reset may have passed while the optional reading was being checked.
        if !stop.due(disk::now()) {
            match evidence {
                Some(reset) if reset > disk::now() => {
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
                Some(_) => {}
                // (No reset known: a try at its time, counted for the next wait if it stops again.)
                None if stop.check_at().is_some_and(|at| at <= disk::now()) => probe = Some(stop.tries.saturating_add(1)),
                None => return Ok(false),
            }
        }
    }
    release_now(engine, target, session, saved, probe).await
}

/// Called with the conversation's turn lock and move admission held: the limit is over (its reset,
/// a try, another account or model), so what waited goes, in order, unless its folder is gone or
/// it waited too long, when it waits for the person instead. `probe`: a try without a known reset,
/// the count of tries so far.
pub(crate) async fn release_now(
    engine: &Engine,
    target: super::Target<'_>,
    session: &str,
    saved: &super::Queue,
    probe: Option<u32>,
) -> io::Result<bool> {
    if saved.limit_stop.as_ref().is_some_and(|stop| !stop.releasing)
        && let Some(reason) = held_back(engine, session, saved).await
    {
        let now = disk::now();
        engine
            .queues
            .put(session, |state| {
                if state.limit_stop.as_ref().is_some_and(|stop| !stop.releasing) {
                    state.limit_stop = None;
                    state.paused = true;
                    state.waits_for_you = Some(super::WaitsForYou { reason, since: now });
                }
            })
            .await?;
        return Ok(true);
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
                    state.probes = probe.unwrap_or(0);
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

/// Called with the conversation's turn lock and move admission held: it was put on `provider`'s
/// `model`. A stop on another account, or on another model's own limit, is over, and what waited
/// goes now.
pub(super) async fn model_changed(
    engine: &Engine,
    target: super::Target<'_>,
    session: &str,
    provider: &str,
    model: &str,
) -> io::Result<()> {
    let saved = engine.queues.get(session).await?;
    let Some(stop) = saved.limit_stop.as_ref().filter(|stop| !stop.releasing) else {
        return Ok(());
    };
    let other_account = stop.provider.as_deref().is_some_and(|was| was != provider);
    let other_model = stop.model.as_deref().is_some_and(|was| was != model);
    if other_account || stop.model_scoped && other_model {
        release_now(engine, target, session, &saved, None).await?;
    }
    Ok(())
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

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::LimitStop;

    fn stop(resets_at: Option<u64>, pays: bool, tries: u32) -> LimitStop {
        LimitStop {
            message: "Usage limit reached.".into(),
            resets_at,
            stopped_at: Some(1_000),
            model_scoped: false,
            releasing: false,
            provider: Some("claude-code".into()),
            model: Some("opus".into()),
            account: Some("Claude Code · Max".into()),
            pays,
            tries,
        }
    }

    // Without a known reset, a try goes by itself after a quarter of an hour, then less often with
    // each that ends at the limit again, up to every four hours; never on an account that may cost
    // money, which waits for the person (#5631).
    #[test]
    fn a_limit_without_a_reset_is_tried_again_less_and_less_often_and_never_on_a_paid_account() {
        let minutes = |tries| stop(None, false, tries).check_at().map(|at| (at - 1_000) / 60_000);
        assert_eq!([0, 1, 2, 3, 4, 9].map(minutes), [Some(15), Some(30), Some(60), Some(120), Some(240), Some(240)]);
        assert_eq!(stop(None, true, 0).check_at(), None);
        assert_eq!(stop(Some(5_000), false, 0).check_at(), None);
        assert_eq!(super::shown(&stop(None, false, 1)), json!({ "scope": "plan", "goesOn": "check", "since": 1_000, "checkAt": 1_000 + 30 * 60_000, "account": "Claude Code · Max" }));
        assert_eq!(super::shown(&stop(None, true, 0))["goesOn"], "you");
        assert_eq!(super::shown(&stop(Some(5_000), true, 0)), json!({ "scope": "plan", "goesOn": "reset", "since": 1_000, "resetsAt": 5_000, "account": "Claude Code · Max" }));
    }
}
