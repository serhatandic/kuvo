//! The owner's readings, in display order. Missing readings never mean an empty list.
use crate::display_words::{AT_WORK, WAITING_ON_YOU, age, session_title, until};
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

/// Its read failed: nothing of it is known, so it isn't empty either. `failed` is what the app
/// draws as its error state, with Try Again; `note` says the same to an older app.
pub fn failed(section: &mut Value, words: &str) {
    let fields = section.as_object_mut().unwrap();
    fields.remove("empty");
    fields.remove("more");
    section["failed"] = json!(words);
    section["note"] = json!(words);
}

/// Some computers didn't answer: what they did shows, counted as ever, with one quiet line naming
/// the ones that didn't (`partial`; `note` for an older app). Never "empty": theirs may not be.
pub fn partial<'a>(section: &mut Value, names: impl IntoIterator<Item = &'a str>) {
    let who = together(names).unwrap_or_else(|| "Some computers".to_owned());
    partial_line(section, format!("{who} didn’t answer."));
}

fn together<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<String> {
    let mut named = vec![];
    for name in names.into_iter().filter(|name| !name.is_empty()) {
        if !named.contains(&name) {
            named.push(name);
        }
    }
    match named.as_slice() {
        [] => None,
        [one] => Some((*one).to_owned()),
        [first @ .., last] => Some(format!("{} and {last}", first.join(", "))),
    }
}

fn partial_line(section: &mut Value, words: String) {
    section.as_object_mut().unwrap().remove("empty");
    section["partial"] = json!(words);
    section["note"] = json!(words);
}

pub fn names(computers: &Value) -> impl Iterator<Item = &str> {
    rows(computers).map(|computer| computer["name"].as_str().unwrap_or_default())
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
    page_with_computer_names(bot, work, schedule_read, queue, now, |_| None)
}

