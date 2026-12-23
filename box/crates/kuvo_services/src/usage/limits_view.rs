//! Client-facing presentation from the accepted account windows, not a second reader.
use super::{Entry, Provider, ordered_trails};
use crate::usage::{
    plan_facts::{Extra, Problem, ProblemKind, ProblemReason, Unit},
    readings::{Source, Window},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};
const MINUTE: u64 = 60_000;
#[cfg(test)]
const DAY: u64 = 24 * 60 * MINUTE;
const CURRENT: u64 = crate::usage::readings::FRESH_WINDOW_MS;
/// An agent's accounts share one ring from this many: two are one ring with a row each.
const GROUP_FROM: usize = 2;
/// The foot of a card names at most this many windows that need you.
const INSIGHTS_MOST: usize = 2;
#[cfg(test)]
#[path = "limits_view_tests.rs"]
mod tests;
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Tone {
    Danger,
    Warning,
    Calm,
    Unknown,
}
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
enum WordTone {
    Danger,
    Muted,
    Faint,
}
#[derive(Clone, Serialize)]
struct Word {
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    at: Option<u64>,
    #[serde(rename = "as", skip_serializing_if = "Option::is_none")]
    format: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tone: Option<WordTone>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    strong: bool,
}
impl Word {
    fn text(text: impl Into<String>, tone: Option<WordTone>) -> Self {
        Self {
            text: text.into(),
            at: None,
            format: None,
            tone,
            strong: false,
        }
    }
    fn time(
        text: &'static str,
        at: u64,
        format: &'static str,
        tone: Option<WordTone>,
        strong: bool,
    ) -> Self {
        Self {
            text: text.into(),
            at: Some(at),
            format: Some(format),
            tone,
            strong,
        }
    }
    fn sep() -> Self {
        Self::text(" · ", Some(WordTone::Faint))
    }
}
#[derive(Serialize)]
struct Line {
    window: String,
    title: String,
    left: f64,
    tone: Tone,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    stale: bool,
    #[serde(rename = "freshUntil", skip_serializing_if = "Option::is_none")]
    fresh_until: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    age: Option<Word>,
    words: Vec<Word>,
    /// When it resets, written short for a row's last column (`resets_word`).
    #[serde(skip_serializing_if = "Option::is_none")]
    resets: Option<Word>,
    /// Its title in its two parts, where it has them: what leads it, its model or group of models
    /// ("Claude and GPT"), and its span ("5-hour"). A row too narrow for the whole title keeps the
    /// name and shortens the span, so the plan or model stays readable; lines sharing a lead go
    /// under one heading of it, each then its span alone (#5785).
    #[serde(skip_serializing_if = "Option::is_none")]
    lead: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    span: Option<String>,
    /// Drawn under a heading of its lead, shared with the lines beside it, as its span alone.
    /// For released clients; now every line is a row of its own under its whole `name`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    grouped: bool,
    /// Its whole name as its row says it: "5 hours", "Week", "Fable · Week".
    name: String,
    /// What its row says beside the name: when it resets, whether that's when a pause ends, how
    /// old it is where that differs from the card, or why there's no figure.
    says: Vec<Word>,
    /// How much is used isn't known: never read, or started over since it was.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unread: bool,
    /// The pause set on it holds turns now.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    paused: bool,
    /// The pause that can be set on it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pause: Option<Pause>,
}
/// The pause a limit takes: the window it's set for, and the share it pauses at (0: none is set).
#[derive(Clone, Copy, Serialize)]
struct Pause {
    minutes: u32,
    percent: u8,
}
/// Each line's title in its parts (`Line::lead`, `Line::span`); lines that share a lead together,
/// where the first of them was, under a heading of it.
fn name_parts(lines: &mut Vec<Line>) {
    for line in lines.iter_mut() {
        if let Some((lead, span)) = line
            .title
            .rsplit_once(" · ")
            .map(|(lead, span)| (lead.trim(), span.trim()))
            .filter(|(lead, span)| !lead.is_empty() && !span.is_empty())
        {
            line.lead = Some(lead.to_owned());
            line.span = Some(span.to_owned());
        }
    }
    let first = |lines: &[Line], at: usize| {
        lines[at]
            .lead
            .as_ref()
            .and_then(|lead| lines.iter().position(|line| line.lead.as_ref() == Some(lead)))
            .unwrap_or(at)
    };
    let keys = (0..lines.len()).map(|at| first(lines, at)).collect::<Vec<_>>();
    let mut keyed = keys.into_iter().zip(lines.drain(..)).collect::<Vec<_>>();
    keyed.sort_by_key(|(key, _)| *key);
    lines.extend(keyed.into_iter().map(|(_, line)| line));
    let mut start = 0;
    while start < lines.len() {
        let lead = lines[start].lead.clone();
        let end = start
            + lines[start..]
                .iter()
                .take_while(|line| lead.is_some() && line.lead == lead)
                .count()
                .max(1);
        if end - start >= 2 {
            for line in &mut lines[start..end] {
                line.grouped = true;
            }
        }
        start = end;
    }
}
/// A window that needs you, said at a card's foot: used up.
#[derive(Serialize)]
struct Insight {
    window: String,
    words: Vec<Word>,
    /// How pressing it is (`Urgency`), for the foot's order.
    #[serde(skip)]
    urgency: Urgency,
}
/// A used-up window keeps an account blocked until it resets. Of those windows the last
/// reset (or an unknown reset) sets the account's return.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Urgency {
    UsedUp(Reverse<u64>),
}
/// What a card offers to do about an account: Sign In where its sign-in has expired (a client opens
/// its Accounts).
#[derive(Serialize)]
struct Action {
    id: &'static str,
    label: &'static str,
    /// Why it's offered: "Signed out on every computer".
    words: String,
}
/// How current a card is, as its foot says it.
#[derive(Serialize)]
struct Foot {
    words: Vec<Word>,
    /// Nothing on the card is current.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    old: bool,
    /// The last try to read it failed, and why.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    warn: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    why: Option<String>,
}
/// What a card says beyond its account's own readings.
#[derive(Default)]
pub(super) struct Beside<'a> {
    /// The pause set on the account's 5 hours and on its week, in percent (0: none).
    pub pauses: [(u32, u8); 2],
    /// The limits this agent's accounts have (`own_limit`), for one that hasn't been read.
    pub known: &'a [Window],
    /// The computers it's signed out on.
    pub signed_out: Vec<&'a str>,
}
/// A plan's own limit, not a model's or a pool of models'.
pub(super) fn own_limit(w: &Window) -> bool {
    let none = |s: &Option<String>| s.as_deref().is_none_or(str::is_empty);
    none(&w.model) && none(&w.name) && w.minutes.is_some()
}
#[derive(Serialize)]
struct Confirm {
    title: Vec<Word>,
    message: String,
    button: &'static str,
    cancel: &'static str,
}
#[derive(Serialize)]
struct Resets {
    words: Vec<Word>,
    action: &'static str,
    confirm: Confirm,
}
/// When a line's reading stops being current, from this instant until the next change, so a
/// sleeping or disconnected client can grey it without counting limits or deciding how long they
/// last. Its `header` is for released clients only, which put it in place of "Updated 3m ago";
/// clients now keep that and say on each old line how old it is, and draw a limit too old to show
/// (`unread`) as a line of its own. (No `current` label beside current lines any more.)
#[derive(Serialize)]
struct Freshness {
    at: u64,
    header: String,
}

fn freshness(lines: &[Line], total: usize, now: u64) -> Vec<Freshness> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut deadlines = BTreeMap::<u64, usize>::new();
    for line in lines {
        *deadlines.entry(line.fresh_until.unwrap_or(now)).or_insert(0) += 1;
    }
    // A limit older than its entire window is no longer drawn, but still missing.
    let mut count = lines.len();
    if count < total {
        deadlines.entry(now).or_insert(0);
    }
    deadlines.into_iter().map(|(at, lost)| {
        count -= lost;
        Freshness {
            at,
            header: if count == 0 {
                "No current readings".into()
            } else {
                format!("{count} of {total} limits current")
            },
        }
    }).collect()
}

