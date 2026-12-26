//! Settings › Permissions, for all of a person's computers: how new sessions start, on each that's
//! different too, and what's always the same whatever a session is set to (your own rules, in every
//! computer's `permissions`).

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};

use super::{damaged::{Damaged, Over}, every_account::Standing, everywhere::{NotTold, Telling, and, line, not_told, saved_for}, in_words, titled, untitled};
use crate::approval::{Asks, FIRST, OFFERED, offered};

pub const SECTION: &str = "permissions";
pub const TITLE: &str = "Permissions";
/// The row of how sessions start on every computer; one computer's own is `start:<its key>`.
pub const START: &str = "start";
/// As on the other computers, in a computer's own row.
pub const SAME: &str = "same";
/// The row, and its action, that lets one computer be different (`on-<its key>`, in its menu).
pub const DIFFERENT: &str = "different";
/// The row, and its action, that adds a rule.
pub const ADD: &str = "add";
/// Which rule counts where several are for the same thing (`kuvo_store::agent_rules`).
const ORDER: &str = "Never allow counts before Always ask, and Always ask before Never ask, unless what never asks is only a part of what’s always asked.";
/// The row of those that can't be read.
pub const UNREADABLE: &str = "rules-unreadable";
/// A rule's value that takes it away.
pub const REMOVE: &str = "remove";
/// Of what's asked most (`asked-*`): your own rule lets agents go on, or is taken back.
pub const STOP: &str = "stop";
pub const UNDO: &str = "undo";
/// How much of what's asked most is listed.
const MOST: usize = 5;

#[derive(Clone, Copy, Debug, Default)]
pub struct Computer<'a> {
    pub id: &'a str,
    /// Its title: "This Mac", or the other's name.
    pub name: &'a str,
    pub here: bool,
    /// How sessions start there, where that's its own.
    pub own: Option<&'a str>,
    /// It can't have one of its own: its Kuvo is from before that.
    pub older: bool,
    /// What was chosen for it waits until it's back.
    pub waits: bool,
}

/// A coding agent on any of the computers, and what it asks Kuvo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Agent<'a> {
    pub name: &'a str,
    pub asks: Asks,
}

/// Your own rules as this computer has them.
#[derive(Clone, Copy, Debug)]
pub enum Rules<'a> {
    Are(&'a [Value]),
    /// Why they couldn't be read.
    Unread(&'a str),
}

/// What your own rules come to for what was asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Now {
    /// None is for it: it's asked again.
    Still,
    /// It was stopped here a moment ago, and that can be undone there `until` then (Unix ms).
    Stopped { until: i64 },
    /// One decides it.
    Settled,
}

/// One kind of thing agents asked for this week, on all of the computers together.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    pub action: String,
    /// As a rule names it.
    pub resource: String,
    pub times: u64,
    /// The projects it was asked in, the most first.
    pub projects: Vec<String>,
    /// It was asked in no project too: in a chat, or by a bot.
    pub elsewhere: bool,
    pub now: Now,
}

/// What one of the computers told of its week.
#[derive(Clone, Copy, Debug)]
pub struct Counts<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub standing: Standing<'a>,
    /// It has told it, now or before.
    pub known: bool,
    /// It couldn't be read there.
    pub unread: bool,
}

/// What agents asked this week.
#[derive(Clone, Copy, Debug, Default)]
pub struct Week<'a> {
    pub asked: &'a [Asked],
    /// This one too.
    pub computers: &'a [Counts<'a>],
}

/// One kind of thing an agent wants to do that a rule can be for.
struct Kind {
    action: &'static str,
    /// In the sheet that adds one, with an example.
    title: &'static str,
    example: &'static str,
    /// After "When an agent", and after "which" for one agent and for several.
    line: &'static str,
    one: &'static str,
    many: &'static str,
    /// A rule for all of them.
    every: &'static str,
}

const KINDS: [Kind; 5] = [
    Kind { action: "shell", title: "Run a command", example: "npm test", line: "runs it", one: "runs it", many: "run it", every: "Every command" },
    Kind { action: "edit", title: "Change files", example: "*.lock", line: "changes it", one: "changes it", many: "change it", every: "Every file" },
    Kind { action: "read", title: "Read files", example: "*.pem", line: "reads it", one: "reads it", many: "read it", every: "Every file" },
    Kind { action: "webfetch", title: "Open a website", example: "example.com", line: "opens it", one: "opens it", many: "open it", every: "Every website" },
    Kind { action: "external_directory", title: "Work in a folder", example: "~/Documents", line: "works there", one: "works there", many: "work there", every: "Every folder outside the project" },
];
/// Kinds only a rule from before this page can be for.
const EARLIER: [Kind; 3] = [
    Kind { action: "websearch", title: "", example: "", line: "searches the web", one: "searches", many: "search", every: "Every web search" },
    Kind { action: "subagent", title: "", example: "", line: "hands work to it", one: "does it", many: "do it", every: "Every subagent" },
    Kind { action: "skill", title: "", example: "", line: "uses it", one: "uses it", many: "use it", every: "Every skill" },
];

