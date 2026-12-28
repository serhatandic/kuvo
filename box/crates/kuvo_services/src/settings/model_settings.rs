//! The computer describes its accounts, model defaults, and usage notice settings.
use kuvo_protocol::settings_pages::{accounts, models};

use super::pages::{computer_title, in_words, said, unread_from};
use super::*;
use kuvo_agents::suggestions::Standing;
use kuvo_setup::auto_archive;
use serde_json::Map;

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
/// Only for Accounts: OpenCode's providers are among them, and it's started to list them.
pub(super) async fn catalog(ctx: &Context) -> Result<Value, Refusal> {
    let route = if ctx.searching {
        "kuvo/accounts/catalog?layout=rows&passive=1"
    } else {
        "kuvo/accounts/catalog?layout=rows&deferVersions=1"
    };
    catalog_at(ctx, route).await
}

/// This computer's coding agents and their accounts, for a page that only names them: OpenCode is
/// one of them, without the providers it's signed in to, so it's never started for this.
pub(super) async fn coding_agents(ctx: &Context) -> Result<Vec<Value>, Refusal> {
    let route = if ctx.searching {
        "kuvo/accounts/catalog?agents=1&passive=1"
    } else {
        "kuvo/accounts/catalog?agents=1&deferVersions=1"
    };
    let mut catalog = catalog_at(ctx, route).await?;
    Ok(serde_json::from_value(catalog["agents"].take()).unwrap_or_default())
}

async fn catalog_at(ctx: &Context, route: &'static str) -> Result<Value, Refusal> {
    if let Some(checked) = &ctx.checked_accounts {
        return Ok(checked.as_ref().clone());
    }
    let mut catalog = ctx.primary(route).await?;
    if !ctx.searching {
        let mut last = ctx.settings.last_agents.lock().expect("last agent accounts");
        accounts::remember_agents(&mut catalog, &mut last);
    }
    Ok(catalog)
}

/// Internal to the dispatcher. A page can show the last known rows while an account read runs.
/// A change joins that read. Its deadline leaves room for the action and reply on the 60 s lane.
#[derive(Clone)]
pub struct CheckAccounts {
    pub account: Option<String>,
}

impl CheckAccounts {
    pub const WAIT: Duration = Duration::from_secs(45);
}

pub(super) fn reading() -> Refusal {
    refused(StatusCode::SERVICE_UNAVAILABLE, "This computer is still reading its accounts. Try again in a moment.")
}

pub(super) fn check_side(catalog: &Value, side: &str) -> Result<(), Refusal> {
    let down = &catalog[if side == "engine" { "engineDown" } else { "agentsDown" }];
    if matches!(down["reason"].as_str(), Some("timedOut" | "providersReading" | "providersRefreshing")) {
        return Err(reading());
    }
    if down.is_object() || !catalog[side].is_array() {
        return Err(refused(StatusCode::SERVICE_UNAVAILABLE, down["message"].as_str().unwrap_or("Accounts couldn’t be read.")));
    }
    Ok(())
}

pub(super) fn unchecked(row: &Value) -> bool {
    row["state"] == "unchecked" || row["metadata"]["unchecked"] == true
}

pub(super) async fn confirm(ctx: &Context, providers: bool, account: Option<String>) -> Result<Value, Refusal> {
    let route = if providers { "kuvo/accounts/catalog?layout=rows&deferVersions=1" } else { "kuvo/accounts/catalog?agents=1&deferVersions=1" };
    let mut extensions = http::Extensions::new();
    extensions.insert(CheckAccounts { account });
    tokio::time::timeout(CheckAccounts::WAIT, ctx.ask_with(Method::GET, route, None, extensions))
        .await.map_err(|_| reading())?
}

