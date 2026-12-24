//! The usage cards' rows and foot, as the box says them (`lines[].name`, `says`, `pause`, `foot`,
//! `who`, `fullest`), put on the samples of `areas.rs`; and a card for each state a card has.
use super::areas::updated;
use serde_json::{Value, json};

const MINUTE: f64 = 60_000.0;
const HOUR: f64 = 60.0 * MINUTE;
const DAY: f64 = 24.0 * HOUR;

/// Every state a usage card has, in the order the design draws them.
pub const CASES: [&str; 15] = [
    "claude-reset", "codex-pause", "antigravity-old", "go-one", "go-two", "cursor-credits", "near", "used-up", "paused", "never-read", "failed", "signed-out", "one-older", "refreshing", "eight-accounts",
];

fn name_of(title: &str) -> String {
    let span = |span: &str| match span {
        "5-hour" | "Session" => "5 hours".to_owned(),
        "Weekly" => "Week".into(),
        "Monthly" => "Month".into(),
        other => other.to_owned(),
    };
    title.rsplit_once(" · ").map_or_else(|| span(title), |(lead, last)| format!("{lead} · {}", span(last)))
}

/// What the box says on every row, from what the samples say of their windows.
pub(super) fn said(rows: &mut [Value], rail: &mut Value) {
    for row in rows.iter_mut().filter(|row| row["card"].is_object()) {
        let windows = row["windows"].as_array().cloned().unwrap_or_default();
        let newest = row["card"]["updated"][0]["at"].as_f64();
        for list in ["lines", "unread"] {
            for line in row["card"].get_mut(list).and_then(Value::as_array_mut).into_iter().flatten() {
                let window = windows.iter().find(|window| window["id"] == line["window"]);
                let title = window.and_then(|window| window["title"].as_str()).filter(|title| title.contains(" · ")).or(line["title"].as_str()).unwrap_or_default().to_owned();
                line["name"] = json!(name_of(&title));
                if list == "unread" || window.is_some_and(|window| window["expired"] == true) {
                    line["unread"] = json!(true);
                    line["says"] = json!([{ "text": "reset since last read", "tone": "muted" }]);
                    continue;
                }
                let mut says = Vec::new();
                if let Some(at) = line["resets"]["at"].as_f64() {
                    says.push(json!({ "text": "resets in ", "at": at, "as": "in", "tone": "muted" }));
                }
                let read = window.and_then(|window| window["read"].as_f64());
                if let Some(read) = read.filter(|read| line["stale"] == true && newest.is_some_and(|newest| newest - read >= MINUTE)) {
                    says.push(json!({ "text": if says.is_empty() { "read " } else { ", read " }, "at": read, "as": "ago", "tone": "muted" }));
                }
                line["says"] = json!(says);
                let minutes = window.and_then(|window| window["minutes"].as_u64()).filter(|minutes| matches!(minutes, 300 | 10080));
                if let Some(minutes) = minutes.filter(|_| !title.contains(" · ")) {
                    line["pause"] = json!({ "minutes": minutes, "percent": if minutes == 300 { 80 } else { 0 } });
                }
            }
        }
        let card = &row["card"];
        let has = |list: &str| card[list].as_array().is_some_and(|lines| !lines.is_empty());
        let old = has("lines") && card["lines"].as_array().unwrap().iter().all(|line| line["stale"] == true);
        let note = card["note"].as_str().unwrap_or_default();
        let idle = note.contains("only while it runs");
        let foot = match card["updated"].as_array() {
            Some(words) => {
                let mut words = words.clone();
                if old {
                    words[0]["tone"] = json!("muted");
                }
                if old && idle {
                    words.push(json!({ "text": ", when it last ran", "tone": "muted" }));
                }
                json!({ "words": words, "old": old })
            }
            None => json!({ "words": [{ "text": "Read when a session first runs", "tone": "faint" }] }),
        };
        let about = (!idle && !note.is_empty() && !note.starts_with("Fills in")).then(|| note.to_owned());
        let name = card["name"].as_str().unwrap_or_default();
        let own = name.rsplit(" · ").next().unwrap_or_default();
        let who = if own.contains('@') || (!name.is_empty() && row["label"] == json!(name)) {
            own.to_owned()
        } else {
            row["boxes"].as_array().into_iter().flatten().filter_map(|each| each["name"].as_str()).collect::<Vec<_>>().join(", ")
        };
        let fullest = if card["action"]["id"] == "sign-in" {
            json!({ "text": "Signed out", "tone": "warning" })
        } else {
            let lines = card["lines"].as_array().into_iter().flatten().filter(|line| line["unread"] != true);
            match lines.min_by(|a, b| a["left"].as_f64().unwrap_or(1.).total_cmp(&b["left"].as_f64().unwrap_or(1.))) {
                Some(line) => {
                    let mut said = json!({ "text": format!("{:.0}%", (1. - line["left"].as_f64().unwrap_or(1.)) * 100.) });
                    let tone = if line["stale"] == true { Some("muted") } else { line["tone"].as_str().filter(|tone| matches!(*tone, "warning" | "danger")) };
                    if let Some(tone) = tone {
                        said["tone"] = json!(tone);
                    }
                    said
                }
                None => json!({ "text": "–", "tone": "muted" }),
            }
        };
        let card = &mut row["card"];
        card["foot"] = foot;
        card["who"] = json!(who);
        card["fullest"] = fullest;
        if let Some(about) = about {
            card["about"] = json!(about);
        }
        if card["action"].is_object() {
            card["action"]["words"] = json!("Signed out on every computer");
        }
        if let Some(resets) = card.get_mut("resets").filter(|resets| resets.is_object()) {
            let one = resets["words"][0]["text"] == "1 reset left";
            let next = resets["words"][2]["at"].clone();
            resets["words"] = json!([{ "text": resets["words"][0]["text"], "tone": "muted" }, { "text": if one { ", expires " } else { ", next expires " }, "at": next, "as": "date", "tone": "muted" }]);
            resets["action"] = json!("Use a Reset");
            resets["confirm"]["title"] = json!([{ "text": "Start all limits over?" }]);
        }
    }
    for item in rail.as_array_mut().into_iter().flatten() {
        let first = item["title"].as_str().unwrap_or_default().split(" · ").next().unwrap_or_default().to_owned();
        item["name"] = json!(if first == "Claude Code" { "Claude".to_owned() } else { first });
    }
}

