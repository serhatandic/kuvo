//! What a step is, in the words of the one line under a conversation while its agent works:
//! "Running the tests", then "Ran the tests". From the tool and its input alone, for every agent; an
//! agent's own description of its command is a bonus. No model is asked, and nothing is added to
//! what agents are told.
//!
//! The line never claims more than Kuvo knows:
//!
//! - What a command does is said only where its program, its form and the place of the name in it
//!   are known ([`shell`]'s list), and an agent's description only where it's plain words. Anything
//!   else is "Running a command". A value after an option is never said, a path only by its file, and
//!   of a search only where it looks: never what for.
//! - Words for something done come only from a step that ended well ([`End`]). One still running in
//!   the background was started, and one that failed keeps the words it had under way.
//! - Of several commands in one, only what holds for the whole is said; of a failure among them, only
//!   that a command failed.

mod described;
mod names;
mod shell;
#[cfg(test)]
mod tests;

use kuvo_store::own_tools::bare_tool;
use serde_json::Value;

use super::tool_words;
use names::{file, host, list, only_words, plain, searched};
use crate::mask::{sensitive, sensitive_description};

/// How a step ended, as far as that's known.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum End {
    /// It did what it's for.
    Did,
    /// It ended, and what came of it isn't known: another command's end stands for it. Whether
    /// that hides nothing anyone would miss: it only looked.
    Ended(bool),
    /// It ended, and not even what of it ran is known.
    Unsure,
    /// It goes on in the background.
    Left,
    Failed,
    /// It never ran, or was stopped: "not allowed", "stopped".
    Not(&'static str),
}

impl End {
    /// Whether the step ended well: what a nod says.
    pub(super) fn well(self) -> bool {
        matches!(self, Self::Did | Self::Ended(true))
    }

    pub(super) fn note(self) -> Option<&'static str> {
        match self {
            Self::Failed => Some("failed"),
            Self::Not(why) => Some(why),
            _ => None,
        }
    }
}

/// What a command's exit code says of it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Exits {
    zero: End,
    /// Exit code 1, where that's an answer and no failure.
    one: Option<End>,
    /// Whether it's one command alone: what failed is what its words name.
    alone: bool,
}

impl Exits {
    /// Of a command that wasn't understood.
    fn unread() -> Self {
        Self { zero: End::Ended(false), one: None, alone: false }
    }
}

/// A step's words: what it's doing, or did, and to what.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Words {
    pub(super) work: Option<Work>,
    /// "Running", "Looking for".
    pub(super) doing: String,
    /// Said only of what ended well.
    pub(super) did: String,
    pub(super) object: String,
    /// Its verb and object where it ended and nobody knows how that went: none where that can't be
    /// said of it.
    ended: Option<(String, String)>,
    /// The files it reads or changes, for counting several such steps as one. Never shown.
    files: Vec<String>,
    /// What several of these are called: "files", "images".
    many: Option<&'static str>,
    /// A command's.
    exits: Option<Exits>,
    /// It gives a subagent its work: whether that was done as the call ended is known only then.
    pub(super) subagent: bool,
}

impl Words {
    pub(super) fn new(doing: impl Into<String>, did: impl Into<String>, object: impl Into<String>) -> Self {
        Self { doing: doing.into(), did: did.into(), object: object.into(), ..Self::default() }
    }

    /// A command nothing more is known of.
    fn command() -> Self {
        Self { ended: Some(("Ran".into(), "a command".into())), ..Self::new("Running", "Ran", "a command") }
    }

    fn of(mut self, files: Vec<String>) -> Self {
        if matches!(self.doing.as_str(), "Reading" | "Editing" | "Writing") {
            self.many = Some("files");
        }
        self.files = files;
        self
    }

    /// Its verb and what follows it, under way or as it ended.
    pub(super) fn parts(&self, end: Option<End>) -> (&str, &str) {
        match end {
            Some(End::Did | End::Left) => (&self.did, &self.object),
            Some(End::Ended(_)) if let Some((verb, object)) = &self.ended => (verb, object),
            Some(End::Ended(_) | End::Unsure) => ("Ran", "a command"),
            None | Some(End::Failed | End::Not(_)) => (&self.doing, &self.object),
        }
    }

