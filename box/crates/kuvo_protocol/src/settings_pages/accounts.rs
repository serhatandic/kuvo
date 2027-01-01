//! The computer's Accounts page, shared by the resident and the stand-in.

use serde_json::{Value, json};

/// A sign-in can carry the plan, login and label together. Prefer the chosen label.
pub fn remove_account_title(agent: &str, label: &str, login: &str) -> String {
    // Older agents included the account label in the program name.
    let agent = agent.split_once(" · ").map_or(agent, |(base, _)| base);
    let identity = if label.is_empty() {
        login.split(" · ").find(|part| part.contains('@'))
    } else {
        Some(label)
    };
    match identity {
        Some(who) => format!("Remove the {agent} account “{who}”?"),
        None => format!("Remove this {agent} account?"),
    }
}

/// Why a program's update failed, as the person can be told: the reason the updater gave in Kuvo's
/// own words (`programUpdate.reason`), never its `message`, which can hold what the program printed.
/// A box from before it said one, or one that isn't a line of words, leaves the notice plain.
fn failure_reason(update: &Value) -> Option<&str> {
    let reason = update["reason"].as_str()?.trim();
    (!reason.is_empty() && !reason.contains(['\n', '\r'])).then_some(reason)
}

fn update_failed_notice(name: &str, update: &Value) -> Option<Value> {
    if update["state"] != "failed" {
        return None;
    }
    let words = failure_reason(update).map(str::to_owned).unwrap_or_else(|| format!("Couldn’t update {name}"));
    Some(json!({ "words": words, "tone": "warning" }))
}

pub fn account_row(entry: &Value, here: bool, fallback_side: &str) -> Value {
    let id = entry["id"].as_str().unwrap_or_default();
    let name = entry["name"].as_str().unwrap_or_default();
    let side = entry["side"].as_str().unwrap_or(fallback_side);
    let update = &entry["metadata"]["programUpdate"];
    let version = update["version"]
        .as_str()
        .or_else(|| entry["metadata"]["version"].as_str());
    let detail = entry["line"].as_str().unwrap_or_default();
    let offered: Vec<_> = entry["actions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| {
            (here || a["here"] != true)
                && entry["state"] != "unchecked"
                && entry["metadata"]["unchecked"] != true
        })
        .collect();
    let mut others = offered.iter().filter(|a| a["id"] != "update");
    let more = entry["state"] == "signedIn"
        && others
            .next()
            .is_some_and(|first| first["confirm"].is_null() || others.next().is_some());
    let actions: Vec<_> = offered.into_iter().map(|a| {
        let action = a["id"].as_str().unwrap_or_default();
        let menu = (more && action != "update") || (action == "remove" && entry["added"] != true);
        let mut title = a["label"].as_str().unwrap_or_default().to_owned();
        if menu && (!a["confirm"].is_null() || matches!(action,"signIn"|"signInAgain"|"addAnother"|"rename")) && !title.ends_with('…') {
            title.push('…');
        }
        let mut result = json!({"id":action,"title":title,"placement":if menu {"menu"} else {"button"},
            "style":if matches!(action,"disconnect"|"signOut"|"remove") {"destructive"} else {"default"},
            "busyWords":match action {
                "install"=>"Installing…","update"=>"Starting update…","checkUpdates"=>"Checking…","disconnect"=>"Disconnecting…",
                "signOut"=>"Signing out…","remove"=>"Removing…","rename"=>"Renaming…",_=>"Signing in…"
            }});
        if matches!(action,"signIn"|"signInAgain"|"addAnother") {
            result["accountAction"] = json!({"kind":if action == "addAnother" && side == "agents" {"addAccount"} else {"signIn"},"account":id,"side":side,"name":name,"label":entry["metadata"]["accountLabel"].as_str().unwrap_or(name)});
        }
        if action == "rename" {
            result["form"] = json!({"title":format!("Rename {name}"),"submit":"Rename","fields":[{"id":"label","title":"Name","kind":"text","value":entry["metadata"]["accountLabel"].as_str().unwrap_or(name)}]});
        }
        if let Some(confirm) = a.get("confirm") { result["confirm"] = json!({"title":confirm["title"],"body":confirm["message"],"button":confirm["label"]}); }
        if result.get("accountAction").is_some() && let Some(title) = a.get("sheetTitle") { result["accountAction"]["sheetTitle"] = title.clone(); }
        result
    }).collect();
    let mut row = json!({"id":format!("account-{side}-{id}"),"title":name,"line":detail,"kind":"actions","actions":actions,"value":{"id":id,"side":side,"state":entry["state"],"label":entry["metadata"]["accountLabel"]}});
    if let Some(mark) = entry.get("service") {
        row["mark"] = mark.clone();
    }
    if matches!(entry["state"].as_str(), Some("ended" | "problem")) {
        row["tone"] = json!("warning");
    }
    if let Some(notice) = update_failed_notice(name, update) {
        row["notice"] = notice;
    } else if entry["metadata"]["programInstall"]["state"] == "installing" {
        row["busy"] = json!("Installing…");
    } else if update["state"] == "updating" {
        row["busy"] = json!("Updating…");
    } else if side == "engine" && entry["metadata"]["unchecked"] == true {
        // (Last confirmed, and being read again: in its row, with nothing to do until then.)
        row["busy"] = json!("Checking…");
    }
    if version.is_none()
        && entry["metadata"]["versionChecked"].is_boolean()
        && side == "agents"
        && entry["added"] != true
        && entry["section"] != "addCodingAgent"
        && entry["state"] != "notInstalled"
    {
        row["versionWords"] = json!(if entry["metadata"]["versionChecked"] == true {
            "Version couldn’t be checked"
        } else {
            "Checking version…"
        });
    }
    if let Some(version) = version.filter(|_| side == "agents" && entry["added"] != true) {
        row["versionWords"] = json!(version);
    }
    row
}