/// A limit of a [`CASES`] card: its window, name, minutes, the percentage used (none: not known)
/// and how long until it resets.
struct Limit(&'static str, &'static str, u32, Option<f64>, Option<f64>);

fn five(used: f64, resets: f64) -> Limit {
    Limit("five_hour", "5-hour", 300, Some(used), Some(resets))
}
fn week(used: f64, resets: f64) -> Limit {
    Limit("seven_day", "Weekly", 10080, Some(used), Some(resets))
}
fn fable(used: f64, resets: f64) -> Limit {
    Limit("seven_day_fable", "Fable · Weekly", 10080, Some(used), Some(resets))
}

/// An account of `agent`, read `ago`, as the box answers it before `said`.
fn account(agent: &str, id: &str, title: &str, who: &str, computers: &[&str], limits: &[Limit], ago: f64, now: f64) -> Value {
    let read = now - ago;
    let stale = ago >= 30. * MINUTE;
    let (mut windows, mut lines, mut unread) = (Vec::new(), Vec::new(), Vec::new());
    for Limit(window, title, minutes, used, resets) in limits {
        let resets = resets.map(|resets| now + resets);
        let Some(used) = used else {
            unread.push(json!({ "window": window, "title": title, "left": 1, "tone": "unknown", "stale": true, "words": [{ "text": "Started over, not read since", "tone": "muted" }] }));
            continue;
        };
        let used = used / 100.;
        windows.push(json!({ "id": window, "title": title, "used": used, "resetsAt": resets, "minutes": minutes, "read": read, "source": "usage", "level": "calm" }));
        let mut line = json!({ "window": window, "title": title, "left": 1. - used, "tone": if used >= 0.995 { "danger" } else if used >= 0.9 { "warning" } else { "calm" }, "stale": stale, "words": [], "freshUntil": if stale { Value::Null } else { json!(read + 30. * MINUTE) } });
        if let Some(at) = resets {
            line["resets"] = json!({ "text": "", "at": at, "as": "in", "tone": "muted" });
        }
        lines.push(line);
    }
    let left = lines.iter().filter_map(|line| line["left"].as_f64()).reduce(f64::min);
    let tone = if stale || left.is_none() { "unknown" } else if left < Some(0.005) { "danger" } else if left <= Some(0.1) { "warning" } else { "calm" };
    let boxes: Vec<Value> = computers.iter().enumerate().map(|(ix, name)| json!({ "key": format!("{name}-key"), "name": name, "here": ix == 0 })).collect();
    let tip = computers.join(", ");
    json!({ "id": id, "service": agent, "agent": agent, "title": title, "label": who, "windows": windows, "rings": {}, "checked": read, "boxes": boxes,
        "card": { "title": title, "name": who, "tone": tone, "left": left, "lines": lines, "unread": unread, "tip": [{ "text": tip }], "freshness": [{ "at": now }], "stale": stale } })
}

