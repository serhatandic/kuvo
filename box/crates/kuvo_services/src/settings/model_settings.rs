//! The computer describes its accounts, model defaults, and usage notice settings.
use kuvo_protocol::settings_pages::accounts;

use super::pages::{computer_title, in_words, said};
use super::*;
use kuvo_agents::suggestions::{self, Standing};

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

/// This computer's accounts as they are now, its agents' last confirmed ones kept through a restart.
pub(super) async fn catalog(ctx: &Context) -> Result<Value, Refusal> {
    let route = if ctx.searching {
        "kuvo/accounts/catalog?layout=rows&passive=1"
    } else {
        "kuvo/accounts/catalog?layout=rows&deferVersions=1"
    };
    let mut catalog = ctx.primary(route).await?;
    if !ctx.searching {
        let mut last = ctx.settings.last_agents.lock().expect("last agent accounts");
        accounts::remember_agents(&mut catalog, &mut last);
    }
    Ok(catalog)
}

pub async fn accounts(ctx: &Context) -> Value {
    let catalog = match catalog(ctx).await {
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
    stamped(accounts::page(&catalog, super::pages::from_here(ctx)))
}

/// Only where this computer makes them.
const SUGGESTIONS: &str = "suggestion-model";

const MODELS: &[(&str, &[&str], &str, &str, &str)] = &[
    (
        "new-model",
        &["model"],
        "Default model",
        "",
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
        "For the parts of a task an agent hands off.",
        "Same as the conversation",
    ),
    (
        SUGGESTIONS,
        &[suggestions::SETTING],
        "Suggest what to write next",
        "Recent messages go to the model you pick. Each suggestion uses a little of its plan.",
        "Off",
    ),
];

/// Why nothing is suggested although a model is picked, and the way out where there's one. The
/// model stays picked: another is never taken in its place.
fn suggestions_stopped(standing: &Standing, computer: &str, when: impl Fn(u64) -> String) -> Option<(String, Option<Value>)> {
    match standing {
        Standing::Off | Standing::Ready => None,
        Standing::Missing { name } => Some((format!("{name} isn’t on {computer}, so nothing is suggested."), None)),
        Standing::SignedOut { provider, name } => Some((
            format!("{name} isn’t signed in on {computer}, so nothing is suggested."),
            Some(json!({"id":"signIn","title":"Sign In","placement":"button","style":"default","busyWords":"Signing in…",
                "accountAction":{"kind":"signIn","account":provider,"side":"agents","name":name,"label":name}})),
        )),
        Standing::Held { name, held } => {
            let limit = match held.window.as_str() {
                "Limit" => "limit".to_owned(),
                "Session" => "5-hour limit".to_owned(),
                "Weekly" | "Monthly" => format!("{} limit", held.window.to_lowercase()),
                window => format!("{window} limit"),
            };
            let stopped = match held.cap {
                Some(cap) => format!("{name}’s {limit} reached your {cap}% cap."),
                None => format!("{name}’s {limit} is used up."),
            };
            let again = match held.until.map(when).filter(|when| !when.is_empty()) {
                Some(when) => format!("Suggestions start again {when}."),
                None => "Suggestions start again when it resets.".to_owned(),
            };
            Some((format!("{stopped} {again}"), None))
        }
    }
}

fn at_path<'a>(config: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(config, |value, key| &value[*key])
}

/// A model setting's value: its model id as text, "automatic" when absent, or the raw setting
/// when the settings file holds something other than text.
fn setting_value(raw: &Value) -> String {
    if raw.is_null() {
        "automatic".into()
    } else if let Some(text) = raw.as_str() {
        text.to_owned()
    } else {
        raw.to_string()
    }
}