/// Keep the last confirmed local roster through a restart. Provider connections
/// are read separately, so use the current ones even when the agents are down.
pub fn remember_agents(catalog: &mut Value, last: &mut Vec<Value>) {
    let down = catalog["agentsDown"].is_object();
    let Some(rows) = catalog["agents"].as_array_mut() else { return };
    if down {
        rows.retain(|r| r["side"] == "engine");
        rows.extend(last.iter().cloned());
    } else {
        *last = rows.iter().filter(|r| r["side"] != "engine").cloned().collect();
    }
}

/// What the accounts' catalog passes on of what an account knows of itself: all that Accounts is
/// drawn from, and nothing else.
pub fn shown_metadata(metadata: &Value) -> Value {
    let mut shown = serde_json::Map::new();
    if let Some(end) = metadata["signInEndsAt"].as_u64() {
        shown.insert("signInEndsAt".into(), end.into());
    }
    for key in ["accountLabel", "accountName", "accountShortName", "plan", "version", "latestVersion", "goBack"] {
        if let Some(text) = metadata[key].as_str() {
            shown.insert(key.into(), text.into());
        }
    }
    for key in ["outdated", "updateAll", "early", "earlyVersions"] {
        if let Some(value) = metadata[key].as_bool() { shown.insert(key.into(), value.into()); }
    }
    if metadata["settingsDeferred"] == true {
        for key in ["versionChecked", "unchecked"] {
            if let Some(value) = metadata[key].as_bool() { shown.insert(key.into(), value.into()); }
        }
    }
    let check = &metadata["updateCheck"];
    if let Some(state) = check["state"].as_str() {
        shown.insert("updateCheck".into(), json!({ "state": state, "at": check["at"] }));
    }
    let update = &metadata["programUpdate"];
    if let Some(state) = update["state"].as_str() {
        let mut kept = json!({ "state": state });
        for key in ["version", "message", "reason"] {
            if let Some(text) = update[key].as_str() {
                kept[key] = text.into();
            }
        }
        shown.insert("programUpdate".into(), kept);
    }
    let install = &metadata["programInstall"];
    if let Some(state) = install["state"].as_str() {
        let mut kept = json!({ "state": state });
        for key in ["message", "step", "reason", "details"] {
            if let Some(text) = install[key].as_str() {
                kept[key] = text.into();
            }
        }
        shown.insert("programInstall".into(), kept);
    }
    Value::Object(shown)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct UpdateDetails {
    pub label: String,
    pub title: String,
    pub summary: String,
    pub output: String,
    pub copy: String,
    pub close: String,
}

fn actions(row: &mut Value) -> &mut Vec<Value> {
    row["actions"].as_array_mut().expect("account actions")
}

/// An agent account's own name in Accounts, without its agent, plan or plan placeholder.
/// `Default account` stands only when no name was read at all.
pub(super) fn account_main_name(short: Option<&str>, plan: Option<&str>, line: &str, label: Option<&str>) -> String {
    if let Some(short) = short {
        let mut who = short;
        if let Some(plan) = plan {
            if let Some(rest) = who.strip_prefix(plan) {
                who = if rest.is_empty() { "" } else { rest.strip_prefix(" · ").unwrap_or(who) };
            }
        } else if let Some(rest) = who.strip_prefix("Plan not checked · ") {
            who = rest;
        } else if who == "Plan not checked" {
            who = "";
        }
        if !who.trim().is_empty() {
            return who.to_owned();
        }
    }
    // (An older box or a stand-in without the short name: its line may say who it was signed in as.)
    let line = line.trim();
    if let Some(who) = line.strip_prefix("Signed in as ").or_else(|| line.strip_prefix("Signed in with "))
        && !who.trim().is_empty()
    {
        return who.trim().to_owned();
    }
    if let Some(label) = label.map(str::trim).filter(|label| !label.is_empty()) {
        return label.to_owned();
    }
    "Default account".into()
}

/// The quiet chip an account's plan has: `Free plan`, `Max plan`; none while the plan isn't known.
pub(super) fn plan_chip(plan: Option<&str>) -> Option<String> {
    plan.map(str::trim).filter(|plan| !plan.is_empty()).map(|plan| format!("{plan} plan"))
}

/// Whether an engine (OpenCode) provider is signed in by an API key.
fn key_provider(engine: bool, line: &str) -> bool {
    engine && (line == "API key" || line.starts_with("API key · ") || line.starts_with("From "))
}

pub(super) fn sign_in(entry: &Value, here: bool) -> Value {
    let mut row = account_row(entry, here, "agents");
    let engine = entry["side"] == "engine";
    let state = entry["state"].as_str().unwrap_or_default();
    let name = entry["name"].as_str().unwrap_or_default();
    let detail = entry["line"].as_str().unwrap_or_default();
    let short = entry["metadata"]["accountShortName"].as_str().filter(|s| *s != name && !s.is_empty());
    let healthy = state == "signedIn" && entry["metadata"]["unchecked"] != true;
    let (title, line, glyph, chip) = if engine {
        let provider = name.strip_prefix("OpenCode · ").unwrap_or(name).to_owned();
        // (One being read again keeps its last confirmed row, marked Checking… by account_row.)
        if state == "signedIn" {
            if key_provider(engine, detail) {
                let rest = detail
                    .strip_prefix("API key")
                    .map(|rest| rest.trim_start_matches(" · ").trim().to_owned())
                    .unwrap_or_else(|| detail.to_owned());
                (provider, rest, Some("key"), Some("API key".to_owned()))
            } else {
                let rest = if detail == "Signed in" { String::new() } else { detail.to_owned() };
                (provider, rest, Some("person"), None)
            }
        } else {
            let line = if !provider.is_empty() && state == "problem" && let Some(reason) = detail.strip_suffix(&format!(" · {provider}")) {
                reason.to_owned()
            } else if provider == detail {
                String::new()
            } else {
                detail.to_owned()
            };
            (provider, line, None, None)
        }
    } else if healthy {
        let plan = entry["metadata"]["plan"].as_str().map(str::trim).filter(|plan| !plan.is_empty());
        let mut who = account_main_name(short, plan, detail, entry["metadata"]["accountLabel"].as_str());
        if plan.is_none() && (who == "API key" || who.ends_with(" API key")) {
            let stem = who.strip_suffix(" API key").unwrap_or("").trim();
            who = if stem.is_empty() { "Default account".into() } else { stem.to_owned() };
            (who, String::new(), Some("key"), Some("API key".to_owned()))
        } else {
            (who, String::new(), Some("person"), plan_chip(plan))
        }
    } else {
        let title = if matches!(state, "problem" | "ended") {
            short.or_else(|| entry["metadata"]["accountLabel"].as_str()).unwrap_or("").to_owned()
        } else {
            String::new()
        };
        let line = if !title.is_empty() && state == "problem" && let Some(reason) = detail.strip_suffix(&format!(" · {title}")) {
            reason.to_owned()
        } else if title == detail {
            String::new()
        } else {
            detail.to_owned()
        };
        (title, line, None, None)
    };
    row["value"]["layout"] = json!("signIn");
    if healthy && let Some(end) = entry["metadata"]["signInEndsAt"].as_u64() {
        row["value"]["signInEndsAt"] = end.into();
    }
    if let Some(glyph) = glyph {
        row["value"]["glyph"] = json!(glyph);
    }
    if let Some(chip) = chip {
        row["value"]["chip"] = json!(chip);
    }
    row["title"] = json!(title);
    row["line"] = json!(line);
    if state == "unchecked" {
        row["tone"] = json!("warning");
    }
    for key in ["versionWords", "notice"] {
        row.as_object_mut().unwrap().remove(key);
    }
    if !engine {
        row.as_object_mut().unwrap().remove("busy");
    }
    actions(&mut row).retain_mut(|a| {
        let id = a["id"].as_str().unwrap_or_default();
        if id == "update" || id == "remove" && entry["added"] != true || id == "addAnother" && !engine {
            return false;
        }
        if !matches!(id, "signIn" | "signInAgain") || state == "signedIn" {
            a["placement"] = json!("menu");
            if let Some(title) = a["title"].as_str().filter(|t| !t.ends_with('…') && a["confirm"].is_object()) {
                a["title"] = json!(format!("{title}…"));
            }
        }
        true
    });
    row
}

fn agent_card(own: &Value, children: &[&Value], here: bool, engine_down: &Value) -> Value {
    let id = own["id"].as_str().unwrap_or_default();
    let engine = own["service"] == "opencode";
    let mut head = account_row(own, here, "agents");
    head["id"] = json!(format!("program-{id}"));
    head["value"]["layout"] = json!("program");
    head["line"] = json!("");
    head.as_object_mut().unwrap().remove("tone");
    let mut accounts = Vec::new();
    if !engine && (own["state"] != "signedOut" || children.is_empty()) {
        accounts.push(sign_in(own, here));
    }
    // The agent's own account occupies the first slot even when its row is hidden.
    for (index, entry) in children.iter().enumerate() {
        let mut row = sign_in(entry, here);
        let unchecked = entry["state"] == "unchecked"
            || (entry["state"] == "signedIn" && entry["metadata"]["unchecked"] == true);
        if entry["added"] == true && (entry["state"] == "signedOut" || (unchecked && row["title"].as_str() == Some(""))) {
            let label = entry["metadata"]["accountLabel"].as_str().filter(|s| !s.trim().is_empty());
            row["title"] = match label {
                Some(label) => json!(label),
                None => json!(format!("{} account {}", own["name"].as_str().unwrap_or_default(), index + 2)),
            };
        }
        accounts.push(row);
    }
    // Two accounts whose checks timed out are told apart by their slot, while one account's
    // common warning stays as concise as it was.
    if accounts.len() > 1
        && accounts[0]["title"].as_str() == Some("")
        && (own["state"] == "unchecked" || (own["state"] == "signedIn" && own["metadata"]["unchecked"] == true))
    {
        accounts[0]["title"] = json!(format!("{} account 1", own["name"].as_str().unwrap_or_default()));
    }
    let failed = head["notice"].is_object();
    let unchecked = said_check(own, &mut head);
    actions(&mut head).retain_mut(|a| match a["id"].as_str() {
        Some("update") => {
            if failed { a["title"] = json!("Try Again"); }
            true
        }
        Some("remove") => true,
        _ => false,
    });

    // The catalog can put addAnother on the first added slot when the
    // terminal sign-in is unused. Keep its sign-in target and sheet.
    let add_id = if engine { "signIn" } else { "addAnother" };
    let empty = children.is_empty() && own["state"] == "signedOut";
    if engine && engine_down.is_object() {
        if engine_down["reason"] != "providersRefreshing" && let Some(why) = engine_down["message"].as_str() {
            head["line"] = json!(why);
            head["tone"] = json!("warning");
        }
    } else if engine && empty {
        accounts.push(sign_in(own, here));
    } else if !empty && own["state"] != "unchecked" && own["metadata"]["unchecked"] != true {
        let add = std::iter::once(own).chain(children.iter().copied())
            .filter(|r| r["side"] != "engine")
            .find_map(|entry| actions(&mut account_row(entry, here, "agents")).iter().find(|a| a["id"] == add_id).cloned());
        if let Some(mut add) = add {
            add["title"] = json!(if engine { "Add Provider" } else { "Add Account" });
            add["placement"] = json!("button");
            actions(&mut head).push(add);
        }
    }
    if engine && !empty && !engine_down.is_object()
        && let Some(problem) = own["line"].as_str().filter(|s| !s.is_empty() && *s != "Installed")
    {
        head["line"] = json!(problem);
        head["tone"] = json!("warning");
    }
    if failed {
        let update = &own["metadata"]["programUpdate"];
        let name = own["name"].as_str().unwrap_or_default();
        let summary = head["notice"]["words"].as_str().unwrap_or_default();
        let message = update["message"].as_str().unwrap_or(summary);
        let output = message.strip_prefix(summary).and_then(|s| s.strip_prefix("\n\n")).unwrap_or(message);
        head["value"]["details"] = json!(UpdateDetails {
            label: "Details".into(), title: format!("Couldn’t update {name}"),
            summary: summary.into(), output: output.into(), copy: "Copy".into(), close: "Close".into(),
        });
    }
    if versioned(own) && !busy_with_versions(own) {
        // (Where the check failed, it's the way to try it again.)
        let (title, placement) = if unchecked { ("Try Again", "button") } else { ("Check for Updates", "menu") };
        let check = json!({"id":"checkUpdates","title":title,"placement":placement,"style":"default","busyWords":"Checking…"});
        let menu = actions(&mut head).iter().position(|action| action["placement"] == "menu").unwrap_or(actions(&mut head).len());
        actions(&mut head).insert(menu, check);
    }
    early_versions(own, &mut head);
    let mut rows = vec![head];
    rows.extend(accounts);
    json!({"id":format!("agent-{id}"), "rows":rows})
}

/// An agent on an early version says so on its card, and its menu has the way back.
fn early_versions(own: &Value, head: &mut Value) {
    let meta = &own["metadata"];
    if meta["early"] != true {
        return;
    }
    head["value"]["chip"] = json!("Early");
    if meta["programUpdate"]["state"] == "updating" {
        return;
    }
    // (The installed one may not have said its version.)
    let title = meta["goBack"].as_str().map_or_else(|| "Go Back".into(), |normal| format!("Go Back to {normal}"));
    let back = json!({"id":"goBack","title":title,"placement":"menu","style":"default","busyWords":"Going back…"});
    // (After Check for Updates, before what takes the agent away.)
    let actions = actions(head);
    let at = actions.iter().rposition(|action| action["placement"] == "menu" && action["id"] != "remove")
        .map_or_else(|| actions.iter().position(|action| action["placement"] == "menu").unwrap_or(actions.len()), |at| at + 1);
    actions.insert(at, back);
}

/// An agent whose program has versions of its own to check, also while the one here is still being
/// read. (Grok Build's comes with Kuvo.)
pub(super) fn versioned(own: &Value) -> bool {
    own["metadata"]["version"].is_string() || own["metadata"]["versionChecked"].is_boolean()
}

fn checking(own: &Value) -> bool {
    own["metadata"]["updateCheck"]["state"] == "checking"
}

fn busy_with_versions(own: &Value) -> bool {
    checking(own) || own["metadata"]["programUpdate"]["state"] == "updating"
}

/// What a person's check of an agent's newest version came to, on its card: whether it couldn't be
/// read, which is a notice there. `Up to date` takes an answer.
fn said_check(own: &Value, head: &mut Value) -> bool {
    let meta = &own["metadata"];
    if !versioned(own) || head["notice"].is_object() || head["busy"].is_string() {
        return false;
    }
    match meta["updateCheck"]["state"].as_str() {
        Some("checking") => head["busy"] = json!("Checking…"),
        Some("checked") if meta["outdated"] == true => {}
        Some("checked") if meta["latestVersion"].is_string() => head["standing"] = json!({"words":"Up to date","icon":"check"}),
        Some("checked") => head["standing"] = json!({"words":"Newest unknown"}),
        Some("failed") => {
            head["notice"] = json!({"words":"Couldn’t check for updates\nIts newest version couldn’t be read","tone":"warning"});
            return true;
        }
        _ => {}
    }
    false
}

/// The heading over the agents' cards: every agent checked at once, and all of them updated once
/// more than one can be.
fn updates_heading(programs: &[&Value]) -> Option<Value> {
    let checked: Vec<_> = programs.iter().filter(|own| versioned(own)).collect();
    if checked.is_empty() {
        return None;
    }
    let mut row = json!({"id":"agents-updates","title":"Coding Agents","line":"","kind":"actions","value":{"layout":"updates"}});
    let updates = checked.iter().filter(|own| own["metadata"]["updateAll"] == true).count();
    let checking = checked.iter().any(|own| checking(own));
    if checking {
        row["busy"] = json!("Checking…");
    }
    row["actions"] = if updates > 1 && !checking {
        row["line"] = json!(format!("{updates} updates"));
        json!([{"id":"updateAll","title":"Update All","placement":"button","style":"default","busyWords":"Starting updates…"}])
    } else {
        let mut check = json!({"id":"checkUpdates","title":"Check for Updates","placement":"button","style":"default","busyWords":"Checking…"});
        if checking {
            check["can"] = json!({"why":"It’s checking already."});
        }
        json!([check])
    };
    Some(json!({"id":"agents-updates","rows":[row]}))
}

pub fn page(catalog: &Value, here: bool) -> Value {
    const ORDER: [&str;6] = ["claude","codex","antigravity","cursor","grok","opencode"];
    let entries = catalog["agents"].as_array().into_iter().flatten();
    let mut programs: Vec<_> = entries.clone().filter(|r| r["side"] != "engine" && r["added"] != true).collect();
    programs.sort_by_key(|r| ORDER.iter().position(|s| r["service"] == *s).unwrap_or(ORDER.len()));
    let mut groups = Vec::new();
    let mut more = Vec::new();
    let down = catalog["agentsDown"].is_object();
    if let Some(why) = catalog["agentsDown"]["message"].as_str() {
        let action = &catalog["agentsDown"]["action"];
        let retry = action["label"].as_str().filter(|_| action["route"] == "kuvo/agents/start")
            .map(|label| json!({"id":"startAgents","title":label,"placement":"button","busyWords":"Restarting…"}));
        groups.push(json!({"id":"agents-status","rows":[{"id":"coding-agents-unavailable","title":why,
            "value":{"layout":"agentsDown"},"kind":"actions","tone":"warning","actions":retry.into_iter().collect::<Vec<_>>()}]}));
    }
    if down && !programs.iter().any(|r| r["service"] == "opencode") {
        let rows: Vec<_> = entries.clone().filter(|r| r["side"] == "engine").map(|r| sign_in(r, here)).collect();
        if !rows.is_empty() {
            groups.push(json!({"id":"agent-opencode-agent","title":"OpenCode","rows":rows}));
        }
    }
    let listed: Vec<_> = programs.iter().copied().filter(|own| own["section"] != "addCodingAgent" && own["state"] != "notInstalled").collect();
    let heading = updates_heading(&listed).filter(|_| !down);
    let headed = heading.is_some();
    groups.extend(heading);
    for own in programs {
        if own["section"] == "addCodingAgent" || own["state"] == "notInstalled" {
            more.push(account_row(own, here, "agents"));
            continue;
        }
        let children = entries.clone().filter(|r| {
            if own["service"] == "opencode" {
                r["side"] == "engine"
            } else {
                r["added"] == true && r["side"] != "engine" && r["service"] == own["service"]
            }
        }).collect::<Vec<_>>();
        groups.push(agent_card(own, &children, here, &catalog["engineDown"]));
    }
    if !headed && let Some(first) = groups.iter_mut().find(|g| g["rows"][0]["value"]["layout"] == "program") {
        first["title"] = json!("Coding Agents");
    }
    if down {
        for row in groups.iter_mut().flat_map(|g| g["rows"].as_array_mut().unwrap()).chain(&mut more) {
            if row["value"]["layout"] == "agentsDown" { continue; }
            row["actions"] = json!([]);
            row.as_object_mut().unwrap().remove("busy");
        }
    }
    let other: Vec<_> = catalog["engine"].as_array().into_iter().flatten().map(|r| account_row(r, here, "engine")).collect();
    if !other.is_empty() {
        groups.push(json!({"id":"providers","title":"Other Accounts","rows":other}));
    }
    if !more.is_empty() {
        groups.push(json!({"id":"add-agent","title":"More Coding Agents","rows":more}));
    }
    json!({"id":"accounts","title":"Accounts","groups":groups})
}

#[test]
fn added_accounts_keep_distinct_rows_before_sign_in() {
    let mut catalog = json!({"agents":[
        {"id":"codex-cli","name":"Codex","service":"codex","state":"signedOut"},
        {"id":"codex-cli@a","name":"Codex","service":"codex","state":"signedOut","added":true},
        {"id":"codex-cli@b","name":"Codex","service":"codex","state":"signedOut","added":true}
    ]});
    let first = page(&catalog, true);
    let rows = &first["groups"][0]["rows"];
    assert_eq!(rows[1]["value"]["id"], "codex-cli@a");
    assert_eq!(rows[2]["value"]["id"], "codex-cli@b");
    assert_ne!(rows[1]["title"], rows[2]["title"]);
    catalog["agents"][1]["metadata"] = json!({"accountLabel":"fixture-a"});
    let renamed = page(&catalog, true);
    assert_eq!(renamed["groups"][0]["rows"][1]["title"], "fixture-a");
    assert_eq!(renamed["groups"][0]["rows"][2]["title"], rows[2]["title"]);
}

#[test]
fn two_accounts_whose_sign_in_checks_timed_out_keep_distinct_rows() {
    let line = "Couldn’t check the sign-in just now";
    let mut catalog = json!({"agents":[
        {"id":"codex-cli","name":"Codex","service":"codex","state":"signedIn","line":line,"metadata":{"unchecked":true,"accountShortName":"Plan not checked · Default account"}},
        {"id":"codex-cli@a","name":"Codex","service":"codex","state":"signedIn","line":line,"added":true,"metadata":{"unchecked":true,"accountShortName":"Plan not checked · Account a"}},
        {"id":"codex-cli@b","name":"Codex","service":"codex","state":"signedIn","line":line,"added":true,"metadata":{"unchecked":true,"accountShortName":"Plan not checked · Account b"}}
    ]});
    let first = page(&catalog, true);
    let rows = first["groups"][0]["rows"].as_array().unwrap();
    let accounts: Vec<_> = rows.iter().filter(|row| row["value"]["layout"] == "signIn").collect();
    assert_eq!(accounts.len(), 3);
    assert!(accounts.iter().all(|row| row["line"] == "Couldn’t check the sign-in just now"));
    let titles: Vec<_> = accounts.iter().map(|row| row["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Codex account 1", "Codex account 2", "Codex account 3"]);
    // Accounts whose checks timed out before any sign-in read are told apart too.
    for account in catalog["agents"].as_array_mut().unwrap() {
        account["state"] = json!("unchecked");
        account["metadata"].as_object_mut().unwrap().remove("unchecked");
    }
    let second = page(&catalog, true);
    let rows = second["groups"][0]["rows"].as_array().unwrap();
    let titles: Vec<_> = rows.iter().filter(|row| row["value"]["layout"] == "signIn").map(|row| row["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["Codex account 1", "Codex account 2", "Codex account 3"]);
    // A single account keeps its concise common warning with no extra title.
    catalog["agents"] = json!([{"id":"codex-cli","name":"Codex","service":"codex","state":"unchecked","line":line,"metadata":{}}]);
    let single = page(&catalog, true);
    let row = &single["groups"][0]["rows"][1];
    assert_eq!((row["title"].as_str(), row["line"].as_str()), (Some(""), Some(line)));
}

#[test]
fn a_signed_in_row_names_the_account_and_puts_its_plan_in_a_quiet_chip() {
    let row = sign_in(&json!({
        "id":"codex-cli","name":"Codex","service":"codex","state":"signedIn",
        "line":"Free · sam@example.test",
        "metadata":{"accountName":"Codex · Free · sam@example.test","accountShortName":"Free · sam@example.test","plan":"Free"}
    }), true);
    assert_eq!((row["title"].as_str(), row["line"].as_str()), (Some("sam@example.test"), Some("")));
    assert_eq!((row["value"]["glyph"].as_str(), row["value"]["chip"].as_str()), (Some("person"), Some("Free plan")));

    // An added account keeps its label beside the login, under its name.
    let added = sign_in(&json!({
        "id":"claude-code@w0rk","name":"Claude Code · Work","service":"claude","state":"signedIn","added":true,
        "line":"Max · sam@studio.example · Work",
        "metadata":{"accountLabel":"Work","accountName":"Claude Code · Max · sam@studio.example · Work","accountShortName":"Max · sam@studio.example · Work","plan":"Max"}
    }), true);
    assert_eq!((added["title"].as_str(), added["line"].as_str()), (Some("sam@studio.example · Work"), Some("")));
    assert_eq!((added["value"]["glyph"].as_str(), added["value"]["chip"].as_str()), (Some("person"), Some("Max plan")));
}

#[test]
fn an_unknown_plan_says_nothing_and_default_account_stands_only_without_a_name() {
    let unknown = sign_in(&json!({
        "id":"antigravity","name":"Antigravity","service":"antigravity","state":"signedIn",
        "line":"Plan not checked · sam@example.test",
        "metadata":{"accountName":"Antigravity · Plan not checked · sam@example.test","accountShortName":"Plan not checked · sam@example.test"}
    }), true);
    assert_eq!((unknown["title"].as_str(), unknown["line"].as_str()), (Some("sam@example.test"), Some("")));
    assert_eq!(unknown["value"]["glyph"], "person");
    assert!(unknown["value"].get("chip").is_none(), "no plan chip when no plan was read");

    let default = sign_in(&json!({
        "id":"cursor","name":"Grok Build","service":"cursor","state":"signedIn",
        "line":"Plan not checked · Default account",
        "metadata":{"accountName":"Grok Build · Plan not checked · Default account","accountShortName":"Plan not checked · Default account"}
    }), true);
    assert_eq!(default["title"], "Default account");
    assert!(default["value"].get("chip").is_none());
    assert_eq!(default["value"]["glyph"], "person");

    // A plan read on an account with no login still names it "Default account" beside its plan.
    let planned = sign_in(&json!({
        "id":"codex-cli","name":"Codex","service":"codex","state":"signedIn","line":"Pro",
        "metadata":{"accountName":"Codex · Pro","accountShortName":"Pro","plan":"Pro"}
    }), true);
    assert_eq!((planned["title"].as_str(), planned["value"]["chip"].as_str()), (Some("Default account"), Some("Pro plan")));
}

#[test]
fn an_api_key_provider_has_a_key_glyph_and_an_api_key_chip() {
    let go = sign_in(&json!({
        "id":"opencode-go","name":"OpenCode Go","side":"engine","state":"signedIn","line":"API key","metadata":{}
    }), true);
    assert_eq!((go["title"].as_str(), go["line"].as_str()), (Some("OpenCode Go"), Some("")));
    assert_eq!((go["value"]["glyph"].as_str(), go["value"]["chip"].as_str()), (Some("key"), Some("API key")));

    // A named key keeps its name under the provider, once.
    let named = sign_in(&json!({
        "id":"openrouter","name":"OpenCode · OpenRouter","side":"engine","state":"signedIn","line":"API key · Team key","metadata":{}
    }), true);
    assert_eq!((named["title"].as_str(), named["line"].as_str()), (Some("OpenRouter"), Some("Team key")));
    assert_eq!((named["value"]["glyph"].as_str(), named["value"]["chip"].as_str()), (Some("key"), Some("API key")));

    // A coding agent signed in with a key says so beside the key's provider.
    let codex = sign_in(&json!({
        "id":"codex-cli","name":"Codex","service":"codex","state":"signedIn","line":"OpenAI API key",
        "metadata":{"accountName":"Codex · OpenAI API key","accountShortName":"OpenAI API key"}
    }), true);
    assert_eq!((codex["title"].as_str(), codex["line"].as_str()), (Some("OpenAI"), Some("")));
    assert_eq!((codex["value"]["glyph"].as_str(), codex["value"]["chip"].as_str()), (Some("key"), Some("API key")));

    // An ended sign-in is a warning as before, with no glyph or chip.
    let ended = sign_in(&json!({
        "id":"gitlab","name":"OpenCode · GitLab Duo","side":"engine","state":"ended","line":"Sign-in ended","metadata":{}
    }), true);
    assert_eq!((ended["title"].as_str(), ended["line"].as_str()), (Some("GitLab Duo"), Some("Sign-in ended")));
    assert!(ended["value"].get("glyph").is_none() && ended["value"].get("chip").is_none());
    assert_eq!(ended["tone"], "warning");
}

#[test]
fn a_provider_being_read_again_keeps_its_confirmed_row() {
    for line in ["API key", "API key · Team key", "Signed in"] {
        let mut entry = json!({"id":"openai","name":"OpenCode · OpenAI","side":"engine","state":"signedIn","line":line,"metadata":{}});
        let confirmed = sign_in(&entry, true);
        entry["metadata"]["unchecked"] = json!(true);
        let again = sign_in(&entry, true);
        assert_eq!((&again["title"], &again["line"]), (&confirmed["title"], &confirmed["line"]), "{line}");
        assert_eq!((&again["value"]["glyph"], &again["value"]["chip"]), (&confirmed["value"]["glyph"], &confirmed["value"]["chip"]), "{line}");
        assert_eq!(again["busy"], "Checking…");
    }
}

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub const MARKS: &[super::marks::Marked] = &[
    super::marks::does("*", Some("checkUpdates")),
    super::marks::does("*", Some("rename")),
    super::marks::asks("*", Some("startAgents")),
    super::marks::asks("*", Some("install")),
    super::marks::asks("*", Some("update")),
    super::marks::asks("*", Some("updateAll")),
    super::marks::asks("*", Some("goBack")),
    super::marks::asks("*", Some("disconnect")),
    super::marks::asks("*", Some("signOut")),
    super::marks::asks("*", Some("remove")),
    super::marks::never("*", Some("signIn"), "Only the person signs in: Settings › Accounts."),
    super::marks::never("*", Some("signInAgain"), "Only the person signs in: Settings › Accounts."),
    super::marks::never("*", Some("addAnother"), "Only the person signs in: Settings › Accounts."),
];
