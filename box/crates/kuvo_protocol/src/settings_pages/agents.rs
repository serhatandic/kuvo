//! Your subagents, on every computer: the page, the form each is made and changed in, and the
//! checks its fields answer as they're typed.

use serde_json::{Map, Value, json};

use super::{everywhere::and, page as made, untitled};

const UNREADABLE: &str = "Your subagents couldn't be read.";
/// What a subagent may do: whatever its session may, only read, or (one from before there was
/// this choice) by rules of its own.
const SESSION: &str = "session";
const READ: &str = "read";
const OWN: &str = "own";
/// The row, and its action, that makes a new one; and the one that starts from an example.
pub const ADD: &str = "add";
pub const REVIEWER: &str = "reviewer";
/// The row of what's in Claude Code alone, and its action.
pub const CLAUDE: &str = "claude-code";
pub const IMPORT: &str = "import";

/// Whether `name` is one of the engine's own agents, never saved as one of yours.
pub fn built_in(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "build" | "plan" | "general" | "explore" | "compaction" | "title" | "summary"
    )
}

/// The rules of one that only reads: it changes no file, and runs only the commands that show what
/// changed. The last rule that fits a command counts.
pub fn read_only() -> Value {
    let rule = |action: &str, resource: &str, effect: &str| json!({ "action": action, "resource": resource, "effect": effect });
    let mut rules = vec![rule("edit", "*", "deny"), rule("shell", "*", "deny")];
    rules.extend(["git diff *", "git log *", "git show *", "git status *"].map(|command| rule("shell", command, "allow")));
    // (Each can also write what it shows to a file.)
    rules.extend(["*>*", "* --output*"].map(|writes| rule("shell", writes, "deny")));
    json!(rules)
}

/// What the page and its forms are made from: the settings (`kuvo/config`) with your subagents
/// under `agents`, the models offered (none where they couldn't be read), what this computer is
/// called, and the coding agents of yours that can only be told to change nothing.
#[derive(Clone, Debug)]
pub struct Facts {
    pub config: Value,
    pub models: Option<Vec<Value>>,
    pub computer: String,
    pub only_told: Vec<String>,
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn model_id(value: &Value) -> String {
    if let Some(model) = value.as_str() {
        return model.to_owned();
    }
    match (value["providerID"].as_str(), value["id"].as_str().or_else(|| value["modelID"].as_str())) {
        (Some(provider), Some(id)) => format!("{provider}/{id}"),
        _ => String::new(),
    }
}

/// What `entry` may do, as its form shows it.
fn may(entry: &Value) -> &'static str {
    match &entry["permissions"] {
        Value::Null => SESSION,
        Value::Array(rules) if rules.is_empty() => SESSION,
        rules if *rules == read_only() => READ,
        _ => OWN,
    }
}

fn off(entry: &Value) -> bool {
    entry["disabled"] == true
}

/// What yours are called, from the settings, in order.
pub fn listed(config: &Value) -> Vec<String> {
    let mut yours: Vec<String> = config["agents"].as_object().into_iter().flatten()
        .filter(|(id, entry)| !built_in(id) && entry.is_object())
        .map(|(id, _)| id.clone())
        .collect();
    yours.sort_by_key(|id| id.to_lowercase());
    yours
}

impl Facts {
    pub fn listed(&self) -> Vec<String> {
        listed(&self.config)
    }

    pub fn editable(&self) -> bool {
        self.config.get("agents").is_none_or(Value::is_object)
    }

    pub fn entry(&self, id: &str) -> &Value {
        self.config["agents"].get(id).filter(|entry| entry.is_object()).unwrap_or(&Value::Null)
    }
}

