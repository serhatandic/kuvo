//! Your setup-wide subagents and the shared permission-rule form: the page, each agent's form and
//! the checks its fields answer as they're typed.

use serde_json::{Value, json};

use crate::approval::{ACTIONS, EFFECTS, engine_default};

const NOT_LIST: &str = "Your subagents couldn't be read.";
const RULE_FIELDS: [(&str, &str, &str, &str); 3] = [
    (
        "allowed",
        "allow",
        "Allowed Without Asking",
        "Run commands: npm test *",
    ),
    ("asks", "ask", "Asks First", "Run commands: git push *"),
    ("never", "deny", "Never Allowed", "Edit files: *.pem"),
];
const OTHER: [&str; 6] = [
    "question",
    "browser",
    "todowrite",
    "tool.use",
    "provider.use",
    "integration.use",
];

/// Whether `name` is one of the engine's own agents, never saved as one of yours.
pub fn built_in(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "build" | "plan" | "general" | "explore" | "compaction" | "title" | "summary"
    )
}

/// What the page and its forms are made from: the engine's settings (`kuvo/config`) with your
/// agents under `agents`, the models it offers (none where they couldn't be read), and the
/// computer's name as a sentence says it.
#[derive(Clone, Debug)]
pub struct Facts {
    pub config: Value,
    pub models: Option<Vec<Value>>,
    pub where_: String,
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn choice<'a>(rules: &'a Value, action: &str) -> Option<&'a str> {
    rules
        .as_array()?
        .iter()
        .rev()
        .find(|r| r["action"] == action && r["resource"] == "*" && r["effect"].is_string())
        .and_then(|r| r["effect"].as_str())
}

fn model_id(value: &Value) -> String {
    if let Some(model) = value.as_str() {
        return model.to_owned();
    }
    match (
        value["providerID"].as_str(),
        value["id"].as_str().or_else(|| value["modelID"].as_str()),
    ) {
        (Some(provider), Some(id)) => format!("{provider}/{id}"),
        _ => String::new(),
    }
}

impl Facts {
    pub fn listed(&self) -> Vec<String> {
        let mut yours = self.config["agents"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(id, v)| !built_in(id) && v.is_object())
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        yours.sort_by_key(|id| id.to_lowercase());
        yours
    }
    pub fn editable(&self) -> bool {
        self.config.get("agents").is_none_or(Value::is_object)
    }
    pub fn entry(&self, id: &str) -> &Value {
        self.config["agents"]
            .get(id)
            .filter(|v| v.is_object())
            .unwrap_or(&Value::Null)
    }
    pub fn name(&self, id: &str) -> String {
        id.into()
    }
    pub fn inherited(&self, _id: &str, action: &str) -> &str {
        choice(&self.config["permissions"], action).unwrap_or_else(|| engine_default(action))
    }
}