fn model_rows(config: &Value, offered: Option<&Value>, thinking: Option<String>) -> Vec<Value> {
    let choices = offered.map(kuvo_protocol::settings_pages::model_choices).unwrap_or_default();
    let known = offered.is_some_and(|answer| answer["known"]["engine"] == true || answer["known"]["agents"] == true);
    MODELS.iter().map(|(id,path,title,line,none)| {
        let raw = at_path(config,path);
        let current = setting_value(raw);
        let from_file = !raw.is_null() && !raw.is_string();
        let mut choices = choices.clone();
        choices.insert(0,json!({"id":"automatic","title":none}));
        if !from_file && !choices.iter().any(|choice| choice["id"].as_str() == Some(current.as_str())) {
            choices.push(json!({"id":current,"title":current}));
        }
        let can = if !known { json!({"why":"The models offered couldn’t be read."}) } else if from_file { json!({"why":"This model is set in the settings file."}) } else { json!(true) };
        let mut words = if from_file {
            "Set in the settings file".to_owned()
        } else {
            choices.iter().find(|choice| choice["id"].as_str() == Some(current.as_str())).and_then(|choice| choice["title"].as_str()).unwrap_or(&current).to_owned()
        };
        if *id == "new-model" && !from_file && current != "automatic" {
            if let Some(level) = thinking.as_deref() {
                words.push_str(" · ");
                words.push_str(level);
            }
        }
        let mut row = json!({"id":id,"title":title,"kind":"choice","value":current,"choices":choices,"can":can,"words":words});
        if !line.is_empty() {
            row["line"] = json!(line);
        }
        row
    }).collect()
}