    /// How a step with these words ended, as its call's end says (`state`: its `error` and
    /// `metadata`), and its words as they're true then.
    pub(super) fn ends(&mut self, failed: bool, state: &Value) -> End {
        if failed && let Some(why) = tool_words::refusal_or_stop(&state["error"]) {
            return End::Not(why);
        }
        let told = || {
            let said = state["error"].as_str().or_else(|| state["error"]["message"].as_str())?.trim_start().to_ascii_lowercase();
            said.strip_prefix("exit code ")?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
        };
        let exit = ["exit", "exitCode"].iter().find_map(|key| state["metadata"][*key].as_i64()).or_else(|| told().filter(|_| failed));
        let failed = failed || exit.is_some_and(|exit| exit != 0);
        let left = state["metadata"]["status"] == "running";
        let Some(exits) = self.exits else {
            return match (failed, left) {
                (true, _) => End::Failed,
                (_, true) => {
                    self.starts();
                    End::Left
                }
                _ if self.starts_only() => End::Left,
                _ => End::Did,
            };
        };
        match exit {
            _ if !failed && left => {
                self.starts();
                End::Left
            }
            _ if !failed => exits.zero,
            Some(1) if let Some(end) = exits.one => end,
            _ => {
                if !exits.alone {
                    *self = Self { work: self.work, ..Self::command() };
                }
                End::Failed
            }
        }
    }

    /// Its words, once it's known to go on in the background.
    pub(super) fn starts(&mut self) {
        if self.subagent {
            self.did = self.did.replace("A subagent finished", "Started a subagent");
        } else if self.exits.is_some() {
            *self = Self { work: self.work, exits: self.exits, ..Self::new("Starting", "Started", "a command in the background") };
        }
    }

    /// Whether its call only starts something, which goes on after it.
    fn starts_only(&self) -> bool {
        self.did.starts_with("Started a subagent")
    }

    /// Several steps of one kind as one: "Read 4 files".
    pub(super) fn together(steps: &[&Words]) -> Option<Words> {
        let last = *steps.last()?;
        let many = last.many?;
        let mut files: Vec<String> = steps.iter().filter(|step| step.many == last.many && step.doing == last.doing).flat_map(|step| step.files.clone()).collect();
        files.sort_unstable();
        files.dedup();
        let object = format!("{} {many}", files.len());
        (files.len() > 1).then(|| Words { ended: last.ended.as_ref().map(|(verb, _)| (verb.clone(), object.clone())), object, files, ..last.clone() })
    }
}

/// Whether a tool stands still until you've done something.
pub(super) fn waits_for_you(name: &str, input: &Value) -> bool {
    matches!(bare_tool(name, input).as_str(), "browser_ask_code" | "browser_ask_user")
}

/// Whether a tool's call stays open for as long as its turn runs, and each time it's told is all
/// there is to it: an agent's plan.
pub(super) fn is_plan(name: &str, input: &Value) -> bool {
    matches!(bare_tool(name, input).as_str(), "todowrite" | "update_plan")
}

/// Only these fixed words can describe a tool in a group. Its name and input stay private.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Work(pub &'static str, pub &'static str, pub &'static str);

impl Work {
    fn of(tool: &str) -> Self {
        match tool {
            "read" | "read_file" | "view_image" | "open_image" => Self("Reading", "Read", "files"),
            "grep" | "grep_files" | "file_search" | "codesearch" | "glob" | "list" | "ls" | "list_dir"
            | "websearch" | "web_search" | "search_query" => Self("Searching", "Searched", ""),
            "shell" | "bash" | "exec_command" | "shell_command" | "powershell" | "execute" | "exec" | "repl" | "vault_run" => Self("Running", "Ran", "a command"),
            "edit" | "multiedit" | "patch" | "apply_patch" | "write" => Self("Editing", "Edited", "files"),
            "webfetch" => Self("Browsing", "Browsed", ""),
            _ if tool.starts_with("browser_") => Self("Browsing", "Browsed", ""),
            _ => Self("Using", "Used", "a tool"),
        }
    }
}

pub(super) fn words(name: &str, input: &Value) -> Words {
    if let Some((called, arguments)) = kuvo_store::own_tools::called(name, input) {
        return words(&called, &arguments);
    }
    let bare = bare_tool(name, input);
    let tool = bare.split_once('.').map_or(bare.as_str(), |(_, tool)| tool);
    let work = Work::of(tool);
    let mut words = detail(name, input, tool);
    let field = |key: &&str| input[*key].as_str();
    if ["description", "title"].iter().filter_map(field).any(sensitive_description)
        || ["filePath", "file_path", "path", "notebook_path", "url"].iter().filter_map(field).any(sensitive)
        || sensitive(name) || sensitive(&words.object)
    {
        words = if matches!(tool, "task" | "subagent" | "agent" | "spawn_agent") {
            subagent(input, None)
        } else {
            Words { exits: words.exits, ..Words::new(work.0, work.1, work.2) }
        };
    }
    words.work = Some(work);
    words
}

