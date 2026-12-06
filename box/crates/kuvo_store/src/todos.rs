//! Every coding agent's to-do list, in one shape: Claude Code's `TodoWrite` and its task tools
//! (`TaskCreate`, `TaskUpdate`), Codex's `update_plan`, OpenCode's `todowrite`, Gemini's
//! `write_todos`, Cursor's `todo_write` (and its `updateTodos`), an ACP agent's plan, and Kuvo's
//! own `update_todos` for an agent or bot without one. The agents' projections keep most of them
//! as a `todowrite` step; the rest keep their own names. Each item has its words, the words for
//! while it's under way, and one of three states. Deleted or cancelled ones are dropped; a blocked
//! one is pending, marked blocked.

use serde::Serialize;
use serde_json::Value;

/// Kuvo's own to-do tool, among its tools (`kuvo_update_todos`).
pub const OWN_TOOL: &str = "update_todos";

/// Where an item stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Pending,
    InProgress,
    Done,
}

/// One item of the list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// The agent's own id for it, where it gives one (Claude Code's tasks, Cursor's).
    pub id: Option<String>,
    pub title: String,
    /// What it says while it's under way ("Running tests"), where the agent says it.
    pub active: Option<String>,
    pub state: State,
    /// It's waiting on another (an agent's `blocked`, or Claude Code's `blockedBy` an open one).
    pub blocked: bool,
    blocked_by: Vec<String>,
}

/// What a to-do tool does to the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Writes the whole list (or, asked to merge, the items it names).
    Write,
    /// Adds one item (Claude Code's `TaskCreate`).
    Create,
    /// Changes one item (Claude Code's `TaskUpdate`).
    Update,
    /// Only reads it.
    Read,
}

fn kind(name: &str) -> Option<Kind> {
    if crate::own_tools::is(name, OWN_TOOL) {
        return Some(Kind::Write);
    }
    // (Claude Code's tools keep their own names, lowercased, as any other of its tools does;
    // an MCP server's tool is never one of these.)
    match name.to_ascii_lowercase().as_str() {
        "todowrite" | "todo_write" | "write_todos" | "update_plan" | "updatetodos" => Some(Kind::Write),
        "taskcreate" => Some(Kind::Create),
        "taskupdate" => Some(Kind::Update),
        "todoread" | "todo_read" | "read_todos" | "tasklist" | "taskget" => Some(Kind::Read),
        _ => None,
    }
}

/// Whether a step is a to-do tool's (writing or reading the list): it's shown as the list, never
/// as a step of its own.
pub fn is_todo_tool(name: &str) -> bool {
    kind(name).is_some()
}

/// The names a transcript row holding a to-do step has in it, for a store to find those rows
/// without reading every one (lowercase: a store's search ignores case).
pub const NAMES: &[&str] = &[
    "todowrite", "todo_write", "write_todos", "update_plan", "updatetodos", "taskcreate", "taskupdate",
    OWN_TOOL,
];

/// What a step did to the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    None,
    Changed,
    /// It began a new list.
    Began,
}

/// A list as its steps leave it, folded one step after another, oldest first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fold {
    items: Vec<Item>,
    /// How many tasks were created (Claude Code numbers its tasks from 1).
    created: u32,
}

impl Fold {
    /// Takes in one step (`name`, its `state` as kept: `status`, `input`, `content`, `metadata`).
    /// Whether it changed the list.
    pub fn step(&mut self, name: &str, state: &Value) -> bool {
        self.take(name, state) != Change::None
    }

    /// Takes in one step, as [`Fold::step`], saying whether it changed the list or began a new one:
    /// a list written whole whose items don't go on from the open one (none of its items again, or
    /// the open one all done), or a task made once every task was done. A new list starts from
    /// nothing; the one before is the caller's to keep.
    pub fn take(&mut self, name: &str, state: &Value) -> Change {
        let Some(kind) = kind(name) else { return Change::None };
        // (A call that failed changed nothing; one still being written has no input yet. A list
        // the agent kept bringing up to date in one step (Codex's, an ACP agent's) and that its
        // turn's end cut off, stopped or with no reason given, still says where it got to.)
        let cut_off = state["error"]["type"] == "aborted" || state["error"]["message"].as_str().is_some_and(str::is_empty);
        if matches!(state["status"].as_str(), Some("error" | "failed")) && !(kind == Kind::Write && cut_off) {
            return Change::None;
        }
        let input = &state["input"];
        if !input.is_object() {
            return Change::None;
        }
        let before = self.clone();
        let open = self.items();
        let all_done = !open.is_empty() && open.iter().all(|item| item.state == State::Done);
        match kind {
            Kind::Read => {}
            Kind::Write => self.write(input),
            Kind::Create => {
                if all_done {
                    self.items.clear();
                }
                self.create(input, state);
            }
            Kind::Update => self.update(input),
        }
        if *self == before {
            *self = before;
            return Change::None;
        }
        let begins = match kind {
            Kind::Create => all_done,
            Kind::Write if input["merge"] != true && !open.is_empty() => {
                all_done || !self.items.iter().any(|item| open.iter().any(|kept| kept.title == item.title))
            }
            _ => false,
        };
        if begins { Change::Began } else { Change::Changed }
    }