/// The form for the one called `id` (none: a new one), filled in from `entry`.
fn form(known: &Facts, id: Option<&str>, entry: &Value) -> Value {
    let model = model_id(&entry["model"]);
    let every = if known.config["subagent_model"].is_null() { "Same as the session" } else { "The one for subagents" };
    let mut models = vec![json!({ "id": "", "title": every })];
    models.extend(known.models.clone().unwrap_or_default());
    if !model.is_empty() && !models.iter().any(|each| each["id"] == model) {
        models.push(json!({ "id": model, "title": model, "line": if known.models.is_some() { "Not available here now" } else { "As the settings name it" } }));
    }
    let mut may_do = vec![json!({ "id": SESSION, "title": "What the session may" }), json!({ "id": READ, "title": "Read only" })];
    if may(entry) == OWN {
        may_do.push(json!({ "id": OWN, "title": "As it was set before" }));
    }
    let mut may_field = json!({ "id": "may", "title": "May do", "kind": "choice", "look": "menu", "value": may(entry), "choices": may_do });
    if !known.only_told.is_empty() {
        let names: Vec<_> = known.only_told.iter().map(String::as_str).collect();
        may_field["line"] = json!(format!("Read only is a request in {}: {} can’t be held to it.", and(&names), if names.len() == 1 { "it" } else { "they" }));
    }
    let fields = json!([
        { "id": "name", "title": "Name", "kind": "text", "value": id.or_else(|| entry["name"].as_str()).unwrap_or_default(), "placeholder": "reviewer" },
        { "id": "description", "title": "What it’s for", "kind": "text", "value": text(&entry["description"]), "placeholder": "Reads a change and says what could break", "line": "Other agents read this to know when to ask it." },
        { "id": "system", "title": "Instructions", "kind": "lines", "value": text(&entry["system"]) },
        { "id": "model", "title": "Model", "kind": "choice", "look": "menu", "value": model, "choices": models },
        may_field,
    ]);
    match id {
        Some(_) if off(entry) => json!({ "title": "Change subagent", "submit": "Save and Turn On", "fields": fields, "deletes": "delete" }),
        Some(_) => json!({ "title": "Change subagent", "submit": "Save", "fields": fields, "deletes": "delete" }),
        None => json!({ "title": "New subagent", "submit": "Make Subagent", "fields": fields }),
    }
}

/// The one offered where there's none yet, ready to change.
fn reviewer() -> Value {
    json!({ "name": REVIEWER, "description": "Reads a change and says what could break.",
        "system": "Read the whole change first. Say what breaks, for whom, and how sure you are.", "permissions": read_only() })
}

/// The page: your subagents, each opening its form, and those in Claude Code on this computer that
/// aren't here yet (`claude`: its listing's `agents`, none where it couldn't be read).
pub fn page(known: &Facts, claude: Option<&[Value]>) -> Value {
    let listed = known.listed();
    if !known.editable() {
        let mut page = made("agents", "Subagents", Vec::new());
        page["notes"] = json!([{ "words": UNREADABLE, "tone": "warning" }]);
        return page;
    }
    let add = json!({ "id": "agents", "title": "", "kind": "actions", "value": { "layout": "pageAction", "main": listed.is_empty() },
        "actions": [{ "id": ADD, "title": "New Subagent…", "icon": "plus", "form": form(known, None, &Value::Null) }] });
    let rows = if listed.is_empty() {
        vec![json!({ "id": "none", "title": "None yet", "line": "Try a reviewer that reads each change and says what could break.", "kind": "actions",
            "actions": [{ "id": REVIEWER, "title": "Make a Reviewer…", "form": form(known, None, &reviewer()) }] })]
    } else {
        listed.iter().map(|id| {
            let entry = known.entry(id);
            let line = text(&entry["description"]).lines().next().unwrap_or_default();
            let mut row = json!({ "id": format!("agent-{id}"), "title": id, "line": line, "kind": "open", "icon": "bot", "plainIcon": true, "can": true, "actions": [
                { "id": "edit", "title": "Edit…", "form": form(known, Some(id), entry) },
                { "id": "delete", "title": "Delete", "style": "destructive", "confirm": { "title": format!("Delete {id}?"), "body": "It goes from every computer.", "button": "Delete" } },
            ] });
            if off(entry) {
                row["badge"] = json!({ "words": "Off", "tone": "quiet" });
                if entry["migrationNeedsPermissionsReview"] == true {
                    row["notice"] = json!({ "words": "Brought over from OpenCode. It’s off until you’ve looked at what it may do and saved it.", "tone": "warning" });
                }
            }
            row
        }).collect()
    };
    // (The page's title is theirs: no heading says it again.)
    let mut yours = untitled("agents", rows);
    yours["apart"] = json!(true);
    let mut groups = vec![untitled("new", vec![add]), yours];
    let theirs: Vec<&Value> = claude.into_iter().flatten().filter(|each| each["imported"] != true).collect();
    if !theirs.is_empty() {
        let more = if listed.is_empty() { String::new() } else { "more ".to_owned() };
        let names = theirs.iter().map(|each| text(&each["name"])).collect::<Vec<_>>().join(", ");
        let mut group = untitled(CLAUDE, vec![json!({ "id": CLAUDE, "title": format!("{} {more}in Claude Code on {}", theirs.len(), super::in_words(&known.computer)), "line": names, "mark": "claude", "kind": "actions",
            "actions": [{ "id": IMPORT, "title": "Use Here Too" }] })]);
        group["apart"] = json!(true);
        groups.push(group);
    }
    let mut page = made("agents", "Subagents", groups);
    page["line"] = json!("An agent hands them part of its work, or you name one in a message.");
    page
}

