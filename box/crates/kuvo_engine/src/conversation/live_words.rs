//! What a step is, in the words of the one line under a conversation while its agent works:
//! "Running the tests", then "Ran the tests". From the tool and its input alone, for every agent; an
//! agent's own description of its command is a bonus. No model is asked, and nothing is added to
//! what agents are told.
//!
//! - Nothing untrue: the past says only that the step ended ("Worked on", never "Fixed"), and what
//!   isn't sure is said vaguely.
//! - No secrets: never a command itself, a value in it, or anything that reads like a key
//!   ([`names`]). What can't be named safely isn't named.

mod described;
mod names;
mod shell;
#[cfg(test)]
mod tests;

use serde_json::Value;

use super::tool_words;
use names::{file, host, list, plain, searched, secret};

/// A step's words: what it's doing, or did, and to what.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Words {
    /// "Running", "Looking for": none where the agent's own words are said as they are.
    pub(super) doing: String,
    pub(super) did: String,
    pub(super) object: String,
    /// The object once it's done, where its own words turn too ("log it and look at both").
    pub(super) object_did: Option<String>,
    /// The files it reads or changes, for counting several such steps as one. Never shown.
    pub(super) files: Vec<String>,
    /// What several of these are called: "files", "images".
    pub(super) many: Option<&'static str>,
    /// A shell command: one that ends badly may only have found nothing.
    pub(super) command: bool,
    /// It gives a subagent its work: whether that was done as the call ended is known only then.
    pub(super) subagent: bool,
}

impl Words {
    fn new(doing: impl Into<String>, did: impl Into<String>, object: impl Into<String>) -> Self {
        Self { doing: doing.into(), did: did.into(), object: object.into(), ..Self::default() }
    }

    fn of(mut self, files: Vec<String>) -> Self {
        if matches!(self.doing.as_str(), "Reading" | "Editing" | "Writing") {
            self.many = Some("files");
        }
        self.files = files;
        self
    }

    /// Its verb and what follows it, under way or `done`.
    pub(super) fn parts(&self, done: bool) -> (&str, &str) {
        match done {
            false => (&self.doing, &self.object),
            true => (&self.did, self.object_did.as_deref().unwrap_or(&self.object)),
        }
    }

    /// Whether its failing says something: a check, a build or a change that didn't work. A search
    /// that found nothing, or a comparison that differs, ended as well as any.
    pub(super) fn can_fail(&self) -> bool {
        !self.command
            || matches!(
                self.doing.as_str(),
                "Testing" | "Building" | "Running" | "Installing" | "Deploying" | "Publishing" | "Pushing" | "Committing" | "Merging" | "Editing" | "Applying"
            )
            || self.doing == "Checking" && self.object == "the code"
    }

    /// Several steps of one kind as one: "Read 4 files".
    pub(super) fn together(steps: &[&Words]) -> Option<Words> {
        let last = *steps.last()?;
        let many = last.many?;
        let mut files: Vec<String> = steps.iter().filter(|step| step.many == last.many && step.doing == last.doing).flat_map(|step| step.files.clone()).collect();
        files.sort_unstable();
        files.dedup();
        (files.len() > 1).then(|| Words { object: format!("{} {many}", files.len()), object_did: None, files, ..last.clone() })
    }
}

/// Whether a tool stands still until you've done something.
pub(super) fn waits_for_you(name: &str, input: &Value) -> bool {
    matches!(tool_words::bare_tool(name, input).as_str(), "browser_ask_code" | "browser_ask_user")
}

/// A step in words, under way or `done` ("Reading pace.rs", "Read pace.rs"): for a group chat's line,
/// which says only the last step of who speaks.
pub fn step_words(name: &str, input: &Value, done: bool) -> String {
    let words = words(name, input);
    let (verb, object) = words.parts(done);
    format!("{verb} {object}").trim().to_owned()
}

/// The words of a step of the tool `name` with `input`.
pub(super) fn words(name: &str, input: &Value) -> Words {
    if let Some((called, arguments)) = kuvo_store::own_tools::called(name, input) {
        return words(&called, &arguments);
    }
    if let Some(service) = tool_words::service(name, input) {
        return if plain(&service) { Words::new("Using", "Used", service) } else { Words::new("Using", "Used", "a tool") };
    }
    let bare = tool_words::bare_tool(name, input);
    let tool = bare.split_once('.').map_or(bare.as_str(), |(_, tool)| tool);
    let text = |keys: &[&str]| keys.iter().find_map(|key| input[*key].as_str()).map(str::trim).filter(|text| !text.is_empty());
    let path = text(&["filePath", "file_path", "path", "notebook_path"]);
    let named = |fallback: &str| path.and_then(file).unwrap_or_else(|| fallback.to_owned());
    let paths = || path.map(str::to_owned).into_iter().collect::<Vec<_>>();
    let quoted = |keys: &[&str]| text(keys).filter(|text| plain_words(text)).map(|text| format!("“{text}”"));
    let new = |doing: &str, did: &str, object: &str| Words::new(doing, did, object);
    match tool {
        "shell" | "bash" | "exec_command" | "shell_command" | "powershell" => {
            let command = command(&input["command"]).or_else(|| command(&input["cmd"])).unwrap_or_default();
            let own = text(&["description"]).and_then(|said| described::words(said, &command));
            Words { command: true, ..own.unwrap_or_else(|| shell::words(&command)) }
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
            let what = text(&["pattern", "query"]).and_then(searched);
            Words::new("Searching", "Searched", what.map_or_else(|| "the files".into(), |what| format!("for {what}")))
        }
        "codesearch" => new("Searching", "Searched", "for code"),
        "glob" | "list" | "ls" | "list_dir" => new("Looking", "Looked", "through the files"),
        "webfetch" => Words::new("Reading", "Read", text(&["url"]).and_then(host).unwrap_or_else(|| "a web page".into())),
        "websearch" | "web_search" | "search_query" => {
            Words::new("Searching", "Searched", quoted(&["query"]).map_or_else(|| "the web".into(), |what| format!("the web for {what}")))
        }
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
    let task = task.map(|task| task.lines().next().unwrap_or_default().trim_end_matches(['.', ':', '…'])).filter(|task| task.chars().count() <= 80 && described::safe(task));
    let away = input["background"] == true || input["run_in_background"] == true;
    let (doing, did) = if away { ("Starting a subagent", "Started a subagent") } else { ("Waiting for a subagent", "A subagent finished") };
    let words = match task {
        Some(task) => Words::new(format!("{doing}:"), format!("{did}:"), task),
        None => Words::new(doing, did, ""),
    };
    Words { subagent: !away, ..words }
}

impl Words {
    /// A subagent's call that came back at once only started it.
    pub(super) fn only_started(mut self) -> Self {
        self.did = self.did.replace("A subagent finished", "Started a subagent");
        self
    }
}

fn item(given: &Value) -> Option<String> {
    let number = given.as_u64().or_else(|| given.as_str()?.trim().trim_start_matches('#').parse().ok())?;
    Some(format!("#{number}"))
}

/// Words a person or an agent typed as words, short enough to show whole.
fn plain_words(text: &str) -> bool {
    text.chars().count() <= 48 && !text.contains(['\n', '\\', '`', '=']) && !text.contains("://") && !secret(text)
}
