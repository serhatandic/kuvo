//! What a step is, in the words of the one line under a conversation while its agent works:
//! "Running the tests". From the tool and its input alone, for every agent; an agent's own
//! description of its command is a bonus. No model is asked, and nothing is added to what agents are
//! told.
//!
//! - Always what's being done, never what came of it: the line says nothing of a step that's over.
//! - What a command does is said only where its program, its form and the place of the name in it
//!   are known ([`shell`]'s list), and an agent's description only where it's plain words. Anything
//!   else is "Running a command". A value after an option is never said, a path only by its file, and
//!   of a search only where it looks: never what for.
//! - What's private is what the line shows, so that's what is looked at: a name that isn't plain by
//!   itself is said by its kind ("Reading a file"). Of a command that holds a credential nothing is
//!   shown, neither a name nor the agent's description: only Kuvo's own words for what it does.
//! - Of several commands in one, only what holds for the whole is said.
//! - Two or three words, never cut: what's longer is said by the kind of work.

mod described;
mod names;
mod shell;
#[cfg(test)]
mod tests;

use kuvo_store::own_tools::bare_tool;
use serde_json::Value;

use super::tool_words;
use names::{file, host, list, only_words, plain, searched};
use crate::mask::{holds_credential, sensitive, sensitive_description};

/// The longest words of an agent's own. (Of some 14,600 real ones 61 % fit.)
const LONGEST: usize = 48;
/// The longest line: such words with their verb as it's being done, or a longest name with one.
const WHOLE: usize = 52;

/// What kind of work a step is: what a bot's face does while it's at it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Kind {
    Thinking,
    Reading,
    Searching,
    /// It searches the web.
    Web,
    /// It writes or runs something, or uses a tool nobody knows.
    #[default]
    Working,
    /// The agent does nothing itself until something else is done.
    Waiting,
    /// The model didn't answer.
    Again,
    /// Not work: what it needs of you is a yes.
    Ok,
}

impl Kind {
    /// As a line says it; none for the one every app draws unless it's told another.
    pub(super) fn word(self) -> Option<&'static str> {
        match self {
            Self::Thinking => Some("thinking"),
            Self::Reading => Some("reading"),
            Self::Searching => Some("searching"),
            Self::Web => Some("web"),
            Self::Working => None,
            Self::Waiting => Some("waiting"),
            Self::Again => Some("again"),
            Self::Ok => Some("ok"),
        }
    }

    /// Of what's said to be done.
    fn of(verb: &str, object: &str) -> Self {
        let first = verb.split(' ').next().unwrap_or_default();
        let at = |word: &str| verb.ends_with(word) || verb == first && object.split(' ').next() == Some(word);
        match first {
            "Reading" | "Viewing" | "Reviewing" | "Browsing" | "Comparing" => Self::Reading,
            "Looking" if at("at") || at("over") => Self::Reading,
            "Searching" if object.starts_with("the web") => Self::Web,
            "Looking" | "Searching" | "Finding" | "Listing" | "Scanning" => Self::Searching,
            "Waiting" => Self::Waiting,
            "Thinking" | "Summarising" => Self::Thinking,
            _ => Self::Working,
        }
    }
}

/// A step's words: what it's doing, and to what.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Words {
    /// "Running", "Looking at".
    pub(super) verb: String,
    pub(super) object: String,
    pub(super) kind: Kind,
    /// The fixed words of its kind: all a group chat hears, and what several quick ones are.
    pub(super) work: Work,
}

impl Words {
    pub(super) fn new(verb: impl Into<String>, object: impl Into<String>) -> Self {
        let (verb, object) = (verb.into(), object.into());
        Self { kind: Kind::of(&verb, &object), verb, object, work: Work::default() }
    }

    /// A command nothing more is known of.
    fn command() -> Self {
        Self::new("Running", "a command")
    }

    fn long(&self) -> bool {
        self.verb.chars().count() + 1 + self.object.chars().count() > WHOLE
    }
}

/// Whether a tool stands still until you've done something.
pub(super) fn waits_for_you(name: &str, input: &Value) -> bool {
    matches!(bare_tool(name, input).as_str(), "browser_ask_code" | "browser_ask_user")
}

/// Whether a tool is the agent's plan: thinking, which nothing is said of. (Some agents' call of it
/// stays open for as long as the turn runs.)
pub(super) fn is_plan(name: &str, input: &Value) -> bool {
    matches!(bare_tool(name, input).as_str(), "todowrite" | "todoread" | "update_plan" | "think")
}