/// What a form's check said, and the changes it would save once ready.
pub struct Checked {
    pub answer: Value,
    pub changes: Vec<Value>,
}

/// A name as it's kept: letters, numbers, `_` and `-`, one space between words.
fn named(typed: &str) -> String {
    let kept: String = typed.chars().filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' ')).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Why `name` can't be one's name, where `id` is the one it's for.
fn refused(known: &Facts, id: Option<&str>, name: &str, typed: &str) -> Option<String> {
    let lower = name.to_lowercase();
    let taken = built_in(&lower) || known.config["agents"].as_object().into_iter().flatten().any(|(other, _)| Some(other.as_str()) != id && other.to_lowercase() == lower);
    if name.is_empty() {
        return (!typed.is_empty()).then(|| "A name needs a letter or a number.".into());
    }
    if name.encode_utf16().count() > 64 {
        return Some("A name of 64 characters at most.".into());
    }
    if matches!(name, "__proto__" | "constructor" | "prototype" | "toString" | "valueOf" | "hasOwnProperty") {
        return Some("Pick another name.".into());
    }
    taken.then(|| format!("There’s a subagent called {name} already."))
}

/// Checks a form's values (`id`: the one changed, none for a new one), as the box answers its
/// `…/check`: why each field isn't ready, and the changes the form would make.
pub fn checked(known: &Facts, id: Option<&str>, values: &Value) -> Checked {
    let refuse = |fields: Value| Checked { answer: json!({ "ready": false, "fields": fields }), changes: Vec::new() };
    if !known.editable() {
        return refuse(json!([{ "id": "name", "words": UNREADABLE, "tone": "warning" }]));
    }
    if id.is_some_and(|id| !known.listed().iter().any(|name| name == id)) {
        return refuse(json!([]));
    }
    let before = id.map_or(&Value::Null, |id| known.entry(id));
    let mut fields = Vec::new();
    let mut ready = true;
    let typed = text(&values["name"]).trim();
    // (One named by hand in the settings file keeps its name until it's given another.)
    let name = if id == Some(typed) { typed.to_owned() } else { named(typed) };
    if let Some(words) = refused(known, id, &name, typed).filter(|_| id != Some(name.as_str())) {
        fields.push(json!({ "id": "name", "words": words, "tone": "warning" }));
        ready = false;
    } else if name.is_empty() {
        ready = false;
    } else if name != typed {
        fields.push(json!({ "id": "name", "words": format!("It’ll be called {name}."), "tone": "quiet" }));
    }
    let model = text(&values["model"]);
    if !model.is_empty() && model != model_id(&before["model"]) && !known.models.as_ref().is_some_and(|models| models.iter().any(|each| each["id"] == model)) {
        fields.push(json!({ "id": "model", "words": format!("{model} isn’t a model here."), "tone": "warning" }));
        ready = false;
    }
    let mut entry: Map<String, Value> = before.as_object().cloned().unwrap_or_default();
    match text(&values["may"]) {
        SESSION => entry.retain(|key, _| key != "permissions"),
        READ => { entry.insert("permissions".into(), read_only()); }
        OWN if may(before) == OWN => {}
        _ => {
            fields.push(json!({ "id": "may", "words": "Pick one.", "tone": "warning" }));
            ready = false;
        }
    }
    entry.insert("mode".into(), json!("subagent"));
    for key in ["description", "system"] {
        match text(&values[key]).trim() {
            "" => entry.retain(|kept, _| kept != key),
            given => { entry.insert(key.into(), json!(given)); }
        }
    }
    if model.is_empty() {
        entry.retain(|key, _| key != "model");
    } else if model != model_id(&before["model"]) {
        entry.insert("model".into(), json!(model));
    }
    // (Saved, it's looked at, and in use.)
    entry.retain(|key, _| key != "disabled" && key != "migrationNeedsPermissionsReview");
    let mut changes = Vec::new();
    if ready {
        match id {
            Some(old) if old != name => {
                changes.push(json!({ "path": ["agents", old], "value": null, "was": before }));
                changes.push(json!({ "path": ["agents", name], "value": entry, "was": known.config["agents"].get(&name) }));
            }
            _ => changes.push(json!({ "path": ["agents", name], "value": entry, "was": before })),
        }
    }
    Checked { answer: json!({ "ready": ready, "fields": fields }), changes }
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::asks("agents", Some(ADD)),
    super::marks::asks("none", Some(REVIEWER)),
    super::marks::asks("agent-*", Some("edit")),
    super::marks::asks("agent-*", Some("delete")),
    super::marks::asks(CLAUDE, Some(IMPORT)),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(agents: Value) -> Facts {
        Facts {
            config: json!({ "agents": agents }),
            models: Some(vec![json!({ "id": "lab/fast", "title": "Lab Fast", "model": { "providerID": "lab", "id": "fast" } })]),
            computer: "This Mac".into(),
            only_told: Vec::new(),
        }
    }

    fn rows(page: &Value, group: usize) -> &Vec<Value> {
        page["groups"][group]["rows"].as_array().unwrap()
    }

    fn values(form: &Value) -> Value {
        form["fields"].as_array().unwrap().iter().map(|field| (field["id"].as_str().unwrap().to_owned(), field["value"].clone())).collect::<Map<_, _>>().into()
    }

    #[test]
    fn the_page_opens_each_of_yours_and_offers_those_only_claude_code_has() {
        let known = facts(json!({ "reviewer": { "mode": "subagent", "description": "Reads a change.\nAnd more." }, "build": {} }));
        let claude = json!([
            { "name": "Test Writer", "path": ["agents", "test-writer"], "imported": false },
            { "name": "Security Auditor", "path": ["agents", "security-auditor"], "imported": true }
        ]);
        let page = page(&known, claude.as_array().map(Vec::as_slice));
        assert_eq!(rows(&page, 0)[0]["value"]["main"], false);
        assert_eq!(rows(&page, 1).iter().map(|row| (row["id"].as_str().unwrap(), row["line"].as_str().unwrap())).collect::<Vec<_>>(), [("agent-reviewer", "Reads a change.")]);
        assert_eq!((&rows(&page, 2)[0]["title"], &rows(&page, 2)[0]["line"]), (&json!("1 more in Claude Code on this Mac"), &json!("Test Writer")));
    }

    #[test]
    fn with_none_yet_a_reviewer_is_ready_to_be_made() {
        let known = facts(json!({}));
        let page = page(&known, None);
        assert_eq!(rows(&page, 0)[0]["value"]["main"], true);
        let example = values(&rows(&page, 1)[0]["actions"][0]["form"]);
        let made = checked(&known, None, &example);
        assert_eq!(made.answer, json!({ "ready": true, "fields": [] }));
        assert_eq!(made.changes[0]["path"], json!(["agents", REVIEWER]));
        assert_eq!(made.changes[0]["value"]["permissions"], read_only());
    }

    #[test]
    fn a_name_is_kept_as_it_can_be_and_never_taken_twice() {
        let known = facts(json!({ "reviewer": { "mode": "subagent" }, "writer": { "mode": "subagent", "description": "Writes." } }));
        let form = |name: &str| json!({ "name": name, "description": "", "system": "", "model": "", "may": SESSION });
        let made = checked(&known, None, &form("Bug  Hunter!"));
        assert_eq!((&made.answer["ready"], &made.answer["fields"][0]["words"]), (&json!(true), &json!("It’ll be called Bug Hunter.")));
        for (id, name) in [(None, "Reviewer"), (Some("writer"), "reviewer"), (None, "plan"), (None, "!")] {
            let refused = checked(&known, id, &form(name));
            assert_eq!((&refused.answer["ready"], &refused.answer["fields"][0]["tone"]), (&json!(false), &json!("warning")), "{name}");
        }
        assert_eq!(checked(&known, None, &form("")).answer, json!({ "ready": false, "fields": [] }));
        // Another name: the same one, moved.
        let moved = checked(&known, Some("writer"), &form("author"));
        assert_eq!(moved.changes.iter().map(|change| (change["path"][1].as_str().unwrap(), change["value"].is_null())).collect::<Vec<_>>(), [("writer", true), ("author", false)]);
    }

    #[test]
    fn what_one_may_do_is_kept_where_it_had_rules_of_its_own() {
        let own = json!([{ "action": "webfetch", "resource": "*", "effect": "deny" }]);
        let known = facts(json!({ "old": { "mode": "subagent", "permissions": own, "disabled": true, "migrationNeedsPermissionsReview": true } }));
        let page = page(&known, None);
        let form = &rows(&page, 1)[0]["actions"][0]["form"];
        assert_eq!(form["submit"], "Save and Turn On");
        let mut given = values(form);
        assert_eq!(given["may"], OWN);
        let saved = checked(&known, Some("old"), &given).changes[0]["value"].clone();
        assert_eq!(saved, json!({ "mode": "subagent", "permissions": own }), "looked at and saved, it's in use");
        given["may"] = json!(READ);
        assert_eq!(checked(&known, Some("old"), &given).changes[0]["value"]["permissions"], read_only());
        given["may"] = json!(SESSION);
        assert!(checked(&known, Some("old"), &given).changes[0]["value"]["permissions"].is_null());
        // One that never had any can't be given them here.
        assert_eq!(checked(&facts(json!({})), None, &json!({ "name": "new", "may": OWN })).answer["ready"], false);
    }
}
