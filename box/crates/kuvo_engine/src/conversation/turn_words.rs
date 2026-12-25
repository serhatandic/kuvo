//! A page's words that a client would otherwise make up (#5615): a turn's end (`line`, `tone` on
//! its `idle` row), how a step that stopped with an error says so (`metadata.kuvo.stopped`), and
//! the groups the agent's tool steps form, each with its counted line
//! (`metadata.kuvo.stepGroups`). A client draws them as they are; it never groups or counts.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use super::tool_words::{blank, own, shown_in_flow};

/// Adds the page's words: its rows (`data`) as a page has them, newest first or oldest first. A
/// single row read alone (not a page) gets its own words, but no groups: a group can reach past it.
pub(crate) fn fill(page: &mut Value) {
    fill_within(page, Around::default());
}

/// The same for a page whose groups are whole: with what's `around` it in its conversation.
pub(super) fn fill_within(page: &mut Value, around: Around) {
    match page.get_mut("data") {
        Some(Value::Array(rows)) => {
            rows.iter_mut().for_each(row_words);
            limits(rows);
            groups(rows, around);
        }
        Some(row) if row.is_object() => row_words(row),
        _ => {}
    }
}

/// Only what each of the page's rows says on its own; of whole turns (`turns`), which words only say
/// that one reached a limit too.
pub(crate) fn rows_words(page: &mut Value, turns: bool) {
    if let Some(rows) = page["data"].as_array_mut() {
        rows.iter_mut().for_each(row_words);
        if turns {
            limits(rows);
        }
    }
}

/// Accounts on the conversation's computer owns installation, updates and sign-in.
/// An older failed start may have only the diagnostic, without a model.
fn engine_failure(error: &Value) -> Option<String> {
    let reason = error["message"].as_str().unwrap_or_default().trim();
    let program = error["model"]["providerID"] == "opencode-agent" || reason.starts_with("OpenCode ");
    if error["type"] != "engine" && !(error["type"] == "agent" && program) {
        return None;
    }
    Some(if let Some(required) = reason.strip_suffix(" is required. Update OpenCode.") {
        format!("This turn needs {required}. Update OpenCode in Settings › Updates.")
    } else if reason.is_empty() {
        "OpenCode stopped without reporting a reason. Check its setup in Accounts.".to_owned()
    } else {
        format!("{reason} Check OpenCode in Accounts.")
    })
}