/// Activity identifies a session's computer by key. Only use a name the roster
/// can confirm. A computer may have been unlinked since the activity was read.
pub fn page_with_computer_names<'a>(
    bot: &Value, work: &Value, schedule_read: &Value, queue: &Value, now: f64,
    name: impl Fn(&str) -> Option<&'a str>,
) -> Value {
    let mut page = json!({"bot":bot});
    let mut sessions = vec![];
    let mut counts = [0, 0];
    for item in rows(&work["sessions"]) {
        let state = item["state"].as_str().unwrap_or_default();
        let (line, old) = match state {
            "working" => {
                counts[0] += 1;
                (AT_WORK, "Was at work")
            }
            "asking" => {
                counts[1] += 1;
                (WAITING_ON_YOU, "Was waiting on you")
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
    let pending = &work["activity"]["pendingComputers"];
    let away = &work["activity"]["lastSeenSessions"];
    if !work["sessions"].is_array() {
        failed(&mut work_section, "Couldn’t load sessions.");
    } else if rows(away).next().is_some() {
        // Only last-seen activity is known to be offline. A pending computer
        // can be connected and simply have yet to send its first answer.
        let mut offline = Vec::new();
        for session in rows(away) {
            if let Some(computer) = session["computer"].as_str().and_then(&name)
                && !computer.is_empty() && !offline.contains(&computer)
            {
                offline.push(computer);
            }
        }
        let mut words = match offline.as_slice() {
            [one] => format!("{one} is offline. Its sessions will appear when it’s back."),
            _ => {
                let who = together(offline.iter().copied()).unwrap_or_else(|| "Some computers".to_owned());
                format!("{who} are offline. Their sessions will appear when they’re back.")
            }
        };
        if let Some(who) = together(names(pending).filter(|n| !offline.contains(n))) {
            words.push_str(&format!(" {who} didn’t answer."));
        }
        partial_line(&mut work_section, words);
    } else if rows(pending).next().is_some() {
        partial(&mut work_section, names(pending));
    } else {
        for field in ["status", "oldStatus"] {
            let words = [(counts[1], "waiting on you"), (counts[0], "at work")]
                .into_iter()
                .filter(|(n, _)| *n > 0)
                .map(|(n, what)| format!("{n} {what}"))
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
                    .map(|w| if w.words == crate::display_words::WHEN_BACK_WORDS { "When you’re back".into() } else { format!("Next {}", w.words) })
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
        failed(&mut wakes, "Couldn’t load wake-ups and watches.");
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
    if !queue["items"].is_array() {
        failed(&mut tasks, "Couldn’t load the Work Queue.");
    } else if rows(&queue["pendingComputers"]).next().is_some() {
        partial(&mut tasks, names(&queue["pendingComputers"]));
    }
    page["sections"] = json!([work_section, wakes, tasks]);
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sections(work: Value, schedule: Value, queue: Value) -> Vec<Value> {
        page_with_computer_names(&json!({"id":"bot_a"}), &work, &schedule, &queue, 10_000., |key| match key {
            "key_studio" => Some("Studio"),
            "key_windows" => Some("Windows PC"),
            _ => None,
        })["sections"].as_array().unwrap().clone()
    }

    fn items(n: usize) -> Value {
        json!((0..n).map(|i| json!({"id":format!("i{i}"),"title":"Item","status":"todo"})).collect::<Vec<_>>())
    }

    const OPEN: &str = "todo";

    #[test]
    fn a_read_that_failed_is_an_error_not_a_note_or_an_empty_list() {
        for section in sections(Value::Null, Value::Null, Value::Null) {
            assert!(section["failed"].as_str().is_some_and(|words| words.starts_with("Couldn’t")), "{section}");
            assert_eq!(section["note"], section["failed"], "an older app still says it");
            assert!(section.get("empty").is_none() && section.get("partial").is_none() && section.get("more").is_none(), "{section}");
        }
        let queue = &sections(json!({"sessions":[]}), json!({"wakes":[],"watches":[]}), json!({"pendingComputers":[{"id":"k","name":"Windows PC"}]}))[2];
        assert_eq!(queue["failed"], "Couldn’t load the Work Queue.", "no items read at all fails, whoever is pending");
    }

    #[test]
    fn a_partial_list_shows_what_came_and_names_who_didnt_answer() {
        let queue = json!({"items":items(303),"statuses":[{"id":OPEN,"name":"Todo","closed":false}],
            "pendingComputers":[{"id":"k1","name":"Windows PC"},{"id":"k2","name":"lokum"},{"id":"k3","name":"Windows PC"}]});
        let work = json!({"sessions":[{"session":"ses_a","state":"working"}],"activity":{"pendingComputers":[],
            "lastSeenSessions":[{"session":"ses_b","computer":"key_studio"}]}});
        let [sessions, _, tasks] = <[Value; 3]>::try_from(sections(work, json!({"wakes":[],"watches":[]}), queue)).unwrap();
        assert_eq!(tasks["partial"], "Windows PC and lokum didn’t answer.");
        assert_eq!(tasks["rows"].as_array().unwrap().len(), 303);
        assert_eq!(tasks["more"], "Show all 303", "the count of what's shown");
        assert!(tasks.get("failed").is_none() && tasks.get("empty").is_none(), "{tasks}");
        assert_eq!(sessions["partial"], "Studio is offline. Its sessions will appear when it’s back.");
        assert_eq!(sessions["rows"][0]["id"], "ses_a");

        let none = json!({"items":[],"statuses":[],"pendingComputers":[{"id":"k","name":"A"},{"id":"l","name":"B"},{"id":"m","name":"C"}]});
        let tasks = &sections(json!({"sessions":[]}), json!({"wakes":[],"watches":[]}), none)[2];
        assert_eq!(tasks["partial"], "A, B and C didn’t answer.");
        assert!(tasks.get("empty").is_none(), "theirs may not be empty: {tasks}");
    }

    #[test]
    fn a_partial_session_list_distinguishes_offline_from_unanswered() {
        let work = json!({"sessions":[], "activity":{
            "pendingComputers":[{"name":"Kitchen"}],
            "lastSeenSessions":[{"computer":"key_windows"},{"computer":"key_windows"}]
        }});
        let sessions = &sections(work, Value::Null, Value::Null)[0];
        assert_eq!(sessions["partial"], "Windows PC is offline. Its sessions will appear when it’s back. Kitchen didn’t answer.");
        assert_eq!(sessions["note"], sessions["partial"]);
        assert!(sessions.get("empty").is_none());
        let unlinked = json!({"sessions":[], "activity":{"lastSeenSessions":[{"computer":"unlinked_key"}]}});
        let sessions = &sections(unlinked, Value::Null, Value::Null)[0];
        assert_eq!(sessions["partial"], "Some computers are offline. Their sessions will appear when they’re back.");
    }

    #[test]
    fn a_whole_answer_has_no_note() {
        let queue = json!({"items":items(2),"statuses":[{"id":OPEN,"name":"Todo","closed":false}],"pendingComputers":[]});
        for section in sections(json!({"sessions":[],"activity":{"pendingComputers":[]}}), json!({"wakes":[],"watches":[]}), queue) {
            for field in ["note", "failed", "partial"] {
                assert!(section.get(field).is_none(), "{field}: {section}");
            }
            if section["id"] != "queue" {
                assert!(section["empty"].is_string(), "{section}");
            }
        }
    }
}
