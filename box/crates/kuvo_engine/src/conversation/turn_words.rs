//! A page's words that a client would otherwise make up (#5615): a turn's end (`line`, `tone` on
//! its `idle` row), how a step that stopped with an error says so (`metadata.kuvo.stopped`), and
//! the groups the agent's tool steps form, each with its counted line
//! (`metadata.kuvo.stepGroups`). A client draws them as they are; it never groups or counts.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

/// Adds the page's words: its rows (`data`) as a page has them, newest first or oldest first. A
/// single row read alone (not a page) gets its own words, but no groups: a group can reach past it.
pub(crate) fn fill(page: &mut Value) {
    fill_around(page, &HashSet::new());
}

/// As `fill`, for a conversation whose to-do lists fold into rows after the messages `lists`
/// (`crate::plan::Plan::rows_after`): each row ends the group of steps it stands in, as a client
/// draws it there.
pub(crate) fn fill_around(page: &mut Value, lists: &HashSet<&str>) {
    match page.get_mut("data") {
        Some(Value::Array(rows)) => {
            rows.iter_mut().for_each(row_words);
            groups(rows, lists);
        }
        Some(row) if row.is_object() => row_words(row),
        _ => {}
    }
}

fn row_words(row: &mut Value) {
    match row["type"].as_str() {
        Some("idle") => {
            // (Always said, `null` where a turn's end shows nothing: a box before #5615 says no
            // `line` at all.)
            let (line, tone) = match row["outcome"].as_str() {
                Some("failed") => (json!("The turn didn’t finish"), json!("danger")),
                Some("interrupted") => (json!("Stopped"), json!("quiet")),
                _ => (Value::Null, Value::Null),
            };
            row["line"] = line;
            row["tone"] = tone;
        }
        Some("assistant") => {
            let Some(error) = row.get("error").filter(|error| !error.is_null()) else { return };
            let line = error
                .pointer("/data/message")
                .or_else(|| error.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("The model stopped with an error.")
                .to_owned();
            kuvo_marks(row).insert("stopped".into(), json!({ "title": "Stopped", "line": line }));
        }
        _ => {}
    }
}

/// The row's `metadata.kuvo`, made where it has none.
fn kuvo_marks(row: &mut Value) -> &mut Map<String, Value> {
    if !row["metadata"].is_object() {
        row["metadata"] = json!({});
    }
    let marks = &mut row["metadata"]["kuvo"];
    if !marks.is_object() {
        *marks = json!({});
    }
    marks.as_object_mut().expect("made an object above")
}

/// One group of tool steps: its key (its first step's row id, and `#n` past the row's first
/// part), and each step in it as (row, part).
struct Group {
    key: String,
    members: Vec<(usize, usize)>,
    /// Nothing on the page before it ends a group: it may go on from before the page.
    partial: bool,
}

/// Groups the page's tool steps, oldest first: the steps between two blocks of the agent's words
/// (or anything else the conversation shows) form one group. A message the agent sends to another
/// session stands on its own; a step's error ends its group. Each group says, on every row it
/// reaches, which of the row's parts are in it and, where it holds more than one tool step, its
/// counted line (`line`: all of them; `done`: those finished). A group nothing on the page comes
/// before may reach past the page's oldest message: it says `partial`, its key and count the page's.
/// A to-do list's row, after a message in `lists`, ends a group too.
fn groups(rows: &mut [Value], lists: &HashSet<&str>) {
    // In the page's own order, oldest first: a page newest first the other way round. (Which it
    // is, by its first and last messages that say when they were made, and by their ids, which
    // go up, where they were made in the same moment.)
    let at = |row: &Value| row["time"]["created"].as_f64();
    let first = rows.iter().find(|row| at(row).is_some());
    let last = rows.iter().rev().find(|row| at(row).is_some());
    let newest_first = match (first, last) {
        (Some(first), Some(last)) => match at(first).partial_cmp(&at(last)) {
            Some(std::cmp::Ordering::Equal) | None => first["id"].as_str() > last["id"].as_str(),
            Some(order) => order == std::cmp::Ordering::Greater,
        },
        _ => rows.first().and_then(|row| row["id"].as_str()) > rows.last().and_then(|row| row["id"].as_str()),
    };
    let order: Vec<usize> = if newest_first { (0..rows.len()).rev().collect() } else { (0..rows.len()).collect() };
    let mut made: Vec<Group> = Vec::new();
    let mut open: Option<usize> = None;
    // (Whether anything on the page has ended a group yet: before it, one may go on from earlier.)
    let mut ended = false;
    for at in order {
        let row = &rows[at];
        if row["type"] != "assistant" {
            if breaks(row) {
                open = None;
                ended = true;
            }
            continue;
        }
        let id = row["id"].as_str().unwrap_or_default();
        // (A list's row follows it, whether or not it shows anything itself.)
        let list = lists.contains(id);
        let content = row["content"].as_array().map(Vec::as_slice).unwrap_or_default();
        if !shows(row, content) {
            if list {
                open = None;
                ended = true;
            }
            continue;
        }
        // (Posted to a group chat, as a client reads the mark: its group and its name then.)
        let posted = &row["metadata"]["kuvo"]["posted"];
        let posted = posted["group"].is_string() && posted["title"].is_string();
        for (n, part) in content.iter().enumerate() {
            match part["type"].as_str() {
                Some("text") if !blank(&part["text"]) => {
                    if !posted {
                        open = None;
                        ended = true;
                    }
                }
                Some("tool") if sends(part) => {
                    open = None;
                    ended = true;
                }
                Some("reasoning" | "tool") => match open {
                    Some(group) => made[group].members.push((at, n)),
                    None => {
                        open = Some(made.len());
                        let key = if n == 0 { id.to_owned() } else { format!("{id}#{n}") };
                        made.push(Group { key, members: vec![(at, n)], partial: !ended });
                    }
                },
                _ => {}
            }
        }
        if !row["error"].is_null() || list {
            open = None;
            ended = true;
        }
    }
    for group in made {
        let calls: Vec<&Value> = group
            .members
            .iter()
            .map(|(row, n)| &rows[*row]["content"][*n])
            .filter(|part| part["type"] == "tool" && !shown_in_flow(part) && !refused(part))
            .collect();
        let mut said = json!({ "key": group.key });
        if group.partial {
            said["partial"] = json!(true);
        }
        if calls.len() > 1 {
            said["line"] = json!(summary(&calls));
            let done: Vec<&Value> = calls.iter().copied().filter(|call| !under_way(call)).collect();
            if !done.is_empty() {
                said["done"] = json!(summary(&done));
            }
        }
        let mut reached: Vec<usize> = group.members.iter().map(|(row, _)| *row).collect();
        reached.dedup();
        for row in reached {
            let mut own = said.clone();
            own["parts"] = group.members.iter().filter(|(each, _)| *each == row).map(|(_, n)| json!(n)).collect();
            let marks = kuvo_marks(&mut rows[row]);
            match marks.get_mut("stepGroups").and_then(Value::as_array_mut) {
                Some(list) => list.push(own),
                None => {
                    marks.insert("stepGroups".into(), json!([own]));
                }
            }
        }
    }
}

fn blank(text: &Value) -> bool {
    text.as_str().is_none_or(|text| text.trim().is_empty())
}

/// Whether a row other than the agent's shows something that ends the agent's group of steps.
fn breaks(row: &Value) -> bool {
    match row["type"].as_str() {
        Some("user") => {
            let kuvo = &row["metadata"]["kuvo"];
            let note = &kuvo["note"];
            // (One of the box's notes with nothing to say shows nothing.)
            let silent = !note.is_null()
                && blank(&note["line"])
                && kuvo["news"].as_array().is_none_or(Vec::is_empty)
                && !(note["from"] == "Its sessions" && kuvo.get("news").is_none() && !blank(&row["text"]));
            !silent
        }
        Some("system") => !blank(&row["text"]),
        Some("shell" | "compaction") => true,
        Some("idle") => matches!(row["outcome"].as_str(), Some("failed" | "interrupted")),
        _ => false,
    }
}

/// Whether one of the agent's steps shows anything: words, thinking, a tool step, or an error.
fn shows(row: &Value, content: &[Value]) -> bool {
    !row["error"].is_null()
        || content.iter().any(|part| match part["type"].as_str() {
            Some("text") => !blank(&part["text"]),
            Some("reasoning" | "tool") => true,
            _ => false,
        })
}

fn named(part: &Value, field: &str) -> bool {
    part[field]["session"].as_str().is_some_and(|session| !session.is_empty())
}

fn refused(part: &Value) -> bool {
    part["sendResult"]["outcome"] == "refused"
}

/// Whether a tool step sends words elsewhere, shown as a message line of its own: a message to a
/// session or bot, or a session started or answered, once the box names it.
fn sends(part: &Value) -> bool {
    let name = part["name"].as_str().unwrap_or_default();
    // (Kuvo's own, by any of its names, or a tool named plainly so.)
    ((super::tool_words::own(name, "send_message") || name == "send_message" || part.get("sendResult").is_some_and(|sent| !sent.is_null()))
        && !refused(part))
        || named(part, "startedSession")
        || named(part, "answeredSession")
}

/// A file shown to you in the conversation's flow, not as a step (a completed `show_file`).
fn shown_in_flow(part: &Value) -> bool {
    super::tool_words::own(part["name"].as_str().unwrap_or_default(), "show_file")
        && part["state"]["status"] == "completed"
        && part["state"]["input"]["path"].as_str().and_then(|path| path.rsplit('/').next()).is_some_and(|name| !name.is_empty())
}

fn under_way(part: &Value) -> bool {
    matches!(part["state"]["status"].as_str(), Some("running" | "streaming" | "pending"))
}

/// What a group of tool steps did, in a line: each kind once, in the order it first came, counted
/// ("Read 4 files, ran 2 commands, searched twice"); files counted once however often they were
/// read or edited. Past four kinds, how many more steps there were.
fn summary(calls: &[&Value]) -> String {
    #[derive(PartialEq)]
    enum Kind<'a> {
        Read,
        Edited,
        Ran,
        Searched,
        Fetched,
        Asked,
        Planned,
        Titled(&'a str),
        Other,
    }
    let mut kinds: Vec<(Kind, usize, HashSet<String>)> = Vec::new();
    for call in calls {
        let name = match call["name"].as_str().unwrap_or_default() {
            // (As the engine named `shell` before.)
            "bash" => "shell",
            name => name,
        };
        let title = call["title"].as_str().filter(|title| !title.trim().is_empty());
        let input = &call["state"]["input"];
        let text = |field: &str| input[field].as_str().filter(|text| !text.trim().is_empty());
        let file = || text("filePath").or_else(|| text("path")).map(short_path);
        let (kind, target) = match name {
            "read" => (Kind::Read, file()),
            "edit" | "multiedit" | "patch" | "apply_patch" | "write" => (Kind::Edited, file()),
            "shell" => (Kind::Ran, None),
            "grep" | "glob" | "list" | "ls" | "websearch" => (Kind::Searched, None),
            "webfetch" => (Kind::Fetched, None),
            "task" | "subagent" => (Kind::Asked, None),
            "todowrite" | "todoread" => (Kind::Planned, None),
            _ => (title.map_or(Kind::Other, Kind::Titled), None),
        };
        let at = match kinds.iter().position(|(each, _, _)| *each == kind) {
            Some(at) => at,
            None => {
                kinds.push((kind, 0, HashSet::new()));
                kinds.len() - 1
            }
        };
        let (_, count, targets) = &mut kinds[at];
        *count += 1;
        if let Some(target) = target {
            targets.insert(target);
        }
    }
    let plural = |count: usize, one: &str, many: &str| if count == 1 { format!("1 {one}") } else { format!("{count} {many}") };
    let mut said: Vec<String> = kinds
        .iter()
        .take(4)
        .map(|(kind, count, targets)| {
            // Files once each, however often they were read or edited.
            let files = if targets.is_empty() { *count } else { targets.len() };
            match kind {
                Kind::Read => format!("read {}", plural(files, "file", "files")),
                Kind::Edited => format!("edited {}", plural(files, "file", "files")),
                Kind::Ran => format!("ran {}", plural(*count, "command", "commands")),
                Kind::Searched => match count {
                    1 => "searched once".to_owned(),
                    2 => "searched twice".to_owned(),
                    n => format!("searched {n} times"),
                },
                Kind::Fetched => format!("read {}", plural(*count, "web page", "web pages")),
                Kind::Asked => format!("asked {}", plural(*count, "subagent", "subagents")),
                Kind::Planned => "updated its plan".to_owned(),
                Kind::Titled(title) if *count == 1 => lowered(title),
                Kind::Titled(title) => format!("{} ×{count}", lowered(title)),
                Kind::Other => format!("used {}", plural(*count, "tool", "tools")),
            }
        })
        .collect();
    let more: usize = kinds.iter().skip(4).map(|(_, count, _)| count).sum();
    if more > 0 {
        said.push(format!("and {}", plural(more, "more step", "more steps")));
    }
    let line = said.join(", ");
    let mut letters = line.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// A path as a step names it: its last two parts.
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.trim_end_matches('/').rsplit('/').take(2).collect();
    parts.into_iter().rev().collect::<Vec<_>>().join("/")
}

/// Words that go on from others: their first letter small, unless the first word is a name (a
/// service's, "Linear · Create issue"; a word in capitals).
fn lowered(words: &str) -> String {
    let first = words.split_whitespace().next().unwrap_or("");
    let a_name = words.contains(" · ") || first.chars().skip(1).any(char::is_uppercase);
    if a_name {
        return words.to_owned();
    }
    let mut letters = words.chars();
    letters.next().map(|first| first.to_lowercase().chain(letters).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    fn tool(id: &str, name: &str, status: &str, input: Value) -> Value {
        json!({ "type": "tool", "id": id, "name": name, "state": { "status": status, "input": input } })
    }
    fn text(words: &str) -> Value {
        json!({ "type": "text", "text": words })
    }
    fn step(id: &str, at: u64, content: Vec<Value>) -> Value {
        json!({ "type": "assistant", "id": id, "time": { "created": at }, "content": content })
    }
    fn groups(row: &Value) -> Vec<Value> {
        row["metadata"]["kuvo"]["stepGroups"].as_array().cloned().unwrap_or_default()
    }

    // A turn's end says itself in the box's words (#5615): a client never words an outcome.
    #[test]
    fn a_turns_end_is_worded_by_the_box() {
        let mut page = json!({ "data": [
            { "type": "idle", "id": "i1", "outcome": "failed" },
            { "type": "idle", "id": "i2", "outcome": "interrupted" },
            { "type": "idle", "id": "i3", "outcome": "succeeded" },
        ]});
        super::fill(&mut page);
        let said: Vec<(Value, Value)> = page["data"].as_array().unwrap().iter().map(|row| (row["line"].clone(), row["tone"].clone())).collect();
        assert_eq!(said, vec![
            (json!("The turn didn’t finish"), json!("danger")),
            (json!("Stopped"), json!("quiet")),
            (Value::Null, Value::Null),
        ]);
        // (Said as `null`, not left out, where it shows nothing.)
        assert!(page["data"][2].get("line").is_some());
    }

    #[test]
    fn a_step_that_stopped_with_an_error_says_it_in_the_engines_words_or_the_boxs() {
        let mut page = json!({ "data": [
            { "type": "assistant", "id": "a1", "content": [], "error": { "data": { "message": "Rate limited." } } },
            { "type": "assistant", "id": "a2", "content": [], "error": { "name": "Unknown" }, "metadata": { "kuvo": { "posted": null } } },
            { "type": "assistant", "id": "a3", "content": [text("Fine.")] },
        ]});
        super::fill(&mut page);
        assert_eq!(page["data"][0]["metadata"]["kuvo"]["stopped"], json!({ "title": "Stopped", "line": "Rate limited." }));
        assert_eq!(page["data"][1]["metadata"]["kuvo"]["stopped"]["line"], "The model stopped with an error.");
        assert!(page["data"][2]["metadata"]["kuvo"]["stopped"].is_null());
    }

    // The steps between two blocks of words are one group, across the rows they reach, with its
    // counted line; a page newest first is grouped oldest first (#5615).
    #[test]
    fn tool_steps_between_words_form_one_counted_group() {
        let mut page = json!({ "data": [
            step("a3", 3, vec![text("All done."), tool("t5", "read", "completed", json!({ "filePath": "/w/src/c.rs" }))]),
            step("a2", 2, vec![tool("t3", "read", "completed", json!({ "filePath": "/w/src/a.rs" })), tool("t4", "shell", "running", json!({ "command": "make" }))]),
            step("a1", 1, vec![text("Looking."), json!({ "type": "reasoning", "text": "hm" }), tool("t1", "read", "completed", json!({ "filePath": "/w/src/a.rs" })), tool("t2", "grep", "completed", json!({ "pattern": "x" }))]),
            { "type": "user", "id": "u1", "time": { "created": 0 }, "text": "Look" },
        ]});
        super::fill(&mut page);
        let rows = page["data"].as_array().unwrap();
        // One group from the thinking in a1 to the command in a2, the same on both rows.
        assert_eq!(groups(&rows[2]), vec![json!({ "key": "a1#1", "parts": [1, 2, 3], "line": "Read 1 file, searched once, ran 1 command", "done": "Read 1 file, searched once" })]);
        assert_eq!(groups(&rows[1]), vec![json!({ "key": "a1#1", "parts": [0, 1], "line": "Read 1 file, searched once, ran 1 command", "done": "Read 1 file, searched once" })]);
        // After words, a new group: one step, nothing to count.
        assert_eq!(groups(&rows[0]), vec![json!({ "key": "a3#1", "parts": [1] })]);
    }

    #[test]
    fn a_message_sent_and_a_stopped_turn_end_a_group_and_a_refused_send_is_not_counted() {
        let sent = json!({ "type": "tool", "id": "s1", "name": "kuvo_send_message", "state": { "status": "completed", "input": {} }, "sendResult": { "outcome": "sent", "target": "Mira", "words": "Sent." } });
        let refused = json!({ "type": "tool", "id": "s2", "name": "kuvo_send_message", "state": { "status": "completed", "input": {} }, "sendResult": { "outcome": "refused", "target": "", "words": "It had no text." } });
        let mut page = json!({ "data": [
            step("a1", 1, vec![tool("t1", "shell", "completed", json!({})), sent, tool("t2", "shell", "completed", json!({})), refused, tool("t3", "shell", "completed", json!({}))]),
            { "type": "idle", "id": "i1", "time": { "created": 2 }, "outcome": "interrupted" },
            step("a2", 3, vec![tool("t4", "edit", "completed", json!({ "filePath": "/w/a.rs" })), tool("t5", "write", "completed", json!({ "filePath": "/w/a.rs" }))]),
        ]});
        super::fill(&mut page);
        let rows = page["data"].as_array().unwrap();
        assert_eq!(groups(&rows[0]).iter().map(|group| (group["key"].clone(), group["parts"].clone(), group["line"].clone())).collect::<Vec<_>>(), vec![
            (json!("a1"), json!([0]), Value::Null),
            (json!("a1#2"), json!([2, 3, 4]), json!("Ran 2 commands")),
        ]);
        // (The same file edited twice is one file.)
        assert_eq!(groups(&rows[2])[0]["line"], "Edited 1 file");
    }

    // A long run of steps with no words, past the page's oldest message: its group may go on from
    // before, and says so, so a client doesn't take its key or count as the whole group's.
    #[test]
    fn a_group_the_page_cuts_says_it_may_go_on_from_before() {
        let mut page = json!({ "data": [
            step("a2", 2, vec![tool("t2", "shell", "completed", json!({})), text("Done.")]),
            step("a1", 1, vec![tool("t1", "shell", "completed", json!({}))]),
        ]});
        super::fill(&mut page);
        assert_eq!(groups(&page["data"][1]), vec![json!({ "key": "a1", "parts": [0], "partial": true, "line": "Ran 2 commands", "done": "Ran 2 commands" })]);
        assert_eq!(groups(&page["data"][0])[0]["partial"], true);
    }

    // As a client reads them: a tool named plainly `send_message` is a message sent, a `posted`
    // mark without its group and name isn't one, and the page goes in its own order.
    #[test]
    fn a_plain_send_ends_a_group_and_a_posted_mark_counts_only_whole() {
        let mut page = json!({ "data": [
            { "type": "assistant", "id": "a2", "time": { "created": 1 }, "metadata": { "kuvo": { "posted": { "group": 7 } } },
              "content": [text("Words."), tool("t3", "shell", "completed", json!({}))] },
            step("a1", 1, vec![tool("t1", "shell", "completed", json!({})), tool("s1", "send_message", "completed", json!({})), tool("t2", "shell", "completed", json!({}))]),
            { "type": "user", "id": "u1", "time": { "created": 0 }, "text": "Go" },
        ]});
        super::fill(&mut page);
        let keys = |row: &Value| groups(row).iter().map(|group| group["key"].clone()).collect::<Vec<_>>();
        // (The same newest first with no times at all: by its ids.)
        let mut untimed = page.clone();
        untimed["data"].as_array_mut().unwrap().pop();
        for row in untimed["data"].as_array_mut().unwrap() {
            row.as_object_mut().unwrap().remove("time");
            row["metadata"]["kuvo"].as_object_mut().map(|kuvo| kuvo.remove("stepGroups"));
        }
        super::fill(&mut untimed);
        assert_eq!(keys(&untimed["data"][1]), [json!("a1"), json!("a1#2")]);
        assert_eq!(keys(&page["data"][1]), [json!("a1"), json!("a1#2")]);
        // (Its words end the group before: the mark isn't a whole one.)
        assert_eq!(keys(&page["data"][0]), [json!("a2#1")]);
    }

    #[test]
    fn a_row_read_alone_gets_its_words_but_no_groups() {
        let mut page = json!({ "data": step("a1", 1, vec![tool("t1", "shell", "completed", json!({})), tool("t2", "shell", "completed", json!({}))]) });
        super::fill(&mut page);
        assert!(page["data"]["metadata"]["kuvo"]["stepGroups"].is_null());
    }
}
