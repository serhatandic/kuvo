//! The owner's readings, in display order. Missing readings never mean an empty list.
use crate::display_words::{AT_WORK, WAITING_ON_YOU, age, counted, session_title, until};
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
            } else if let Some(why) = item["waits"]["words"].as_str() {
                why.into()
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
            if item["waits"]["allow"].is_object() {
                row["allow"] = item["waits"]["allow"].clone();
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
    // A count-only reading still has an empty items array. Keep the filtered count
    // until short() folds the section into the single Work Queue row.
    if let Some(open) = queue["counts"]["open_matching"].as_u64()
        && queue["items"].as_array().is_some_and(Vec::is_empty)
    {
        tasks["all"] = open.into();
    }
    if !queue["items"].is_array() {
        failed(&mut tasks, "Couldn’t load the Work Queue.");
    } else if rows(&queue["pendingComputers"]).next().is_some() {
        partial(&mut tasks, names(&queue["pendingComputers"]));
    }
    page["sections"] = json!([work_section, wakes, tasks]);
    page
}

/// How many sessions a bot's page starts with.
pub const FIRST: usize = 5;

/// Its page as it's read in tabs (`work=short`): its sessions as those under way and the latest
/// others, with how many there are, and its Work Queue items as one line. `ended`: how many
/// of its sessions ended, where that's known.
pub fn short(page: &mut Value, ended: Option<usize>) {
    let Some(mut sections) = page["sections"].as_array_mut().map(std::mem::take) else { return };
    let mut take = |id: &str| sections.iter().position(|section| section["id"] == id).map(|at| sections.remove(at)).unwrap_or_default();
    let (mut sessions, queue) = (take("sessions"), take("queue"));
    // COMPAT(2027-06-25): a computer from before 0.8.0-beta.104 also lists the bots it takes work from.
    for gone in ["sources", "choices"] {
        take(gone);
    }
    if let Some(mut rows) = sessions["rows"].as_array_mut().map(std::mem::take) {
        let live = |row: &Value| matches!(row["kind"].as_str(), Some("asking" | "working"));
        // (One that never ran has nothing to show yet.)
        rows.retain(|row| live(row) || row["kind"] != "idle");
        rows.sort_by_key(|row| match row["kind"].as_str() {
            Some("asking") => 0,
            Some("working") => 1,
            _ => 2,
        });
        let under_way = rows.iter().filter(|row| live(row)).count();
        let all = ended.map(|ended| (under_way + ended).max(rows.len()));
        let listed = rows.len();
        rows.truncate(under_way.max(FIRST));
        let fields = sessions.as_object_mut().unwrap();
        fields.remove("more");
        if all.unwrap_or(listed) > rows.len() {
            fields.insert("more".into(), json!(all.map_or("Show All".to_owned(), |all| format!("Show all {}", counted(all)))));
            fields.extend(all.map(|all| ("all".into(), json!(all))));
        }
        fields.insert("rows".into(), json!(rows));
    }
    let from = work_from(&queue);
    sections.insert(0, sessions);
    sections.push(from);
    sections.retain(|section| !section.is_null());
    page["sections"] = json!(sections);
}

/// The rows of `listed` that a short page's `sessions` left out.
pub fn left_out(sessions: &Value, listed: Value) -> Value {
    rows(&listed).filter(|row| row["kind"] != "idle" && rows(&sessions["rows"]).all(|shown| shown["id"] != row["id"])).cloned().collect()
}

/// The Work Queue as where a bot's work comes from.
fn work_from(queue: &Value) -> Value {
    let open = queue["all"].as_u64().map_or_else(|| rows(&queue["rows"]).count(), |n| n as usize);
    let mut items = json!({"id":"queue","kind":"queue","title":"Work Queue","detail":"Items you hand it","meta":"","action":"queue"});
    match (queue["failed"].as_str(), queue["partial"].is_string()) {
        (Some(words), _) => items["detail"] = json!(words),
        // (Another computer may have some.)
        (None, true) if open == 0 => {}
        (None, _) => items["meta"] = json!(if open == 0 { "None open".to_owned() } else { format!("{} open", counted(open)) }),
    }
    let mut from = json!({"id":"from","title":"Where its work comes from","rows":[items]});
    if let Some(late) = queue["partial"].as_str() {
        from["partial"] = json!(late);
    } else if queue["failed"].is_string() {
        from["partial"] = json!("");
    }
    from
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
    fn a_check_that_waits_is_asked_about_on_the_page_as_the_route_says_it() {
        let bot = json!({"id":"bot_a","session":"ses_a","name":"Mira","look":{"color":"sky","shape":"round","face":"calm"},"job":"","jobDetails":"",
            "paused":false,"watching":1,"agents":true,"folder":"/bots/mira","deletes":[]});
        let allow = json!({"question":"Let this check run every hour?","about":"Watch CI. This bot asks before it runs commands.","check":"gh run list"});
        let schedule = json!({"wakes":[],"watches":[{"letters":"ci","every":"1h","summary":"Watch CI","check":"gh run list","note":"Say so",
            "waits":{"words":"Paused until you allow it","allow":allow}}]});
        let page = page(&bot, &json!({"sessions":[]}), &schedule, &json!({"items":[],"statuses":[]}), 10_000.);
        assert_eq!((&page["sections"][1]["rows"][0]["meta"], &page["sections"][1]["rows"][0]["allow"]), (&json!("Paused until you allow it"), &allow));
        let shape = crate::route("GET", "kuvo/bots/:id/page").unwrap().answer(200).unwrap();
        crate::check::check_shape(shape, Some(&page)).unwrap_or_else(|error| panic!("{error}"));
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
    fn a_short_page_has_whats_under_way_the_latest_and_a_count_of_all() {
        let state = |n: usize| match n { 3 => "working", 30 => "asking", 31 => "idle", _ => "finished" };
        let work = json!({"sessions":(0..60).map(|n| json!({"session":format!("ses_{n}"),"title":format!("Task {n}"),"state":state(n),"started":n})).collect::<Vec<_>>()});
        let queue = json!({"items":items(303),"statuses":[{"id":OPEN,"name":"Todo","closed":false}],"pendingComputers":[{"id":"k","name":"lab"}]});
        let mut page = page(&json!({"id":"bot_a"}), &work, &json!({"wakes":[],"watches":[]}), &queue, 10_000.);
        let mut choices = json!({"id":"choices","title":"Add Bot…","rows":[{"id":"bot_c","kind":"source","title":"Docs","action":"add"}]});
        partial(&mut choices, ["lab"]);
        page["sections"].as_array_mut().unwrap().extend([
            json!({"id":"sources","title":"Takes work from","rows":[{"id":"bot_b","kind":"source","title":"Lead","action":"remove"}]}), choices,
        ]);
        short(&mut page, Some(2_312));
        let [sessions, schedule, from] = <[Value; 3]>::try_from(page["sections"].as_array().unwrap().clone()).unwrap();
        let ids = |section: &Value| rows(&section["rows"]).map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(ids(&sessions), ["ses_30", "ses_3", "ses_0", "ses_1", "ses_2"], "what waits on you, what's at work, then the others in their order");
        assert_eq!((&sessions["more"], &sessions["all"]), (&json!("Show all 2,314"), &json!(2_314)));
        assert_eq!(schedule["id"], "schedule");
        assert_eq!(from["rows"], json!([{"id":"queue","kind":"queue","title":"Work Queue","detail":"Items you hand it","meta":"303 open","action":"queue"}]));
        assert_eq!(from["partial"], "lab didn’t answer.");
    }

    #[test]
    fn a_short_page_counts_open_items_without_listing_them() {
        let queue = json!({"items":[], "counts":{"open_matching":600,"open_total":800}});
        let mut answer = page(&json!({"id":"bot_a"}), &Value::Null, &Value::Null, &queue, 10_000.);
        short(&mut answer, None);
        assert_eq!(answer["sections"][2]["rows"][0]["meta"], "600 open");
    }

    #[test]
    fn a_short_page_claims_nothing_it_couldnt_read() {
        let mut unread = page(&json!({"id":"bot_a"}), &Value::Null, &Value::Null, &Value::Null, 10_000.);
        short(&mut unread, None);
        let from = &unread["sections"][2];
        assert_eq!((&from["rows"][0]["detail"], &from["rows"][0]["meta"]), (&json!("Couldn’t load the Work Queue."), &json!("")));
        assert!(from["partial"].is_string(), "it can be read again");
        assert!(unread["sections"][0]["failed"].is_string() && unread["sections"][0].get("more").is_none());
        let late = json!({"items":[],"statuses":[],"pendingComputers":[{"id":"k","name":"lab"}]});
        let mut some = page(&json!({"id":"bot_a"}), &json!({"sessions":[]}), &json!({"wakes":[],"watches":[]}), &late, 10_000.);
        short(&mut some, Some(0));
        assert_eq!(some["sections"][2]["rows"][0]["meta"], "", "lab may have some");
        assert!(some["sections"][0]["empty"].is_string() && some["sections"][0].get("more").is_none());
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
