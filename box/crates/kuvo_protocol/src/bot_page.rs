//! The owner's readings, in display order. Missing readings never mean an empty list.
use crate::display_words::{age, session_title, until};
use serde_json::{Value, json};

fn rows(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn section(id: &str, title: &str, list: Vec<Value>, empty: &str, limit: usize) -> Value {
    let mut value = json!({"id":id,"title":title,"rows":list});
    if list.is_empty() {
        value["empty"] = json!(empty);
    } else if list.len() > limit {
        value["more"] = json!(format!("Show all {}", list.len()));
    }
    value
}

fn incomplete(section: &mut Value, note: &str) {
    section.as_object_mut().unwrap().remove("empty");
    section["note"] = json!(note);
}

fn schedule(every: &Value) -> String {
    let Some(raw) = every.as_str() else { return "Once".into() };
    if raw == "weekdays" {
        return "Weekdays".into();
    }
    let Some(unit) = raw.chars().last() else {
        return String::new();
    };
    let name = match unit {
        'm' => "min",
        'h' => "hour",
        'd' => "day",
        'w' => "week",
        _ => return raw.into(),
    };
    let n = &raw[..raw.len() - 1];
    if n == "1" {
        format!("Every {name}")
    } else {
        format!("Every {n} {name}{}", if unit == 'm' { "" } else { "s" })
    }
}

pub fn page(bot: &Value, work: &Value, schedule_read: &Value, queue: &Value, now: f64) -> Value {
    let mut page = json!({"bot":bot});
    let mut sessions = vec![];
    let mut counts = [0, 0];
    for item in rows(&work["sessions"]) {
        let state = item["state"].as_str().unwrap_or_default();
        let (line, old) = match state {
            "working" => {
                counts[0] += 1;
                ("At work", "Was at work")
            }
            "asking" => {
                counts[1] += 1;
                ("Waiting on you", "Was waiting on you")
            }
            "failed" => ("Failed", "Failed"),
            "stopped" => ("Stopped", "Stopped"),
            "finished" => ("Finished", "Finished"),
            _ => ("", ""),
        };
        let detail = |line: &str| {
            [
                line,
                item["project"].as_str().unwrap_or_default(),
                item["computer"].as_str().unwrap_or_default(),
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" · ")
        };
        let when = item["started"]
            .as_f64()
            .filter(|n| *n > 0.)
            .and_then(|n| age(n, now))
            .map(|w| w.words)
            .unwrap_or_default();
        sessions.push(json!({"id":item["session"],"kind":state,"title":session_title(item["title"].as_str()),"detail":detail(line),"old":detail(old),"meta":when,"action":"session"}));
    }
    let mut work_section = section(
        "sessions",
        "Sessions",
        sessions,
        "No sessions yet. Open its chat to give it a first task.",
        4,
    );
    if !work["sessions"].is_array()
        || rows(&work["activity"]["pendingComputers"]).next().is_some()
        || rows(&work["activity"]["lastSeenSessions"]).next().is_some()
    {
        incomplete(&mut work_section, "Couldn’t check all sessions.");
    } else {
        for (field, verb) in [("status", ""), ("oldStatus", " previously")] {
            let words = [(counts[1], "waiting on you"), (counts[0], "working")]
                .into_iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, what)| format!("{n}{verb} {what}"))
                .collect::<Vec<_>>();
            if !words.is_empty() {
                page[field] = json!(words.join(" · "));
            }
        }
    }
    let mut schedule_rows = vec![];
    for (key, kind, id, time, cancel) in [
        ("wakes", "wake", "id", "due", "cancelKey"),
        ("watches", "watch", "letters", "next", "letters"),
    ] {
        for item in rows(&schedule_read[key]) {
            let next = if schedule_read["paused"] == true {
                "Paused".into()
            } else {
                item[time]
                    .as_f64()
                    .and_then(|t| until(t * 1000., now))
                    .map(|w| format!("Next {}", w.words))
                    .unwrap_or_default()
            };
            let mut row = json!({"id":item[id],"kind":kind,"title":item["summary"].as_str().unwrap_or(if kind=="wake"{"Wake-up"}else{"Watch"}),"detail":schedule(&item["every"]),"meta":next});
            if let Some(token) = item[cancel].as_str() {
                row["action"] = json!(token);
                row["label"] = json!("Cancel");
            }
            schedule_rows.push(row);
        }
    }
    let mut wakes = section(
        "schedule",
        "Wake-ups & Watches",
        schedule_rows,
        "No wake-ups or watches yet. Ask in chat, like “Every Monday at 9, draft last week’s notes.”",
        usize::MAX,
    );
    if !schedule_read["wakes"].is_array() || !schedule_read["watches"].is_array() {
        incomplete(&mut wakes, "Couldn’t check wake-ups and watches.");
    }
    let mut items = vec![];
    for item in rows(&queue["items"]) {
        let Some(status) = rows(&queue["statuses"]).find(|s| s["id"] == item["status"] && s["closed"] == false) else {
            continue;
        };
        items
            .push(json!({"id":item["id"],"kind":"item","title":item["title"],"meta":status["name"],"detail":"","action":"item"}));
    }
    let mut tasks = section(
        "queue",
        "Work Queue",
        items,
        "No open items yet. Items you hand it show here.",
        3,
    );
    if !queue["items"].is_array() || rows(&queue["pendingComputers"]).next().is_some() {
        incomplete(&mut tasks, "Couldn’t check the whole Work Queue.");
    }
    page["sections"] = json!([work_section, wakes, tasks]);
    page
}