fn is_rule(v: &Value) -> bool {
    v["action"].is_string() && v["resource"].is_string() && v["effect"].is_string()
}
fn is_choice(v: &Value) -> bool {
    is_rule(v) && v["resource"] == "*" && ACTIONS.iter().any(|(id, _, _)| v["action"] == *id)
}
fn title_of(action: &str) -> &str {
    ACTIONS
        .iter()
        .find(|(id, _, _)| *id == action)
        .map(|(_, title, _)| *title)
        .unwrap_or(action)
}
fn own_rules(entry: &Value) -> (Vec<&Value>, bool, bool) {
    if entry.get("permissions").is_some_and(|v| !v.is_array()) {
        return (vec![], false, false);
    }
    let all = entry["permissions"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let rules = all.iter().filter(|r| !is_choice(r)).collect::<Vec<_>>();
    let choices_first = all
        .iter()
        .skip_while(|r| is_choice(r))
        .all(|r| !is_choice(r));
    let rank = |r: &Value| {
        if is_rule(r) {
            RULE_FIELDS
                .iter()
                .position(|(_, effect, _, _)| r["effect"] == *effect)
        } else {
            None
        }
    };
    let ordered = rules.iter().enumerate().all(|(i, r)| {
        rank(r).is_some_and(|rank_r| {
            i == 0 || rank(rules[i - 1]).is_some_and(|previous| previous <= rank_r)
        })
    });
    (rules, choices_first && ordered, true)
}
fn parse_rules(typed: &str, effect: &str, known: &[&str]) -> Result<Vec<Value>, String> {
    let names = ACTIONS
        .iter()
        .flat_map(|(id, title, _)| [(*title, *id), (*id, *id)])
        .chain(known.iter().map(|n| (*n, *n)))
        .collect::<Vec<_>>();
    let mut rules = Vec::new();
    for line in typed.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let lower = line.to_lowercase();
        let Some((name, id)) = names
            .iter()
            .filter(|(name, _)| lower.starts_with(&format!("{}:", name.to_lowercase())))
            .max_by_key(|(name, _)| name.len())
            .copied()
        else {
            return Err(format!(
                "“{line}” needs what it's for first, like Run commands: npm test *."
            ));
        };
        let resource = line[name.len() + 1..].trim();
        if resource.is_empty() {
            return Err(format!(
                "Add a pattern after {name}:, like Run commands: npm test *."
            ));
        }
        if resource == "*" && ACTIONS.iter().any(|(at, _, _)| *at == id) {
            return Err(format!("For all of them, set {} above.", title_of(id)));
        }
        rules.push(json!({"action":id,"resource":resource,"effect":effect}));
    }
    Ok(rules)
}
fn form(known: &Facts, id: Option<&str>) -> Value {
    let before = id.map(|id| known.entry(id)).unwrap_or(&Value::Null);
    let (rules, editable, list) = own_rules(before);
    let lock = if !list {
        Some("Its permissions in the settings file aren't a list of rules: change them there.")
    } else if !editable {
        Some("Its permissions are in an order only the settings file keeps: change them there.")
    } else {
        None
    };
    let model = model_id(&before["model"]);
    let mut models = vec![
        json!({"id":"","title":"Default","line":"Uses the model Settings › Models gives subagents."}),
    ];
    models.extend(known.models.clone().unwrap_or_default());
    if !model.is_empty() && !models.iter().any(|v| v["id"] == model) {
        models.push(json!({"id":model,"title":model,"line":if known.models.is_some(){"Not available here now"}else{"As the settings name it"}}));
    }
    let mut fields = Vec::new();
    if id.is_none() {
        fields.push(
            json!({"id":"name","title":"Name","kind":"text","value":"","placeholder":"Bug Hunter"}),
        );
    }
    fields.extend([
        json!({"id":"description","title":"Description","kind":"lines","value":text(&before["description"]),"placeholder":"What it's for, like: Finds bugs and explains them, without changing code","line":"Other agents read it to know when to hand it work."}),
        json!({"id":"model","title":"Model","kind":"choice","value":model,"choices":models}),
    ]);
    if id.is_some() {
        fields.push(json!({"id":"on","title":"Use this agent","kind":"switch","value":before["disabled"]!=true}));
    }
    fields.push(json!({"id":"system","title":"Instructions","kind":"lines","value":text(&before["system"]),"placeholder":"How it works: what to look for, what to leave alone, how to report back.","line":"The project's AGENTS.md, skills and MCP servers apply too."}));
    for (i, (action, title, _)) in ACTIONS.iter().enumerate() {
        let chosen = choice(&before["permissions"], action);
        let inherited = known.inherited(id.unwrap_or_default(), action);
        let mut choices=EFFECTS.iter().map(|(effect,title)|json!({"id":effect,"title":if *effect==inherited{format!("{title} (Default)")}else{title.to_string()}})).collect::<Vec<_>>();
        if let Some(chosen) = chosen.filter(|c| !EFFECTS.iter().any(|(effect, _)| effect == c)) {
            choices.push(json!({"id":chosen,"title":"Set by a Newer Engine"}));
        }
        let mut field = json!({"id":format!("may-{action}"),"title":title,"kind":"choice","value":chosen.unwrap_or(inherited),"choices":choices});
        if i == 0 {
            field["line"] = json!(
                "Default does what Settings › Permissions says. A choice here wins over it for this agent."
            );
        }
        if let Some(why) = lock {
            field["can"] = json!({"why":why});
        }
        fields.push(field);
    }
    for (i, (id, effect, title, placeholder)) in RULE_FIELDS.iter().enumerate() {
        let value = if editable {
            rules
                .iter()
                .filter(|r| is_rule(r) && r["effect"] == *effect)
                .map(|r| format!("{}: {}", title_of(text(&r["action"])), text(&r["resource"])))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            String::new()
        };
        let mut field = json!({"id":id,"title":title,"kind":"lines","mono":true,"value":value,"placeholder":placeholder});
        if i == 0 {
            field["line"] = json!(
                "For particular commands, files or sites, one a line: what it's for, then a pattern. * matches anything."
            );
        }
        if i == 2 {
            field["line"] = json!(
                "Never Allowed wins over Asks First, which wins over Allowed Without Asking."
            );
        }
        if let Some(why) = lock {
            field["can"] = json!({"why":why});
        }
        fields.push(field);
    }
    if let Some(id) = id {
        json!({"title":known.name(id),"submit":"Save","fields":fields})
    } else {
        json!({"title":"New Agent","submit":"Create Agent","fields":fields,"note":"On every computer, for every project."})
    }
}

