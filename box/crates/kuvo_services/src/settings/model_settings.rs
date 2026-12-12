//! The computer describes its accounts, model defaults, and usage notice settings.
use super::pages::{computer_title, said};
use super::*;

fn card(id: &str, title: &str, rows: Vec<Value>) -> Value {
    let mut result = group(id, rows);
    result["title"] = json!(title);
    result
}
fn unavailable(id: &str, title: &str, words: &str) -> Value {
    card(
        id,
        title,
        vec![
            json!({"id":format!("{id}-unavailable"),"title":words,"kind":"status","tone":"warning"}),
        ],
    )
}

fn account_row(entry: &Value, here: bool, fallback_side: &str) -> Value {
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
                "install"=>"Installing…","update"=>"Starting update…","disconnect"=>"Disconnecting…",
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
    if update["state"] == "failed" {
        row["notice"] = json!({"words":format!("Couldn’t update {name}"),"tone":"warning"});
    } else if update["state"] == "updating" {
        row["busy"] = json!("Updating…");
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

const START_AGENTS: &str = "kuvo/agents/start";
const AGENT_STATUS: &str = "coding-agents-unavailable";

fn agent_status(down: &Value) -> Value {
    let mut status = json!({"id":AGENT_STATUS,"kind":"status","title":"","line":down["message"]});
    if down["reason"] != "agentsRestarting" {
        status["tone"] = json!("warning");
    }
    let offer = &down["action"];
    if down["reason"] == "agentsDown"
        && offer["route"] == START_AGENTS
        && let Some(label) = offer["label"].as_str().filter(|label| !label.trim().is_empty())
    {
        status["kind"] = json!("actions");
        status["icon"] = json!("bot");
        status["actions"] = json!([{"id":"try-again","title":label,"busyWords":"Starting…"}]);
    }
    status
}

// The limits and notices routes can refuse with the same sentence as the catalog.
// Keep independent problems and every successful part of Usage.
pub(super) fn shared_agent_status(accounts: &Value, usage: &mut Value) {
    let Some(reason) = find_row(accounts, AGENT_STATUS).and_then(|s| s["line"].as_str()) else {
        return;
    };
    if let Some(groups) = usage["groups"].as_array_mut() {
        groups.retain(|group| {
            !matches!(group["rows"][0]["id"].as_str(), Some("cap-accounts-unavailable" | "notices-unavailable"))
                || group["rows"][0]["title"] != reason
        });
    }
}

fn last_seen(entry: &Value, account: &Value) -> Value {
    // Never retain actions, progress or an assertion of current status.
    let mut identity = json!({"id":account["id"],"title":account["title"],"kind":"status"});
    if let Some(mark) = account.get("mark") {
        identity["mark"] = mark.clone();
    }
    if entry["state"] == "signedIn"
        && entry["metadata"]["unchecked"] != true
        && let Some(line) = entry["line"].as_str().filter(|line| !line.is_empty())
    {
        identity["line"] = json!(format!("Last seen · {line}"));
    }
    identity
}

pub async fn accounts(ctx: &Context) -> Value {
    let route = if ctx.searching {
        "kuvo/accounts/catalog?layout=rows&passive=1"
    } else {
        "kuvo/accounts/catalog?layout=rows&deferVersions=1"
    };
    let catalog = match ctx.ask(Method::GET, route, None).await {
        Ok(catalog) => catalog,
        Err(e) => {
            return page(
                "accounts",
                "Accounts",
                vec![unavailable(
                    "coding-agents",
                    "Coding Agents",
                    &said(e, "Accounts couldn’t be read.").await,
                )],
            );
        }
    };
    let here = super::pages::from_here(ctx);
    let agents = catalog["agents"].as_array().into_iter().flatten();
    let mut groups = Vec::new();
    let down = &catalog["agentsDown"];
    let mut rows = Vec::new();
    if down["message"].is_string() {
        rows.push(agent_status(down));
    }
    // In the rows layout OpenCode providers also appear in "agents". They
    // remain live during an outage and must never be copied from a prior read.
    let mut known = Vec::new();
    if down["reason"] == "agentsRestarting" {
        let previous = ctx.settings.known_agents.lock().expect("known accounts");
        rows.extend(previous.iter().cloned());
    }
    let mut removed = Vec::new();
    for entry in agents {
        if !down.is_null() && entry["side"] != "engine" {
            continue;
        }
        let account = account_row(entry, here, "agents");
        if entry["section"] == "addCodingAgent" {
            removed.push(account);
            continue;
        }
        if !ctx.searching && entry["side"] != "engine" && entry["state"] != "notInstalled" {
            known.push(last_seen(entry, &account));
        }
        rows.push(account);
    }
    if !ctx.searching && down.is_null() && catalog["agents"].is_array() {
        *ctx.settings.known_agents.lock().expect("known accounts") = known;
    }
    groups.push(card("coding-agents", "Coding Agents", rows));
    if !removed.is_empty() {
        groups.push(card("add-agent", "Add a Coding Agent", removed));
    }
    let apart = catalog["engine"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| account_row(entry, here, "engine"))
        .collect::<Vec<_>>();
    if !apart.is_empty() {
        groups.push(card("providers", "Plans and Providers", apart));
    }
    if let Some(why) = catalog["engineDown"]["message"].as_str()
        && down["message"] != why
    {
        groups.push(unavailable("engine", "OpenCode’s Providers", why));
    }
    page("accounts", "Accounts", groups)
}

const MODELS: &[(&str, &[&str], &str, &str, &str)] = &[
    (
        "new-model",
        &["model"],
        "Model for new sessions",
        "New sessions use the model you picked last; this one is for when there’s none.",
        "The engine’s choice",
    ),
    (
        "title-model",
        &["agents", "title", "model"],
        "Model for session titles",
        "A small, fast model is enough for titles.",
        "The session’s model",
    ),
    (
        "subagent-model",
        &["subagent_model"],
        "Subagents use",
        "For the parts of a task an agent hands off, in every session here.",
        "Same as the conversation",
    ),
];
fn at_path<'a>(config: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(config, |value, key| &value[*key])
}

pub async fn models(ctx: &Context) -> Value {
    let (config, offered) = tokio::join!(
        ctx.ask(Method::GET, "kuvo/config", None),
        ctx.ask(Method::GET, "kuvo/models/offered?for=defaults", None)
    );
    let config = match config {
        Ok(config) => config,
        Err(e) => {
            return page(
                "models",
                "Models",
                vec![unavailable(
                    "defaults",
                    "Defaults",
                    &said(e, "Settings couldn’t be read.").await,
                )],
            );
        }
    };
    let mut groups = Vec::new();
    let choices: Vec<_> = offered.as_ref().ok().and_then(|v| v["models"].as_array()).into_iter().flatten().filter_map(|model| {
        let provider = model["providerID"].as_str()?;
        let id = model["id"].as_str()?;
        let title = model["name"].as_str().unwrap_or(id);
        Some(json!({"id":format!("{provider}/{id}"),"title":title,"model":{"providerID":provider,"id":id}}))
    }).collect();
    let rows = MODELS.iter().map(|(id,path,title,line,none)| {
        let raw = at_path(&config,path);
        let current = raw.as_str().unwrap_or("automatic");
        let mut choices = choices.clone();
        choices.insert(0,json!({"id":"automatic","title":none}));
        if !choices.iter().any(|choice| choice["id"] == current) {
            choices.push(json!({"id":current,"title":current}));
        }
        let can = if !offered.as_ref().is_ok_and(|answer| answer["known"]["engine"] == true) { json!({"why":"The models offered couldn’t be read."}) } else if !raw.is_null() && !raw.is_string() { json!({"why":"This model is set in the settings file."}) } else { json!(true) };
        let mut words = choices.iter().find(|choice| choice["id"] == current).and_then(|choice| choice["title"].as_str()).unwrap_or(current).to_owned();
        if *id == "new-model" && current != "automatic" {
            let chosen = kuvo_store::new_sessions::read(&ctx.settings.home);
            if let Some(level) = chosen.thinking {
                words.push_str(" · ");
                words.push_str(&new_sessions::thinking_title(&level));
            }
        }
        json!({"id":id,"title":title,"line":line,"kind":"choice","value":current,"choices":choices,"can":can,"words":words})
    }).collect();
    groups.push(card("defaults", "Defaults", rows));
    page("models", "Models", groups)
}

pub async fn change_model(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let (_, path, _, _, _) = MODELS
        .iter()
        .find(|(id, _, _, _, _)| at["id"] == *id)
        .ok_or_else(no_action)?;
    let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
    let actual = at_path(&config, path);
    if actual.as_str().unwrap_or("automatic") != at["value"] {
        return Err(stale(models(ctx).await));
    }
    let value = if value == "automatic" {
        Value::Null
    } else {
        value.clone()
    };
    ctx.ask(
        Method::PATCH,
        "kuvo/config",
        Some(json!({"changes":[{"path":path,"value":value,"was":actual}]})),
    )
    .await?;
    Ok(())
}

const NOTICES: &[(&str, &str, &str)] = &[
    (
        "underTenPercent",
        "Almost Out",
        "When a limit drops below 10% left.",
    ),
    (
        "healthyToClose",
        "Cutting It Close",
        "When a limit is on pace to end with little left.",
    ),
    (
        "closeToRunningOut",
        "Will Run Out",
        "When a limit is on pace to run out before it starts over.",
    ),
];
const USAGE: &str = "kuvo/agents/api/kuvo/usage/settings";

/// No saved notification unit is a confirmed default (all off), not an
/// unread list. The usage service itself reads this absence as no notices.
fn notifications(data: &Value) -> Option<Value> {
    let settings = data["settings"].as_object()?;
    let versions = data["versions"].as_object()?;
    match settings.get("notifications") {
        Some(value) if NOTICES.iter().all(|(id, _, _)| value[*id].is_boolean()) => {
            Some(value.clone())
        }
        None if !versions.contains_key("notifications") => Some(json!({
            "underTenPercent":false,"healthyToClose":false,"closeToRunningOut":false
        })),
        _ => None,
    }
}
pub async fn usage(ctx: &Context) -> Value {
    let (read, name, accounts) = tokio::join!(ctx.ask(Method::GET, USAGE, None), computer_title(ctx),
        ctx.ask(Method::GET, "kuvo/agents/api/kuvo/limits", None));
    let answer = match read {
        Ok(v) => v,
        Err(e) => {
            return page(
                "usage",
                "Usage",
                vec![unavailable(
                    "notices",
                    "Notices",
                    &said(e, "Usage notices couldn’t be read.").await,
                )],
            );
        }
    };
    let data = answer.get("data").unwrap_or(&answer);
    let notifications = notifications(data).unwrap_or_default();
    let can = if ctx.settings.setup.usage_setup().is_some_and(|setup| !setup.primary) {
        json!({"why":"Change your setup’s usage settings on its main computer."})
    } else { json!(true) };
    let rows = NOTICES.iter().map(|(id,title,line)| {
        match notifications[*id].as_bool() {
            Some(on) => json!({"id":id,"title":title,"line":line,"kind":"switch","value":on,"can":can,"based":data["versions"]["notifications"]}),
            None => json!({"id":id,"title":title,"line":"Couldn’t read this setting.","kind":"status","tone":"warning"}),
        }
    }).collect();
    let mut notices = card("notices", "Notices", rows);
    notices["note"] = json!(format!(
        "Sent by {}, to every app that connects to it.",
        super::pages::in_words(&name)
    ));
    let mut groups = vec![notices];
    use crate::usage::caps::{Caps, Thresholds, rows as cap_rows};
    let caps = serde_json::from_value::<Caps>(data["settings"]["pauseCaps"].clone()).ok()
        .or_else(|| data["versions"]["pauseCaps"].is_null().then(Caps::default));
    if let Some(caps) = caps {
        let based = &data["versions"]["pauseCaps"];
        let mut defaults = card("pause-caps", "Pause at a share of a plan",
            cap_rows("cap-default-", &caps.default, false, &can, based));
        defaults["note"] = json!("Applies to new turns, not work already under way. Each conversation can set its own cap; an account's cap is a ceiling for every conversation using it.");
        groups.push(defaults);
        match accounts {
            Ok(answer) => {
                if let Some(rows) = answer["data"]["rows"].as_array() {
                    if answer["data"]["pendingComputers"].as_array().is_some_and(|pending| !pending.is_empty()) {
                        groups.push(unavailable("cap-accounts-pending", "Account caps", "Waiting for limits from your other computers."));
                    }
                    for row in rows {
                        let Some(id) = row["id"].as_str() else { continue; };
                        let Some(title) = row["title"].as_str() else { continue; };
                        let mut title = title.to_owned();
                        if let Some(plan) = row["plan"].as_str().filter(|plan| !plan.is_empty() && !title.contains(*plan)) {
                            title = format!("{title} · {plan}");
                        }
                        let computers = row["boxes"].as_array().into_iter().flatten().filter_map(|b| b["name"].as_str()).collect::<Vec<_>>();
                        if !computers.is_empty() { title = format!("{title} — {}", computers.join(", ")); }
                        if !row["windows"].as_array().is_some_and(|windows| windows.iter().any(|w| matches!(w["minutes"].as_u64(), Some(300 | 10080)))) { continue; }
                        let empty = Thresholds::default();
                        let threshold = caps.accounts.get(id).unwrap_or(&empty);
                        let mut settings = cap_rows(&format!("cap-account-{id}:"), threshold, false, &can, based);
                        settings.retain(|setting| row["windows"].as_array().is_some_and(|windows| windows.iter().any(|w| {
                            w["minutes"] == if setting["id"].as_str().is_some_and(|s| s.ends_with(":session")) { 300 } else { 10080 }
                        })));
                        groups.push(card(&format!("cap-account-{id}"), &title, settings));
                    }
                } else {
                    groups.push(unavailable("cap-accounts", "Account caps", "Account limits couldn’t be read."));
                }
            }
            Err(error) => groups.push(unavailable("cap-accounts", "Account caps", &said(error, "Account limits couldn’t be read.").await)),
        }
    } else {
        groups.push(unavailable("pause-caps", "Pause at a share of a plan", "Usage caps couldn’t be read."));
    }
    let mut result = page("usage", "Usage", groups);
    result["notes"] = json!(
        data["notificationAvailability"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|n| n["available"] == false && n["message"].is_string())
            .map(|n| json!({"words":n["message"],"tone":"warning"}))
            .collect::<Vec<_>>()
    );
    result
}
pub async fn change_usage(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let id = at["id"].as_str().ok_or_else(no_action)?;
    if id.starts_with("cap-") {
        let answer = ctx.ask(Method::GET, USAGE, None).await?;
        let data = answer.get("data").unwrap_or(&answer);
        let mut caps = serde_json::from_value::<crate::usage::caps::Caps>(data["settings"]["pauseCaps"].clone()).ok()
            .or_else(|| data["versions"]["pauseCaps"].is_null().then(crate::usage::caps::Caps::default))
            .ok_or_else(|| bad("Usage caps couldn’t be read."))?;
        if data["versions"]["pauseCaps"] != at["based"] { return Err(stale(usage(ctx).await)); }
        let percent = value.as_str().and_then(|v| v.parse::<u8>().ok()).filter(|p| *p <= 100)
            .ok_or_else(|| bad("Choose a percentage from 0 to 100."))?;
        let (threshold, field) = if let Some(field) = id.strip_prefix("cap-default-") {
            (&mut caps.default, field)
        } else if let Some((account, field)) = id.strip_prefix("cap-account-").and_then(|id| id.rsplit_once(':')) {
            (caps.accounts.entry(account.to_owned()).or_default(), field)
        } else { return Err(no_action()); };
        match field {
            "session" => threshold.session = Some(percent),
            "weekly" => threshold.weekly = Some(percent),
            _ => return Err(no_action()),
        }
        let answer = ctx.ask(Method::PUT, USAGE, Some(json!({"pauseCaps":caps,"based":{"pauseCaps":at["based"]}}))).await?;
        if answer["data"]["stale"].as_array().is_some_and(|parts| parts.iter().any(|part|part == "pauseCaps")) {
            return Err(stale(usage(ctx).await));
        }
        return Ok(());
    }
    if !NOTICES.iter().any(|(key, _, _)| *key == id) {
        return Err(no_action());
    }
    let answer = ctx.ask(Method::GET, USAGE, None).await?;
    let data = answer.get("data").unwrap_or(&answer);
    let mut notifications = notifications(data).ok_or_else(|| {
        refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "Usage notices couldn’t be read.",
        )
    })?;
    if notifications[id] != at["value"] || data["versions"]["notifications"] != at["based"] {
        return Err(stale(usage(ctx).await));
    }
    notifications[id] = value.clone();
    let answer = ctx
        .ask(
            Method::PUT,
            USAGE,
            Some(json!({"notifications":notifications,"based":{"notifications":at["based"]}})),
        )
        .await?;
    if answer["data"]["stale"]
        .as_array()
        .is_some_and(|parts| parts.iter().any(|part| part == "notifications"))
    {
        return Err(stale(usage(ctx).await));
    }
    Ok(())
}