/// Only these fixed words can describe a tool in a group. Its name and input stay private.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Work(pub &'static str, pub &'static str);

impl Default for Work {
    /// Of what nothing is known.
    fn default() -> Self {
        Self("Working", "")
    }
}

impl Work {
    fn of(tool: &str) -> Self {
        match tool {
            "read" | "read_file" | "view_image" | "open_image" => Self("Reading", "files"),
            "grep" | "grep_files" | "file_search" | "codesearch" | "glob" | "list" | "ls" | "list_dir" => Self("Searching", "the files"),
            "websearch" | "web_search" | "search_query" => Self("Searching", "the web"),
            "shell" | "bash" | "exec_command" | "shell_command" | "powershell" | "execute" | "exec" | "repl" | "vault_run" => Self("Running", "a command"),
            "edit" | "multiedit" | "patch" | "apply_patch" | "write" => Self("Editing", "files"),
            "webfetch" => Self("Reading", "a web page"),
            _ if tool.starts_with("browser_") => Self("Using", "the browser"),
            "task" | "subagent" | "agent" | "wait" | "wait_agent" => Self("Waiting", "for a subagent"),
            _ => Self::default(),
        }
    }

    pub(super) fn words(self) -> Words {
        Words { work: self, ..Words::new(self.0, self.1) }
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
    // (A command's description has been looked at: without it, what the command does is still known.)
    if words.long()
        || !runs(tool) && ["description", "title"].iter().filter_map(field).any(sensitive_description)
        || ["filePath", "file_path", "path", "notebook_path", "url"].iter().filter_map(field).any(holds_credential)
        || sensitive(name) || sensitive(&words.object)
    {
        words = Words { kind: words.kind, ..work.words() };
    }
    words.work = work;
    words
}

/// Whether a tool runs a command.
fn runs(tool: &str) -> bool {
    matches!(tool, "shell" | "bash" | "exec_command" | "shell_command" | "powershell")
}

/// What a service's or the browser's tool does, by the words of its name ("get_issue").
fn does(tool: &str) -> Kind {
    let tool = tool.rsplit("__").next().unwrap_or(tool);
    let spaced: String = tool.chars().flat_map(|c| [c.is_uppercase().then_some(' '), Some(c)]).flatten().collect::<String>().to_lowercase();
    let mut words = spaced.split(|c: char| !c.is_alphanumeric());
    let one = |of: &[&str], word: &str| of.contains(&word);
    if words.clone().any(|word| one(&["search", "find", "query", "lookup"], word)) {
        Kind::Searching
    } else if words.any(|word| one(&["get", "list", "read", "fetch", "view", "show", "navigate", "snapshot", "screenshot", "scroll", "back", "tabs", "tab"], word)) {
        Kind::Reading
    } else {
        Kind::Working
    }
}

fn detail(name: &str, input: &Value, tool: &str) -> Words {
    if let Some(service) = tool_words::service(name, input) {
        return Words { kind: does(name), ..if plain(&service) { Words::new("Using", service) } else { Work::default().words() } };
    }
    let text = |keys: &[&str]| keys.iter().find_map(|key| input[*key].as_str()).map(str::trim).filter(|text| !text.is_empty());
    let path = text(&["filePath", "file_path", "path", "notebook_path"]);
    let named = |fallback: &str| path.and_then(file).unwrap_or_else(|| fallback.to_owned());
    let quoted = |keys: &[&str]| text(keys).filter(|text| text.chars().count() <= LONGEST && only_words(text)).map(|text| format!("“{text}”"));
    let new = |verb: &str, object: &str| Words::new(verb, object);
    match tool {
        _ if runs(tool) => {
            let command = command(&input["command"]).or_else(|| command(&input["cmd"])).unwrap_or_default();
            let held = holds_credential(&command);
            match text(&["description"]).filter(|own| !held && !sensitive_description(own)).and_then(described::words) {
                Some(own) => own,
                None => {
                    let words = shell::words(&command, held).unwrap_or_else(Words::command);
                    let away = input["background"] == true || input["run_in_background"] == true;
                    if away && words.verb == "Running" { Words { verb: "Starting".into(), ..words } } else { words }
                }
            }
        }
        "read" | "read_file" | "view_image" | "open_image" if tool != "read" && tool != "read_file" || path.is_some_and(is_image) => {
            Words::new("Looking at", named("an image"))
        }
        "read" | "read_file" => Words::new("Reading", named("a file")),
        "edit" | "multiedit" | "patch" | "apply_patch" => {
            let files = edited(input);
            if files.is_empty() {
                return Words::new("Editing", named("a file"));
            }
            let object = list(files.iter().filter_map(|path| file(path)), files.len());
            Words::new("Editing", object)
        }
        "write" => Words::new("Writing", named("a file")),
        "grep" | "grep_files" | "file_search" => {
            Words::new("Searching", searched(path, text(&["glob", "include"])))
        }
        "codesearch" => new("Searching", "for code"),
        "glob" | "list" | "ls" | "list_dir" => new("Searching", "the files"),
        "webfetch" => Words::new("Reading", text(&["url"]).and_then(host).unwrap_or_else(|| "a web page".into())),
        "websearch" | "web_search" | "search_query" => new("Searching", "the web"),
        "task" | "subagent" | "agent" | "spawn_agent" => subagent(input),
        "skill" | "skill_read" => match text(&["name", "skill"]).filter(|name| plain(name)) {
            Some(name) => Words::new("Reading", format!("the skill {name}")),
            None => new("Reading", "a skill"),
        },
        "execute" | "exec" | "repl" => new("Running", "a small script"),
        "question" => new("Asking", "a question"),
        "todowrite" | "todoread" | "update_plan" => new("Updating", "its plan"),
        "plan_enter" => new("Starting", "to plan"),
        "plan_exit" => new("Finishing", "its plan"),
        "lsp" | "lints" => new("Checking", "the code"),
        "batch" => new("Using", "several tools at once"),
        "send_message" => {
            let to = text(&["to"]).map(|to| to.trim_start_matches(['@', '&'])).filter(|to| plain(to) && !to.starts_with("ses_"));
            Words::new("Writing", format!("to {}", to.unwrap_or("a session")))
        }
        "read_conversation" => {
            let of = text(&["of"]).map(|of| of.trim_start_matches(['@', '&'])).filter(|of| plain(of) && !of.starts_with("ses_"));
            Words::new("Reading", of.map_or_else(|| "another conversation".into(), |of| format!("{of}’s conversation")))
        }
        "queue_show" | "queue_read" => Words::new("Reading", item(&input["item"]).unwrap_or_else(|| "a Work Queue item".into())),
        "queue_update" => {
            Words::new("Updating", item(&input["item"]).map_or_else(|| "a Work Queue item".into(), |item| format!("Work Queue item {item}")))
        }
        "queue_list" => new("Looking", "through the Work Queue"),
        "queue_add" => new("Adding", "an item to the Work Queue"),
        "browser_navigate" => Words { kind: Kind::Reading, ..Words::new("Opening", text(&["url"]).and_then(host).unwrap_or_else(|| "a page".into())) },
        "list_sessions" => new("Looking", "at its sessions"),
        "start_session" => Words::new("Starting", quoted(&["title"]).unwrap_or_else(|| "a session".into())),
        "schedule_wake_up" => new("Setting", "a reminder"),
        "group_pass" | "group_chat_pass" => new("Passing", "the turn"),
        "group_hand_out" => new("Handing out", "the work"),
        "group_chat_say" => new("Writing", "to the group chat"),
        "group_chat_read" => new("Reading", "the group chat"),
        _ if tool.starts_with("group_chat_") => new("Working", "in the group chat"),
        _ if tool.starts_with("browser_") => {
            let words = tool_words::known(name, tool).map_or_else(|| Work::of(tool).words(), |(did, doing)| split(doing, did));
            Words { kind: does(tool), ..words }
        }
        _ => match tool_words::known(name, tool) {
            Some((did, doing)) => split(doing, did),
            None => Work::default().words(),
        },
    }
}

/// "Looking up tools" and "Looked up tools", as their verbs and what they share.
fn split(doing: &str, did: &str) -> Words {
    let (now, then): (Vec<&str>, Vec<&str>) = (doing.split(' ').collect(), did.split(' ').collect());
    let shared = now.iter().rev().zip(then.iter().rev()).take_while(|(a, b)| a == b).count().min(now.len() - 1).min(then.len() - 1);
    let verb = |words: &[&str]| words[..words.len() - shared].join(" ");
    Words::new(verb(&now), now[now.len() - shared..].join(" "))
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

fn subagent(input: &Value) -> Words {
    let away = input["background"] == true || input["run_in_background"] == true;
    if away { Words::new("Starting", "a subagent") } else { Words::new("Waiting", "for a subagent") }
}

fn item(given: &Value) -> Option<String> {
    let number = given.as_u64().or_else(|| given.as_str()?.trim().trim_start_matches('#').parse().ok())?;
    Some(format!("#{number}"))
}