/// The page: your agents, each with how it's used and what it may do, and Claude Code's agents not
/// brought over yet (`claude`: its listing's `agents`, none where it couldn't be read).
pub fn page(known: &Facts, claude: Option<&[Value]>) -> Value {
    let editable = known.editable();
    let items=known.listed().iter().map(|id|{
        let entry=known.entry(id);let name=known.name(id);
        let desc=entry["description"].as_str().unwrap_or_default().lines().next().unwrap_or_default();
        let actions=vec![json!({"id":"edit","title":"Edit…","form":form(known,Some(id))}),
            json!({"id":"delete","title":"Delete Agent…","style":"destructive","confirm":{"title":format!("Delete {name}?"),"body":"It's removed from every computer.","button":"Delete"}})];
        let mut item = json!({"id":format!("agent-{id}"),"title":name,"line":(["A subagent",desc].into_iter().filter(|s|!s.is_empty()).collect::<Vec<_>>().join(" · ")),"kind":"switch","value":entry["disabled"]!=true,"can":editable,"actions":actions});
        if entry["migrationNeedsPermissionsReview"] == true && entry["disabled"] == true {
            item["notice"] = json!({"words":"Imported with OpenCode's own permissions. Check its permissions before turning it on.","tone":"warning"});
        }
        item
    }).collect::<Vec<_>>();
    let mut list =
        json!({"id":"agents","title":"Agents","kind":"list","items":items,"empty":"None yet."});
    if editable {
        list["add"] = json!({"id":"add","title":"New Agent…","form":form(known,None)});
    }
    let mut card = json!({"id":"agents","rows":[list]});
    card["title"] = json!("Agents");
    card["note"] = json!(
        "Your subagents are shared across your computers and work when you name one in a message, or when an agent hands one part of a task."
    );
    let mut groups = vec![card];
    // Claude Code's own agents not brought over yet, each to import (one imported is among the
    // agents above).
    if let Some(agents) = claude
        .map(|agents| agents.iter().filter(|each| each["imported"] != true).collect::<Vec<_>>())
        .filter(|agents| !agents.is_empty())
    {
        let mut card = json!({
            "id": "claude-code",
            "rows": agents.iter().map(|each| {
                let mut row=json!({"id":format!("claude-{}",text(&each["path"][1])),"title":each["name"],"kind":"actions"});
                if let Some(line)=each["description"].as_str().and_then(|s|s.lines().next()).filter(|s|!s.is_empty()){row["line"]=json!(line);}
                let mut action=json!({"id":"import","title":"Import"});if !editable{action["can"]=json!({"why":NOT_LIST});}row["actions"]=json!([action]);row
            }).collect::<Vec<_>>()
        });
        card["title"] = json!("From Claude Code");
        card["note"] = json!(format!(
            "Agents in ~/.claude/agents on {}, brought over as subagents with their description and instructions. They use the session's model and the permissions here, not the tools and model Claude Code gives them.",
            known.where_
        ));
        groups.push(card);
    }
    let mut notes = Vec::new();
    if !editable {
        notes.push(json!({"words":NOT_LIST,"tone":"warning"}));
    }
    let mut page = super::page("agents", "Agents", groups);
    if !notes.is_empty() {
        page["notes"] = json!(notes);
    }
    page
}