/// What a rule comes to, in the menu's order.
pub const EFFECTS: [(&str, &str); 3] = [("allow", "Never ask"), ("ask", "Always ask"), ("deny", "Never allow")];

fn kind(action: &str) -> Option<&'static Kind> {
    KINDS.iter().chain(&EARLIER).find(|kind| kind.action == action)
}

fn everything(resource: &str) -> bool {
    !resource.is_empty() && resource.bytes().all(|each| each == b'*')
}

/// Whether `rule` is one of this page's: a skill turned off is told on the page of skills, and one
/// that can't be read in a row of its own (`unreadable`).
fn is_shown(rule: &Value) -> bool {
    is_readable(rule) && (rule["action"] != "skill" || rule["resource"].as_str().is_some_and(everything))
}

/// Whether a rule, as it's kept, says what it's for and what it does. A newer Kuvo, or an old
/// settings file, can leave one that doesn't.
pub fn is_readable(rule: &Value) -> bool {
    ["action", "resource", "effect"].iter().all(|name| rule[*name].as_str().is_some_and(|said| !said.is_empty()))
}

/// A rule's row, from what it's for.
pub fn rule_id(action: &str, resource: &str) -> String {
    row_id("rule", action, resource)
}

/// The row of something asked for.
pub fn asked_id(action: &str, resource: &str) -> String {
    row_id("asked", action, resource)
}

fn row_id(of: &str, action: &str, resource: &str) -> String {
    format!("{of}-{}", URL_SAFE_NO_PAD.encode(format!("{action} {resource}")))
}

/// What the row `id` is a rule for: its action and its resource.
pub fn rule_of(id: &str) -> Option<(String, String)> {
    named(id.strip_prefix("rule-")?)
}

/// What was asked for in the row `id`: its action, and the resource a rule for it has.
pub fn asked_of(id: &str) -> Option<(String, String)> {
    named(id.strip_prefix("asked-")?)
}

fn named(id: &str) -> Option<(String, String)> {
    let bytes = URL_SAFE_NO_PAD.decode(id).ok()?;
    let (action, resource) = std::str::from_utf8(&bytes).ok()?.split_once(' ')?;
    Some((action.to_owned(), resource.to_owned()))
}

/// What the rule for `action` and `resource` comes to in `rules`: there twice, the strictest counts.
pub fn effect<'a>(rules: &'a [Value], action: &str, resource: &str) -> Option<&'a str> {
    let said = rules.iter().filter(|rule| is_shown(rule) && rule["action"] == action && rule["resource"] == resource).filter_map(|rule| rule["effect"].as_str());
    said.max_by_key(|effect| match *effect { "allow" => 0, "ask" => 1, _ => 2 })
}

/// `rules` with the one for `action` and `resource` coming to `effect`; none: without it.
pub fn with(rules: &[Value], action: &str, resource: &str, effect: Option<&str>) -> Vec<Value> {
    let is = |rule: &Value| is_shown(rule) && rule["action"] == action && rule["resource"] == resource;
    let mut changed = Vec::with_capacity(rules.len() + 1);
    let mut left = effect.map(|effect| json!({ "action": action, "resource": resource, "effect": effect }));
    for rule in rules {
        if !is(rule) {
            changed.push(rule.clone());
        // (Where it was, so nothing on the page moves.)
        } else if let Some(rule) = left.take() {
            changed.push(rule);
        }
    }
    changed.extend(left);
    changed
}

/// What's typed in the sheet as a rule keeps it, or why it can't be one. A command is it with
/// whatever comes after it.
pub fn typed(action: &str, given: &str) -> Result<String, &'static str> {
    let given = given.trim();
    if given.is_empty() {
        return Err("Say which.");
    }
    if given.chars().any(char::is_control) {
        return Err("Give it on one line.");
    }
    Ok(if action == "shell" && !given.ends_with('*') { format!("{given} *") } else { given.to_owned() })
}

/// A rule's resource as it's typed.
fn shown<'a>(action: &str, resource: &'a str) -> &'a str {
    if action == "shell" { resource.strip_suffix(" *").unwrap_or(resource) } else { resource }
}

/// Commands that change nothing, which several agents run unasked.
const LOOKS: [&str; 24] = [
    "cat", "cd", "cut", "echo", "find", "git branch", "git diff", "git log", "git show", "git status", "grep", "head", "id", "ls", "nl", "pwd", "rg", "stat", "tail", "tr", "uname", "uniq", "wc", "which",
];

fn starts(command: &str, with: &str) -> bool {
    command.strip_prefix(with).is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
}