fn row_words(row: &mut Value) {
    match row["type"].as_str() {
        Some("idle") => {
            if row["outcome"] == "failed" && let Some(why) = engine_failure(&row["error"]) {
                row["line"] = json!(why);
                row["tone"] = json!("danger");
                kuvo_marks(row).insert("stop".into(), json!({
                    "kind": "engine", "actions": [{"id": "openAccounts", "label": "Open Accounts"}]
                }));
                return;
            }
            // (Always said, `null` where a turn's end shows nothing: a box before #5615 says no
            // `line` at all.)
            let (line, tone) = match row["outcome"].as_str() {
                Some("failed") if matches!(row["error"]["type"].as_str(),
                    Some("provider.billing" | "signin" | "removed" | "folder" | "agent" | "provider.auth"))
                    && row["error"]["message"].as_str().is_some_and(|s| !s.trim().is_empty()) =>
                    (row["error"]["message"].clone(), json!("danger")),
                Some("failed") => (json!("The turn didn’t finish"), json!("danger")),
                // (Stopped by Send Now, it goes on with the message sent.)
                Some("interrupted") if row["reason"] == "superseded" => (Value::Null, Value::Null),
                Some("interrupted") => (json!("Stopped"), json!("quiet")),
                _ => (Value::Null, Value::Null),
            };
            row["line"] = line;
            row["tone"] = tone;
        }
        Some("assistant") => {
            let Some(error) = row.get("error").filter(|error| !error.is_null()) else { return };
            // The idle row owns this refusal, even if no step started.
            if error["type"] == "provider.billing" {
                return;
            }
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

/// The page in its own order, oldest first: its rows' indexes. (Which it is, by its first and last
/// messages that say when they were made, and by their ids, which go up, where they were made in
/// the same moment.)
pub(crate) fn oldest_first(rows: &[Value]) -> Vec<usize> {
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
    if newest_first { (0..rows.len()).rev().collect() } else { (0..rows.len()).collect() }
}

/// A turn that ended at a usage limit says so as a state, not words (#5631): its end's
/// `metadata.kuvo.limit` (`scope`, `resetsAt` where the agent said it, and `again` where an earlier
/// turn ended at the limit with none going through since, a try the client may fold), and the
/// agent's own words that only say it reached its limit, last in that turn, as
/// `metadata.kuvo.limitWords` (their parts) on their row.
pub(crate) fn limits(rows: &mut [Value]) {
    let order = oldest_first(rows);
    let mut limited = false;
    // (The last row of the agent's words in the turn so far, and its last part with words.)
    let mut last_words: Option<(usize, usize)> = None;
    // (The newest that shows: while the conversation is held, it says how it goes on.)
    let mut newest = None;
    for at in order {
        match rows[at]["type"].as_str() {
            Some("assistant") => {
                let content = rows[at]["content"].as_array().map(Vec::as_slice).unwrap_or_default();
                for (n, part) in content.iter().enumerate() {
                    match part["type"].as_str() {
                        Some("text") if !blank(&part["text"]) => last_words = Some((at, n)),
                        Some("tool") => last_words = None,
                        _ => {}
                    }
                }
            }
            Some("idle") => {
                let error = rows[at].get("error").filter(|error| !error.is_null()).or_else(|| rows[at].get("reason").filter(|reason| reason.is_object()));
                let limit = error.and_then(|error| {
                    let scope = kuvo_protocol::usage_limit::scope(error)?;
                    let model = scope == kuvo_protocol::usage_limit::LimitScope::Model;
                    let mut said = json!({ "scope": if model { "model" } else { "plan" } });
                    if let Some(reset) = error["limit"]["resetsAt"].as_u64() {
                        said["resetsAt"] = json!(reset);
                    }
                    Some(said)
                });
                match limit {
                    Some(mut said) => {
                        if limited {
                            said["again"] = json!(true);
                        } else {
                            let rate = error.is_some_and(|error| {
                                let words = error["message"].as_str().unwrap_or_default().to_ascii_lowercase();
                                error["status"] == 429 || words.contains("rate limit") || words.contains("too many requests")
                            });
                            said["said"] = json!({ "title": if rate { "Rate limit reached" } else { "Usage limit reached" } });
                            newest = Some(at);
                        }
                        kuvo_marks(&mut rows[at]).insert("limit".into(), said);
                        if let Some((row, n)) = last_words {
                            let text = rows[row]["content"][n]["text"].as_str().unwrap_or_default();
                            if text.len() <= 600 && kuvo_protocol::usage_limit::limit_reached(text) {
                                let marks = kuvo_marks(&mut rows[row]);
                                match marks.get_mut("limitWords").and_then(Value::as_array_mut) {
                                    Some(parts) => parts.push(json!(n)),
                                    None => {
                                        marks.insert("limitWords".into(), json!([n]));
                                    }
                                }
                            }
                        }
                        limited = true;
                    }
                    None if rows[at]["outcome"] == "succeeded" => {
                        limited = false;
                        newest = None;
                    }
                    None => {}
                }
                last_words = None;
            }
            _ => {}
        }
    }
    if let Some(at) = newest {
        rows[at]["metadata"]["kuvo"]["limit"]["said"]["live"] = json!(true);
    }
}

/// The first model that actually answered after each stop. A model selection,
/// a failed start and another attempt that only hit the limit are not replies.
pub(crate) fn limit_marks(
    rows: &mut [Value],
    held: Option<&str>,
    model_name: impl Fn(&str, &str) -> String,
    account: impl Fn(&str) -> Option<String>,
) {
    let mut reply = None;
    let mut failed = false;
    for at in oldest_first(rows).into_iter().rev() {
        let row = &mut rows[at];
        match row["type"].as_str() {
            Some("assistant") if !failed && row["error"].is_null()
                && row["content"].as_array().is_some_and(|parts| !parts.is_empty()) => {
                let model = &row["model"];
                reply = model["providerID"].as_str().zip(model["id"].as_str())
                    .filter(|(_, id)| !id.is_empty())
                    .and_then(|(provider, id)| {
                        if id == "default" {
                            return agent_name(provider);
                        }
                        let name = model_name(provider, id);
                        Some(if provider.split('@').next() == Some("claude-code") && !name.starts_with("Claude") {
                            format!("Claude {name}")
                        } else {
                            name
                        })
                    });
            }
            Some("idle") => {
                failed = row["outcome"] != "succeeded";
                let provider = row["error"]["model"]["providerID"].as_str().map(str::to_owned);
                let Some(said) = row.pointer_mut("/metadata/kuvo/limit/said") else { continue };
                let source = held.filter(|_| said["live"] == true && reply.is_none()).map(str::to_owned)
                    .or_else(|| provider.as_deref().and_then(|id| account(id).or_else(|| agent_name(id))));
                if let Some(source) = source {
                    said["account"] = json!(source);
                }
                if let Some(name) = reply.take() {
                    said["past"] = json!(format!("continued with {name}"));
                }
            }
            _ => {}
        }
    }
}

fn agent_name(provider: &str) -> Option<String> {
    agent_title(provider).map(str::to_owned)
}

/// The coding agent a model's `provider` is, by its name.
pub(crate) fn agent_title(provider: &str) -> Option<&'static str> {
    match provider.split('@').next()? {
        "claude-code" => Some("Claude Code"),
        "codex-cli" => Some("Codex"),
        "opencode-agent" => Some("OpenCode"),
        "grok-cli" => Some("Grok"),
        "cursor" => Some("Grok Build"),
        "antigravity" => Some("Antigravity"),
        _ => None,
    }
}

/// The row's `metadata.kuvo`, made where it has none.
pub(crate) fn kuvo_marks(row: &mut Value) -> &mut Map<String, Value> {
    if !row["metadata"].is_object() {
        row["metadata"] = json!({});
    }
    let marks = &mut row["metadata"]["kuvo"];
    if !marks.is_object() {
        *marks = json!({});
    }
    marks.as_object_mut().expect("made an object above")
}

/// What's around a page in its conversation, as far as its groups of steps go
/// (`super::step_groups` reads it).
#[derive(Default)]
pub(super) struct Around {
    pub(super) before: Before,
    /// The steps after the page that go on in its newest group.
    pub(super) after: Vec<Step>,
    /// There may be more of them than were read.
    pub(super) cut: bool,
}

#[derive(Default)]
pub(super) enum Before {
    /// Not read: the page's oldest group may go on from before it.
    #[default]
    Unknown,
    /// Nothing before the page goes on into it.
    Nothing,
    /// The group of steps that goes on into the page.
    Group(Group),
}

/// What one part of a row is to the groups of steps.
pub(super) enum Seen {
    Step(Step),
    /// Something shown that ends the group before it.
    Break,
}

/// One step of a group, without what it read or printed.
pub(super) struct Step {
    /// Its row's id, and `#n` past the row's first part.
    key: String,
    /// A tool step its group counts (not thinking, a file shown in the flow or a refused message).
    counted: bool,
    under_way: bool,
    failed: bool,
    kind: Kind,
    /// The file it read or changed.
    file: Option<String>,
    /// Its kind as runs of failed steps tell them apart.
    run: String,
}

impl Step {
    fn of(id: &str, n: usize, part: &Value) -> Step {
        let (kind, file) = kind_and_file(part);
        Step {
            key: if n == 0 { id.to_owned() } else { format!("{id}#{n}") },
            counted: part["type"] == "tool" && !shown_in_flow(part) && !refused(part),
            under_way: under_way(part) && !not_allowed(part),
            failed: matches!(part["state"]["status"].as_str(), Some("error" | "failed")) && !not_allowed(part),
            kind,
            file,
            run: run_kind(part),
        }
    }

    pub(super) fn under_way(&self) -> bool {
        self.under_way
    }
}

/// What `row` holds for the groups of steps, in order, each with the part it is. The steps between
/// two blocks of the agent's words (or anything else the conversation shows) form one group. A
/// message the agent sends to another session stands on its own; a step's error ends its group.
pub(super) fn seen(row: &Value) -> Vec<(usize, Seen)> {
    if row["type"] != "assistant" {
        return if breaks(row) { vec![(0, Seen::Break)] } else { Vec::new() };
    }
    let content = row["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    // (Posted to a group chat, as a client reads the mark: its group and its name then.)
    let posted = &row["metadata"]["kuvo"]["posted"];
    let posted = posted["group"].is_string() && posted["title"].is_string();
    let id = row["id"].as_str().unwrap_or_default();
    let mut found: Vec<(usize, Seen)> = content
        .iter()
        .enumerate()
        .filter_map(|(n, part)| match part["type"].as_str() {
            Some("text") if !posted && !blank(&part["text"]) => Some((n, Seen::Break)),
            Some("tool") if sends(part) => Some((n, Seen::Break)),
            Some("reasoning" | "tool") => Some((n, Seen::Step(Step::of(id, n, part)))),
            _ => None,
        })
        .collect();
    if !row["error"].is_null() {
        found.push((content.len(), Seen::Break));
    }
    found
}

/// One group of tool steps: its key (its first step's), what it counts, and each of its steps on
/// the page as (row, part).
#[derive(Clone)]
pub(super) struct Group {
    key: String,
    all: Tally,
    /// Those finished.
    done: Tally,
    runs: Vec<FailedRun>,
    /// The kind of the last run, while nothing has ended it.
    failing: Option<String>,
    members: Vec<(usize, usize)>,
    /// It may hold steps that weren't read.
    partial: bool,
}

/// Failed steps of one kind, one after another in a group: one row a client draws for them all,
/// with its counted line, that opens to each step and its reason. Two or more are a run.
#[derive(Clone)]
struct FailedRun {
    key: String,
    tally: Tally,
    members: Vec<(usize, usize)>,
}

impl Group {
    /// A group that starts at `step` (which is still to be added).
    pub(super) fn new(step: &Step, partial: bool) -> Group {
        Group { key: step.key.clone(), all: Tally::default(), done: Tally::default(), runs: Vec::new(), failing: None, members: Vec::new(), partial }
    }

    /// Its next step, at `place` on the page where it's on it.
    pub(super) fn add(&mut self, step: &Step, place: Option<(usize, usize)>) {
        self.members.extend(place);
        if !step.counted {
            return;
        }
        self.all.add(step);
        if !step.under_way {
            self.done.add(step);
        }
        if !step.failed {
            self.failing = None;
            return;
        }
        if self.failing.as_ref() != Some(&step.run) {
            self.failing = Some(step.run.clone());
            self.runs.push(FailedRun { key: step.key.clone(), tally: Tally::default(), members: Vec::new() });
        }
        if let Some(run) = self.runs.last_mut() {
            run.tally.add(step);
            run.members.extend(place);
        }
    }

    /// The group so far as a later page goes on from it: its counts, and the run still open.
    pub(super) fn so_far(&self) -> Group {
        let open = self.failing.as_ref().and(self.runs.last()).cloned();
        Group {
            key: self.key.clone(),
            all: self.all.clone(),
            done: self.done.clone(),
            runs: open.into_iter().collect(),
            failing: self.failing.clone(),
            members: Vec::new(),
            partial: self.partial,
        }
    }
}

/// Groups the page's tool steps, oldest first. Each group says, on every row it reaches, which of
/// the row's parts are in it and, where it holds more than one tool step, its counted line (`line`:
/// all of them; `done`: those finished). With what's `around` the page, a group it cuts is keyed
/// and counted whole; one that may hold steps that weren't read says `partial`.
fn groups(rows: &mut [Value], around: Around) {
    // In the page's own order, oldest first: a page newest first the other way round.
    let order = oldest_first(rows);
    let Around { before, after, cut } = around;
    // (Whether a group the page starts with may go on from earlier.)
    let mut unknown = matches!(before, Before::Unknown);
    let mut made: Vec<Group> = match before {
        Before::Group(group) => vec![group],
        Before::Unknown | Before::Nothing => Vec::new(),
    };
    let mut open = !made.is_empty();
    for at in order {
        for (n, seen) in seen(&rows[at]) {
            match seen {
                Seen::Break => {
                    open = false;
                    unknown = false;
                }
                Seen::Step(step) => {
                    if !open {
                        made.push(Group::new(&step, unknown));
                        open = true;
                    }
                    if let Some(group) = made.last_mut() {
                        group.add(&step, Some((at, n)));
                    }
                }
            }
        }
    }
    if let Some(group) = made.last_mut().filter(|_| open) {
        for step in &after {
            group.add(step, None);
        }
        group.partial |= cut;
    }
    for group in made {
        let mut said = json!({ "key": group.key });
        if group.partial {
            said["partial"] = json!(true);
        }
        if group.all.count() > 1 {
            said["line"] = json!(group.all.line());
            if group.done.count() > 0 {
                said["done"] = json!(group.done.line());
            }
        }
        let on = |members: &[(usize, usize)], row: usize| -> Vec<usize> { members.iter().filter(|(each, _)| *each == row).map(|(_, n)| *n).collect() };
        let mut reached: Vec<usize> = group.members.iter().map(|(row, _)| *row).collect();
        reached.dedup();
        for row in reached {
            let mut own = said.clone();
            own["parts"] = json!(on(&group.members, row));
            // (Each run of failed steps that reaches this row: its parts here.)
            let failed: Vec<Value> = group
                .runs
                .iter()
                .filter(|run| run.tally.count() > 1)
                .filter_map(|run| {
                    let parts = on(&run.members, row);
                    (!parts.is_empty()).then(|| json!({ "key": run.key, "line": run.tally.line(), "parts": parts }))
                })
                .collect();
            if !failed.is_empty() {
                own["failed"] = json!(failed);
            }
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

/// A step's kind, as runs of failed steps tell them apart: its tool, or the title it has.
fn run_kind(call: &Value) -> String {
    let name = match call["name"].as_str().unwrap_or_default() {
        "bash" => "shell",
        name => name,
    };
    match name {
        "read" | "shell" | "webfetch" => name.to_owned(),
        "edit" | "multiedit" | "patch" | "apply_patch" | "write" => "edit".to_owned(),
        "grep" | "glob" | "list" | "ls" | "websearch" => "search".to_owned(),
        "task" | "subagent" => "task".to_owned(),
        "todowrite" | "todoread" => "plan".to_owned(),
        _ => match call["title"].as_str().filter(|title| !title.trim().is_empty()) {
            Some(title) => format!("titled:{title}"),
            None => format!("tool:{name}"),
        },
    }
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
        // (Each turn's steps are its own, even where its end shows nothing: a client draws them so.)
        Some("idle") => true,
        _ => false,
    }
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
    ((own(name, "send_message") || name == "send_message" || part.get("sendResult").is_some_and(|sent| !sent.is_null()))
        && !refused(part))
        || named(part, "startedSession")
        || named(part, "answeredSession")
}

fn under_way(part: &Value) -> bool {
    matches!(part["state"]["status"].as_str(), Some("running" | "streaming" | "pending"))
}

/// A step you didn't allow (`tool_words` says what it didn't do): it never ran, and didn't fail.
fn not_allowed(part: &Value) -> bool {
    part["notDone"].is_string()
}

#[derive(Clone, PartialEq)]
enum Kind {
    /// One you didn't allow, whatever it was to do.
    NotAllowed,
    Read,
    Edited,
    Ran,
    Searched,
    Fetched,
    Asked,
    Planned,
    Titled(String),
    Other,
}

/// A step's kind as its group's line counts it, and the file it read or changed.
fn kind_and_file(call: &Value) -> (Kind, Option<String>) {
    if not_allowed(call) {
        return (Kind::NotAllowed, None);
    }
    let title = call["title"].as_str().filter(|title| !title.trim().is_empty());
    let input = &call["state"]["input"];
    let text = |field: &str| input[field].as_str().filter(|text| !text.trim().is_empty());
    let file = || text("filePath").or_else(|| text("path")).map(short_path);
    match call["name"].as_str().unwrap_or_default() {
        "read" => (Kind::Read, file()),
        "edit" | "multiedit" | "patch" | "apply_patch" | "write" => (Kind::Edited, file()),
        // (As the engine named `shell` before.)
        "shell" | "bash" => (Kind::Ran, None),
        "grep" | "glob" | "list" | "ls" | "websearch" => (Kind::Searched, None),
        "webfetch" => (Kind::Fetched, None),
        "task" | "subagent" => (Kind::Asked, None),
        "todowrite" | "todoread" => (Kind::Planned, None),
        _ => (title.map_or(Kind::Other, |title| Kind::Titled(title.to_owned())), None),
    }
}

/// Tool steps counted by kind, in the order each kind first came, with the files of each.
#[derive(Clone, Default)]
struct Tally(Vec<(Kind, usize, HashSet<String>)>);

impl Tally {
    fn add(&mut self, step: &Step) {
        let at = match self.0.iter().position(|(kind, _, _)| *kind == step.kind) {
            Some(at) => at,
            None => {
                self.0.push((step.kind.clone(), 0, HashSet::new()));
                self.0.len() - 1
            }
        };
        let (_, count, files) = &mut self.0[at];
        *count += 1;
        files.extend(step.file.clone());
    }

    fn count(&self) -> usize {
        self.0.iter().map(|(_, count, _)| count).sum()
    }

    /// What they did, in a line ("Read 4 files, ran 2 commands, searched twice"): files counted
    /// once however often they were read or edited. Past four kinds, how many more steps there were.
    fn line(&self) -> String {
        summary(&self.0)
    }
}

fn summary(kinds: &[(Kind, usize, HashSet<String>)]) -> String {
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
                Kind::NotAllowed => format!("{} not allowed", plural(*count, "step", "steps")),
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

    #[test]
    fn a_step_you_didnt_allow_is_never_counted_as_run_or_failed() {
        let mut refused = tool("t2", "shell", "error", json!({ "command": "rm -rf build" }));
        refused["notDone"] = json!("Didn’t run");
        let step = super::Step::of("a", 1, &refused);
        assert!(!step.failed && !step.under_way);
        let mut tally = super::Tally::default();
        tally.add(&super::Step::of("a", 0, &tool("t1", "shell", "completed", json!({ "command": "ls" }))));
        tally.add(&step);
        assert_eq!(tally.line(), "Ran 1 command, 1 step not allowed");
    }
    fn step(id: &str, at: u64, content: Vec<Value>) -> Value {
        json!({ "type": "assistant", "id": id, "time": { "created": at }, "content": content })
    }
    fn groups(row: &Value) -> Vec<Value> {
        row["metadata"]["kuvo"]["stepGroups"].as_array().cloned().unwrap_or_default()
    }

    #[test]
    fn start_failures_reach_the_turn_end_without_an_assistant_step() {
        for kind in ["signin", "removed", "folder", "agent", "provider.auth"] {
            let mut page = json!({"data": [
                {"type":"user","id":"msg_1"},
                {"type":"idle","id":"msg_2","outcome":"failed","error":{"type":kind,"message":kind}}
            ]});
            super::fill(&mut page);
            let end = &page["data"][1];
            assert_eq!(end["tone"], "danger");
            assert_eq!(end["line"], end["error"]["message"]);
        }
    }

    // A turn's end says itself in the box's words (#5615): a client never words an outcome.
    #[test]
    fn a_turns_end_is_worded_by_the_box() {
        let mut page = json!({ "data": [
            { "type": "idle", "id": "i1", "outcome": "failed" },
            { "type": "idle", "id": "i2", "outcome": "interrupted" },
            { "type": "idle", "id": "i3", "outcome": "succeeded" },
            { "type": "idle", "id": "i4", "outcome": "interrupted", "reason": "superseded" },
        ]});
        super::fill(&mut page);
        let said: Vec<(Value, Value)> = page["data"].as_array().unwrap().iter().map(|row| (row["line"].clone(), row["tone"].clone())).collect();
        assert_eq!(said, vec![
            (json!("The turn didn’t finish"), json!("danger")),
            (json!("Stopped"), json!("quiet")),
            (Value::Null, Value::Null),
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

    // Six reads that failed one after another are one run in their group, across the rows they
    // reach, with its counted line; a step that went through, or one of another kind, ends a run,
    // and one failed step alone is no run (#5631).
    #[test]
    fn failed_steps_of_one_kind_in_a_row_are_one_run() {
        let failed = |id: &str, name: &str, file: &str| json!({ "type": "tool", "id": id, "name": name,
            "state": { "status": "error", "input": { "filePath": file }, "error": "Tool execution failed" } });
        let mut page = json!({ "data": [
            { "type": "user", "id": "u1", "time": { "created": 0 }, "text": "Look" },
            step("a1", 1, vec![failed("t1", "read", "/w/a.rs"), failed("t2", "read", "/w/b.rs"), failed("t3", "read", "/w/c.rs")]),
            step("a2", 2, vec![failed("t4", "read", "/w/d.rs"), failed("t5", "read", "/w/e.rs"), failed("t6", "read", "/w/f.rs")]),
            step("a3", 3, vec![tool("t7", "read", "completed", json!({ "filePath": "/w/g.rs" })), failed("t8", "read", "/w/h.rs"),
                failed("t9", "edit", "/w/h.rs"), failed("t10", "edit", "/w/i.rs")]),
        ]});
        super::fill(&mut page);
        let rows = page["data"].as_array().unwrap();
        let runs = |row: &Value| groups(row)[0]["failed"].clone();
        assert_eq!(runs(&rows[1]), json!([{ "key": "a1", "line": "Read 6 files", "parts": [0, 1, 2] }]));
        assert_eq!(runs(&rows[2]), json!([{ "key": "a1", "line": "Read 6 files", "parts": [0, 1, 2] }]));
        // (The read that went through ends it; the read after it is alone; the edits are another.)
        assert_eq!(runs(&rows[3]), json!([{ "key": "a3#2", "line": "Edited 2 files", "parts": [2, 3] }]));
    }

    // A turn that ended at its usage limit says it as a state: its end, the words that only said
    // it, and a try that ended there again with nothing going through since (#5631).
    #[test]
    fn a_turn_that_ends_at_its_limit_is_marked_and_a_try_after_it_is_again() {
        let limit = |id: &str, at: u64, reset: Option<u64>| {
            let mut error = json!({ "type": "limit", "message": "You've reached your Antigravity usage limit for this model.", "limit": { "scope": "model" } });
            if let Some(reset) = reset {
                error["limit"]["resetsAt"] = json!(reset);
            }
            json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "failed", "error": error })
        };
        let notice = "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 2 hours, 18 minutes.";
        let mut page = json!({ "data": [
            { "type": "user", "id": "u1", "time": { "created": 0 }, "text": "Go" },
            step("a1", 1, vec![tool("t1", "read", "completed", json!({ "filePath": "/w/a.rs" })), text(notice)]),
            limit("i1", 2, Some(9_000)),
            { "type": "user", "id": "u2", "time": { "created": 3 }, "text": "And now?" },
            step("a2", 4, vec![text(notice)]),
            limit("i2", 5, None),
            { "type": "user", "id": "u3", "time": { "created": 6 }, "text": "Later" },
            step("a3", 7, vec![text("Done.")]),
            { "type": "idle", "id": "i3", "time": { "created": 8 }, "outcome": "succeeded" },
            limit("i4", 9, None),
        ]});
        super::fill(&mut page);
        let rows = page["data"].as_array().unwrap();
        let marks = |at: usize| rows[at]["metadata"]["kuvo"].clone();
        let said = |live: bool| {
            let mut said = json!({ "title": "Usage limit reached" });
            if live {
                said["live"] = json!(true);
            }
            said
        };
        assert_eq!(marks(2)["limit"], json!({ "scope": "model", "resetsAt": 9_000, "said": said(false) }));
        assert_eq!(marks(1)["limitWords"], json!([1]));
        // (A try that ended there again has no words: it shows nothing.)
        assert_eq!(marks(5)["limit"], json!({ "scope": "model", "again": true }));
        assert_eq!(marks(4)["limitWords"], json!([0]));
        // (After a turn that went through, a new stop isn't a try again, and the newest says how it
        // goes on while it's held; words that answered aren't the limit's.)
        assert_eq!(marks(9)["limit"], json!({ "scope": "model", "said": said(true) }));
        assert!(marks(7)["limitWords"].is_null());
        // Only a held limit gets its account from the queue.
        let plain = rows[3].clone();
        super::limit_marks(page["data"].as_array_mut().unwrap(), Some("Claude Code · Max"), |_, id| id.to_owned(), |_| None);
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows[2]["metadata"]["kuvo"]["limit"]["said"], json!({ "title": "Usage limit reached" }));
        assert_eq!(rows[9]["metadata"]["kuvo"]["limit"]["said"], json!({ "title": "Usage limit reached", "live": true, "account": "Claude Code · Max" }));
        // A row without a limit keeps no empty limit mark.
        assert_eq!(rows[3], plain);
    }

    #[test]
    fn a_row_read_alone_gets_its_words_but_no_groups() {
        let mut page = json!({ "data": step("a1", 1, vec![tool("t1", "shell", "completed", json!({})), tool("t2", "shell", "completed", json!({}))]) });
        super::fill(&mut page);
        assert!(page["data"]["metadata"]["kuvo"]["stepGroups"].is_null());
    }
}