/// What a form's check said, and the changes it would save once ready.
pub struct Checked {
    pub answer: Value,
    pub changes: Vec<Value>,
}

/// Checks a form's values (`id`: the agent edited, none for a new one), as the box answers its
/// `…/check`: why each field isn't ready, and the changes the form would make.
pub fn checked(known: &Facts, id: Option<&str>, values: &Value) -> Checked {
    let mut fields = Vec::new();
    let mut ready = true;
    let mut target = id.unwrap_or_default().to_owned();
    if !known.editable() {
        return Checked {
            answer: json!({"ready":false,"fields":[{"id":"name","words":NOT_LIST,"tone":"warning"}]}),
            changes: vec![],
        };
    }
    if id.is_some_and(|id| !known.listed().iter().any(|name| name == id)) {
        return Checked { answer: json!({"ready":false,"fields":[]}), changes:vec![] };
    }
    if id.is_none() {
        let typed = text(&values["name"]).trim();
        target = typed
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
            .collect::<String>()
            .split(' ')
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let lower = target.to_lowercase();
        let taken = known.config["agents"]
            .as_object()
            .into_iter()
            .flatten()
            .any(|(id, _)| id.to_lowercase() == lower)
            || built_in(&lower);
        let warning = if target.is_empty() && !typed.is_empty() {
            Some("A name needs a letter or a number.".into())
        } else if target.encode_utf16().count() > 64 {
            Some("A name of 64 characters at most.".into())
        } else if matches!(
            target.as_str(),
            "__proto__" | "constructor" | "prototype" | "toString" | "valueOf" | "hasOwnProperty"
        ) {
            Some("Pick another name.".into())
        } else if taken {
            Some(format!("There's an agent called {target} already."))
        } else {
            None
        };
        if let Some(warning) = warning {
            fields.push(json!({"id":"name","words":warning,"tone":"warning"}));
            ready = false;
        } else if target.is_empty() {
            fields.push(json!({"id":"name","words":"How other agents ask for it.","tone":"quiet"}));
            ready = false;
        } else if target != typed {
            fields.push(
                json!({"id":"name","words":format!("It'll be called {target}."),"tone":"quiet"}),
            );
        }
    }
    let before = if id.is_some() {
        known.entry(&target)
    } else {
        &Value::Null
    };
    let model = text(&values["model"]);
    if !model.is_empty()
        && model != model_id(&before["model"])
        && !known
            .models
            .as_ref()
            .is_some_and(|m| m.iter().any(|v| v["id"] == model))
    {
        fields.push(
            json!({"id":"model","words":format!("{model} isn't a model here."),"tone":"warning"}),
        );
        ready = false;
    }
    let (own, editable, _) = own_rules(before);
    let mut entry = before.as_object().cloned().unwrap_or_default();
    if editable {
        let mut permissions = Vec::new();
        for (action, _, _) in ACTIONS {
            let field = format!("may-{action}");
            let chosen = choice(&before["permissions"], action);
            let inherited = known.inherited(&target, action);
            let picked = values[&field].as_str();
            if picked.is_none_or(|pick| {
                !EFFECTS.iter().any(|(effect, _)| *effect == pick) && chosen != Some(pick)
            }) {
                fields.push(json!({"id":field,"words":"Pick one.","tone":"warning"}));
                ready = false;
                continue;
            }
            let picked = picked.unwrap();
            if picked == inherited && chosen != Some(picked) {
                continue;
            }
            permissions.push(json!({"action":action,"resource":"*","effect":picked}));
        }
        let known = OTHER
            .into_iter()
            .chain(
                own.iter()
                    .filter(|r| is_rule(r))
                    .map(|r| text(&r["action"])),
            )
            .collect::<Vec<_>>();
        for (field, effect, _, _) in RULE_FIELDS {
            match parse_rules(text(&values[field]), effect, &known) {
                Ok(rules) => permissions.extend(rules),
                Err(words) => {
                    fields.push(json!({"id":field,"words":words,"tone":"warning"}));
                    ready = false;
                }
            }
        }
        if permissions.is_empty() {
            entry.retain(|name, _| name != "permissions");
        } else {
            entry.insert("permissions".into(), json!(permissions));
        }
    }
    entry.insert("mode".into(), json!("subagent"));
    for (key, value) in [
        ("description", text(&values["description"]).trim()),
        ("system", text(&values["system"]).trim()),
    ] {
        if !value.is_empty() {
            entry.insert(key.into(), json!(value));
        } else if before[key].is_string() {
            entry.retain(|name, _| name != key);
        }
    }
    if model != model_id(&before["model"]) {
        if model.is_empty() { entry.retain(|name, _| name != "model"); }
        else { entry.insert("model".into(), json!(model)); }
    }
    if id.is_some() && values["on"] == false {
        entry.insert("disabled".into(), json!(true));
    } else {
        entry.retain(|name, _| name != "disabled");
    }
    let mut changes = Vec::new();
    if ready {
        changes.push(json!({"path":["agents",target],"value":Value::Object(entry),"was":before}));
    }
    Checked {
        answer: json!({"ready":ready,"fields":fields}),
        changes,
    }
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::asks("agent-*", None),
    super::marks::asks("agents", Some("add")),
    super::marks::asks("agent-*", Some("edit")),
    super::marks::asks("agent-*", Some("delete")),
    super::marks::asks("claude-*", Some("import")),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Facts {
        Facts {
            config: json!({
                "agents": {
                    "reviewer": {
                        "mode": "subagent",
                        "description": "Reviews a change.\nSays what's wrong.",
                        "permissions": [
                            {"action": "edit", "resource": "*", "effect": "deny"},
                            {"action": "shell", "resource": "git diff *", "effect": "allow"}
                        ]
                    }
                }
            }),
            models: Some(vec![json!({"id":"lab/fast","title":"Lab Fast","line":"lab","model":{"providerID":"lab","id":"fast"}})]),
            where_: "this Mac".into(),
        }
    }

    #[test]
    fn the_page_lists_your_agents_and_claude_codes_not_brought_over() {
        let facts = sample();
        let claude = json!([
            {"name":"Test Writer","description":"Writes the tests a change is missing.","path":["agents","test-writer"],"imported":false},
            {"name":"Security Auditor","description":"Checks a change.","path":["agents","security-auditor"],"imported":true}
        ]);
        let page = page(&facts, claude.as_array().map(Vec::as_slice));
        let list = &page["groups"][0]["rows"][0];
        assert_eq!(list["items"].as_array().unwrap().len(), 1);
        let item = &list["items"][0];
        assert_eq!((item["id"].as_str(), item["line"].as_str()), (Some("agent-reviewer"), Some("A subagent · Reviews a change.")));
        let claude_group = &page["groups"][1];
        let rows = claude_group["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], json!("claude-test-writer"));
    }

    #[test]
    fn a_new_agents_check_names_what_will_be_saved_and_refuses_a_taken_name() {
        let facts = sample();
        let values = json!({
            "name": "Bug  Hunter!",
            "description": "Finds bugs.",
            "model": "",
            "system": "Look for bugs.",
            "may-edit": "allow", "may-shell": "allow", "may-read": "allow",
            "may-external_directory": "ask", "may-webfetch": "allow", "may-websearch": "allow",
            "may-subagent": "allow", "may-skill": "allow",
            "allowed": "Run commands: npm test *", "asks": "", "never": ""
        });
        let answer = checked(&facts, None, &values);
        assert_eq!(answer.answer["ready"], true);
        assert_eq!(answer.answer["fields"][0], json!({"id":"name","words":"It'll be called Bug Hunter.","tone":"quiet"}));
        assert_eq!(answer.changes[0]["path"], json!(["agents", "Bug Hunter"]));
        let taken = checked(&facts, None, &json!({"name": "reviewer"}));
        assert_eq!(taken.answer["ready"], false);
        assert_eq!(taken.answer["fields"][0]["words"], json!("There's an agent called reviewer already."));
    }
}