/// The accounts of one state's card, and its ring.
pub(super) fn case(case: &str, now: f64) -> (Vec<Value>, Value) {
    let one = |agent: &str, title: &str, limits: &[Limit], ago: f64| account(agent, &format!("{agent}#own"), title, "", &["studio-mac"], limits, ago, now);
    let claude = |limits: &[Limit], ago: f64| one("claude", "Claude", limits, ago);
    let resets = json!({ "words": [{ "text": "1 reset left", "tone": "muted" }, { "text": " · ", "tone": "faint" }, { "text": "expires ", "at": now + 3. * DAY, "as": "date", "tone": "muted" }],
        "action": "Use a reset", "confirm": { "title": [{ "text": "Use a reset?" }], "message": "Claude’s usage limits start over now.", "button": "Use Reset", "cancel": "Cancel" } });
    let (two, four) = (2. * HOUR + 3. * MINUTE, 4. * DAY + 5. * HOUR);
    let go = |used: [f64; 3]| [Limit("rolling", "5-hour", 300, Some(used[0]), (used[0] > 0.).then_some(HOUR + 40. * MINUTE)), Limit("weekly", "Weekly", 10080, Some(used[1]), Some(6. * DAY + 3. * HOUR)), Limit("monthly", "Monthly", 43200, Some(used[2]), Some(12. * DAY + 18. * HOUR))];
    let mut rows = match case {
        "codex-pause" => vec![one("codex", "Codex", &[Limit("secondary", "Weekly", 10080, Some(68.), Some(5. * DAY + HOUR))], 3. * MINUTE)],
        "antigravity-old" => vec![one("antigravity", "Antigravity", &[
            Limit("gemini-5h", "Gemini · 5-hour", 300, Some(0.), Some(3. * HOUR + 6. * MINUTE)),
            Limit("gemini-weekly", "Gemini · Weekly", 10080, Some(0.), Some(6. * DAY + 22. * HOUR)),
            Limit("3p-5h", "Claude and GPT · 5-hour", 300, Some(0.), None),
            Limit("3p-weekly", "Claude and GPT · Weekly", 10080, None, None),
        ], HOUR)],
        "go-one" | "refreshing" => vec![account("opencode", "opencode#go", "OpenCode Go", "", &["studio-mac", "mini", "windows-pc"], &go([0., 1., 53.]), MINUTE, now)],
        "go-two" => vec![
            account("opencode", "opencode#one", "OpenCode Go", "", &["studio-mac", "mini"], &go([12., 9., 53.]), MINUTE, now),
            account("opencode", "opencode#two", "OpenCode Go", "", &["work-laptop"], &go([20., 92., 40.]), MINUTE, now),
        ],
        "cursor-credits" => vec![one("cursor", "Grok Build", &[Limit("cycle", "Monthly", 43200, Some(34.), Some(2. * DAY + 11. * HOUR)), Limit("credits", "Credits", 0, Some(62.), None)], 12. * MINUTE)],
        "near" => vec![claude(&[five(93., 48. * MINUTE), week(61., four), fable(22., four)], MINUTE)],
        "used-up" => vec![claude(&[five(100., HOUR + 12. * MINUTE), week(74., four), fable(22., four)], MINUTE)],
        "never-read" => vec![claude(&[], 0.)],
        "failed" | "signed-out" => vec![claude(&[five(51., HOUR + 3. * MINUTE), week(41., 4. * DAY + 4. * HOUR), fable(0., 4. * DAY + 4. * HOUR)], HOUR)],
        "paused" => vec![claude(&[five(80., two), week(41., four), fable(0., four)], MINUTE)],
        "one-older" => vec![claude(&[five(51., two), week(41., four), fable(8., four)], MINUTE)],
        "eight-accounts" => [("mira", 51., 41.), ("studio", 100., 30.), ("ops", 12., 4.), ("build", 8., 2.), ("team", 66., 41.), ("lab", 0., 0.), ("sam", 22., 9.), ("site", 34., 28.)]
            .into_iter().map(|(name, session, all)| {
                let mail = format!("{name}@example.com");
                account("claude", &format!("claude#{name}"), &format!("Claude · {mail}"), &mail, &["studio-mac"], &[five(session, two), week(all, four), fable(0., four)], MINUTE, now)
            }).collect(),
        _ => vec![claude(&[five(51., two), week(41., four), fable(0., four)], MINUTE)],
    };
    match case {
        "claude-reset" | "used-up" => rows[0]["card"]["resets"] = resets,
        "antigravity-old" => rows[0]["card"]["note"] = json!("Antigravity's usage is read only while it runs."),
        "signed-out" => rows[0]["card"]["action"] = json!({ "id": "sign-in", "label": "Sign In" }),
        // (Signed out there, so it has no figure and isn't the one shown first.)
        "eight-accounts" => {
            rows[4]["card"]["action"] = json!({ "id": "sign-in", "label": "Sign In" });
            rows[4]["card"]["tone"] = json!("unknown");
        }
        "one-older" => {
            rows[0]["windows"][2]["read"] = json!(now - 40. * MINUTE);
            rows[0]["card"]["lines"][2]["stale"] = json!(true);
        }
        _ => {}
    }
    let key = rows[0]["service"].clone();
    let name = rows[0]["title"].as_str().unwrap_or_default().split(" · ").next().unwrap_or_default().to_owned();
    let ids: Vec<Value> = rows.iter().map(|row| row["id"].clone()).collect();
    let strip: Vec<Value> = if rows.len() > 1 { rows.iter().map(|row| json!({ "row": row["id"], "name": row["card"]["name"], "tone": row["card"]["tone"] })).collect() } else { Vec::new() };
    let mut rail = json!([{ "key": key, "rows": ids, "ring": ids[0], "selected": ids[0], "title": name, "strip": strip }]);
    updated(&mut rows, &mut rail);
    said(&mut rows, &mut rail);
    let lines = |row: &mut Value, ix: usize, set: &dyn Fn(&mut Value)| set(&mut row["card"]["lines"][ix]);
    // (No pause is set but where the case is about one.)
    for row in &mut rows {
        for line in row["card"]["lines"].as_array_mut().unwrap().iter_mut().filter(|line| line["pause"].is_object()) {
            line["pause"]["percent"] = json!(0);
        }
    }
    match case {
        "codex-pause" => lines(&mut rows[0], 0, &|line| line["pause"]["percent"] = json!(90)),
        "go-one" | "refreshing" => lines(&mut rows[0], 0, &|line| line["says"] = json!([{ "text": "not started", "tone": "muted" }])),
        "go-two" => lines(&mut rows[0], 0, &|line| line["pause"]["percent"] = json!(80)),
        "cursor-credits" => lines(&mut rows[0], 1, &|line| line["says"] = json!([{ "text": "$12.40 of $20", "tone": "muted" }])),
        "paused" => {
            lines(&mut rows[0], 0, &|line| {
                line["pause"]["percent"] = json!(80);
                line["paused"] = json!(true);
                line["says"][0]["text"] = json!("paused, resets in ");
            });
            lines(&mut rows[0], 1, &|line| line["pause"]["percent"] = json!(90));
        }
        "never-read" => {
            let unread = |window: &str, name: &str| json!({ "window": window, "title": name, "name": name, "unread": true, "stale": true, "tone": "unknown", "left": 1, "says": [{ "text": "not read yet", "tone": "muted" }] });
            rows[0]["card"]["unread"] = json!([unread("five_hour", "5 hours"), unread("seven_day", "Week")]);
            rows[0]["card"]["foot"] = json!({ "words": [{ "text": "Read when a session first runs", "tone": "faint" }] });
        }
        "failed" => {
            let at = rows[0]["card"]["updated"][0]["at"].clone();
            rows[0]["card"]["foot"] = json!({ "words": [{ "text": "Couldn’t read, last updated ", "at": at, "as": "ago", "tone": "muted" }], "old": true, "warn": true, "why": "Claude took too long to answer. Try again." });
        }
        _ => {}
    }
    (rows, rail)
}