/// Which agents a rule can't hold, in a sentence; none where it holds for each of `agents` (none:
/// which there are couldn't be read).
fn holds_not(kind: &Kind, resource: &str, agents: Option<&[Agent]>) -> Option<String> {
    let Some(agents) = agents else { return Some("Not every agent asks Kuvo first.".into()) };
    let command = shown(kind.action, resource);
    let looks = LOOKS.iter().any(|look| starts(command, look));
    let wide = everything(resource) || LOOKS.iter().any(|look| starts(look, command));
    let named = |which: &dyn Fn(&Asks) -> bool| agents.iter().filter(|agent| which(&agent.asks)).map(|agent| agent.name).collect::<Vec<_>>();
    // Held to only a part of it: what looks goes ahead unasked.
    let (part, partly) = match kind.action {
        "shell" => ("commands that only look", named(&|asks| asks.asks("shell") && !asks.looks && wide && !looks)),
        "external_directory" => ("it reads there", named(&|asks| !asks.asks("external_directory") && asks.asks("edit"))),
        _ => ("", Vec::new()),
    };
    let unasked = named(&|asks| match kind.action {
        "shell" => !asks.asks("shell") || looks && !asks.looks,
        "external_directory" => !asks.asks("external_directory") && !asks.asks("edit"),
        action => !asks.asks(action),
    });
    let mut said = Vec::new();
    if !unasked.is_empty() {
        said.push(format!("Doesn’t hold for {}, which {} without asking Kuvo.", and(&unasked), if unasked.len() == 1 { kind.one } else { kind.many }));
    }
    if !partly.is_empty() {
        let several = partly.len() > 1;
        let part = if several && part.starts_with("it ") { "they read there" } else { part };
        said.push(format!("{} {} ask before {part}.", and(&partly), if several { "don’t" } else { "doesn’t" }));
    }
    (!said.is_empty()).then(|| said.join(" "))
}

/// The modes a session can start in; Full Access is asked first, for `whose` sessions.
fn modes(whose: &str, there: &str) -> Vec<Value> {
    OFFERED.iter().map(|mode| {
        let mut choice = json!({ "id": mode.approval, "title": mode.title, "line": mode.detail });
        if mode.approval == "fullAccess" {
            choice["confirm"] = json!({
                "title": format!("Let new sessions{whose} do anything?"),
                "body": format!("Agents{there} won’t ask before they change files or run commands. What you never allow, or always want to be asked, stays that way."),
                "button": "Start in Full Access",
            });
        }
        choice
    }).collect()
}

/// The approvals' card, where they can't be read on the computer called `computer` in a sentence.
/// (Sessions start in the first mode then, and Full Access isn't allowed.)
pub fn damaged<'a>(computer: &str, file: &'a str, opens: Option<String>, over: Option<Over>) -> Damaged<'a> {
    let until = if over.is_some() { "They start in Ask First until you start over." } else { "They start in Ask First until the file is put right." };
    Damaged { id: "start-unread", title: format!("How new sessions start on {computer} can’t be read"), until, file, opens, over: over.map(|over| over.button(computer)) }
}

/// How sessions start on every computer (`mode`), and on those that are different.
fn start(computers: &[Computer], mode: Result<&str, Value>) -> Value {
    let alone = computers.len() < 2;
    let mode = match mode {
        Ok(mode) => mode,
        Err(card) => return card,
    };
    let (whose, there) = if alone { ("", "") } else { (" on all your computers", " there") };
    let mut rows = vec![json!({ "id": START, "title": "New sessions start in", "kind": "choice", "look": "rows", "can": true,
        "value": offered(mode).map_or(FIRST, |mode| mode.approval), "choices": modes(whose, there) })];
    if alone {
        return titled(START, "New Sessions Start In", rows);
    }
    let mut others = Vec::new();
    for computer in computers {
        let name = in_words(computer.name);
        let Some(own) = computer.own else {
            if !computer.older {
                others.push(json!({ "id": format!("on-{}", computer.id), "title": computer.name }));
            }
            continue;
        };
        let mut choices = modes(&format!(" on {name}"), " there");
        for choice in &mut choices {
            choice.as_object_mut().expect("a choice").remove("line");
        }
        choices.push(json!({ "id": SAME, "title": "Same as the Others", "divider": true }));
        let mut row = json!({ "id": format!("{START}:{}", computer.id), "title": format!("On {name}"), "kind": "choice", "icon": "computer", "plainIcon": true, "can": true,
            "value": offered(own).map_or(FIRST, |mode| mode.approval), "choices": choices });
        if computer.waits {
            saved_for(&mut row, &name);
        }
        rows.push(row);
    }
    if !others.is_empty() {
        let title = "Different on One Computer…";
        rows.push(json!({ "id": DIFFERENT, "title": title, "kind": "actions", "value": { "layout": "add" },
            "actions": [{ "id": DIFFERENT, "title": "Choose…", "menu": others }] }));
    }
    titled(START, "New Sessions Start In", rows)
}

/// What an ask for all of a kind is called (`*`); none: a kind this page doesn't list so.
fn asked_title(each: &Asked) -> Option<(&str, bool)> {
    match (each.action.as_str(), everything(&each.resource)) {
        ("edit", true) => Some(("Change files", false)),
        ("websearch", true) => Some(("Search the web", false)),
        ("shell" | "read" | "webfetch" | "external_directory", false) => Some((shown(&each.action, &each.resource), true)),
        _ => None,
    }
}