fn detail(name: &str, input: &Value, tool: &str) -> Words {
    if let Some(service) = tool_words::service(name, input) {
        return if plain(&service) { Words::new("Using", "Used", service) } else { Words::new("Using", "Used", "a tool") };
    }
    let text = |keys: &[&str]| keys.iter().find_map(|key| input[*key].as_str()).map(str::trim).filter(|text| !text.is_empty());
    let path = text(&["filePath", "file_path", "path", "notebook_path"]);
    let named = |fallback: &str| path.and_then(file).unwrap_or_else(|| fallback.to_owned());
    let paths = || path.map(str::to_owned).into_iter().collect::<Vec<_>>();
    let quoted = |keys: &[&str]| text(keys).filter(|text| text.chars().count() <= 48 && only_words(text)).map(|text| format!("“{text}”"));
    let new = |doing: &str, did: &str, object: &str| Words::new(doing, did, object);
    match tool {
        "shell" | "bash" | "exec_command" | "shell_command" | "powershell" => {
            let command = command(&input["command"]).or_else(|| command(&input["cmd"])).unwrap_or_default();
            let mut words = match text(&["description"]).and_then(described::words) {
                _ if sensitive(&command) => Words { exits: Some(shell::exits(&command)), ..Words::command() },
                Some(own) => Words { exits: Some(shell::exits(&command)), ..own },
                None => shell::words(&command),
            };
            if input["background"] == true || input["run_in_background"] == true || words.exits.is_some_and(|exits| exits.zero == End::Left) {
                words.exits = Some(Exits { zero: End::Left, one: None, alone: true });
                words.starts();
            }
            words
        }
        "read" | "read_file" | "view_image" | "open_image" if tool != "read" && tool != "read_file" || path.is_some_and(is_image) => {
            Words { many: Some("images"), ..Words::new("Looking at", "Looked at", named("an image")).of(paths()) }
        }
        "read" | "read_file" => Words::new("Reading", "Read", named("a file")).of(paths()),
        "edit" | "multiedit" | "patch" | "apply_patch" => {
            let files = edited(input);
            if files.is_empty() {
                return Words::new("Editing", "Edited", named("a file")).of(paths());
            }
            let object = list(files.iter().filter_map(|path| file(path)), files.len());
            Words::new("Editing", "Edited", object).of(files)
        }
        "write" => Words::new("Writing", "Wrote", named("a file")).of(paths()),
        "grep" | "grep_files" | "file_search" => {
            Words::new("Searching", "Searched", searched(path, text(&["glob", "include"])))
        }
        "codesearch" => new("Searching", "Searched", "for code"),
        "glob" | "list" | "ls" | "list_dir" => new("Looking", "Looked", "through the files"),
        "webfetch" => Words::new("Reading", "Read", text(&["url"]).and_then(host).unwrap_or_else(|| "a web page".into())),
        "websearch" | "web_search" | "search_query" => new("Searching", "Searched", "the web"),
        "task" | "subagent" | "agent" | "spawn_agent" => subagent(input, text(&["description"])),
        "skill" | "skill_read" => match text(&["name", "skill"]).filter(|name| plain(name)) {
            Some(name) => Words::new("Reading", "Read", format!("the skill {name}")),
            None => new("Reading", "Read", "a skill"),
        },
        "execute" | "exec" | "repl" => new("Running", "Ran", "a small script"),
        "question" => new("Asking", "Asked", "a question"),
        "todowrite" | "todoread" | "update_plan" => new("Updating", "Updated", "its plan"),
        "plan_enter" => new("Starting", "Started", "to plan"),
        "plan_exit" => new("Finishing", "Finished", "its plan"),
        "lsp" | "lints" => new("Checking", "Checked", "the code"),
        "batch" => new("Using", "Used", "several tools at once"),
        "send_message" => {
            let to = text(&["to"]).map(|to| to.trim_start_matches(['@', '&'])).filter(|to| plain(to) && !to.starts_with("ses_"));
            Words::new("Writing", "Wrote", format!("to {}", to.unwrap_or("a session")))
        }
        "read_conversation" => {
            let of = text(&["of"]).map(|of| of.trim_start_matches(['@', '&'])).filter(|of| plain(of) && !of.starts_with("ses_"));
            Words::new("Reading", "Read", of.map_or_else(|| "another conversation".into(), |of| format!("{of}’s conversation")))
        }
        "queue_show" | "queue_read" => Words::new("Reading", "Read", item(&input["item"]).unwrap_or_else(|| "a Work Queue item".into())),
        "queue_update" => {
            Words::new("Updating", "Updated", item(&input["item"]).map_or_else(|| "a Work Queue item".into(), |item| format!("Work Queue item {item}")))
        }
        "queue_list" => new("Looking", "Looked", "through the Work Queue"),
        "queue_add" => new("Adding", "Added", "an item to the Work Queue"),
        "browser_navigate" => Words::new("Opening", "Opened", text(&["url"]).and_then(host).unwrap_or_else(|| "a page".into())),
        "list_sessions" => new("Looking", "Looked", "at its sessions"),
        "start_session" => Words::new("Starting", "Started", quoted(&["title"]).unwrap_or_else(|| "a session".into())),
        "schedule_wake_up" => new("Setting", "Set", "a reminder"),
        "group_pass" | "group_chat_pass" => new("Passing", "Passed", "the turn"),
        "group_hand_out" => new("Handing out", "Handed out", "the work"),
        "group_chat_say" => new("Writing", "Wrote", "to the group chat"),
        "group_chat_read" => new("Reading", "Read", "the group chat"),
        _ if tool.starts_with("group_chat_") => new("Working", "Worked", "in the group chat"),
        _ => match tool_words::known(name, tool) {
            Some((did, doing)) => split(doing, did),
            None => new("Using", "Used", "a tool"),
        },
    }
}