pub async fn models(ctx: &Context) -> Value {
    let (config, offered) = tokio::join!(
        ctx.ask(Method::GET, "kuvo/config", None),
        ctx.ask(Method::GET, "kuvo/models/offered?for=defaults", None)
    );
    let config = match config {
        Ok(config) => config,
        Err(e) => return unread("models", "Models", said(e, "Model defaults couldn’t be read.").await),
    };
    let thinking = kuvo_store::new_sessions::read(&ctx.settings.home).thinking.map(|level| kuvo_protocol::settings_pages::new_sessions::thinking_title(&level).to_owned());
    let mut rows = model_rows(&config, offered.as_ref().ok(), thinking);
    match &ctx.settings.suggestions {
        Some(suggestions) => {
            let (standing, computer) = tokio::join!(suggestions.standing(), computer_title(ctx));
            let now = kuvo_store::now_ms_u64();
            let when = |at| kuvo_engine::moment_words(&ctx.settings.home, at, now);
            if let Some((words, action)) = suggestions_stopped(&standing, &in_words(&computer), when)
                && let Some(row) = rows.iter_mut().find(|row| row["id"] == SUGGESTIONS)
            {
                row["notice"] = json!({"words":words,"tone":"warning"});
                if let Some(action) = action {
                    row["actions"] = json!([action]);
                }
            }
        }
        None => rows.retain(|row| row["id"] != SUGGESTIONS),
    }
    let mut groups = Vec::new();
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
    if setting_value(actual) != at["value"].as_str().unwrap_or_default() {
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
    if at["id"] == SUGGESTIONS && let Some(suggestions) = &ctx.settings.suggestions {
        suggestions.setting_changed();
    }
    Ok(())
}

const NOTICES: &[(&str, &str, &str)] = &[
    (
        "underTenPercent",
        "Almost Out",
        "When a limit drops below 10% left.",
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
    let (read, name, accounts) = tokio::join!(ctx.detail(USAGE), computer_title(ctx),
        ctx.detail("kuvo/agents/api/kuvo/limits"));
    let Some(read) = read else { return tabs::waiting(Section::Usage) };
    let answer = match read {
        Ok(v) => v,
        Err(e) => {
            return page(
                "usage",
                "Usage",
                vec![unavailable(
                    "notices",
                    "Notices",
                    &e,
                )],
            );
        }
    };
    let data = answer.get("data").unwrap_or(&answer);
    let notifications = notifications(data).unwrap_or_default();
    // (An agent's change is sent to the main computer: `change_usage`.)
    let can = if !ctx.for_agent && ctx.settings.setup.usage_setup().is_some_and(|setup| !setup.primary) {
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
        let mut defaults = card("pause-caps", "Pause Before a Limit",
            cap_rows("cap-default-", &caps.default, None, &can, based));
        defaults["note"] = json!("Work under way finishes; the next turn waits until the limit resets, or until you send it. A bot or session can set its own on its Activity card.");
        groups.push(defaults);
        // A cached limits response may predate the sign-in check in this
        // snapshot. Preserve the rows, but don't claim the check is done.
        let unchecked = ctx.parts.as_ref().is_some_and(|parts| {
            parts.primary_matches(|catalog| catalog["agents"].as_array().is_some_and(|agents| agents.iter().any(|a| a["state"] == "unchecked")))
        });
        let waiting = || card("cap-accounts-pending", "Account caps", vec![
            json!({"id":"cap-accounts-waiting","kind":"status","title":"Waiting for account limits…"}),
        ]);
        match accounts {
            Some(Ok(answer)) => {
                if let Some(rows) = answer["data"]["rows"].as_array() {
                    if unchecked || answer["data"]["pendingComputers"].as_array().is_some_and(|pending| !pending.is_empty()) {
                        groups.push(waiting());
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
                        let mut settings = cap_rows(&format!("cap-account-{id}:"), threshold, Some(&caps.default), &can, based);
                        settings.retain(|setting| row["windows"].as_array().is_some_and(|windows| windows.iter().any(|w| {
                            w["minutes"] == if setting["id"].as_str().is_some_and(|s| s.ends_with(":session")) { 300 } else { 10080 }
                        })));
                        let mut group = card(&format!("cap-account-{id}"), &title, settings);
                        group["note"] = json!("For every conversation on this account, whatever its own cap.");
                        groups.push(group);
                    }
                } else {
                    groups.push(unavailable("cap-accounts", "Account caps", "Account limits couldn’t be read."));
                }
            }
            None => groups.push(waiting()),
            Some(Err(error)) => groups.push(unavailable("cap-accounts", "Account caps", &error)),
        }
    } else {
        groups.push(unavailable("pause-caps", "Pause Before a Limit", "Usage caps couldn’t be read."));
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
/// Keeps one of the usage settings (`part`), whole. On a computer that isn't its setup's main one
/// an agent's change goes to the main computer, which keeps it for them all.
async fn keep_usage(ctx: &Context, part: &str, value: Value, based: &Value) -> Result<Value, Refusal> {
    if ctx.for_agent && ctx.settings.setup.usage_setup().is_some_and(|setup| !setup.primary) {
        return ctx.settings.usage.save_part(part, value, based).await;
    }
    ctx.ask(Method::PUT, USAGE, Some(json!({part:value,"based":{part:based}}))).await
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
        // (Empty is off for a default and no extra cap for an account, as 0 is.)
        let percent = value.as_str().ok_or_else(|| bad(crate::usage::caps::REFUSED))
            .and_then(|text| crate::usage::caps::parse(text).map_err(bad))?
            .filter(|p| *p > 0 || id.starts_with("cap-account-"));
        let (threshold, field) = if let Some(field) = id.strip_prefix("cap-default-") {
            (&mut caps.default, field)
        } else if let Some((account, field)) = id.strip_prefix("cap-account-").and_then(|id| id.rsplit_once(':')) {
            (caps.accounts.entry(account.to_owned()).or_default(), field)
        } else { return Err(no_action()); };
        match field {
            "session" => threshold.session = percent,
            "weekly" => threshold.weekly = percent,
            _ => return Err(no_action()),
        }
        let answer = keep_usage(ctx, "pauseCaps", json!(caps), &at["based"]).await?;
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
    let answer = keep_usage(ctx, "notifications", notifications, &at["based"]).await?;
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
    if action["id"] == "startAgents" {
        ctx.ask(Method::POST, "kuvo/agents/start", Some(json!({}))).await?;
        return Ok(());
    }
    // (On the heading, for every agent here; on a card, for its own.)
    if action["id"] == "checkUpdates" {
        let provider = row["value"]["id"].as_str().map(|id| json!({ "provider": id }));
        ctx.ask(Method::POST, "kuvo/agents/check-updates", Some(provider.unwrap_or(json!({})))).await?;
        return Ok(());
    }
    if action["id"] == "updateAll" {
        ctx.ask(Method::POST, "kuvo/agents/api/kuvo/updates", Some(json!({}))).await?;
        return Ok(());
    }
    let id = row["value"]["id"].as_str().ok_or_else(no_action)?;
    let early = match action["id"].as_str() {
        Some("earlyOn") => Some("on"),
        Some("earlyOff") => Some("off"),
        Some("goBack") => Some("back"),
        _ => None,
    };
    if let Some(what) = early {
        ctx.ask(Method::POST, "kuvo/agents/early-versions", Some(json!({ "provider": id, "do": what }))).await?;
        return Ok(());
    }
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

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub(super) const MODEL_MARKS: &[Marked] = &[
    does("new-model", None),
    does("title-model", None),
    does("subagent-model", None),
];

pub(super) const USAGE_MARKS: &[Marked] = &[
    does("underTenPercent", None),
    asks("cap-default-*", None),
    asks("cap-account-*", None),
];

#[cfg(test)]
mod tests {
    use super::*;
    use accounts::account_row;

    #[test]
    fn a_non_text_model_setting_does_not_read_as_the_default() {
        let offered = json!({"known":{"engine":true},"models":[],"providers":[]});
        let config = json!({"subagent_model":{"providerID":"openai","id":"second"}});
        let rows = model_rows(&config, Some(&offered), None);
        let row = rows.iter().find(|row| row["id"] == "subagent-model").unwrap();
        assert_eq!(row["words"], "Set in the settings file");
        assert_eq!(row["can"], json!({"why":"This model is set in the settings file."}));
        assert_ne!(row["value"], "automatic");
        let row = model_rows(&config, None, None).into_iter().find(|row| row["id"] == "subagent-model").unwrap();
        assert_eq!(row["words"], "Set in the settings file");
        assert_eq!(row["can"], json!({"why":"The models offered couldn’t be read."}));
        let rows = model_rows(&json!({}), Some(&offered), None);
        let row = rows.iter().find(|row| row["id"] == "subagent-model").unwrap();
        assert_eq!((row["value"].as_str(), row["words"].as_str()), (Some("automatic"), Some("Same as the conversation")));
    }

    #[test]
    fn the_suggestions_row_is_off_until_a_model_is_picked_and_says_why_it_stopped() {
        use kuvo_agents::suggestions::Held;
        let offered = json!({"known":{"engine":true},"models":[{"providerID":"codex-cli","id":"astra","name":"GPT-6 Astra"}],"providers":[]});
        let rows = model_rows(&json!({}), Some(&offered), None);
        assert_eq!(rows.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), ["new-model", "title-model", "subagent-model", "suggestion-model"]);
        assert_eq!((rows[3]["words"].as_str(), rows[3]["choices"][0]["title"].as_str()), (Some("Off"), Some("Off")));
        let rows = model_rows(&json!({"suggestion_model":"codex-cli/astra"}), Some(&offered), None);
        assert_eq!(rows[3]["words"], "GPT-6 Astra");
        let said = |standing: Standing| suggestions_stopped(&standing, "this Mac", |_| "Thursday at 09:00".into());
        assert!(said(Standing::Off).is_none() && said(Standing::Ready).is_none());
        let (words, action) = said(Standing::SignedOut { provider: "codex-cli".into(), name: "Codex".into() }).unwrap();
        assert_eq!(words, "Codex isn’t signed in on this Mac, so nothing is suggested.");
        assert_eq!(action.unwrap()["accountAction"]["account"], "codex-cli");
        let held = |window: &str, cap, until| said(Standing::Held { name: "Codex".into(), held: Held { window: window.into(), cap, until } }).unwrap();
        assert_eq!(held("Weekly", None, Some(1)), ("Codex’s weekly limit is used up. Suggestions start again Thursday at 09:00.".into(), None));
        assert_eq!(held("Session", Some(90), None).0, "Codex’s 5-hour limit reached your 90% cap. Suggestions start again when it resets.");
    }

    #[test]
    fn one_update_per_install_and_only_its_sign_ins_underneath() {
        let mut catalog = json!({"agents":[
            {"id":"opencode-agent","service":"opencode","name":"OpenCode","state":"signedOut",
                "actions":[{"id":"signIn"}]},
            {"id":"opencode-go","name":"OpenCode Go","side":"engine","state":"signedIn",
                "actions":[{"id":"disconnect"}]},
            {"id":"grok-cli","service":"grok","state":"notInstalled","actions":[{"id":"install"}]},
            {"id":"codex-cli","service":"codex","state":"unchecked","actions":[{"id":"signIn"}]},
            {"id":"claude-code","service":"claude","state":"signedOut","metadata":{"versionChecked":false},
                "actions":[{"id":"signIn"},{"id":"update"},{"id":"remove"}]},
            {"id":"claude-code@a","added":true,"service":"claude","state":"signedIn",
                "metadata":{"accountShortName":"fixture-a"},"actions":[{"id":"addAnother"},{"id":"rename"},{"id":"remove"}]}
        ], "engine":[{"id":"github-work-queue","state":"signedIn"}]});
        let describe = |catalog: &Value| stamped(accounts::page(catalog, true));
        let first = describe(&catalog);
        let groups = first["groups"].as_array().unwrap();
        assert_eq!(groups.iter().map(|g|g["id"].as_str().unwrap()).collect::<Vec<_>>(),
            ["agents-updates","agent-claude-code","agent-codex-cli","agent-opencode-agent","providers","add-agent"]);
        let groups = &groups[1..];
        let rows = groups[0]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        let head = &rows[0];
        assert_eq!(head["id"], "program-claude-code");
        assert!(head["versionWords"].is_string());
        assert_eq!(head["actions"][0]["id"], "update");
        let placed = |id: &str| head["actions"].as_array().unwrap().iter().find(|action| action["id"] == id).map(|action| action["placement"].clone());
        assert_eq!(placed("remove"), Some(json!("menu")));
        assert_eq!(placed("checkUpdates"), Some(json!("menu")));
        assert_eq!(placed("addAnother"), Some(json!("button")));
        assert_eq!(rows[1]["id"], "account-agents-claude-code@a");
        assert_eq!(rows[1]["title"], catalog["agents"][5]["metadata"]["accountShortName"]);
        assert!(rows[1]["versionWords"].is_null());
        assert_eq!(rows[1]["actions"].as_array().unwrap().len(), 2);
        assert_eq!(rows[1]["actions"][1]["id"], "remove");
        assert_eq!(groups[1]["rows"][1]["actions"], json!([]));
        assert_eq!(groups[2]["rows"][0]["actions"][0]["accountAction"]["account"], "opencode-agent");
        assert_eq!(groups[2]["rows"][1]["id"], "account-engine-opencode-go");
        catalog["agents"][4]["metadata"] = json!({"versionChecked":true,"version":"1.2.3"});
        let later = describe(&catalog);
        let filled = &later["groups"][1]["rows"][0];
        assert_eq!(head["revision"], filled["revision"]);
        assert_eq!(filled["versionWords"], "1.2.3");
    }

    /// A card and the heading over the cards, for an agent whose metadata has `more`.
    fn after_check(more: Value) -> (Value, Value) {
        let agent = |id: &str, service: &str, more: &Value| {
            let mut entry = json!({"id":id,"service":service,"name":service,"state":"signedIn","actions":[],
                "metadata":{"versionChecked":true,"version":"1.2.3"}});
            entry["metadata"].as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            entry
        };
        let page = accounts::page(&json!({"agents":[agent("claude-code", "claude", &more), agent("codex-cli", "codex", &more)]}), true);
        (page["groups"][1]["rows"][0].clone(), page["groups"][0]["rows"][0].clone())
    }

    #[test]
    fn an_agent_is_up_to_date_only_once_its_newest_version_was_read() {
        let ids = |row: &Value| row["actions"].as_array().unwrap().iter().map(|action| (action["id"].as_str().unwrap().to_owned(), action["placement"].as_str().unwrap().to_owned())).collect::<Vec<_>>();
        let check = |place: &str| ("checkUpdates".to_owned(), place.to_owned());
        // Never checked by a person: nothing's claimed.
        let (card, heading) = after_check(json!({"latestVersion":"1.2.3"}));
        assert!(card["standing"].is_null() && card["busy"].is_null() && card["notice"].is_null());
        assert_eq!((ids(&card), ids(&heading)), (vec![check("menu")], vec![check("button")]));
        let (card, heading) = after_check(json!({"latestVersion":"1.2.3","updateCheck":{"state":"checking","at":1}}));
        assert!(card["busy"].is_string() && heading["busy"].is_string() && card["standing"].is_null());
        assert!(ids(&card).is_empty());
        assert!(heading["actions"][0]["can"]["why"].is_string());
        let (card, _) = after_check(json!({"latestVersion":"1.2.3","updateCheck":{"state":"checked","at":1}}));
        assert_eq!(card["standing"]["icon"], "check");
        let (card, _) = after_check(json!({"updateCheck":{"state":"checked","at":1}}));
        assert!(card["standing"]["words"].is_string() && card["standing"]["icon"].is_null(), "no newest is known");
        let (card, _) = after_check(json!({"latestVersion":"1.2.3","updateCheck":{"state":"failed","at":1}}));
        assert!(card["standing"].is_null());
        assert_eq!(card["notice"]["tone"], "warning");
        assert_eq!(ids(&card), [check("button")]);
    }

    #[test]
    fn an_early_version_is_marked_and_its_menu_has_the_way_back() {
        let entry = |card: &Value, id: &str| card["actions"].as_array().unwrap().iter().find(|action| action["id"] == id).cloned();
        // An agent with none, or one not known to have any: nothing about them.
        let (card, _) = after_check(json!({}));
        assert!(entry(&card, "earlyOn").is_none() && entry(&card, "earlyOff").is_none() && entry(&card, "goBack").is_none());
        let (card, _) = after_check(json!({"earlyVersions":false}));
        let off = entry(&card, "earlyOn").unwrap();
        assert_eq!((&off["checked"], &off["placement"]), (&json!(false), &json!("menu")));
        assert!(entry(&card, "goBack").is_none() && card["value"]["chip"].is_null());
        let (card, _) = after_check(json!({"earlyVersions":true,"early":true,"goBack":"1.2.2"}));
        assert_eq!(entry(&card, "earlyOff").unwrap()["checked"], true);
        assert!(entry(&card, "goBack").unwrap()["title"].as_str().unwrap().contains("1.2.2"));
        assert!(card["value"]["chip"].is_string());
        // (The installed one couldn't say its version: the way back is there all the same.)
        assert!(entry(&after_check(json!({"earlyVersions":true,"early":true})).0, "goBack").is_some());
        let (card, _) = after_check(json!({"earlyVersions":true,"early":true,"goBack":"1.2.2","programUpdate":{"state":"updating","at":1}}));
        assert!(entry(&card, "earlyOff").is_none() && entry(&card, "goBack").is_none(), "one change at a time");
    }

    #[test]
    fn more_than_one_update_is_offered_together_over_the_cards() {
        let (card, heading) = after_check(json!({"latestVersion":"2.0.0","outdated":true,"updateAll":true,"updateCheck":{"state":"checked","at":1}}));
        assert!(card["standing"].is_null());
        assert_eq!(heading["actions"][0]["id"], "updateAll");
        assert!(heading["line"].as_str().unwrap().contains('2'));
        // Under way: nothing to check or update again.
        let (card, _) = after_check(json!({"latestVersion":"2.0.0","outdated":true,"programUpdate":{"state":"updating","at":1}}));
        assert!(card["actions"].as_array().unwrap().iter().all(|action| action["id"] != "checkUpdates"));
    }

    #[test]
    fn restarting_keeps_the_previous_cards_read_only_until_recovery() {
        let mut last = vec![];
        let mut catalog = json!({"agents":[{"id":"codex-cli","service":"codex","state":"signedIn",
            "actions":[{"id":"addAnother"},{"id":"signOut"}]}]});
        accounts::remember_agents(&mut catalog, &mut last);
        let mut restart = json!({"agents":[],"agentsDown":{"message":"fixture"}});
        accounts::remember_agents(&mut restart, &mut last);
        let during = accounts::page(&restart, true);
        assert_eq!(during["groups"][0]["rows"][0]["id"], "coding-agents-unavailable");
        assert_eq!(during["groups"][1]["rows"][1]["id"], "account-agents-codex-cli");
        assert!(during["groups"][1]["rows"].as_array().unwrap().iter().all(|r|r["actions"] == json!([])));
        accounts::remember_agents(&mut catalog, &mut last);
        let recovered = accounts::page(&catalog, true);
        assert_eq!(recovered["groups"][0]["rows"][0]["actions"][0]["id"], "addAnother");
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
    fn a_failed_update_says_its_reason_and_never_the_programs_diagnostic() {
        let notice = |update: Value| {
            let entry = json!({"id":"codex-cli","name":"Codex","state":"signedIn",
                "metadata":{"programUpdate":update}});
            account_row(&entry, true, "agents")["notice"].clone()
        };
        assert_eq!(
            notice(json!({"state":"failed","version":"1.0.0",
                "message":"Codex is still 1.0.0 after “codex update”.\n\nEACCES /Users/someone/.codex\nOPENAI_API_KEY=sk-fixture",
                "reason":"Codex is still 1.0.0 after “codex update”."})),
            json!({"words":"Codex is still 1.0.0 after “codex update”.","tone":"warning"})
        );
        // A diagnostic alone, however short and plain it reads, is never the reason: an older box
        // says only that, and a program's line can be anything.
        for diagnostic in ["no network", "spawn npm ENOENT", "Codex is still 1.0.0 after “codex update”."] {
            assert_eq!(
                notice(json!({"state":"failed","message":diagnostic})),
                json!({"words":"Couldn’t update Codex","tone":"warning"}),
                "{diagnostic}"
            );
        }
        for unusable in [Value::Null, json!(""), json!("  "), json!(7), json!("Two\nlines")] {
            assert_eq!(
                notice(json!({"state":"failed","message":"no network","reason":unusable}))["words"],
                "Couldn’t update Codex",
                "{unusable}"
            );
        }
    }

    #[test]
    fn a_provider_being_read_again_says_so_in_its_row_and_offers_nothing() {
        let mut entry = json!({"id":"openai","name":"OpenCode · OpenAI","side":"engine","state":"signedIn",
            "line":"API key","metadata":{},"actions":[{"id":"disconnect","label":"Disconnect"}]});
        let confirmed = account_row(&entry, true, "agents");
        assert_eq!(confirmed.get("busy"), None);
        entry["metadata"]["unchecked"] = json!(true);
        let again = account_row(&entry, true, "agents");
        assert_eq!((&again["id"], &again["title"], &again["line"]), (&confirmed["id"], &confirmed["title"], &confirmed["line"]));
        assert_eq!(again["busy"], "Checking…");
        assert_eq!(again["actions"], json!([]));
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