#[derive(Serialize)]
struct Card {
    title: String,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    dot: Option<Tone>,
    tone: Tone,
    #[serde(skip_serializing_if = "Option::is_none")]
    left: Option<f64>,
    lines: Vec<Line>,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(rename = "asOf", skip_serializing_if = "Option::is_none")]
    as_of: Option<Vec<Word>>,
    /// When its newest numbers were read: "Updated " and the moment, written as how long ago
    /// (`ago`). An old line says so itself (`age`).
    #[serde(skip_serializing_if = "Option::is_none")]
    updated: Option<Vec<Word>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    freshness: Vec<Freshness>,
    /// Limits read longer ago than their whole window, so started over since: a line each, with
    /// no figure, after `lines`. Apart from them, as released clients would draw them as 0%.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    unread: Vec<Line>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    stale: bool,
    #[serde(rename = "inUse", skip_serializing_if = "std::ops::Not::not")]
    in_use: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    resets: Option<Resets>,
    /// Up to two used-up windows, ordered by reset time.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    insights: Vec<Insight>,
    /// The window a closed row of this account shows: the one blocking it, else the tightest.
    #[serde(skip_serializing_if = "Option::is_none")]
    line: Option<String>,
    /// Its row's tooltip: the computers it's signed in on, the window it shows (or why none), and
    /// when its numbers are from where they're old.
    #[serde(skip_serializing_if = "Option::is_none")]
    tip: Option<Vec<Word>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    action: Option<Action>,
    foot: Foot,
    /// Why there are no limits to show, or what the figures leave out.
    #[serde(skip_serializing_if = "Option::is_none")]
    about: Option<String>,
}
/// When a window resets, as its line says it, the same short way for every window: how long until
/// then ("1h 22m", "6d 16h", "15d 5h", `in`), on its own.
fn resets_word(at: u64) -> Word {
    Word::time("", at, "in", Some(WordTone::Muted), false)
}
/// When numbers were read, as a card's head says it beside its ↻: "Updated 3m ago". A client
/// writes the moment (`ago`) as how long before now.
fn updated_words(at: u64) -> Vec<Word> {
    vec![Word::time("Updated ", at, "ago", Some(WordTone::Faint), false)]
}
/// How pressing a grouped ring's insight is, from its words as its account's card said them: used
/// up first (said in danger), then the soonest.
fn insight_rank(insight: &Value) -> (u8, u64) {
    let words = insight["words"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let used_up = words.iter().any(|word| word["tone"] == "danger");
    let at = words
        .iter()
        .rev()
        .find_map(|word| word["at"].as_u64())
        .unwrap_or(u64::MAX);
    (u8::from(!used_up), at)
}
fn usage_title(window: &Window) -> String {
    if let Some(name) = window.name.as_ref().filter(|s| !s.is_empty()) {
        return name.clone();
    }
    let span = match window.minutes {
        Some(300) => "5-hour".into(),
        Some(10080) => "Weekly".into(),
        Some(40000..=45000) => "Monthly".into(),
        Some(n) if n >= 1440 => format!("{}-day", n / 1440),
        Some(n) if n >= 60 => format!("{}-hour", n / 60),
        _ => "Limit".into(),
    };
    window
        .model
        .as_ref()
        .filter(|s| !s.is_empty())
        .map_or(span.clone(), |m| {
            if span == "Limit" {
                m.clone()
            } else {
                format!("{m} · {span}")
            }
        })
}
/// A limit's name as its row says it: its span in words ("5 hours", "Week"), after what it counts.
fn row_name(title: &str) -> String {
    let span = |span: &str| match span {
        "5-hour" | "Session" => "5 hours".to_owned(),
        "Weekly" => "Week".into(),
        "Monthly" => "Month".into(),
        _ => match span.split_once('-') {
            Some((n, unit @ ("hour" | "day"))) if n.parse::<u32>().is_ok() => format!("{n} {unit}s"),
            _ => span.to_owned(),
        },
    };
    title.rsplit_once(" · ").map_or_else(|| span(title), |(lead, last)| format!("{lead} · {}", span(last)))
}
/// A line with no figure, and why.
fn unread(window: &str, title: String, words: &'static str, says: &'static str) -> Line {
    Line {
        window: window.to_owned(),
        name: row_name(&title),
        title,
        left: 1.,
        tone: Tone::Unknown,
        stale: true,
        fresh_until: None,
        age: None,
        words: vec![Word::text(words, Some(WordTone::Muted))],
        resets: None,
        lead: None,
        span: None,
        grouped: false,
        says: vec![Word::text(says, Some(WordTone::Muted))],
        unread: true,
        paused: false,
        pause: None,
    }
}
/// An amount of a ceiling: "$12.40 of $20", "120 of 500 credits".
fn of_limit(amount: f64, limit: f64, unit: Unit) -> String {
    let whole = |n: f64| (n - n.round()).abs() < 0.005;
    match unit {
        Unit::Usd => {
            let usd = |n: f64| if whole(n) { format!("${n:.0}") } else { format!("${n:.2}") };
            format!("{} of {}", usd(amount), usd(limit))
        }
        Unit::Requests => format!("{} of {} requests", amount.round(), limit.round()),
        Unit::Credits => format!("{} of {} credits", amount.round(), limit.round()),
    }
}
/// What's spent of a balance or an extra with a ceiling, a line each. What has none isn't a
/// limit: Insights lists it.
fn credits(entry: &Entry, row: &Value, now: u64) -> Vec<Line> {
    let balance = entry.facts.balance.as_ref().and_then(|b| {
        let limit = b.limit.filter(|limit| *limit > 0.)?;
        Some(("credits", "Credits", (limit - b.left).max(0.), limit, b.unit, None))
    });
    let extras = entry.facts.extras.iter().filter_map(|extra| match extra {
        Extra::Capped { id, name, amount, limit, unit, resets_at } if *limit > 0. => {
            Some((id.as_str(), name.as_str(), *amount, *limit, *unit, *resets_at))
        }
        _ => None,
    });
    let meters = row["usage"]["meters"].as_array().map(Vec::as_slice).unwrap_or_default();
    balance.into_iter().chain(extras).filter(|(.., resets)| resets.is_none_or(|at| at > now)).map(|(id, name, amount, limit, unit, resets)| {
        let used = (amount / limit).clamp(0., 1.);
        let meter = meters.iter().find(|meter| meter["window"].is_null() && meter["title"] == name);
        let fresh_until = meter.filter(|meter| meter["state"] == "fresh").and_then(|meter| meter["freshUntil"].as_u64());
        let read = meter.and_then(|meter| meter["readAt"].as_u64()).filter(|at| *at > 0 && *at <= now);
        let said = of_limit(amount, limit, unit);
        let mut says = vec![Word::text(said.clone(), Some(WordTone::Muted))];
        says.extend(resets.map(|at| Word::time(", resets in ", at, "in", Some(WordTone::Muted), false)));
        Line {
            window: id.to_owned(),
            title: name.to_owned(),
            left: 1. - used,
            tone: if used >= 0.995 { Tone::Danger } else if used >= 0.9 { Tone::Warning } else { Tone::Calm },
            stale: fresh_until.is_none(),
            fresh_until,
            age: read.map(|at| Word::time(" old", at, "age", None, false)),
            words: vec![Word::text(said, Some(WordTone::Muted))],
            resets: resets.map(resets_word),
            lead: None,
            span: None,
            grouped: false,
            name: name.to_owned(),
            says,
            unread: false,
            paused: false,
            pause: None,
        }
    }).collect()
}
#[derive(Clone, Serialize)]
struct Status {
    words: String,
    warning: bool,
}
#[derive(Serialize)]
struct ResetLabel {
    at: u64,
    words: String,
}
fn reading_status(
    problem: Option<&super::super::plan_facts::Problem>,
    has_meters: bool,
    checked: bool,
    computer: Option<&str>,
) -> Option<Status> {
    if let Some(problem) = problem {
        if problem.kind == ProblemKind::Expired
            && !problem.unknown
            && let Some(computer) = computer
        {
            return Some(Status {
                words: format!(
                    "Sign-in expired on {computer}. Sign in again in Settings, under {computer} › Accounts."
                ),
                warning: true,
            });
        }
        if problem.reason.is_some() || problem.unknown {
            return Some(Status {
                words: problem.message.clone(),
                warning: true,
            });
        }
    }
    let (words, warning) = match problem.map(|p| p.kind) {
        Some(ProblemKind::Ended) => ("Plan ended.", false),
        Some(ProblemKind::Expired) => ("Sign-in expired. Sign in again under Accounts.", true),
        Some(ProblemKind::Unreadable) => {
            ("Can’t read limits. Check the sign-in under Accounts.", true)
        }
        Some(ProblemKind::RateLimited) => {
            ("The provider paused readings. Kuvo will try again.", true)
        }
        Some(ProblemKind::Failed) => (
            "Couldn’t read limits. Check the connection, then try again.",
            true,
        ),
        _ if has_meters => return None,
        _ if checked => ("No limits reported.", false),
        _ => ("Waiting for the first reading.", false),
    };
    Some(Status {
        words: words.into(),
        warning,
    })
}
fn labels(at: Option<u64>, now: u64, until: u64) -> Vec<ResetLabel> {
    let Some(at) = at else {
        return vec![ResetLabel {
            at: now,
            words: "Reset time unavailable".into(),
        }];
    };
    if at <= now {
        return vec![ResetLabel {
            at: now,
            words: "Reset due".into(),
        }];
    }
    let mut labels = vec![];
    let mut start = now.max(at.saturating_sub(24 * 60 * MINUTE - 1));
    while start <= until && start < at {
        let left = at - start;
        let unit = if left.div_ceil(MINUTE) >= 60 {
            60 * MINUTE
        } else {
            MINUTE
        };
        let count = left.div_ceil(unit);
        labels.push(ResetLabel {
            at: start,
            words: format!(
                "resets in {count} {}",
                if unit == MINUTE { "min" } else { "h" }
            ),
        });
        let next = at - (count - 1) * unit;
        start = if unit == 60 * MINUTE {
            next.min(at.saturating_sub(59 * MINUTE))
        } else {
            next
        };
    }
    labels
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Meter {
    #[serde(skip_serializing_if = "Option::is_none")]
    window: Option<String>,
    state: &'static str,
    title: String,
    share: f64,
    value: String,
    level: &'static str,
    read_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    resets_at: Option<u64>,
    fresh_for_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    fresh_until: Option<u64>,
    reset_labels: Vec<ResetLabel>,
}
#[derive(Clone)]
pub(super) struct Member {
    pub entry: Entry,
    pub computer: String,
    pub name: String,
    pub here: bool,
    pub away: bool,
    pub away_at: Option<u64>,
}
/// A transient first failure does not withdraw a still-current reading. A
/// repeated failure or refused sign-in does; a reader with nothing to ask
/// (Antigravity between runs) is not a failure.
fn reading_holds(
    problem: Option<&Problem>,
    checked: Option<u64>,
    read: u64,
    source: Source,
    failures: u8,
) -> bool {
    problem.is_none_or(|p| {
        p.unknown && checked == Some(read)
            || p.reason == Some(ProblemReason::NoSource) && failures < 2
            || matches!(p.kind, ProblemKind::RateLimited | ProblemKind::Failed)
                && failures == 1
            || source == Source::Turn
                && p.kind != ProblemKind::Expired
                && (failures < 2 || checked.is_none_or(|at| read >= at))
    })
}
#[allow(clippy::too_many_arguments)]
fn meter(
    member: Option<&Member>,
    title: String,
    used: f64,
    read: u64,
    source: Source,
    reset: Option<u64>,
    fresh_until: u64,
    now: u64,
) -> Meter {
    let expired = reset.is_some_and(|at| at <= now);
    let share = if expired { 0. } else { used.clamp(0., 1.) };
    let fresh = member
        .filter(|m| {
            read <= now
                && !m.away
                && reading_holds(
                    m.entry.facts.problem.as_ref(),
                    m.entry.facts.checked,
                    read,
                    source,
                    m.entry.refusals,
                )
        })
        .map_or(0, |m| {
            fresh_until
                .min(reset.unwrap_or(u64::MAX))
                .min(m.away_at.unwrap_or(u64::MAX))
                .saturating_sub(now)
        });
    Meter {
        window: None,
        state: if expired {
            "expired"
        } else if fresh > 0 {
            "fresh"
        } else {
            "stale"
        },
        title,
        share,
        value: format!("{}%", (share * 100.).round()),
        level: if share > 0.7 {
            super::level(share)
        } else {
            "calm"
        },
        read_at: read,
        resets_at: reset.filter(|_| !expired),
        fresh_for_ms: fresh,
        fresh_until: (fresh > 0).then(|| now.saturating_add(fresh)),
        reset_labels: if expired {
            vec![ResetLabel {
                at: now,
                words: "Reset · waiting for a reading".into(),
            }]
        } else {
            labels(reset, now, now.saturating_add(fresh))
        },
    }
}
pub(super) fn display(entry: &Entry, members: &[Member], now: u64) -> Value {
    let mut meters = vec![];
    let mut used_members = vec![];
    let mut add = |index: Option<usize>, title, used, read, source, reset, fresh_until, window| {
        if let Some(index) = index
            && !used_members.contains(&index)
        {
            used_members.push(index);
        }
        let mut m = meter(
            index.map(|index| &members[index]),
            title,
            used,
            read,
            source,
            reset,
            fresh_until,
            now,
        );
        m.window = window;
        meters.push(m);
    };
    let ended = entry
        .facts
        .problem
        .as_ref()
        .is_some_and(|p| p.kind == ProblemKind::Ended);
    if !ended {
        for trail in ordered_trails(entry) {
            let w = &trail.current;
            if w.aged_out(now) {
                continue;
            }
            let index = members
                .iter()
                .enumerate()
                .filter(|(_, m)| {
                    m.entry
                        .trails
                        .values()
                        .any(|t| w.same_observation(&t.current))
                })
                .max_by_key(|(_, m)| (!m.away && m.entry.facts.problem.is_none(), m.here))
                .map(|(index, _)| index);
            add(
                index,
                usage_title(w),
                w.used,
                w.read,
                w.source,
                w.resets_at,
                w.fresh_until(),
                Some(w.id.clone()),
            );
        }
        if let Some(b) = &entry.facts.balance
            && let Some(limit) = b.limit.filter(|n| *n > 0.)
            && let Some((index, _)) = members
                .iter()
                .enumerate()
                .filter(|(_, m)| m.entry.facts.balance.as_ref() == Some(b))
                .max_by_key(|(_, m)| {
                    (
                        m.entry.facts.meter_read(),
                        !m.away && m.entry.facts.problem.is_none(),
                    )
                })
        {
            add(
                Some(index),
                "Credits".into(),
                1. - b.left / limit,
                members[index].entry.facts.meter_read().unwrap_or(0),
                Source::Usage,
                None,
                members[index]
                    .entry
                    .facts
                    .meter_read()
                    .unwrap_or(0)
                    .saturating_add(CURRENT),
                None,
            );
        }
        for e in &entry.facts.extras {
            if let Extra::Capped {
                name,
                amount,
                limit,
                resets_at,
                ..
            } = e
                && *limit > 0.
                && let Some((index, _)) = members
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.entry.facts.extras.contains(e))
                    .max_by_key(|(_, m)| {
                        (
                            m.entry.facts.meter_read(),
                            !m.away && m.entry.facts.problem.is_none(),
                        )
                    })
            {
                add(
                    Some(index),
                    name.clone(),
                    amount / limit,
                    members[index].entry.facts.meter_read().unwrap_or(0),
                    Source::Usage,
                    *resets_at,
                    members[index]
                        .entry
                        .facts
                        .meter_read()
                        .unwrap_or(0)
                        .saturating_add(CURRENT),
                    None,
                );
            }
        }
    }
    if used_members.is_empty() {
        used_members.extend(0..members.len());
    }
    let problem_source = entry.facts.problem.as_ref().and_then(|problem| {
        members
            .iter()
            .filter(|m| m.entry.facts.problem.as_ref() == Some(problem))
            .max_by_key(|m| m.entry.facts.checked)
    });
    let status = reading_status(
        entry.facts.problem.as_ref(),
        !meters.is_empty(),
        entry.facts.checked.is_some(),
        problem_source.map(|m| m.name.as_str()),
    )
    .filter(|_| {
        // (A reader with nothing to ask says nothing beside a current reading.)
        !(entry.facts.problem.as_ref().is_some_and(|p| p.reason == Some(ProblemReason::NoSource))
            && meters.iter().any(|m| m.state == "fresh"))
    });
    let updated = meters
        .iter()
        .map(|m| m.read_at)
        .max()
        .or(entry.facts.checked)
        .filter(|at| *at > 0);
    let mut seen = BTreeSet::new();
    let computers = used_members
        .into_iter()
        .filter(|i| seen.insert(members[*i].computer.as_str()))
        .map(|i| json!({"name":members[i].name,"here":members[i].here}))
        .collect::<Vec<_>>();
    let mut data = json!({"title":entry.account.title(),"computers":computers,"meters":meters});
    if let Some(updated) = updated {
        data["updatedAt"] = json!(updated);
    }
    if let Some(status) = status {
        data["status"] = json!(status);
    }
    if let Some(source) = problem_source {
        data["problemOn"] = json!({"key":source.computer,"name":source.name,"here":source.here,"provider":source.entry.account.provider});
    }
    data
}
fn base_title(row: &Value) -> String {
    let name = row["agent"]
        .as_str()
        .or_else(|| row["service"].as_str())
        .unwrap_or_default();
    match (row["agent"].is_string(), name) {
        (true, "claude") => "Claude".into(),
        (true, "codex") => "Codex".into(),
        (true, "grok") => "Grok".into(),
        (true, "cursor") => "Grok Build".into(),
        (true, "antigravity") => "Antigravity".into(),
        (false, "codex") => "ChatGPT".into(),
        (false, "grok") => "SuperGrok".into(),
        (false, "copilot") => "Copilot".into(),
        (false, "openrouter") => "OpenRouter".into(),
        (false, "zai") => "Z.ai".into(),
        (false, "ollama") => "Ollama".into(),
        (false, "opencode") => "OpenCode Go".into(),
        _ => {
            let mut chars = name.chars();
            chars
                .next()
                .into_iter()
                .flat_map(char::to_uppercase)
                .chain(chars)
                .collect()
        }
    }
}
fn resets(row: &Value) -> Option<Resets> {
    let extra = row["extras"]
        .as_array()?
        .iter()
        .find(|e| e["kind"] == "resets")?;
    let count = extra["count"].as_u64()?;
    if count < 1 || extra["usable"] != true || !extra["on"].is_object() {
        return None;
    }
    let next = extra["expiries"][0].as_u64();
    let mut words = vec![Word::text(
        if count == 1 {
            "1 reset left".into()
        } else {
            format!("{count} resets left")
        },
        Some(WordTone::Muted),
    )];
    if let Some(next) = next {
        words.push(Word::time(
            if count == 1 {
                ", expires "
            } else {
                ", next expires "
            },
            next,
            "date",
            Some(WordTone::Muted),
            false,
        ));
    }
    Some(Resets {
        words,
        action: "Use a Reset",
        confirm: Confirm {
            title: vec![Word::text("Start all limits over?", None)],
            message: format!("{}’s usage limits start over now.", base_title(row)),
            button: "Use Reset",
            cancel: "Cancel",
        },
    })
}
/// A window that started over since it was read: its name and no figure.
fn started_over(w: &Window) -> Line {
    unread(&w.id, usage_title(w), "Started over, not read since", "reset since last read")
}
pub(super) fn card(entry: &Entry, row: &Value, now: u64, siblings: usize, number: usize, beside: &Beside) -> Value {
    let (mut trails, aged): (Vec<_>, Vec<_>) = ordered_trails(entry).into_iter().partition(|t| !t.current.aged_out(now));
    let total = trails.len() + aged.len();
    // (Read longer ago than its whole window: it started over since, whatever its reset said.)
    let mut unread: Vec<Line> = if row["ended"] == true { vec![] } else { aged.iter().map(|t| started_over(&t.current)).collect() };
    let newest = trails
        .iter()
        .filter(|t| !t.current.expired(now))
        .map(|t| t.current.read)
        .max()
        .unwrap_or_default();
    trails.sort_by_key(|t| {
        (
            if t.current.model.as_deref().is_some_and(|s| !s.is_empty()) {
                2
            } else if t.current.name.as_deref().is_some_and(|s| !s.is_empty()) {
                1
            } else {
                0
            },
            t.current.minutes.unwrap_or(u32::MAX),
        )
    });
    // (The newest reading of any of them, for a card whose limits all started over since.)
    let last_read = trails.iter().chain(&aged).map(|t| t.current.read).max().filter(|at| *at > 0 && *at <= now);
    let mut lines = vec![];
    let mut insights = vec![];
    let mut danger = false;
    let pause_at = |w: &Window| beside.pauses.iter().find(|(minutes, _)| Some(*minutes) == w.minutes).map(|(_, percent)| *percent);
    if row["ended"] != true {
        for trail in trails {
            let w = &trail.current;
            let title = usage_title(w);
            let fresh_until = row["usage"]["meters"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|meter| meter["window"] == w.id)
                .filter(|meter| meter["state"] == "fresh" && meter["readAt"] == w.read)
                .and_then(|meter| meter["freshUntil"].as_u64())
                .filter(|until| *until > now);
            let stale = fresh_until.is_none();
            if w.expired(now) {
                lines.push(started_over(w));
                continue;
            }
            let left = (1. - w.used).clamp(0., 1.);
            let percent = format!("{}% left", (left * 100.).round());
            let used_up = !stale && w.fresh(now) && w.used >= 0.995;
            if used_up {
                insights.push(Insight {
                    window: w.id.clone(),
                    urgency: Urgency::UsedUp(Reverse(w.resets_at.unwrap_or(u64::MAX))),
                    words: match w.resets_at {
                        Some(at) => vec![
                            Word::text(format!("{title} used up · "), Some(WordTone::Muted)),
                            Word::time("back at ", at, "time", Some(WordTone::Danger), false),
                        ],
                        None => vec![
                            Word::text(format!("{title} "), Some(WordTone::Muted)),
                            Word::text("used up", Some(WordTone::Danger)),
                        ],
                    },
                });
            }
            let (left, tone, mut words) = if used_up {
                danger = true;
                (
                    0.,
                    Tone::Danger,
                    vec![w.resets_at.map_or_else(
                        || {
                            let mut word = Word::text("Used up", Some(WordTone::Danger));
                            word.strong = true;
                            word
                        },
                        |at| Word::time("Back at ", at, "time", Some(WordTone::Danger), true),
                    )],
                )
        } else {
                let mut words = vec![Word::text(percent, Some(WordTone::Muted))];
                if let Some(at) = w.resets_at {
                    words.push(Word::sep());
                    words.push(Word::time(
                        "resets ",
                        at,
                        "time",
                        Some(WordTone::Muted),
                        false,
                    ));
                }
                (
                    left,
                    if w.used >= 0.9 {
                        Tone::Warning
                    } else {
                        Tone::Calm
                    },
                    words,
                )
            };
            if newest != w.read && stale {
                words.push(Word::sep());
                words.push(Word::time(
                    "as of ",
                    w.read,
                    "time",
                    Some(WordTone::Muted),
                    false,
                ));
            }
            let paused = !used_up && w.usable_at(now) && entry.holds_at_caps()
                && pause_at(w).is_some_and(|percent| percent > 0 && w.used * 100. + 1e-9 >= f64::from(percent));
            let mut says = match w.resets_at {
                Some(at) => vec![Word::time(
                    if paused { "paused, resets in " } else { "resets in " },
                    at,
                    "in",
                    Some(WordTone::Muted),
                    false,
                )],
                None if paused => vec![Word::text("paused", Some(WordTone::Muted))],
                None if w.go_session_idle() => vec![Word::text("not started", Some(WordTone::Muted))],
                None => vec![],
            };
            if stale && w.read <= now && newest.saturating_sub(w.read) >= MINUTE {
                let text = if says.is_empty() { "read " } else { ", read " };
                says.push(Word::time(text, w.read, "ago", Some(WordTone::Muted), false));
            }
            lines.push(Line {
                window: w.id.clone(),
                name: row_name(&title),
                says,
                unread: false,
                paused,
                // (Antigravity has two weekly limits and one setting for the week, so a pause on
                // one of them would hold the other too.)
                pause: pause_at(w)
                    .filter(|_| own_limit(w) && entry.account.service != Provider::Antigravity)
                    .zip(w.minutes)
                    .map(|(percent, minutes)| Pause { minutes, percent }),
                title,
                left,
                tone,
                stale,
                fresh_until,
                age: (w.read > 0 && w.read <= now)
                    .then(|| Word::time(" old", w.read, "age", None, false)),
                words,
                resets: w.resets_at.map(resets_word),
                lead: None,
                span: None,
                grouped: false,
            });
        }
    }
    name_parts(&mut lines);
    insights.sort_by_key(|insight| insight.urgency);
    // The latest reset is the one the account waits for.
    insights.truncate(1);
    let all_current = !lines.is_empty() && lines.len() == total && lines.iter().all(|line| !line.stale);
    let all_stale = !lines.is_empty() && lines.iter().all(|line| line.stale);
    // A short window that started over is no longer what's left of the account; current windows
    // still say. A stale reading (it may have grown) or a longer window waiting for a reading
    // (the week's room is unknown) leaves the account's figure unknown.
    let current_says_room = lines.len() == total
        && lines.iter().any(|line| !line.stale)
        && lines.iter().any(|line| line.stale)
        && lines.iter().filter(|line| line.stale).all(|line| {
            entry
                .trails
                .get(&line.window)
                .is_some_and(|trail| {
                    let window = &trail.current;
                    window.expired(now)
                        && window.minutes.is_some_and(|minutes| {
                            lines.iter().filter(|current| !current.stale).any(|current| {
                                entry
                                    .trails
                                    .get(&current.window)
                                    .and_then(|trail| trail.current.minutes)
                                    .is_some_and(|longer| longer > minutes)
                            })
                        })
                })
        });
    let closest = |include_expired: bool| {
        lines
            .iter()
            .filter(|line| {
                include_expired
                    || !entry
                        .trails
                        .get(&line.window)
                        .is_some_and(|trail| trail.current.expired(now))
            })
            .min_by(|a, b| a.left.total_cmp(&b.left))
    };
    let current_closest = || {
        lines
            .iter()
            .filter(|line| !line.stale)
            .min_by(|a, b| a.left.total_cmp(&b.left))
    };
    let shown = if danger {
        lines.iter().find(|line| line.window == insights[0].window)
    } else if all_current || all_stale {
        closest(false).or_else(|| closest(true))
    } else if current_says_room {
        current_closest()
    } else {
        None
    };
    let shown_line = shown.map(|line| line.window.clone());
    let shown_title = shown.map(|line| line.title.clone());
    let (left, tone) = shown
        .filter(|_| danger || all_current || current_says_room)
        .map_or((None, Tone::Unknown), |line| (Some(line.left), line.tone));
    let as_of = (newest > 0 && all_stale).then(|| {
        vec![Word::time(
            "as of ",
            newest,
            "time",
            Some(WordTone::Faint),
            false,
        )]
    });
    let updated = (newest > 0).then(|| updated_words(newest));
    let base = base_title(row);
    let (title, name) = if entry.account.account.is_some() {
        let title = row["title"].as_str().map(str::to_owned).unwrap_or_else(|| entry.display_name(now));
        let name = kuvo_agents::accounts::short_account_name(&title).to_owned();
        (title, name)
    } else {
        let name = [entry.account.label.as_deref(), entry.facts.plan.as_deref(), entry.account.login.as_deref()]
            .into_iter().flatten().map(str::trim).find(|name| !name.is_empty())
            .map(str::to_owned).unwrap_or_else(|| format!("{base} {number}"));
        let title = if siblings > 1 { format!("{base} · {name}") } else { entry.account.title() };
        (title, name)
    };
    let problem = entry.facts.problem.as_ref();
    let credits = if row["ended"] == true { vec![] } else { credits(entry, row, now) };
    let no_source = problem.is_some_and(|p| p.reason == Some(ProblemReason::NoSource));
    let note = if let Some(problem) = problem.filter(|p| p.unknown) {
        Some(if entry.account.service == Provider::Antigravity {
            "Google isn’t counting this account’s use yet, so what’s left is unknown.".into()
        } else {
            problem.message.clone()
        })
    } else if no_source && !(lines.is_empty() && unread.is_empty()) {
        // (Nothing to ask just now: its foot says how old its numbers are, and why.)
        None
    } else if let Some(problem) = problem {
        row["usage"]["status"]["words"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| {
                reading_status(
                    Some(problem),
                    !lines.is_empty(),
                    entry.facts.checked.is_some(),
                    None,
                )
                .map(|s| s.words)
            })
    } else if !lines.is_empty() || !unread.is_empty() || !credits.is_empty() {
        None
    } else if entry.facts.checked.is_none() {
        Some("Fills in once a session runs on this account".into())
    } else {
        Some("No limits reported.".into())
    };
    let signed_out = problem.is_some_and(Problem::signed_out);
    let failed = problem.filter(|p| {
        !p.unknown && !no_source && !all_current
            && matches!(p.kind, ProblemKind::RateLimited | ProblemKind::Failed | ProblemKind::Unreadable)
    });
    let ended = row["ended"] == true || problem.is_some_and(|p| p.kind == ProblemKind::Ended);
    let read_at = (newest > 0).then_some(newest).or(last_read)
        .or_else(|| if problem.is_none() { entry.facts.meter_read() } else { entry.facts.values_read });
    // A limit it's known to have is said to be unread, never left out. (Another account's limits
    // are no sign that an API key has any.)
    if lines.is_empty() && unread.is_empty() && !ended && read_at.is_none() && unanswered(row) {
        unread.extend(beside.known.iter().map(|w| self::unread(&w.id, usage_title(w), "Not read yet", "not read yet")));
    }
    let old = !lines.iter().chain(&credits).any(|line| !line.stale)
        && !(lines.is_empty() && credits.is_empty() && unread.is_empty());
    let foot = {
        let tone = Some(if old || failed.is_some() { WordTone::Muted } else { WordTone::Faint });
        let mut words = match (read_at, failed.is_some()) {
            (Some(at), true) => vec![Word::time("Couldn’t read, last updated ", at, "ago", tone, false)],
            (Some(at), false) => vec![Word::time("Updated ", at, "ago", tone, false)],
            (None, true) => vec![Word::text("Couldn’t read", tone)],
            (None, false) if ended || signed_out => vec![],
            (None, false) => vec![Word::text("Read when a session first runs", Some(WordTone::Faint))],
        };
        if no_source && old && read_at.is_some() {
            words.push(Word::text(", when it last ran", tone));
        }
        Foot { words, old: old && read_at.is_some(), warn: failed.is_some(), why: note.clone().filter(|_| failed.is_some()) }
    };
    // (What the foot or the action already says isn't said twice.)
    let shows = !(lines.is_empty() && credits.is_empty() && unread.is_empty());
    let about = note.clone().filter(|_| {
        !signed_out && !(failed.is_some() && shows) && !(entry.facts.checked.is_none() && problem.is_none())
    });
    let tip = tip(row, shown_title.or_else(|| note.clone()), as_of.as_deref());
    let in_use = entry.trails.values().any(|t| {
        t.current.source == Source::Turn
            && t.current.read > 0
            && now.saturating_sub(t.current.read) <= CURRENT
    });
    let freshness = freshness(&lines, total, now);
    lines.extend(credits);
    serde_json::to_value(Card {
        title,
        name,
        dot: if danger {
            Some(Tone::Danger)
        } else {
            None
        },
        tone,
        left,
        freshness,
        lines,
        unread,
        note,
        stale: as_of.is_some(),
        as_of,
        updated,
        in_use,
        resets: resets(row),
        insights,
        line: shown_line,
        tip,
        action: signed_out.then_some(Action {
            id: "sign-in",
            label: "Sign In",
            words: signed_out_words(row, &beside.signed_out),
        }),
        foot,
        about,
    })
    .unwrap_or_default()
}
/// The computers an account is signed in on, each once.
fn computers(row: &Value) -> Vec<&str> {
    let mut seen = BTreeSet::new();
    row["boxes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b["name"].as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .collect()
}
/// Where an account was signed out, for the line that offers to sign in.
fn signed_out_words(row: &Value, on: &[&str]) -> String {
    let all = computers(row);
    if all.len() > 1 && all.iter().all(|name| on.contains(name)) {
        "Signed out on every computer".into()
    } else if on.is_empty() {
        "Signed out".into()
    } else {
        format!("Signed out on {}", on.join(", "))
    }
}
/// What tells each of an agent's accounts from its others (`card.who`): its email or label, else
/// the computers it's on; and its fullest limit (`card.fullest`), beside it in the list.
pub(super) fn tell_apart(rows: &mut [Value]) {
    let own = |row: &Value| {
        let slot = row["agent"].is_string();
        // (An agent's account name is its plan, then its email and label: the plan is no name.)
        let name = row["shortName"].as_str().unwrap_or_default().split(" · ").find(|part| slot && part.contains('@'));
        let said = name.or_else(|| row["label"].as_str()).map(str::trim);
        said.filter(|who| !who.is_empty()).map(str::to_owned)
    };
    let mut names = rows.iter().map(|row| {
        let on = computers(row).join(", ");
        own(row).unwrap_or_else(|| if on.is_empty() { row["card"]["name"].as_str().unwrap_or_default().to_owned() } else { on })
    }).collect::<Vec<_>>();
    // (Two the same: their computers tell them apart, or the plan, or the name of each alone.)
    let more: [fn(&Value) -> String; 2] = [
        |row| computers(row).join(", "),
        |row| row["card"]["name"].as_str().unwrap_or_default().to_owned(),
    ];
    for more in more {
        let mut same = BTreeMap::<(String, String), usize>::new();
        for (row, name) in rows.iter().zip(&names) {
            *same.entry((rail_key(row).to_owned(), name.clone())).or_default() += 1;
        }
        for (row, name) in rows.iter().zip(&mut names) {
            let more = more(row);
            if same.get(&(rail_key(row).to_owned(), name.clone())).is_some_and(|n| *n > 1) && !more.is_empty() && more != *name {
                *name = format!("{name} · {more}");
            }
        }
    }
    for (row, name) in rows.iter_mut().zip(names) {
        let card = &mut row["card"];
        let fullest = if card["action"]["id"] == "sign-in" {
            json!({"text":"Signed out","tone":"warning"})
        } else {
            card["lines"].as_array().into_iter().flatten()
                .filter(|line| line["unread"] != true)
                .min_by(|a, b| a["left"].as_f64().unwrap_or(1.).total_cmp(&b["left"].as_f64().unwrap_or(1.)))
                .map_or_else(|| json!({"text":"–","tone":"muted"}), |line| {
                    let mut said = json!({"text":format!("{:.0}%", (1. - line["left"].as_f64().unwrap_or(1.)) * 100.)});
                    if line["stale"] == true {
                        said["tone"] = json!("muted");
                    } else if matches!(line["tone"].as_str(), Some("warning" | "danger")) {
                        said["tone"] = line["tone"].clone();
                    }
                    said
                })
        };
        card["who"] = json!(name);
        card["fullest"] = fullest;
    }
}
/// A row's tooltip: the computers the account is signed in on, then `shown` (the window its row
/// shows, or why it shows none), then when its numbers are from where they're old.
fn tip(row: &Value, shown: Option<String>, as_of: Option<&[Word]>) -> Option<Vec<Word>> {
    let computers = computers(row).join(", ");
    let mut words: Vec<Word> = vec![];
    for part in [computers, shown.unwrap_or_default()] {
        if part.is_empty() {
            continue;
        }
        if !words.is_empty() {
            words.push(Word::sep());
        }
        words.push(Word::text(part, None));
    }
    if let Some(as_of) = as_of {
        if !words.is_empty() {
            words.push(Word::sep());
        }
        words.extend(as_of.iter().cloned());
    }
    (!words.is_empty()).then_some(words)
}
pub(super) fn named(rows: &mut [Value]) {
    let mut names = rows
        .iter()
        .map(|row| {
            if row["agent"].is_string() {
                return row["title"].as_str().unwrap_or_default().to_owned();
            }
            let base = base_title(row);
            row["label"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or(base.clone(), |label| format!("{base} · {label}"))
        })
        .collect::<Vec<_>>();
    let clashes = |names: &[String]| {
        let mut counts = BTreeMap::new();
        for n in names {
            *counts.entry(n.clone()).or_insert(0usize) += 1;
        }
        counts
            .into_iter()
            .filter_map(|(n, count)| (count > 1).then_some(n))
            .collect::<BTreeSet<_>>()
    };
    let same = clashes(&names);
    for (row, name) in rows.iter().zip(&mut names) {
        let local = row["boxes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|b| b["here"] == true)
            .collect::<Vec<_>>();
        if !same.contains(name) || local.is_empty() || local.iter().any(|b| b["agent"].is_string())
        {
            continue;
        }
        let base = base_title(&json!({"service":row["service"]}));
        let label = local[0]["label"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        *name = label.map_or(base.clone(), |label| format!("{base} · {label}"));
    }
    for here in [false, true] {
        let same = clashes(&names);
        for (row, name) in rows.iter().zip(&mut names) {
            let boxes = row["boxes"]
                .as_array()
                .into_iter()
                .flatten()
                .collect::<Vec<_>>();
            if !same.contains(name) || boxes.iter().any(|b| b["here"] == true) != here {
                continue;
            }
            let mut seen = BTreeSet::new();
            let other = boxes
                .iter()
                .filter(|b| b["here"] != true)
                .filter_map(|b| b["name"].as_str())
                .filter(|name| seen.insert(*name))
                .collect::<Vec<_>>()
                .join(", ");
            if !other.is_empty() {
                *name = format!("{name} · {other}");
            }
        }
    }
    let same = clashes(&names);
    for (row, name) in rows.iter().zip(&mut names) {
        if row["agent"].is_string() && same.contains(name) {
            if let Some(id) = row["id"].as_str() {
                *name = format!("{name} · {id}");
            }
        }
    }
    for (row, name) in rows.iter_mut().zip(names) {
        if row["agent"].is_string() {
            row["shortName"] = json!(kuvo_agents::accounts::short_account_name(&name));
        }
        row["title"] = json!(name);
    }
}
/// An account whose circle can say something now: its plan hasn't ended and a window it was read
/// in still runs. Which account leads a shared circle, and the count on it, go by these.
pub(super) fn railed(row: &Value) -> bool {
    row["ended"] != true
        && row["windows"]
            .as_array()
            .is_some_and(|w| w.iter().any(|w| w["expired"] != true))
}
/// The rail's accounts: every account signed in on any of your computers (an account held only on
/// another one joins its agent's circle, its name saying where), with a plan that hasn't ended.
/// One with no reading yet, or none since its windows started over, has its circle too, empty:
/// the reading fills it in place and moves nothing.
pub(super) fn has_place(row: &Value) -> bool {
    let any = |list: &Value| list.as_array().is_some_and(|list| !list.is_empty());
    row["ended"] != true && (any(&row["windows"]) || any(&row["card"]["unread"]) || unanswered(row))
}
/// An agent's sign-in that hasn't said yet whether it has limits.
fn unanswered(row: &Value) -> bool {
    row["agent"].is_string()
        && row["noAllowance"] != true
        && (row["checked"].is_null() || !row["problem"].is_null())
}
pub(super) fn rail_key(row: &Value) -> &str {
    row["agent"]
        .as_str()
        .or_else(|| row["service"].as_str())
        .unwrap_or_default()
}
fn newest_turn(row: &Value) -> u64 {
    row["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|w| w["source"] == "turn")
        .filter_map(|w| w["read"].as_u64())
        .max()
        .unwrap_or(0)
}
fn tone(row: &Value) -> Tone {
    serde_json::from_value(row["card"]["tone"].clone()).unwrap_or(Tone::Unknown)
}
/// Keep the existing preference among accounts with room: the tightest of the old ring
/// windows, then the original account order.
fn ring_left(row: &Value) -> f64 {
    ["short", "long"]
        .into_iter()
        .filter_map(|span| row["rings"][span]["used"].as_f64())
        .map(|used| 1. - used)
        .reduce(f64::min)
        .or_else(|| row["card"]["left"].as_f64())
        .unwrap_or(1.)
}
fn rail_ring<'a>(members: &[&'a Value], fallback: &'a Value) -> &'a Value {
    members
        .iter()
        .copied()
        .filter(|row| matches!(tone(row), Tone::Calm | Tone::Warning))
        .min_by(|a, b| {
            ring_left(a).total_cmp(&ring_left(b))
        })
        .or_else(|| {
            members
                .iter()
                .copied()
                .filter(|row| tone(row) == Tone::Danger)
                .min_by_key(|row| insight_rank(&row["card"]["insights"][0]))
        })
        .unwrap_or(fallback)
}
/// The arc is the account's current figure. Positive room lasts only as long as every
/// reading it depends on. A blocker is known while its own reading holds.
fn rail_meter(row: &Value) -> Value {
    let card = &row["card"];
    let mut meter = json!({"tone":tone(row)});
    if let Some(left) = card.get("left") {
        meter["left"] = left.clone();
        if let Some(window) = card.get("line") {
            meter["window"] = window.clone();
        }
        let fresh_until = row["usage"]["meters"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["window"].is_string())
            .filter(|m| card["tone"] != "danger" || m["window"] == card["line"])
            .filter_map(|m| m["freshUntil"].as_u64())
            .min();
        if let Some(until) = fresh_until {
            meter["freshUntil"] = json!(until);
        }
    }
    meter
}
pub(super) fn ring_provider(name: &str) -> bool {
    matches!(serde_json::from_value::<Provider>(json!(name)), Ok(provider) if !matches!(provider, Provider::Future(_)))
}

pub(super) fn pin_allowed(row: &Value) -> bool {
    ring_provider(rail_key(row))
        && row["identity"].is_string()
        && row["ended"] != true
        && row["card"]["action"]["id"] != "sign-in"
}

/// The account identifier follows the sign-in across computers. A slot alone could name a
/// replacement sign-in after the original disappears.
fn pinned(row: &Value, pins: &serde_json::Map<String, Value>) -> bool {
    pin_allowed(row) && pins.get(rail_key(row)).is_some_and(|id| *id == row["id"])
}

pub(super) fn pin_control(
    row: &Value,
    pins: Option<&serde_json::Map<String, Value>>,
) -> Value {
    if let Some(pins) = pins.filter(|_| pin_allowed(row)) {
        if pinned(row, pins) {
            json!({"allowed":true,"label":"Choose automatically","status":"Shown on ring"})
        } else {
            json!({"allowed":true,"label":"Show on ring"})
        }
    } else {
        json!({"allowed":false})
    }
}

pub(super) fn rail(rows: &[Value], pins: &serde_json::Map<String, Value>) -> Vec<Value> {
    let mut groups = BTreeMap::<&str, Vec<&Value>>::new();
    for row in rows.iter().filter(|r| has_place(r) || pin_allowed(r)) {
        groups.entry(rail_key(row)).or_default().push(row);
    }
    let mut placed = BTreeSet::new();
    let mut items = vec![];
    for row in rows.iter().filter(|r| has_place(r) || pinned(r, pins)) {
        let key = rail_key(row);
        let candidates = &groups[key];
        let pin = candidates.iter().copied().find(|row| pinned(row, pins));
        let pinned_id = pin.map(|row| &row["id"]);
        let pin_options = candidates.iter().filter(|row| row["card"]["ringPin"]["allowed"] == true)
            .map(|row| &row["id"]).collect::<Vec<_>>();
        let automatic = candidates.iter().copied().filter(|row| railed(row)).collect::<Vec<_>>();
        let members = candidates.iter().copied()
            .filter(|row| railed(row) || pinned(row, pins)).collect::<Vec<_>>();
        // One account has its own ring; from two they share one, with every account a row.
        // (One account has nothing to pick or pin, so its card offers no choice.)
        if candidates.len() < GROUP_FROM {
            let mut item = json!({"key":key,"rows":[row["id"]],"ring":row["id"],"selected":row["id"],"title":row["card"]["title"],"name":base_title(row),"meter":rail_meter(row),"pinned":pinned_id,"pinOptions":[]});
            if let Some(dot) = row["card"].get("dot") {
                item["dot"] = dot.clone();
            }
            items.push(item);
            continue;
        }
        if !placed.insert(key) {
            continue;
        }
        // Unread choices belong in the list, but do not affect the automatic ring or its badge.
        let mut strip = candidates.clone();
        strip.sort_by(
            |a, b| match (a["card"]["left"].as_f64(), b["card"]["left"].as_f64()) {
                (Some(a_left), Some(b_left)) => {
                    a_left.total_cmp(&b_left).then(tone(a).cmp(&tone(b)))
                }
                (None, None) => std::cmp::Ordering::Equal,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Less,
            },
        );
        let mut in_use: Option<&Value> = None;
        for &member in &members {
            if member["card"]["inUse"] == true
                && in_use.is_none_or(|old| newest_turn(member) > newest_turn(old))
            {
                in_use = Some(member);
            }
        }
        let fallback = strip.iter().copied().find(|m| railed(m) || pinned(m, pins)).unwrap_or(row);
        let selected = in_use.unwrap_or(fallback);
        let ring = pin.unwrap_or_else(|| rail_ring(&automatic, fallback));
        let fine = members
            .iter()
            .filter(|m| tone(m) == Tone::Calm && m["card"].get("dot").is_none())
            .count();
        let marks = strip.iter().map(|member| {
            let card = &member["card"];
            let mut heading = vec![json!({"text":card["name"],"strong":true})];
            if in_use.is_some_and(|current| current["id"] == member["id"]) {
                heading.push(json!({"text":" · ","tone":"faint"}));
                heading.push(json!({"text":"in use","tone":"muted"}));
            }
            let mut mark = json!({
                "row":member["id"], "name":card["name"], "tone":card["tone"], "heading":heading,
            });
            if let Some(left) = card.get("left") {
                mark["left"] = left.clone();
            }
            if let Some(line) = card.get("line") {
                mark["line"] = line.clone();
            }
            mark
        }).collect::<Vec<_>>();
        let mut item = json!({
            "key":key,
            "rows":strip.iter().map(|member| &member["id"]).collect::<Vec<_>>(),
            "ring":ring["id"],
            "meter":rail_meter(ring),
            "pinned":pinned_id,
            "pinOptions":pin_options,
            "selected":selected["id"],
            "title":base_title(row),
            "name":base_title(row),
            "strip":marks,
        });
        if members.len() >= GROUP_FROM {
            item["count"] = json!(members.len());
            item["summary"] = json!(format!("{fine} of {} fine", members.len()));
        }
        // What needs you across them, each named by its account: at most two, the most pressing
        // first.
        let mut insights = strip
            .iter()
            .flat_map(|m| {
                let name = m["card"]["name"].as_str().unwrap_or_default().to_owned();
                m["card"]["insights"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(move |mut insight| {
                        if let Some(words) = insight["words"].as_array_mut() {
                            words.insert(0, json!({"text":format!("{name} · "),"tone":"muted"}));
                        }
                        insight["row"] = m["id"].clone();
                        insight
                    })
            })
            .collect::<Vec<_>>();
        insights.sort_by_key(insight_rank);
        insights.truncate(INSIGHTS_MOST);
        if !insights.is_empty() {
            item["insights"] = json!(insights);
        }
        // A confirmed blocker can give a mixed card a danger tone. Only updated times count.
        let newest = (!members.is_empty()).then_some(0).and_then(|none| members.iter().try_fold(none, |latest, m| {
            m["card"]["updated"][0]["at"].as_u64().map(|at| at.max(latest))
        }));
        if let Some(at) = newest {
            item["updated"] = json!(updated_words(at));
        }
        if members.iter().any(|m| m["card"]["dot"] == "danger") {
            item["dot"] = json!("danger");
        }
        items.push(item);
    }
    items
}
/// Finishes the words of every piece that names a moment (`at`, `as`) in what's drawn (the rows'
/// cards and the rail), in your time zone, as the answer is made: `words`, the piece whole
/// ("resets Sat 08:00", "2h 10m"), and `wordsChangeAt` (Unix ms), when it next reads otherwise.
/// The pieces themselves stay as they were, for older clients. Returns the first of those changes.
pub(super) fn word(drawn: &mut Value, now: u64, zone: &jiff::tz::TimeZone) -> Option<i64> {
    use kuvo_protocol::display_words::{age, countdown};
    let fields = match drawn {
        Value::Array(each) => return each.iter_mut().filter_map(|each| word(each, now, zone)).min(),
        Value::Object(fields) => fields,
        _ => return None,
    };
    let (Some(text), Some(at), Some(format)) = (
        fields.get("text").and_then(Value::as_str),
        fields.get("at").and_then(Value::as_u64),
        fields.get("as").and_then(Value::as_str),
    ) else {
        return fields.values_mut().filter_map(|each| word(each, now, zone)).min();
    };
    let (time, changes_at) = match format {
        "in" => countdown(at as f64, now as f64).map(|time| (time.short, time.changes_at)),
        "ago" => age(at as f64, now as f64).map(|time| (time.words, time.changes_at)),
        "date" => kuvo_store::time_labels::card_date(at, now, zone).map(|time| (time.short, time.changes_at)),
        "time" => kuvo_store::time_labels::card_moment(at, now, zone).map(|time| (time.short, time.changes_at)),
        _ => None,
    }?;
    let words = format!("{text}{time}");
    fields.insert("words".into(), json!(words));
    if let Some(at) = changes_at {
        fields.insert("wordsChangeAt".into(), json!(at));
    }
    changes_at
}
pub(super) fn merged_facts(members: &[Member]) -> crate::usage::plan_facts::Facts {
    use crate::usage::plan_facts::Facts;
    let go_entitlement = members
        .first()
        .filter(|m| m.entry.account.service == Provider::Opencode)
        .and_then(|_| {
            crate::usage::plan_facts::latest_go_entitlement(members.iter().map(|m| &m.entry.facts))
        });
    if let Some(entitlement) = go_entitlement.filter(|e| e.ended) {
        let mut facts = members
            .iter()
            .find(|m| m.entry.facts.go_entitlement() == Some(entitlement))
            .expect("entitlement observation")
            .entry
            .facts
            .clone();
        facts.problem = Some(crate::usage::plan_facts::Problem::new(
            ProblemKind::Ended,
            "Subscription ended",
        ));
        return facts;
    }
    if members.len() == 1 {
        return members[0].entry.facts.clone();
    }
    let newest = |m: &Member| {
        m.entry.facts.checked.unwrap_or_else(|| {
            m.entry
                .trails
                .values()
                .map(|t| t.current.read)
                .max()
                .unwrap_or(0)
        })
    };
    let mut order = members.iter().collect::<Vec<_>>();
    order.sort_by_key(|m| std::cmp::Reverse(newest(m)));
    // A failed attempt updates checked, but did not read the plan.
    // Claude keeps its last confirmed observation independently.
    let plan_at = |facts: &Facts| facts.plan_read.or_else(||
        facts.problem.is_none().then_some(facts.checked).flatten());
    let plan_source = order.iter().filter(|m| m.entry.facts.plan.is_some())
        .max_by_key(|m| plan_at(&m.entry.facts));
    let plan = plan_source.and_then(|m| m.entry.facts.plan.clone());
    let plan_read = plan_source.and_then(|m| plan_at(&m.entry.facts));
    let balance = order
        .iter()
        .filter(|m| m.entry.facts.balance.is_some())
        .max_by_key(|m| m.entry.facts.meter_read())
        .and_then(|m| m.entry.facts.balance.clone());
    let chosen = order
        .iter()
        .find(|m| m.entry.facts.checked.is_some() && m.entry.facts.problem.is_none())
        .or_else(|| {
            order.iter().find(|m| {
                m.entry
                    .facts
                    .extras
                    .iter()
                    .any(|e| !matches!(e, Extra::Unreadable { .. }))
            })
        })
        .or_else(|| order.iter().find(|m| !m.entry.facts.extras.is_empty()));
    fn extra_id(e: &Extra) -> &str {
        match e {
            Extra::Spent { id, .. }
            | Extra::Capped { id, .. }
            | Extra::Left { id, .. }
            | Extra::Resets { id, .. }
            | Extra::Unreadable { id, .. } => id,
            Extra::Future(extra) => &extra.id,
        }
    }
    let extras = chosen
        .map(|m| {
            m.entry
                .facts
                .extras
                .iter()
                .map(|e| {
                    if matches!(e, Extra::Unreadable { .. }) {
                        order
                            .iter()
                            .flat_map(|m| m.entry.facts.extras.iter())
                            .find(|other| {
                                extra_id(other) == extra_id(e)
                                    && !matches!(other, Extra::Unreadable { .. })
                            })
                            .unwrap_or(e)
                            .clone()
                    } else {
                        e.clone()
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let checked = members.iter().filter_map(|m| m.entry.facts.checked).max();
    let next = members.iter().filter_map(|m| m.entry.facts.next).min();
    let problem = members
        .iter()
        .all(|m| {
            m.entry.facts.problem.is_some()
                || (m.entry.facts.checked.is_none()
                    && m.entry.trails.is_empty()
                    && m.entry.facts.balance.is_none()
                    && m.entry.facts.extras.is_empty())
        })
        .then(|| order.iter().find_map(|m| m.entry.facts.problem.clone()))
        .flatten()
        .filter(|problem| {
            !(go_entitlement.is_some_and(|e| !e.ended) && problem.kind == ProblemKind::Ended)
        });
    Facts {
        plan,
        plan_read,
        window_set_read: members.iter().filter_map(|m| m.entry.facts.window_set_read).max(),
        go_entitlement,
        go_api_key: members.iter().any(|m| m.entry.facts.go_api_key),
        no_allowance: order.iter().find_map(|m| m.entry.facts.no_allowance),
        balance,
        extras,
        checked,
        values_read: chosen.and_then(|m| m.entry.facts.meter_read()),
        next,
        problem,
        consecutive_failures: None,
        cursor_merged: None,
        partial: false,
        hold_until: None,
        pool_models: Default::default(),
    }
}