/// "Looking up tools" and "Looked up tools", as their verbs and what they share.
fn split(doing: &str, did: &str) -> Words {
    let (now, then): (Vec<&str>, Vec<&str>) = (doing.split(' ').collect(), did.split(' ').collect());
    let shared = now.iter().rev().zip(then.iter().rev()).take_while(|(a, b)| a == b).count().min(now.len() - 1).min(then.len() - 1);
    let verb = |words: &[&str]| words[..words.len() - shared].join(" ");
    Words::new(verb(&now), verb(&then), now[now.len() - shared..].join(" "))
}

/// A command as its text: some agents give its words in a list, their shell first.
fn command(given: &Value) -> Option<String> {
    if let Some(text) = given.as_str() {
        return Some(text.to_owned());
    }
    let words: Vec<&str> = given.as_array()?.iter().filter_map(Value::as_str).collect();
    let within = words.iter().position(|word| matches!(*word, "-c" | "-lc")).and_then(|at| words.get(at + 1));
    Some(within.map_or_else(|| words.join(" "), |command| (*command).to_owned()))
}

fn is_image(path: &str) -> bool {
    let extension = path.rsplit_once('.').map(|(_, extension)| extension.to_ascii_lowercase());
    matches!(extension.as_deref(), Some("png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "heic" | "bmp"))
}

/// The files an edit names: in a list, or in its patch.
fn edited(input: &Value) -> Vec<String> {
    let of = |each: &Value| each.as_str().or_else(|| each["path"].as_str()).or_else(|| each["file"].as_str()).map(str::to_owned);
    let mut files: Vec<String> = input["files"].as_array().into_iter().flatten().filter_map(of).collect();
    if files.is_empty() {
        let patch = ["patchText", "patch", "input"].iter().find_map(|key| input[*key].as_str()).unwrap_or_default();
        files = shell::patched(patch).into_iter().map(str::to_owned).collect();
    }
    files.dedup();
    files
}

fn subagent(input: &Value, task: Option<&str>) -> Words {
    let task = task.map(|task| task.lines().next().unwrap_or_default().trim_end_matches(['.', ':', '…'])).filter(|task| task.chars().count() <= 80 && only_words(task));
    let away = input["background"] == true || input["run_in_background"] == true;
    let (doing, did) = if away { ("Starting a subagent", "Started a subagent") } else { ("Waiting for a subagent", "A subagent finished") };
    let words = match task {
        Some(task) => Words::new(format!("{doing}:"), format!("{did}:"), task),
        None => Words::new(doing, did, ""),
    };
    Words { subagent: !away, ..words }
}

fn item(given: &Value) -> Option<String> {
    let number = given.as_u64().or_else(|| given.as_str()?.trim().trim_start_matches('#').parse().ok())?;
    Some(format!("#{number}"))
}