pub async fn act_account(
    ctx: &Context,
    row: &Value,
    action: &Value,
    values: &Value,
) -> Result<(), Refusal> {
    if row["id"] == AGENT_STATUS && action["id"] == "try-again" {
        // The action has just been revalidated. A failed start reports its
        // latest state on the refreshed page, without a second error above it.
        return match ctx.ask(Method::POST, START_AGENTS, None).await {
            Err(error) if error.status() == StatusCode::SERVICE_UNAVAILABLE => Ok(()),
            result => result.map(|_| ()),
        };
    }
    let id = row["value"]["id"].as_str().ok_or_else(no_action)?;
    let id = percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC);
    let (method, path, body) = match action["id"].as_str() {
        Some("install") => (
            Method::POST,
            format!("kuvo/agents/api/integration/{id}/install"),
            json!({}),
        ),
        Some("update") => (
            Method::POST,
            format!("kuvo/agents/api/kuvo/updates/{id}"),
            json!({}),
        ),
        Some("rename") => {
            let label = values["label"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| bad("Give the account a name."))?;
            (
                Method::PATCH,
                format!("kuvo/agents/api/kuvo/accounts/{id}"),
                json!({"label":label}),
            )
        }
        Some("disconnect") => (
            Method::POST,
            format!("kuvo/accounts/{id}/forget"),
            json!({}),
        ),
        Some("remove") => (
            Method::DELETE,
            format!("kuvo/agents/api/kuvo/accounts/{id}"),
            Value::Null,
        ),
        Some("signOut") => (
            Method::POST,
            format!("kuvo/agents/api/integration/{id}/disconnect"),
            json!({}),
        ),
        _ => return Err(no_action()),
    };
    let answer = ctx
        .ask(method, &path, (!body.is_null()).then_some(body))
        .await?;
    if action["id"] == "install" && answer["data"]["installed"] != true {
        return Err(refused(
            StatusCode::BAD_GATEWAY,
            answer["data"]["message"]
                .as_str()
                .unwrap_or("It couldn’t be installed."),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_reading_fills_the_same_account_row_and_the_box_places_actions() {
        let mut entry = json!({
            "id":"codex-cli", "name":"Codex", "service":"codex",
            "state":"signedIn", "line":"Signed in",
            "metadata":{"versionChecked":false},
            "actions":[
                {"id":"addAnother","label":"Add Another Account","sheetTitle":"Sign In to Codex"},
                {"id":"signOut","label":"Sign Out","confirm":{"title":"Sign out?","message":"Your sessions stay.","label":"Sign Out"}},
                {"id":"update","label":"Update"}
            ]
        });
        let first = row(account_row(&entry, true, "agents"));
        assert_eq!(first["versionWords"], "Checking version…");
        assert_eq!(first["actions"][0]["placement"], "menu");
        assert_eq!(first["actions"][0]["title"], "Add Another Account…");
        assert_eq!(
            first["actions"][1]["confirm"]["body"],
            "Your sessions stay."
        );
        assert_eq!(first["actions"][2]["placement"], "button");
        entry["metadata"]["version"] = json!("1.2.3");
        entry["metadata"]["versionChecked"] = json!(true);
        let later = row(account_row(&entry, true, "agents"));
        assert_eq!(first["id"], later["id"]);
        assert_eq!(first["revision"], later["revision"]);
        assert_eq!(later["versionWords"], "1.2.3");
    }

    #[test]
    fn absent_notice_unit_is_the_known_default_but_missing_settings_are_not() {
        assert_eq!(
            notifications(&json!({"settings":{},"versions":{}})),
            Some(json!({
                "underTenPercent":false,"healthyToClose":false,"closeToRunningOut":false
            }))
        );
        assert_eq!(
            notifications(&json!({"settings":{},"versions":{"notifications":"saved"}})),
            None
        );
        assert_eq!(notifications(&json!({})), None);
    }

    #[test]
    fn unknown_account_status_does_not_offer_an_action() {
        let entry = json!({
            "id":"codex-cli","name":"Codex","state":"unchecked",
            "actions":[{"id":"signIn","label":"Sign In","sheetTitle":"Sign In to Codex"}]
        });
        assert_eq!(account_row(&entry, true, "agents")["actions"], json!([]));
    }
}