    fn write(&mut self, input: &Value) {
        let Some(entries) = ["todos", "plan", "items", "tasks"].iter().find_map(|key| input[*key].as_array()) else {
            return;
        };
        if input["merge"] == true {
            // (Cursor's: the items named by id change, new ones go at the end. One that gives only
            // its status keeps its words; a cancelled or deleted one goes.)
            for entry in entries {
                let id = id_of(entry);
                let at = id.as_ref().and_then(|id| self.items.iter().position(|kept| kept.id.as_ref() == Some(id)));
                let status = ["status", "state"].iter().find_map(|key| entry[*key].as_str());
                match (at, status.map(state_of)) {
                    (Some(at), Some(None)) => {
                        self.items.remove(at);
                    }
                    (Some(at), status) => {
                        let kept = &mut self.items[at];
                        if let Some(Some((state, blocked))) = status {
                            kept.state = state;
                            kept.blocked = blocked;
                        }
                        if let Some(words) = item(entry) {
                            kept.title = words.title;
                            if words.active.is_some() {
                                kept.active = words.active;
                            }
                        }
                    }
                    (None, _) => self.items.extend(item(entry)),
                }
            }
        } else {
            self.items = entries.iter().filter_map(item).collect();
        }
    }

    fn create(&mut self, input: &Value, state: &Value) {
        self.created += 1;
        let Some(title) = text(&input["subject"]).or_else(|| text(&input["title"])).or_else(|| text(&input["description"])) else {
            return;
        };
        // Its number as Claude Code gave it back, else as it counts them.
        let id = text(&state["metadata"]["taskId"])
            .or_else(|| state["metadata"]["taskId"].as_u64().map(|id| id.to_string()))
            .or_else(|| created_number(state))
            .unwrap_or_else(|| self.created.to_string());
        self.items.retain(|kept| kept.id.as_deref() != Some(id.as_str()));
        self.items.push(Item {
            id: Some(id),
            title,
            active: text(&input["activeForm"]),
            state: State::Pending,
            blocked: false,
            blocked_by: Vec::new(),
        });
    }

    fn update(&mut self, input: &Value) {
        let Some(id) = text(&input["taskId"]).or_else(|| input["taskId"].as_u64().map(|id| id.to_string())) else {
            return;
        };
        let Some(at) = self.items.iter().position(|kept| kept.id.as_deref() == Some(id.as_str())) else {
            return;
        };
        if let Some(status) = input["status"].as_str() {
            match state_of(status) {
                Some((state, blocked)) => {
                    self.items[at].state = state;
                    self.items[at].blocked = blocked;
                }
                None => {
                    self.items.remove(at);
                    return;
                }
            }
        }
        let item = &mut self.items[at];
        if let Some(title) = text(&input["subject"]) {
            item.title = title;
        }
        if let Some(active) = text(&input["activeForm"]) {
            item.active = Some(active);
        }
        for blocker in input["addBlockedBy"].as_array().into_iter().flatten() {
            if let Some(blocker) = text(blocker).or_else(|| blocker.as_u64().map(|id| id.to_string()))
                && !item.blocked_by.contains(&blocker)
            {
                item.blocked_by.push(blocker);
            }
        }
    }

    /// The list now: each item blocked where it waits on another still open.
    pub fn items(&self) -> Vec<Item> {
        let open = |id: &String| self.items.iter().any(|item| item.id.as_ref() == Some(id) && item.state != State::Done);
        self.items
            .iter()
            .map(|item| {
                let mut item = item.clone();
                item.blocked = item.state != State::Done && (item.blocked || item.blocked_by.iter().any(open));
                item
            })
            .collect()
    }
}

/// One entry of a written list, as any agent words it; none for a cancelled or deleted one.
fn item(entry: &Value) -> Option<Item> {
    let title = ["content", "title", "description", "step", "subject", "text"].iter().find_map(|key| text(&entry[*key]))?;
    let status = ["status", "state"].iter().find_map(|key| entry[*key].as_str()).unwrap_or("pending");
    let (state, blocked) = state_of(status)?;
    Some(Item {
        id: id_of(entry),
        title,
        active: ["activeForm", "active_form", "active"].iter().find_map(|key| text(&entry[*key])),
        state,
        blocked,
        blocked_by: Vec::new(),
    })
}

fn id_of(entry: &Value) -> Option<String> {
    ["id", "taskId"].iter().find_map(|key| text(&entry[*key]).or_else(|| entry[*key].as_u64().map(|id| id.to_string())))
}