/// How often it was asked, and where.
fn asked_line(each: &Asked) -> String {
    let times = if each.times == 1 { "once".to_owned() } else { format!("{} times", each.times) };
    let does = match each.action.as_str() {
        "read" => Some("read it"),
        "webfetch" => Some("open it"),
        "external_directory" => Some("work there"),
        _ => None,
    };
    let mut line = match does {
        Some(does) => format!("Asked to {does} {times}"),
        None if each.times == 1 => "Once".to_owned(),
        None => times,
    };
    let projects: Vec<&str> = each.projects.iter().map(String::as_str).collect();
    let within = match projects[..] {
        [] => return line,
        [first, second, _, ..] => format!("{first}, {second} and {} more", projects.len() - 2),
        _ if each.elsewhere => format!("{} and outside a project", projects.join(", ")),
        _ => and(&projects),
    };
    line.push_str(", in ");
    line.push_str(&within);
    line
}

/// What agents asked most this week, and hasn't one of your rules yet: with none, a line under the
/// heading, once every computer that can has told.
fn asked(week: &Week) -> Vec<Value> {
    const TITLE: &str = "Asked Most This Week";
    let mut all: Vec<(&Asked, (&str, bool))> = week.asked.iter().filter(|each| each.times > 0 || matches!(each.now, Now::Stopped { .. })).filter_map(|each| Some((each, asked_title(each)?))).collect();
    all.sort_by(|(one, _), (other, _)| other.times.cmp(&one.times).then_with(|| (&one.action, &one.resource).cmp(&(&other.action, &other.resource))));
    let rows: Vec<Value> = all.iter().filter(|(each, _)| each.now != Now::Settled).take(MOST).map(|(each, (title, mono))| {
        let until = if let Now::Stopped { until } = each.now { Some(until) } else { None };
        let (action, words) = if until.is_some() { (UNDO, "Undo") } else { (STOP, "Stop Asking") };
        let mut row = json!({ "id": asked_id(&each.action, &each.resource), "title": title, "kind": "actions", "actions": [{ "id": action, "title": words }],
            "line": if until.is_some() { "Never asks now.".to_owned() } else { asked_line(each) } });
        if *mono {
            row["mono"] = true.into();
        }
        if let Some(until) = until {
            row["state"] = "done".into();
            row["wordsChangeAt"] = until.into();
        }
        row
    }).collect();
    let told: Vec<Telling> = week.computers.iter().map(|each| Telling { id: each.id, name: each.name, standing: each.standing, known: each.known }).collect();
    let mut lines = not_told(&told, &NotTold { unknown: ["What was asked there isn’t known yet."; 2], shows: ["counts", "count"] });
    let unread: Vec<String> = week.computers.iter().filter(|each| each.unread).map(|each| in_words(each.name)).collect();
    if !unread.is_empty() {
        lines.push(line("asked-unread".into(), format!("What agents asked on {} couldn’t be read.", and(&unread.iter().map(String::as_str).collect::<Vec<_>>()))));
    }
    let mut group = titled("asked", TITLE, rows);
    if group["rows"].as_array().is_some_and(Vec::is_empty) {
        // (Nothing is only said to be nothing once every computer that can has told.)
        let certain = unread.is_empty() && !week.computers.iter().any(|each| each.standing == Standing::Checking);
        group["note"] = if !certain { lines.remove(0)["title"].take() } else if all.is_empty() { "Nothing so far. What agents ask you most will be here.".into() } else { "What agents asked is all settled below.".into() };
    }
    let mut groups = vec![group];
    if !lines.is_empty() {
        groups.push(untitled("asked-on", lines));
    }
    groups
}

fn rule(rule: &Value, effect: &str, agents: Option<&[Agent]>) -> Value {
    let (action, resource) = (rule["action"].as_str().unwrap_or_default(), rule["resource"].as_str().unwrap_or_default());
    let kind = kind(action);
    let mut choices = EFFECTS.map(|(id, title)| json!({ "id": id, "title": title })).to_vec();
    if !EFFECTS.iter().any(|(id, _)| *id == effect) {
        choices.push(json!({ "id": effect, "title": "Set by a newer Kuvo" }));
    }
    choices.push(json!({ "id": REMOVE, "title": "Remove", "divider": true }));
    let every = everything(resource);
    let line = kind.map_or("asks for it", |kind| kind.line);
    let not = kind.filter(|_| effect != "allow").and_then(|kind| holds_not(kind, resource, agents));
    let mut row = json!({ "id": rule_id(action, resource), "kind": "choice", "can": true, "value": effect, "choices": choices,
        "title": if every { kind.map_or("Everything", |kind| kind.every) } else { shown(action, resource) },
        "line": not.map_or_else(|| format!("When an agent {line}"), |not| format!("When an agent {line}. {not}")) });
    if !every {
        row["mono"] = true.into();
    }
    row
}

fn add() -> Value {
    let mut fields = vec![json!({ "id": "does", "title": "When an agent wants to", "kind": "choice", "value": KINDS[0].action,
        "choices": KINDS.each_ref().map(|kind| json!({ "id": kind.action, "title": kind.title })) })];
    fields.extend(KINDS.iter().map(|kind| json!({ "id": format!("which-{}", kind.action), "title": "Which", "kind": "text", "value": "", "mono": true,
        "placeholder": kind.example, "line": "* stands for anything.", "shown": { "field": "does", "is": [kind.action] } })));
    fields.push(json!({ "id": "effect", "title": "It should", "kind": "choice", "look": "rows", "value": EFFECTS[0].0,
        "choices": EFFECTS.map(|(id, title)| json!({ "id": id, "title": title })) }));
    json!({ "id": ADD, "title": "Add a Command, File or Website…", "kind": "actions", "value": { "layout": "add" },
        "actions": [{ "id": ADD, "title": "Add…", "form": { "title": "Always the same, in every session", "submit": "Add", "fields": fields } }] })
}