/// Validate a change using the same account facts for the page revision and the action.
/// The targets from a previous page only narrow what to wait for. The new page decides
/// whether the change is allowed and which computers will actually receive it.
pub(super) async fn check_for_change(
    ctx: &mut Context, section: Section, id: &str, action: Option<&str>, was: &Value,
) -> Result<Option<Vec<every_account::Target>>, Refusal> {
    let Some(action) = action else { return Ok(None) };
    let targets = match (section, action) {
        (_, "startAgents") => return Ok(None),
        (Section::EveryAccount | Section::Accounts, _) => ctx.settings.account_rows.targets(id, action, was),
        (Section::Updates, "update") => None,
        _ => return Ok(None),
    };
    let (providers, account) = if let Some(on) = &targets {
        let Some(local) = on.iter().find(|at| at.here) else { return Ok(targets) };
        (local.side == "engine", Some(local.account.clone()))
    } else if section == Section::Updates {
        (false, id.strip_prefix("agent-").map(str::to_owned))
    } else {
        (true, None)
    };
    let catalog = confirm(ctx, providers, account.clone()).await?;
    check_side(&catalog, "agents")?;
    if providers && account.is_some() {
        check_side(&catalog, "engine")?;
    }
    if let Some(id) = account
        && catalog["agents"].as_array().into_iter().flatten().any(|row| {
            (row["id"] == id || row["service"] == id && row["added"] != true)
                && (row["side"] == "engine") == providers && unchecked(row)
        })
    {
        return Err(reading());
    }
    ctx.checked_accounts = Some(Arc::new(catalog));
    Ok(targets)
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
    let mut page = stamped(accounts::page(&catalog, super::pages::from_here(ctx)));
    if !ctx.searching {
        ctx.settings.account_rows.remember(&mut page);
    }
    page
}