/// A status as any agent says it: its state and whether it's blocked; none for one that's gone.
fn state_of(status: &str) -> Option<(State, bool)> {
    let status = status.to_ascii_lowercase().replace(['-', ' '], "_");
    match status.as_str() {
        "in_progress" | "inprogress" | "active" | "running" | "doing" => Some((State::InProgress, false)),
        "completed" | "complete" | "done" | "finished" | "succeeded" => Some((State::Done, false)),
        "cancelled" | "canceled" | "deleted" | "removed" | "skipped" => None,
        "blocked" => Some((State::Pending, true)),
        _ => Some((State::Pending, false)),
    }
}

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::trim).filter(|text| !text.is_empty()).map(str::to_owned)
}

/// The number Claude Code gave a task it made, as its reply says it ("Task #3 created …").
fn created_number(state: &Value) -> Option<String> {
    let reply = match &state["content"] {
        Value::String(reply) => reply.clone(),
        Value::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect::<Vec<_>>().join("\n"),
        _ => state["output"].as_str().unwrap_or_default().to_owned(),
    };
    let after = reply.split_once("Task #")?.1;
    let number: String = after.chars().take_while(char::is_ascii_digit).collect();
    (!number.is_empty()).then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn done(input: Value) -> Value {
        json!({"status": "completed", "input": input})
    }

    fn shown(fold: &Fold) -> Vec<(String, Option<String>, State, bool)> {
        fold.items().into_iter().map(|item| (item.title, item.active, item.state, item.blocked)).collect()
    }

    #[test]
    fn a_list_written_whole_is_the_list() {
        let mut fold = Fold::default();
        assert!(fold.step("todowrite", &done(json!({"todos": [
            {"content": "Read the code", "status": "completed", "activeForm": "Reading the code"},
            {"content": "Run tests", "status": "in_progress", "activeForm": "Running tests"},
            {"content": "Old idea", "status": "cancelled"},
            {"content": "Ship", "status": "pending"},
        ]}))));
        assert_eq!(shown(&fold), vec![
            ("Read the code".into(), Some("Reading the code".into()), State::Done, false),
            ("Run tests".into(), Some("Running tests".into()), State::InProgress, false),
            ("Ship".into(), None, State::Pending, false),
        ]);
        assert!(!fold.step("todowrite", &json!({"status": "error", "input": {"todos": []}})));
        assert!(!fold.step("todoread", &done(json!({}))));
        assert_eq!(fold.items().len(), 3);
    }

    #[test]
    fn a_list_that_doesnt_go_on_from_the_open_one_begins_a_new_one() {
        let write = |todos: Value| done(json!({"todos": todos}));
        let mut fold = Fold::default();
        assert_eq!(fold.take("todowrite", &write(json!([{"content": "A", "status": "in_progress"}, {"content": "B", "status": "pending"}]))), Change::Changed);
        assert_eq!(fold.take("todowrite", &write(json!([{"content": "A", "status": "completed"}, {"content": "B", "status": "in_progress"}]))), Change::Changed, "going on");
        assert_eq!(fold.take("todowrite", &write(json!([{"content": "A", "status": "completed"}, {"content": "B", "status": "completed"}]))), Change::Changed, "done");
        assert_eq!(fold.take("todowrite", &write(json!([{"content": "A", "status": "completed"}, {"content": "B", "status": "completed"}]))), Change::None, "said again");
        assert_eq!(fold.take("todowrite", &write(json!([{"content": "C", "status": "pending"}]))), Change::Began, "after the last was done");
        assert_eq!(fold.take("todowrite", &write(json!([{"content": "D", "status": "pending"}]))), Change::Began, "none of its items again");
        assert_eq!(shown(&fold), vec![("D".into(), None, State::Pending, false)]);
        let mut tasks = Fold::default();
        let made = |subject: &str, n: u32| json!({"status": "completed", "input": {"subject": subject}, "metadata": {"taskId": n.to_string()}});
        assert_eq!(tasks.take("taskcreate", &made("A", 1)), Change::Changed);
        assert_eq!(tasks.take("taskupdate", &done(json!({"taskId": "1", "status": "completed"}))), Change::Changed);
        assert_eq!(tasks.take("taskcreate", &made("B", 2)), Change::Began, "a task made once every task was done");
        assert_eq!(shown(&tasks), vec![("B".into(), None, State::Pending, false)]);
    }

    #[test]
    fn a_blocked_item_is_pending_and_blocked() {
        let mut fold = Fold::default();
        fold.step("kuvo_update_todos", &done(json!({"todos": [{"title": "Wait for review", "status": "blocked"}]})));
        assert_eq!(shown(&fold), vec![("Wait for review".into(), None, State::Pending, true)]);
    }
}