/// Says that `count` of your rules can't be read; `none`: not one can. (What tells a newer Kuvo's from
/// a broken one isn't kept.) `alone`: there are no other computers.
fn unreadable(count: usize, none: bool, alone: bool) -> Value {
    let one = count == 1;
    let (title, it, holds) = if one { ("One of your rules can’t be read".to_owned(), "it", "it holds") } else { (format!("{count} of your rules can’t be read"), "them", "they hold") };
    let until = match (none, one) {
        (true, _) => "Open sessions keep the rules they have, and new ones ask.",
        (_, true) => "You’re asked about what it may be for.",
        _ => "You’re asked about what they may be for.",
    };
    let everywhere = if alone { String::new() } else { format!("This removes {it} from all your computers. ") };
    let confirm = json!({ "title": if one { "Remove the rule that can’t be read?" } else { "Remove the rules that can’t be read?" },
        "body": format!("{everywhere}If a newer Kuvo made {it}, update this computer instead, and {holds} here too."), "button": "Remove" });
    json!({ "id": UNREADABLE, "title": title, "line": format!("{until} If a newer Kuvo made {it}, update this computer."), "kind": "actions", "tone": "warning",
        "actions": [{ "id": REMOVE, "title": "Remove…", "confirm": confirm }] })
}

fn rules(rules: Rules, agents: Option<&[Agent]>, alone: bool) -> Value {
    let mut note = None;
    let rows = match rules {
        Rules::Unread(why) => vec![json!({ "id": "rules-unread", "title": "What’s always the same couldn’t be read", "line": why, "kind": "status", "tone": "warning" })],
        Rules::Are(all) => {
            let odd = all.iter().filter(|rule| !is_readable(rule)).count();
            let mut rows: Vec<Value> = (odd > 0).then(|| unreadable(odd, odd == all.len(), alone)).into_iter().collect();
            for each in all.iter().filter(|rule| is_shown(rule)) {
                let (action, resource) = (each["action"].as_str().unwrap_or_default(), each["resource"].as_str().unwrap_or_default());
                if !rows.iter().any(|row| row["id"] == rule_id(action, resource).as_str()) && let Some(effect) = effect(all, action, resource) {
                    rows.push(rule(each, effect, agents));
                }
            }
            rows.push(add());
            note = Some(ORDER);
            rows
        }
    };
    let mut group = titled("rules", "Always the Same, in Every Session", rows);
    if let Some(note) = note {
        group["note"] = note.into();
    }
    group
}

/// The page. `mode`: how sessions start on every computer, or the card in its place (`damaged`).
/// `agents`: those set up on any of the computers; none where that couldn't be read.
pub fn page(computers: &[Computer], mode: Result<&str, Value>, own: Rules, agents: Option<&[Agent]>, week: &Week) -> Value {
    let mut groups = vec![start(computers, mode)];
    // (What has no rule yet can't be said while the rules can't be read.)
    if matches!(own, Rules::Are(_)) {
        groups.extend(asked(week));
    }
    groups.push(rules(own, agents, computers.len() < 2));
    super::page(SECTION, TITLE, groups)
}

/// Says of each of `rules` that it holds only on this computer, called `title`: there's no room for it
/// on the others.
pub fn holds_only_here(page: &mut Value, rules: &[Value], title: &str) {
    let ids: std::collections::BTreeSet<_> = rules.iter().filter(|rule| is_shown(rule)).map(|rule| rule_id(rule["action"].as_str().unwrap_or_default(), rule["resource"].as_str().unwrap_or_default())).collect();
    let title = super::in_words(title);
    for row in super::rows_mut(page).filter(|row| row["id"].as_str().is_some_and(|id| ids.contains(id))) {
        row["said"] = json!({ "words": format!("Only on {title}: your other computers have no room for more rules.") });
    }
}