/// Why the picked model makes no suggestions here, and the way out where there's one. One this computer
/// doesn't have is said with the others' (`everywhere::name_and_check`).
fn suggestions_stopped(standing: &Standing, computer: &str, when: impl Fn(u64) -> String) -> Option<(String, Option<Value>)> {
    match standing {
        Standing::Off | Standing::Ready | Standing::Missing { .. } => None,
        Standing::SignedOut { provider, name } => Some((
            format!("{name} isn’t signed in on {computer}, so Kuvo picks the model here."),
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

pub async fn models(ctx: &Context) -> Value {
    let (config, offered) = tokio::join!(
        ctx.ask(Method::GET, "kuvo/config", None),
        ctx.ask(Method::GET, "kuvo/models/offered?for=defaults", None)
    );
    let config = match config {
        Ok(config) => config,
        Err(e) => return unread_from(ctx, "models", "While You Work", e, "This computer’s settings couldn’t be read.").await,
    };
    let usage = &ctx.settings.usage;
    let mut page = models::page(&models::Facts {
        config: &config,
        offered: offered.as_ref().ok(),
        suggests: ctx.settings.suggestions.is_some(),
        bots: usage.bot_suggestions().map(|kept| !kept.off),
        archive: usage.auto_archive_kept().map(|(days, merged)| models::Archive { days, merged }),
        subagents: kuvo_protocol::settings_pages::agents::listed(&config),
    });
    if let Some(suggestions) = &ctx.settings.suggestions {
        let (standing, computer) = tokio::join!(suggestions.standing(), computer_title(ctx));
        let now = kuvo_store::now_ms_u64();
        let when = |at| kuvo_engine::moment_words(&ctx.settings.home, at, now);
        if let Some((words, action)) = suggestions_stopped(&standing, &in_words(&computer), when)
            && let Some(row) = kuvo_protocol::settings_pages::rows_mut(&mut page).find(|row| row["id"] == models::SUGGESTIONS.id)
        {
            row["notice"] = json!({"words":words,"tone":"warning"});
            if let Some(action) = action {
                row["actions"] = json!([action]);
            }
        }
    }
    stamped(page)
}

/// Changes one of the models chosen (`models::setting`), on whichever page its row is.
pub async fn change_model(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let setting = at["id"].as_str().and_then(models::setting).ok_or_else(no_action)?;
    let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
    let actual = &config[setting.key];
    if models::value(actual) != at["value"].as_str().unwrap_or_default() {
        let page = if setting.id == models::NEW.id { new_sessions::read(ctx).await } else { self::models(ctx).await };
        return Err(stale(page));
    }
    let value = if value == models::AUTOMATIC { Value::Null } else { value.clone() };
    ctx.ask(Method::PATCH, "kuvo/config", Some(json!({"changes":[{"path":[setting.key],"value":value,"was":actual}]}))).await?;
    if setting.id == models::SUGGESTIONS.id && let Some(suggestions) = &ctx.settings.suggestions {
        suggestions.setting_changed();
    }
    Ok(())
}

/// How hard one of them thinks (`models::level`), for the model it's on.
pub async fn change_level(ctx: &Context, level: &models::Level, value: &Value) -> Result<(), Refusal> {
    let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
    let kept = value.as_str().and_then(|picked| level.kept(&config, picked)).ok_or_else(|| bad("That isn't one of its choices."))?;
    ctx.ask(Method::PATCH, "kuvo/config", Some(json!({"changes":[
        {"path":[level.key],"value":kept,"was":config[level.key]},
    ]}))).await?;
    Ok(())
}

/// When sessions nobody used are archived, for every computer: both its parts, or neither.
pub async fn change_archive(ctx: &Context, value: &Value) -> Result<(), Refusal> {
    let picked = value.as_str().and_then(models::Archive::picked).ok_or_else(|| bad("That isn't one of its choices."))?;
    let answer = ctx.ask(Method::GET, USAGE, None).await?;
    let data = answer.get("data").unwrap_or(&answer);
    let mut parts = Map::from_iter([(auto_archive::DAYS.to_owned(), json!(picked.days)), (auto_archive::MERGED.to_owned(), json!(picked.merged))]);
    parts.retain(|part, value| data["settings"][&*part] != *value);
    if !parts.is_empty() && !keep_usage(ctx, parts, &data["versions"]).await? {
        return Err(stale(self::models(ctx).await));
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
    let can = json!(true);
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
/// Keeps these usage settings, each whole and all or none, with the setup's main computer. False:
/// one was changed since `based` was read, so nothing was kept.
async fn keep_usage(ctx: &Context, parts: Map<String, Value>, based: &Value) -> Result<bool, Refusal> {
    Ok(ctx.settings.usage.save_parts(parts, based, ctx.for_agent).await?.is_some())
}

async fn current_caps(ctx: &Context, at: &Value) -> Result<crate::usage::caps::Caps, Refusal> {
    let answer = ctx.ask(Method::GET, USAGE, None).await?;
    let data = answer.get("data").unwrap_or(&answer);
    if data["versions"]["pauseCaps"] != at["based"] { return Err(stale(usage(ctx).await)); }
    serde_json::from_value(data["settings"]["pauseCaps"].clone()).ok()
        .or_else(|| data["versions"]["pauseCaps"].is_null().then(crate::usage::caps::Caps::default))
        .ok_or_else(|| bad("Usage caps couldn’t be read."))
}

/// A new account setting overrides even a conversation's own limit. When
/// following the default, it has to lower every limit it could replace.
fn tighter(caps: &crate::usage::caps::Caps, id: &str, value: &Value) -> bool {
    use crate::usage::caps::{parse, Thresholds};
    let Some(next) = value.as_str().and_then(|v| parse(v).ok()).flatten().filter(|p| *p > 0) else { return false };
    let (account, window) = if let Some(window) = id.strip_prefix("cap-default-") {
        (None, window)
    } else if let Some((account, window)) = id.strip_prefix("cap-account-").and_then(|id| id.rsplit_once(':')) {
        (Some(account), window)
    } else { return false };
    let get: fn(&Thresholds) -> Option<u8> = match window {
        "session" => |t| t.session,
        "weekly" => |t| t.weekly,
        _ => return false,
    };
    let lower = |was: u8| was == 0 || next < was;
    if let Some(account) = account {
        if let Some(was) = caps.accounts.get(account).and_then(get) { return lower(was); }
        if !caps.conversations.values().filter_map(get).all(lower) { return false; }
    }
    get(&caps.default).is_none_or(lower)
}

pub(super) async fn lowers_cap(ctx: &Context, row: &Value, value: &Value) -> bool {
    current_caps(ctx, row).await.is_ok_and(|caps| tighter(&caps, row["id"].as_str().unwrap_or_default(), value))
}

pub async fn change_usage(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let id = at["id"].as_str().ok_or_else(no_action)?;
    if id.starts_with("cap-") {
        let mut caps = current_caps(ctx, at).await?;
        // Empty follows the default on an account. Zero explicitly turns the cap off.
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
        if !keep_usage(ctx, Map::from_iter([("pauseCaps".to_owned(), json!(caps))]), &json!({"pauseCaps": at["based"]})).await? {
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
    if !keep_usage(ctx, Map::from_iter([("notifications".to_owned(), notifications)]), &json!({"notifications": at["based"]})).await? {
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
    if action["id"] == "goBack" {
        ctx.ask(Method::POST, "kuvo/agents/early-versions", Some(json!({ "provider": id, "do": "back" }))).await?;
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
    let body = (!body.is_null()).then_some(body);
    let answer = if action["id"] == "disconnect" {
        // Once committed to disconnecting, finish all of this provider's saved sign-ins
        // and invalidate the read even if the peer stops waiting partway through.
        let ctx = ctx.clone();
        tokio::spawn(async move { ctx.ask(method, &path, body).await })
            .await.map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "Couldn’t confirm the sign-out. Check Accounts."))??
    } else {
        ctx.ask(method, &path, body).await?
    };
    if action["id"] == "install" && answer["data"]["installed"] != true && answer["data"]["cancelled"] != true {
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
pub(super) const USAGE_MARKS: &[Marked] = &[
    does("underTenPercent", None),
    requested("cap-default-*"),
    requested("cap-account-*"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use accounts::account_row;

    #[test]
    fn only_a_tighter_cap_can_skip_the_card() {
        use crate::usage::caps::Caps;
        let mut caps: Caps = serde_json::from_value(json!({
            "default":{"weekly":80}, "accounts":{"mine":{"weekly":60, "session":0}},
            "conversations":{"ses_one":{"weekly":40}}
        })).unwrap();
        let default = "cap-default-weekly";
        let mine = "cap-account-mine:weekly";
        for (id, current) in [(default, 80), (mine, 60), ("cap-account-other:weekly", 40)] {
            for value in ["", "off", "0", "0%", "100", "unknown"] {
                assert!(!tighter(&caps, id, &json!(value)), "{id} = {value}");
            }
            assert!(!tighter(&caps, id, &json!(current.to_string())));
            assert!(!tighter(&caps, id, &json!((current + 1).to_string())));
            assert!(tighter(&caps, id, &json!(format!("{} %", current - 1))));
        }
        assert!(tighter(&caps, "cap-default-session", &json!("80")));
        assert!(tighter(&caps, "cap-account-mine:session", &json!("50")));
        caps.conversations.clear();
        assert!(tighter(&caps, "cap-account-other:weekly", &json!("70")));
        assert!(!tighter(&caps, "cap-account-other:weekly", &json!("90")));
    }

    #[test]
    fn the_suggestions_row_says_why_nothing_is_suggested() {
        use kuvo_agents::suggestions::Held;
        let said = |standing: Standing| suggestions_stopped(&standing, "this Mac", |_| "Thursday at 09:00".into());
        assert!(said(Standing::Off).is_none() && said(Standing::Ready).is_none());
        let (words, action) = said(Standing::SignedOut { provider: "codex-cli".into(), name: "Codex".into() }).unwrap();
        assert_eq!(words, "Codex isn’t signed in on this Mac, so Kuvo picks the model here.");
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
            {"id":"antigravity","service":"antigravity","state":"notInstalled","actions":[{"id":"install"}]},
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
        let (card, _) = after_check(json!({"earlyVersions":true}));
        assert!(entry(&card, "goBack").is_none() && card["value"]["chip"].is_null(), "it isn't on one");
        let (card, _) = after_check(json!({"earlyVersions":true,"early":true,"goBack":"1.2.2"}));
        assert!(entry(&card, "goBack").unwrap()["title"].as_str().unwrap().contains("1.2.2"));
        assert!(card["value"]["chip"].is_string());
        // (The installed one couldn't say its version: the way back is there all the same.)
        assert!(entry(&after_check(json!({"earlyVersions":true,"early":true})).0, "goBack").is_some());
        let (card, _) = after_check(json!({"earlyVersions":true,"early":true,"goBack":"1.2.2","programUpdate":{"state":"updating","at":1}}));
        assert!(entry(&card, "goBack").is_none(), "one change at a time");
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