/// What an agent may do on this page by itself (`marks`): each gives agents more power, or less.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::asks(START, None),
    super::marks::asks("start:*", None),
    super::marks::asks(DIFFERENT, Some("on-*")),
    super::marks::asks("asked-*", Some(STOP)),
    super::marks::asks("asked-*", Some(UNDO)),
    super::marks::asks("rule-*", None),
    super::marks::asks(UNREADABLE, Some(REMOVE)),
    super::marks::asks(ADD, Some(ADD)),
];

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: Agent = Agent { name: "Claude Code", asks: Asks::EVERYTHING };
    const CODEX: Agent = Agent { name: "Codex", asks: Asks { before: &["shell", "edit"], looks: false } };
    const GROK_BUILD: Agent = Agent { name: "Grok Build", asks: Asks::NOTHING };
    const ANTIGRAVITY: Agent = Agent { name: "Antigravity", asks: Asks { before: &["shell", "edit", "webfetch"], looks: false } };

    fn of(action: &str, resource: &str, effect: &str) -> Value {
        json!({ "action": action, "resource": resource, "effect": effect })
    }

    fn rows(page: &Value, group: usize) -> Vec<Value> {
        page["groups"][group]["rows"].as_array().unwrap().clone()
    }

    fn lines(all: &[Value], agents: &[Agent]) -> Vec<(String, String)> {
        let page = page(&[], Ok("askFirst"), Rules::Are(all), Some(agents), &Week::default());
        let mut rows = rows(&page, 2);
        assert_eq!(rows.pop().unwrap()["id"], ADD);
        rows.iter().filter(|row| row["id"] != UNREADABLE).map(|row| (row["title"].as_str().unwrap().to_owned(), row["line"].as_str().unwrap().to_owned())).collect()
    }

    fn says(title: &str, line: &str) -> (String, String) {
        (title.to_owned(), line.to_owned())
    }

    #[test]
    fn one_computer_has_only_the_modes_and_full_access_is_asked_first() {
        let alone = [Computer { id: "here", name: "This Mac", here: true, ..Computer::default() }];
        let page = page(&alone, Ok("acceptEdits"), Rules::Are(&[]), Some(&[]), &Week::default());
        let rows = rows(&page, 0);
        assert_eq!(rows.len(), 1);
        assert_eq!((&rows[0]["value"], &rows[0]["look"]), (&json!("acceptEdits"), &json!("rows")));
        let asked: Vec<_> = rows[0]["choices"].as_array().unwrap().iter().map(|choice| choice["confirm"]["title"].as_str()).collect();
        assert_eq!(asked, [None, None, Some("Let new sessions do anything?")]);
    }

    #[test]
    fn a_computer_that_starts_them_differently_has_a_row_and_the_rest_can_be_given_one() {
        let computers = [
            Computer { id: "here", name: "This Mac", here: true, ..Computer::default() },
            Computer { id: "mini", name: "studio-mini", own: Some("fullAccess"), waits: true, ..Computer::default() },
            Computer { id: "old", name: "old-mini", older: true, ..Computer::default() },
        ];
        let page = page(&computers, Ok("askFirst"), Rules::Are(&[]), Some(&[]), &Week::default());
        let rows = rows(&page, 0);
        assert_eq!(rows.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), [START, "start:mini", DIFFERENT]);
        assert_eq!(rows[0]["choices"][2]["confirm"]["title"], "Let new sessions on all your computers do anything?");
        assert_eq!((&rows[1]["title"], &rows[1]["value"], &rows[1]["choices"][3]["id"]), (&json!("On studio-mini"), &json!("fullAccess"), &json!(SAME)));
        assert_eq!(rows[1]["choices"][2]["confirm"]["title"], "Let new sessions on studio-mini do anything?");
        assert_eq!(rows[1]["said"]["words"], "Saved. It counts once studio-mini is back.");
        assert_eq!(rows[2]["actions"][0]["menu"], json!([{ "id": "on-here", "title": "This Mac" }]));
        let every = [Computer { own: Some("askFirst"), ..computers[0] }, computers[1]];
        assert!(!super::page(&every, Ok("askFirst"), Rules::Are(&[]), Some(&[]), &Week::default()).to_string().contains(DIFFERENT), "none is left");
    }

    #[test]
    fn a_rule_says_which_of_your_agents_it_cant_hold_by_what_each_asks() {
        let rules = [of("shell", "git push *", "ask"), of("read", "*.pem", "deny"), of("shell", "npm test *", "allow"), of("shell", "git status *", "ask"), of("shell", "git *", "ask"), of("shell", "*", "ask"), of("webfetch", "example.com", "deny"), of("external_directory", "~/Documents", "deny")];
        assert_eq!(lines(&rules[..3], &[CLAUDE, CODEX, GROK_BUILD, ANTIGRAVITY]), [
            says("git push", "When an agent runs it. Doesn’t hold for Grok Build, which runs it without asking Kuvo."),
            says("*.pem", "When an agent reads it. Doesn’t hold for Codex, Grok Build and Antigravity, which read it without asking Kuvo."),
            says("npm test", "When an agent runs it"),
        ]);
        assert_eq!(lines(&rules[3..], &[CLAUDE, CODEX]), [
            says("git status", "When an agent runs it. Doesn’t hold for Codex, which runs it without asking Kuvo."),
            says("git", "When an agent runs it. Codex doesn’t ask before commands that only look."),
            says("Every command", "When an agent runs it. Codex doesn’t ask before commands that only look."),
            says("example.com", "When an agent opens it. Doesn’t hold for Codex, which opens it without asking Kuvo."),
            says("~/Documents", "When an agent works there. Codex doesn’t ask before it reads there."),
        ]);
        assert_eq!(lines(&rules[6..], &[CODEX, GROK_BUILD, ANTIGRAVITY]), [
            says("example.com", "When an agent opens it. Doesn’t hold for Codex and Grok Build, which open it without asking Kuvo."),
            says("~/Documents", "When an agent works there. Doesn’t hold for Grok Build, which works there without asking Kuvo. Codex and Antigravity don’t ask before they read there."),
        ]);
        assert!(lines(&rules, &[CLAUDE]).iter().all(|(_, line)| !line.contains("Kuvo")), "one that asks everything is held to each");
        let unread = page(&[], Ok("askFirst"), Rules::Are(&[of("read", "*.pem", "deny"), of("shell", "make *", "allow")]), None, &Week::default());
        assert_eq!(rows(&unread, 2)[0]["line"], "When an agent reads it. Not every agent asks Kuvo first.", "which there are couldn't be read");
        assert_eq!(rows(&unread, 2)[1]["line"], "When an agent runs it");
    }

    #[test]
    fn rules_from_before_are_kept_and_what_the_page_of_skills_tells_isnt_here() {
        let rules = [of("edit", "*", "ask"), of("websearch", "*", "deny"), of("skill", "release", "deny"), of("shell", "make *", "allow"), of("shell", "make *", "deny"), json!({ "action": "read" })];
        assert_eq!(lines(&rules, &[]), [says("Every file", "When an agent changes it"), says("Every web search", "When an agent searches the web"), says("make", "When an agent runs it")]);
        assert_eq!(effect(&rules, "shell", "make *"), Some("deny"), "the last one counts");
        let changed = with(&rules, "shell", "make *", Some("ask"));
        assert_eq!(changed, [rules[0].clone(), rules[1].clone(), rules[2].clone(), of("shell", "make *", "ask"), rules[5].clone()], "where it was, once");
        assert_eq!(with(&changed, "shell", "make *", None).len(), 4);
        assert_eq!(with(&[], "read", "*.pem", Some("deny")), [of("read", "*.pem", "deny")]);
    }

    #[test]
    fn a_rule_that_cant_be_read_is_said_above_the_others_which_are_listed_and_changed_as_ever() {
        let rules = [of("shell", "make *", "allow"), of("shell", "rm *", ""), json!({ "action": "read", "effect": "deny" })];
        assert_eq!(lines(&rules, &[]), [says("make", "When an agent runs it")]);
        assert_eq!(with(&rules, "shell", "make *", None), rules[1..], "it's kept as it is");
        let two = ["This Mac", "devbox"].map(|name| Computer { id: name, name, ..Computer::default() });
        let said = |computers: &[Computer], all: &[Value]| rows(&page(computers, Ok("askFirst"), Rules::Are(all), Some(&[]), &Week::default()), 2);
        let all = said(&two, &rules);
        assert_eq!((&all[0]["title"], &all[0]["tone"], all.len()), (&json!("2 of your rules can’t be read"), &json!("warning"), 3));
        assert_eq!(all[0]["line"], "You’re asked about what they may be for. If a newer Kuvo made them, update this computer.");
        assert_eq!(all[0]["actions"][0]["confirm"]["body"], "This removes them from all your computers. If a newer Kuvo made them, update this computer instead, and they hold here too.");
        let one = said(&[], &rules[1..2]);
        assert_eq!((&one[0]["title"], &one[0]["line"]), (&json!("One of your rules can’t be read"), &json!("Open sessions keep the rules they have, and new ones ask. If a newer Kuvo made it, update this computer.")));
        assert_eq!(one[0]["actions"][0]["confirm"]["body"], "If a newer Kuvo made it, update this computer instead, and it holds here too.");
        assert!(said(&two, &rules[..1]).iter().all(|row| row["id"] != UNREADABLE));
    }

    #[test]
    fn a_row_names_its_rule_and_a_command_counts_with_whatever_follows_it() {
        for (action, resource) in [("shell", "git push *"), ("read", "~/My Keys/*.pem"), ("webfetch", "https://example.com/ä")] {
            assert_eq!(rule_of(&rule_id(action, resource)), Some((action.to_owned(), resource.to_owned())));
        }
        assert_eq!((rule_of("rule-%"), rule_of("start")), (None, None));
        assert_eq!(typed("shell", " npm test "), Ok("npm test *".to_owned()));
        assert_eq!(typed("shell", "*--force*"), Ok("*--force*".to_owned()));
        assert_eq!(typed("read", "*.pem"), Ok("*.pem".to_owned()));
        assert!(typed("shell", "  ").is_err() && typed("read", "a\nb").is_err());
    }

    #[test]
    fn what_couldnt_be_read_is_said_and_offers_nothing() {
        let card = || super::super::damaged::card(&damaged("this Mac", "~/.kuvo-code/box/approval.json", None, None));
        let unread = page(&[], Err(card()), Rules::Unread("It didn’t answer."), None, &Week::default());
        assert_eq!((rows(&unread, 0).len(), rows(&unread, 1).len()), (1, 1));
        assert!(!unread.to_string().contains(ADD_BUTTON) && !unread.to_string().contains("choices"));
        // One of its two files damaged: said for what's in it, and the rest goes on.
        let page = page(&[], Err(card()), Rules::Are(&[]), None, &Week::default());
        assert_eq!(rows(&page, 0)[0]["line"], "They start in Ask First until the file is put right. It’s ~/.kuvo-code/box/approval.json.");
        assert!(page.to_string().contains(ADD_BUTTON));
    }

    fn asked(action: &str, resource: &str, times: u64, projects: &[&str], now: Now) -> Asked {
        Asked { action: action.into(), resource: resource.into(), times, projects: projects.iter().map(|each| (*each).to_owned()).collect(), elsewhere: false, now }
    }

    fn counts<'a>(name: &'a str, standing: Standing<'a>, known: bool) -> Counts<'a> {
        Counts { id: name, name, standing, known, unread: false }
    }

    /// The groups between how sessions start and your rules.
    fn week(asked: &[Asked], computers: &[Counts]) -> Vec<Value> {
        let page = page(&[], Ok("askFirst"), Rules::Are(&[]), Some(&[]), &Week { asked, computers });
        let groups = page["groups"].as_array().unwrap();
        groups[1..groups.len() - 1].to_vec()
    }

    fn words(group: &Value, of: &str) -> Vec<String> {
        group["rows"].as_array().unwrap().iter().map(|row| row[of].as_str().unwrap_or_default().to_owned()).collect()
    }

    const HERE: Counts = Counts { id: "here", name: "This Mac", standing: Standing::Answers, known: true, unread: false };

    #[test]
    fn whats_asked_most_comes_first_and_what_has_a_rule_isnt_listed() {
        let all = [
            asked("shell", "make *", 1, &["web-shop"], Now::Still),
            asked("shell", "git push *", 50, &["web-shop"], Now::Settled),
            asked("shell", "npm test *", 31, &["web-shop", "newsletter"], Now::Still),
            Asked { elsewhere: true, ..asked("edit", "*", 12, &["web-shop"], Now::Still) },
            asked("webfetch", "docs.rs", 9, &["a", "b", "c", "d"], Now::Still),
            asked("external_directory", "~/Documents", 8, &[], Now::Stopped { until: 7 }),
            asked("websearch", "*", 7, &[], Now::Still),
            asked("browser_of_a_newer_kuvo", "x", 90, &[], Now::Still),
        ];
        let groups = week(&all, &[HERE]);
        assert_eq!(groups.len(), 1);
        assert_eq!(words(&groups[0], "title"), ["npm test", "Change files", "docs.rs", "~/Documents", "Search the web"]);
        assert_eq!(words(&groups[0], "line"), ["31 times, in web-shop and newsletter", "12 times, in web-shop and outside a project", "Asked to open it 9 times, in a, b and 2 more", "Never asks now.", "7 times"]);
        let row = |at: usize| groups[0]["rows"][at].clone();
        assert_eq!((&row(0)["mono"], &row(0)["actions"][0]["title"], row(1).get("mono")), (&json!(true), &json!("Stop Asking"), None));
        assert_eq!((&row(3)["state"], &row(3)["actions"][0]["id"]), (&json!("done"), &json!(UNDO)));
        assert_eq!(asked_of(row(0)["id"].as_str().unwrap()), Some(("shell".to_owned(), "npm test *".to_owned())));
        assert_eq!(words(&week(&all[..1], &[HERE])[0], "line"), ["Once, in web-shop"]);
    }

    /// Nothing is only said to be nothing once every computer that can has told.
    #[test]
    fn with_nothing_asked_its_one_line_and_a_computer_that_hasnt_told_is_named() {
        let nothing = "Nothing so far. What agents ask you most will be here.";
        let said = |computers: &[Counts]| {
            let groups = week(&[], computers);
            assert_eq!(groups[0]["rows"], json!([]));
            (groups[0]["note"].as_str().unwrap().to_owned(), groups.get(1).map(|lines| words(lines, "title")).unwrap_or_default())
        };
        assert_eq!(said(&[HERE]), (nothing.into(), vec![]));
        assert_eq!(said(&[HERE, counts("devbox", Standing::Checking, false)]), ("Checking devbox…".into(), vec![]));
        assert_eq!(said(&[Counts { unread: true, ..HERE }]), ("What agents asked on this Mac couldn’t be read.".into(), vec![]));
        assert_eq!(said(&[HERE, counts("studio-mini", Standing::Away(None), false), counts("old-mini", Standing::Older, false)]), (nothing.into(), vec![
            "studio-mini isn’t answering. What was asked there isn’t known yet.".into(), "old-mini counts here once it updates.".into(),
        ]));
        let settled = week(&[asked("shell", "git push *", 5, &[], Now::Settled)], &[HERE]);
        assert_eq!(settled[0]["note"], "What agents asked is all settled below.");
        let some = week(&[asked("shell", "npm test *", 5, &[], Now::Still)], &[HERE, counts("studio-mini", Standing::Away(Some("at 14:05")), true)]);
        assert_eq!(words(&some[1], "title"), ["studio-mini isn’t answering. This is how it was at 14:05."]);
        let unread = page(&[], Ok("askFirst"), Rules::Unread("It didn’t answer."), None, &Week::default());
        assert!(!unread.to_string().contains("Asked Most"), "which have a rule isn't known");
    }

    const ADD_BUTTON: &str = "Add a Command";
}
