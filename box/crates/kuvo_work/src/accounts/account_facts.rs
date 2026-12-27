//! How an account stands and what can be done with it (PROTOCOL.md, "Signing in",
//! `sign-in.accounts.state`): what it is, whether Accounts lists it and its mark; its state, the
//! line under its name, each of its sign-ins' own line, and its actions, each with its button's
//! words and, where it asks first, its confirm's. Decided from what OpenCode (or the coding agents)
//! list, so every client draws the same and keeps no rule of its own. Nothing here signs in,
//! installs or removes. Held to protocol/vectors/sign-in.json (`accounts`, `states`).

use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

use super::providers::offered;

/// OpenCode's own way to a coding agent's plan.
const AGENT_DUPLICATES: &[&str] = &["claude-agent"];
const AGENT_SERVICES: &[&str] = &["claude", "codex", "grok", "cursor", "antigravity", "opencode"];

/// A working sign-in can still be refused by its plan. Keep its identity
/// and sign-in methods, but surface Sign In Again beside the warning.
pub(super) fn describe_on(run: &std::path::Path, listed: &[Value], agents: bool, ended: &Map<String, Value>, computer: &str, ended_subscriptions: &BTreeSet<String>) -> Vec<(Value, Value)> {
    let mut rows = describe(listed, agents, ended, computer, ended_subscriptions);
    for (account, facts) in &mut rows {
        if facts["state"] == "signedIn" && account["metadata"]["unchecked"] != true
            && facts["id"].as_str().is_some_and(|provider| kuvo_store::plan_refusal::active(run, provider))
        {
            facts["state"] = Standing::Problem.name().into();
            facts["line"] = match account["metadata"]["accountShortName"].as_str() {
                Some(who) if !who.is_empty() => format!("Plan inactive · {who}").into(),
                _ => "Plan inactive".into(),
            };
        }
    }
    rows
}

/// What each listed account is to Accounts, with its facts: `(account, facts)`, in their order.
/// `agents`: the coding agents' accounts. `computer`: this box's computer, as named in a sentence.
/// `ended`: the saved sign-in the box saw end, by account. `ended_subscriptions`: the accounts
/// whose plan subscription the usage readings saw end.
pub fn describe(listed: &[Value], agents: bool, ended: &Map<String, Value>, computer: &str, ended_subscriptions: &BTreeSet<String>) -> Vec<(Value, Value)> {
    let mut described: Vec<(Value, Value)> = listed
        .iter()
        .filter(|account| account["id"].is_string())
        .map(|account| {
            let offered = offered(account);
            let mut facts = Map::new();
            facts.insert("id".into(), account["id"].clone());
            for key in ["methods", "environment", "hint"] {
                facts.insert(key.into(), offered[key].clone());
            }
            let (kind, listed) = kind(account, agents);
            facts.insert("kind".into(), kind.into());
            facts.insert("listed".into(), listed.into());
            facts.insert("plan".into(), is_plan(&offered).into());
            if let Some(service) = service(account, agents) {
                facts.insert("service".into(), service.into());
            }
            let subscription_ended = !agents && account["id"].as_str().is_some_and(|id| ended_subscriptions.contains(id));
            let ended = account["id"].as_str().and_then(|id| ended.get(id)).and_then(Value::as_str);
            if let Value::Object(said) = state(account, &offered, agents, ended, computer, subscription_ended) {
                facts.extend(said);
            }
            (account.clone(), Value::Object(facts))
        })
        .collect();
    if agents {
        // A coding agent's other accounts right under its first, its agents in their order.
        let first = |facts: &Value, described: &[(Value, Value)]| {
            let service = &facts["service"];
            described.iter().position(|(_, each)| !service.is_null() && each["service"] == *service)
        };
        let order: Vec<Option<usize>> = described.iter().map(|(_, facts)| first(facts, &described)).collect();
        let mut indexed: Vec<(usize, (Value, Value))> = described.into_iter().enumerate().collect();
        indexed.sort_by_key(|(at, _)| order[*at].unwrap_or(*at));
        described = indexed.into_iter().map(|(_, each)| each).collect();
        quiet_unused_own(&mut described);
    }
    described
}

/// A coding agent's own sign-in on this computer (its default folder, always listed, never in the
/// added accounts' index) with no one signed in, while an account added beside it is (#5578):
/// it's no other account. It stays the agent's own row, quieter: Sign In (a conversation on its
/// models is sent here to sign in), its update, and Remove in its menu; Add Another Account goes
/// to the signed-in account's menu. Every agent alike.
fn quiet_unused_own(described: &mut [(Value, Value)]) {
    let signed_in_added = |facts: &Value, service: &Value| facts["service"] == *service && facts["added"] == true && facts["state"] == "signedIn";
    for own in 0..described.len() {
        let (account, facts) = &described[own];
        let service = facts["service"].clone();
        if service.is_null() || facts["added"] == true || facts["state"] != "signedOut" || account["metadata"]["removed"] == true {
            continue;
        }
        let Some(signed_in) = described.iter().position(|(_, each)| signed_in_added(each, &service)) else { continue };
        let Some(actions) = described[own].1["actions"].as_array_mut() else { continue };
        let another = actions.iter().position(|action| action["id"] == "addAnother").map(|at| actions.remove(at));
        if let Some(another) = another
            && let Some(actions) = described[signed_in].1["actions"].as_array_mut()
        {
            actions.insert(0, another);
        }
    }
}

/// The coding agent whose accounts are OpenCode's providers, by its service.
const PROVIDERS_AGENT: &str = "opencode";
/// Its row's id among the coding agents (`kuvo_agents::AgentKind::OpenCode`'s provider): its
/// ways in are its providers to choose from.
pub(super) const PROVIDERS_AGENT_ID: &str = "opencode-agent";
/// Its name, as its accounts' rows name it.
const PROVIDERS_AGENT_NAME: &str = "OpenCode";
/// Kuvo's own GitHub sign-in for Work Queue: an engine account, but none of OpenCode's.
pub(crate) const WORK_QUEUE: &str = "github-work-queue";

/// Accounts' rows as one list (`kuvo/accounts/catalog?layout=rows`), every agent's the same way:
/// each coding agent's row with its accounts right under it. OpenCode's accounts are the providers
/// it's signed in to, each a row of its own (`side: "engine"`: signed in and out on OpenCode's
/// server); OpenCode's row signs in to another one, chosen in the sign-in sheet
/// (`kuvo/sign-in/methods`' `choices`). Providers not signed in aren't rows. `agents`, `engine`:
/// the catalog's rows; `engine` none where OpenCode's providers couldn't be read. Answers the
/// coding agents' rows, and the accounts that are no agent's (GitHub for Work Queue), apart.
pub fn rows(agents: Vec<Value>, engine: Option<Vec<Value>>) -> (Vec<Value>, Vec<Value>) {
    let readable = engine.is_some();
    let (mut accounts, mut kuvo) = (Vec::new(), Vec::new());
    for mut row in engine.unwrap_or_default() {
        row["side"] = "engine".into();
        if row["id"] == WORK_QUEUE {
            kuvo.push(row);
        } else if row["state"] != "signedOut" {
            row["section"] = "codingAgents".into();
            let name = row["name"].as_str().unwrap_or_default();
            if !name.starts_with(PROVIDERS_AGENT_NAME) {
                row["name"] = format!("{PROVIDERS_AGENT_NAME} · {name}").into();
            }
            accounts.push(row);
        }
    }
    // (Those removed from this computer go last, under Add a Coding Agent.)
    let (mut rows, removed): (Vec<Value>, Vec<Value>) = agents.into_iter().partition(|row| row["section"] != REMOVED_SECTION);
    let at = rows.iter().position(|row| row["service"] == PROVIDERS_AGENT);
    if let Some(agent) = at.map(|at| &mut rows[at]).filter(|row| readable && row["state"] != "notInstalled") {
        let label = if accounts.is_empty() { SIGN_IN_WORDS.first } else { SIGN_IN_WORDS.another };
        if accounts.is_empty() && agent["line"] == "Installed" {
            agent["line"] = "Not signed in".into();
        }
        let sign_in = json!({ "id": "signIn", "label": label, "sheetTitle": format!("Sign In to {PROVIDERS_AGENT_NAME}") });
        if let Some(actions) = agent["actions"].as_array_mut() {
            actions.insert(0, sign_in);
        }
    }
    let under = at.map_or(rows.len(), |at| at + 1);
    // (OpenCode removed: none of its providers is a row, with no row of its own to be under.)
    if !removed.iter().any(|row| row["service"] == PROVIDERS_AGENT) {
        rows.splice(under..under, accounts);
    }
    rows.extend(removed);
    (rows, kuvo)
}

/// OpenCode's providers as last confirmed (`listed`, the catalog's rows), while they're read again:
/// only those signed in, each marked `unchecked` with nothing to do to it until it's confirmed.
/// Whether there are any: with none, there's nothing to say but that they're being read.
pub fn being_read_again(listed: &mut Vec<Value>) -> bool {
    listed.retain(|row| row["id"] == WORK_QUEUE || row["state"] != "signedOut");
    let mut any = false;
    for row in listed.iter_mut().filter(|row| row["id"] != WORK_QUEUE) {
        row["actions"] = json!([]);
        row["metadata"]["unchecked"] = true.into();
        any = true;
    }
    any
}

/// Where a coding agent removed from this computer is listed, to add it back.
pub(super) const REMOVED_SECTION: &str = "addCodingAgent";

/// OpenCode's providers to sign in to, as the sign-in sheet offers them to choose from (searched
/// first): each with its name, mark, line and the title of its own sheet. `described`: OpenCode's
/// providers, as `describe` says them.
pub fn choices(described: &[(Value, Value)]) -> Vec<Value> {
    described
        .iter()
        .filter(|(account, facts)| facts["listed"] == true && facts["kind"] == "provider" && account["id"] != WORK_QUEUE && account["name"].is_string())
        .map(|(account, facts)| {
            let actions = facts["actions"].as_array().map(Vec::as_slice).unwrap_or_default();
            let title = ["addAnother", "signIn", "signInAgain"]
                .iter()
                .find_map(|id| actions.iter().find(|action| action["id"] == *id)?["sheetTitle"].as_str())
                .map_or_else(|| format!("Sign In to {}", plain(&account["name"])), str::to_owned);
            let mut choice = json!({ "id": account["id"], "name": account["name"], "side": "engine", "line": facts["line"], "sheetTitle": title });
            if facts["service"].is_string() {
                choice["service"] = facts["service"].clone();
            }
            choice
        })
        .collect()
}

/// Whether any of OpenCode's providers is signed in: `engine`, its accounts as Accounts
/// describes them.
pub(super) fn engine_ready(engine: &[(Value, Value)]) -> bool {
    engine.iter().any(|(account, facts)| facts["listed"] == true && facts["kind"] == "provider" && account["id"] != WORK_QUEUE && facts["state"] == "signedIn")
}

/// What `account` is, and whether Accounts lists it: every provider, never a search service or
/// an MCP server's sign-in, and OpenCode's own way to a coding agent's plan only while it's signed
/// in (one added before stays, to sign out of). The coding agents' accounts are all listed.
fn kind(account: &Value, agents: bool) -> (&'static str, bool) {
    let id = account["id"].as_str().unwrap_or("");
    if agents {
        return ("provider", true);
    }
    if account["metadata"]["source"] == "mcp" {
        return ("mcp", false);
    }
    if kuvo_engine::is_search_integration(id) {
        return ("search", false);
    }
    if AGENT_DUPLICATES.contains(&id) {
        let signed_in = account["connections"].as_array().is_some_and(|each| !each.is_empty());
        return ("agentDuplicate", signed_in);
    }
    ("provider", true)
}

/// An account's mark, by the plan limits' service ids: a coding agent's is its agent's; OpenCode's
/// by its provider. None for one with no mark of its own: a client draws its letter.
fn service(account: &Value, agents: bool) -> Option<&'static str> {
    let id = account["id"].as_str().unwrap_or("");
    if agents {
        let agent = account["metadata"]["agent"].as_str().filter(|agent| !agent.is_empty());
        let kind = agent.map(str::to_owned).unwrap_or_else(|| {
            let base = id.split('@').next().unwrap_or("");
            base.strip_suffix("-code").unwrap_or(base).to_owned()
        });
        return AGENT_SERVICES.iter().find(|service| **service == kind).copied();
    }
    Some(match id {
        "anthropic" | "claude-agent" => "claude",
        "github-copilot" => "copilot",
        "ollama" | "ollama-cloud" => "ollama",
        "openai" => "codex",
        "opencode" | "opencode-go" => "opencode",
        "openrouter" => "openrouter",
        "xai" => "grok",
        "zai" | "zai-coding-plan" => "zai",
        _ => return None,
    })
}

fn ways<'a>(offered: &'a Value) -> impl Iterator<Item = &'a str> {
    offered["methods"].as_array().into_iter().flatten().filter_map(|way| way["type"].as_str())
}

/// A plan you sign in to (one of its ways in is its sign-in page), rather than a key or the
/// computer's credentials.
fn is_plan(offered: &Value) -> bool {
    ways(offered).any(|way| way == "oauth")
}

/// How an account stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    SignedIn,
    SignedOut,
    Ended,
    NotInstalled,
    Unchecked,
    Problem,
}

impl Standing {
    fn name(self) -> &'static str {
        match self {
            Self::SignedIn => "signedIn",
            Self::SignedOut => "signedOut",
            Self::Ended => "ended",
            Self::NotInstalled => "notInstalled",
            Self::Unchecked => "unchecked",
            Self::Problem => "problem",
        }
    }
}

/// The words of a sign-in's buttons: signing in to an account, entering a key, or connecting
/// with the computer's credentials.
#[derive(PartialEq, Eq)]
struct Words {
    first: &'static str,
    again: &'static str,
    another: &'static str,
}

const SIGN_IN_WORDS: Words = Words { first: "Sign In", again: "Sign In Again", another: "Add Another Account" };
const KEY_WORDS: Words = Words { first: "Add Key", again: "Replace Key", another: "Add Another Key" };
const CONNECT_WORDS: Words = Words { first: "Connect", again: "Reconnect", another: "Add Another Account" };

/// One sign-in or key, as its line says it.
struct Said {
    id: Option<String>,
    standing: Standing,
    line: String,
    who: String,
    signed_in_as: bool,
    what: bool,
    trouble: String,
}

/// A name as a line shows it: control and direction marks as spaces, spaces folded.
fn plain(value: &Value) -> String {
    let text = value.as_str().unwrap_or("");
    text.chars()
        .map(|ch| match ch {
            '\u{0}'..='\u{1f}' | '\u{7f}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => ' ',
            ch => ch,
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// One sign-in or key: who or what it is ("you@example.com", "API key", "From OPENAI_API_KEY"),
/// and how it stands. `ended`: the box saw runs refused with it.
fn connection(connection: &Value, name: &str, computer: &str, ended: bool) -> Said {
    let status = &connection["status"];
    let label = plain(&connection["label"]);
    let kind = match connection["method"].as_str() {
        Some("key") => "API key".to_owned(),
        Some("external") => format!("Credentials on {computer}"),
        _ => String::new(),
    };
    // (A key named after its provider, or only "API key", says what it is once; and OpenCode calls a
    // sign-in it has no name for "OAuth", which is nobody's.)
    let nameless = if kind.is_empty() { "oauth".to_owned() } else { kind.to_lowercase() };
    let who = if !label.is_empty() && label != name && label.to_lowercase() != nameless { label } else { String::new() };
    let line = if connection["type"] == "env" {
        let from = plain(&connection["name"]);
        format!("From {}", if from.is_empty() { "its environment".into() } else { from })
    } else if !kind.is_empty() {
        if who.is_empty() { kind.clone() } else { format!("{kind} · {who}") }
    } else if !who.is_empty() {
        who.clone()
    } else {
        "Signed in".into()
    };
    // An external connection points at a program's own login. OpenCode also
    // reports needs_auth when it cannot find or probe that program.
    let external_check = connection["method"] == "external" && status["status"] == "needs_auth";
    let trouble = if external_check {
        "Couldn’t check the sign-in just now".to_owned()
    } else if status["status"] == "failed" {
        plain(&status["message"])
    } else {
        String::new()
    };
    let id = connection["id"]
        .as_str()
        .filter(|id| connection["type"] == "credential" && !id.is_empty())
        .map(str::to_owned);
    let standing = if ended || (status["status"] == "needs_auth" && !external_check) {
        Standing::Ended
    } else if !trouble.is_empty() {
        Standing::Problem
    } else {
        Standing::SignedIn
    };
    Said {
        id,
        standing,
        line,
        signed_in_as: connection["type"] != "env" && kind.is_empty() && !who.is_empty(),
        who,
        what: connection["what"] == true,
        trouble,
    }
}

/// `account`'s state, line, sign-ins and actions. `offered`: its ways in, as the box offers them.
/// `agents`: a coding agent's account. `ended`: the id of its saved sign-in the box saw end, if
/// any. `computer`: this box's computer, as named in a sentence.
pub(super) fn state(account: &Value, offered: &Value, agents: bool, ended: Option<&str>, computer: &str, subscription_ended: bool) -> Value {
    let id = account["id"].as_str().unwrap_or("");
    let name = match plain(&account["name"]) {
        name if name.is_empty() => id.to_owned(),
        name => name,
    };
    let meta = account["metadata"].as_object().cloned().unwrap_or_default();
    let flag = |key: &str| meta.get(key) == Some(&Value::Bool(true));
    let words_of = |key: &str| meta.get(key).map(plain).unwrap_or_default();
    let listed: Vec<&Value> = account["connections"].as_array().into_iter().flatten().filter(|each| each.is_object()).collect();
    let saved_at = listed.iter().position(|each| each["type"] == "credential");
    let subscription_ended = !agents && subscription_ended && saved_at.is_some();
    let said: Vec<Said> = listed
        .iter()
        .enumerate()
        .map(|(at, each)| {
            let saw_end = subscription_ended && Some(at) == saved_at
                || (!agents && ended.is_some() && each["type"] == "credential" && each["id"].as_str() == ended);
            connection(each, &name, computer, saw_end)
        })
        .collect();
    let in_use = said.first();
    // (The saved sign-in in use is the first the box keeps.)
    let saved_in_use = listed.iter().position(|each| each["type"] == "credential").map(|at| &said[at]);
    let ways: Vec<&str> = ways(offered).collect();
    let signs_in = !ways.is_empty();
    let environment: Vec<&str> = offered["environment"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    // Keys are entered, never signed into; one reached with the computer's credentials is connected.
    let words = if signs_in && ways.iter().all(|way| *way == "key") {
        &KEY_WORDS
    } else if ways.contains(&"external") && !ways.contains(&"oauth") {
        &CONNECT_WORDS
    } else {
        &SIGN_IN_WORDS
    };
    // One you added beside the agent's own sign-in (`claude-code@1f2e3d4c`).
    let account_id = meta.get("accountID").and_then(Value::as_str).unwrap_or("");
    let added = agents && (id.contains('@') || (!account_id.is_empty() && account_id != "default"));
    // Its program isn't there and has an installer to run.
    let installs = agents && meta.get("installed") == Some(&Value::Bool(false)) && meta.get("install").and_then(Value::as_str).is_some_and(|run| !run.is_empty());

    let ended_now = if agents {
        flag("signInEnded")
    } else {
        in_use.is_some_and(|said| said.standing == Standing::Ended) || saved_in_use.is_some_and(|said| said.standing == Standing::Ended)
    };
    let standing = if installs {
        Standing::NotInstalled
    } else if ended_now {
        Standing::Ended
    } else if let Some(said) = in_use {
        if said.standing == Standing::Problem { Standing::Problem } else { Standing::SignedIn }
    } else if agents && flag("unchecked") {
        Standing::Unchecked
    } else {
        Standing::SignedOut
    };

    let line = match standing {
        Standing::NotInstalled if meta.get("programInstall").is_some_and(|install| install["state"] == "failed") => format!("Couldn’t be installed on {computer}"),
        Standing::NotInstalled => format!("Not installed on {computer}"),
        Standing::Ended if subscription_ended => "Subscription ended".into(),
        Standing::Ended => "Sign-in ended".into(),
        Standing::Problem => in_use.map(|said| said.trouble.clone()).unwrap_or_default(),
        // What wasn't checked, then who it was last (`lastAccountName`: the login or key alone).
        Standing::Unchecked => match meta.get("lastAccountName").and_then(Value::as_str) {
            Some(last) => format!("Couldn’t check the sign-in · last known: {last}"),
            None => "Couldn’t check the sign-in just now".into(),
        },
        Standing::SignedIn => {
            let said = in_use.expect("signed in with one");
            if agents && flag("unchecked") {
                "Couldn’t check the sign-in just now".into()
            } else if agents && meta.contains_key("accountShortName") {
                words_of("accountShortName")
            } else if agents && meta.contains_key("accountName") {
                words_of("accountName")
            } else {
                let first = match said.signed_in_as {
                    true => format!("Signed in {} {}", if said.what { "with" } else { "as" }, said.who),
                    false => said.line.clone(),
                };
                // What a coding agent says it needs while it still runs.
                let needs = if agents { words_of("message").trim_end_matches('.').to_owned() } else { String::new() };
                let line = match listed.len() {
                    1 => first,
                    // OpenCode Go can keep the same key several times. These
                    // are connection records, not independently proven plans.
                    count if !agents && id == "opencode-go" => {
                        let noun = if listed.iter().all(|one| one["type"] == "credential"
                            && matches!(one["method"].as_str(), Some("key" | "api"))) {
                            "saved key entries"
                        } else {
                            "connections"
                        };
                        format!("{first} · {count} {noun}")
                    }
                    // (Keys saved beside each other are one account's, not so many accounts.)
                    count if !agents && listed.iter().all(|one| one["type"] == "env" || one["method"] == "key") => format!("{first} · {count} keys"),
                    count => format!("{first} · {count} accounts"),
                };
                if needs.is_empty() { line } else { format!("{line} · {needs}") }
            }
        }
        Standing::SignedOut if agents && flag("programOnly") && flag("installed") => {
            let message = words_of("message");
            if message.is_empty() { "Installed".into() } else { message }
        },
        Standing::SignedOut if agents => "Not signed in".into(),
        Standing::SignedOut if !signs_in => match environment.is_empty() {
            true => "Not signed in".into(),
            false => format!("Set {} in your shell profile", environment.join(" or ")),
        },
        Standing::SignedOut => match offered["hint"].as_str().filter(|hint| !hint.is_empty()) {
            Some(hint) => hint.into(),
            None => "Not signed in".into(),
        },
    };

    // A coding agent removed from this computer: off Accounts' own rows, under Add a Coding Agent,
    // where adding it back installs it again where it isn't there.
    if agents && flag("removed") {
        let line = match meta.get("program").and_then(|program| program["path"].as_str()) {
            Some(path) => format!("Removed · still installed at {}", plain(&path.into())),
            None => format!("Removed from {computer}"),
        };
        return json!({ "state": Standing::SignedOut.name(), "line": line, "actions": [{ "id": "install", "label": "Add" }], "connections": [] });
    }

    let mut actions: Vec<Value> = Vec::new();
    // A coding agent's sign-in page comes back to its computer, unless it can finish elsewhere.
    let here = agents && !flag("remoteSignIn");
    let action = |id: &str, label: &str, here: bool| {
        let mut action = json!({ "id": id, "label": label });
        if here {
            action["here"] = true.into();
        }
        action
    };
    let confirm = |id: &str, label: &str, title: String, message: String| {
        json!({ "id": id, "label": label, "confirm": { "title": title, "message": message, "label": label } })
    };
    if agents {
        if installs {
            actions.push(action("install", "Install", false));
        } else if signs_in {
            actions.push(match !said.is_empty() || standing == Standing::Ended {
                true => action("signInAgain", words.again, here),
                false => action("signIn", words.first, here),
            });
        }
        if !added && !installs && signs_in && flag("addedAccounts") {
            actions.push(action("addAnother", words.another, here));
        }
        // Its program's update, on the agent's own sign-in, where its installer can update it.
        let latest = words_of("latestVersion");
        let updating = meta.get("programUpdate").is_some_and(|update| update["state"] == "updating");
        if !added && !installs && flag("outdated") && flag("updates") && !updating {
            let compatible = words_of("compatibility").is_empty();
            if !latest.is_empty() && (compatible || meta["version"].as_str() != Some(latest.as_str())) {
                actions.push(action("update", &format!("Update to {latest}"), false));
            } else if !compatible {
                actions.push(action("update", "Update", false));
            }
        } else if !added && !installs && latest.is_empty() && flag("updates") && !updating && meta.get("updateCheck").is_some_and(|check| check["state"] == "checked") {
            // (Its installer was asked, and doesn't say which is newest: only its updater knows.)
            actions.push(action("update", "Update", false));
        }
        if !added && !installs && flag("signsOut") && (!said.is_empty() || standing == Standing::Ended) {
            let stays = match flag("signOutStops") {
                true => "A turn running on it stops; your sessions stay",
                false => "Your sessions stay",
            };
            let message = match flag("signOutShared") {
                true => format!("{name} is signed out on {computer}, in other apps that use the same sign-in, and its models leave the model picker. {stays}; sign in again to use it."),
                false => format!("{name} is signed out in Kuvo on {computer}, and its models leave the model picker. {stays}; sign in again to use it. Outside Kuvo, {name} stays as it is."),
            };
            let mut out = confirm("signOut", "Sign Out", format!("Sign out of {name}?"), message);
            if flag("signOutShared") {
                out["shared"] = true.into();
            }
            actions.push(out);
        }
        // The agent taken out of Kuvo on this computer (#993): what works without Kuvo
        // stays (#5626), said only where it's so: its program, where it's on the computer, and
        // its own sign-in, where it's signed in with the one the terminal shares. One not
        // installed here has nothing to take out yet: Install only.
        if !added && !installs && flag("removable") {
            let installed = meta.get("program").and_then(|program| program["path"].as_str()).is_some_and(|path| !plain(&path.into()).is_empty());
            let signed_in = !said.is_empty() && flag("signOutShared");
            let stays = match (installed, signed_in) {
                (true, true) => format!(" {name} itself stays installed and signed in, for use outside Kuvo."),
                (true, false) => format!(" {name} itself stays installed, for use outside Kuvo."),
                (false, true) => format!(" {name} stays signed in outside Kuvo."),
                (false, false) => String::new(),
            };
            actions.push(confirm(
                "remove",
                "Remove",
                format!("Remove {name} from Kuvo on {computer}?"),
                format!("{name} leaves Accounts and the model picker on {computer}; your sessions stay, to read.{stays}"),
            ));
        }
        if added {
            let login = listed.first().map(|connection| plain(&connection["label"])).unwrap_or_default();
            let title = kuvo_protocol::settings_pages::accounts::remove_account_title(&name, &plain(&account["metadata"]["accountLabel"]), &login);
            actions.push(action("rename", "Rename", false));
            actions.push(confirm(
                "remove",
                "Remove Account",
                title,
                format!("This account is signed out and forgotten on {computer}: it leaves Accounts, and its models leave the model picker. A turn running on it stops; its sessions stay. Your other accounts stay signed in."),
            ));
        }
    } else if said.is_empty() {
        if signs_in {
            actions.push(action("signIn", words.first, false));
        }
    } else {
        if signs_in {
            actions.push(action("signInAgain", words.again, false));
            // (OpenCode uses one at a time: another is kept beside it.)
            actions.push(action("addAnother", words.another, false));
        }
        // A sign-in or key this box keeps can be forgotten; one from the shell's environment
        // can't, and stays. Never an integration's server's.
        if meta.get("source").and_then(Value::as_str) != Some("mcp") && listed.iter().any(|each| each["type"] == "credential") {
            let stays: Vec<String> = listed.iter().filter(|each| each["type"] == "env").map(|each| plain(&each["name"])).filter(|name| !name.is_empty()).collect();
            let message = match stays.is_empty() {
                true => format!("Its sign-ins and keys go from {computer}, and its models leave the model picker there. Sessions on its models stop until you sign in again."),
                false => format!("Its saved sign-ins and keys go from {computer}. It stays signed in from {} in its shell’s environment, so its models stay.", stays.join(" and ")),
            };
            actions.push(confirm("disconnect", "Disconnect", format!("Disconnect {name}?"), message));
        }
    }
    // A deferred read with no confirmed sign-in must offer no account changes.
    if agents && flag("settingsDeferred") && flag("unchecked") {
        actions.clear();
    }
    for action in &mut actions {
        let id = action["id"].as_str().unwrap_or("");
        if ["signIn", "signInAgain", "addAnother"].contains(&id) {
            let label = action["label"].as_str().unwrap_or("").to_owned();
            action["sheetTitle"] = match *words == SIGN_IN_WORDS {
                true => format!("Sign In to {name}"),
                false => format!("{label} · {name}"),
            }
            .into();
        }
    }
    let connections: Vec<Value> = said
        .iter()
        .map(|said| {
            let mut shown = json!({ "state": said.standing.name(), "line": said.line });
            if let Some(id) = &said.id {
                shown["id"] = id.clone().into();
            }
            shown
        })
        .collect();
    let mut answer = json!({ "state": standing.name(), "line": line, "actions": actions, "connections": connections });
    if added {
        answer["added"] = true.into();
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_setup_an_external_login_probe_is_not_evidence_of_an_ended_sign_in() {
        let providers = [json!({"id":"claude-agent", "name":"Claude Agent",
            "methods":[{"id":"claude-login","type":"external"}],
            "connections":[{"id":"cred_one","type":"credential","method":"external",
                "status":{"status":"needs_auth","message":"CLI unavailable"}}]})];
        let read = |ended| describe(&providers, false, &ended, "PC", &BTreeSet::new()).remove(0).1;
        let facts = read(Map::new());
        assert_eq!(facts["state"], "problem");
        assert_eq!(facts["connections"][0]["state"], "problem");
        assert!(facts["actions"].as_array().unwrap().iter().any(|action| action["id"] == "disconnect"));
        assert_eq!(read(Map::from_iter([("claude-agent".into(), json!("cred_one"))]))["state"], "ended");
    }

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../../../protocol/vectors/sign-in.json")).unwrap()
    }

    #[test]
    fn a_plan_refusal_follows_only_its_account_until_cleared() {
        let run = tempfile::tempdir().unwrap();
        let account = |id| json!({"id":id, "name":"Claude Code", "methods":[{"type":"oauth","id":"browser"}],
            "connections":[{"type":"agent","method":"oauth","status":{"status":"connected"}}],
            "metadata":{"source":"agent","agent":"claude","installed":true,"remoteSignIn":true}});
        let listed = [account("claude-code"), account("claude-code@5e9389de")];
        let read = || describe_on(run.path(), &listed, true, &Default::default(), "hetzner", &BTreeSet::new());
        kuvo_store::plan_refusal::set(run.path(), "claude-code", true);
        let rows = read();
        assert_eq!(rows[0].1["state"], "problem");
        assert_eq!(rows[0].1["actions"][0]["id"], "signInAgain");
        assert_eq!(rows[1].1["state"], "signedIn");
        kuvo_store::plan_refusal::set(run.path(), "claude-code", false);
        assert_eq!(read()[0].1["state"], "signedIn");
    }

    #[test]
    fn a_coding_agents_second_account_is_right_under_its_first() {
        let listed = [
            json!({"id": "claude-code", "name": "Claude Code"}),
            json!({"id": "codex-cli", "name": "Codex"}),
            json!({"id": "antigravity", "name": "Antigravity"}),
            json!({"id": "claude-code@w0rk", "name": "Claude Code"}),
        ];
        let ids: Vec<_> = describe(&listed, true, &Default::default(), "lokum", &BTreeSet::new()).into_iter().map(|(account, _)| account["id"].as_str().unwrap().to_owned()).collect();
        assert_eq!(ids, ["claude-code", "claude-code@w0rk", "codex-cli", "antigravity"]);
    }

    /// Accounts' rows as one list: OpenCode's providers signed in to are its accounts, right under
    /// its row as an agent's added accounts are, and its row signs in to another like any agent's.
    #[test]
    fn opencodes_providers_are_its_accounts_under_its_row() {
        let agent = |id: &str, name: &str, mut metadata: Value| {
            metadata["installed"] = true.into();
            json!({"id": id, "name": name, "metadata": metadata})
        };
        let agents = [
            agent("claude-code", "Claude Code", json!({"agent": "claude", "addedAccounts": true})),
            agent("codex-cli", "Codex", json!({"agent": "codex", "addedAccounts": true})),
            agent("opencode-agent", "OpenCode", json!({"agent": "opencode", "programOnly": true, "version": "2.4.4"})),
        ];
        let key = |id: &str, name: &str, signed_in: bool| json!({"id": id, "name": name, "methods": [{"type": "key", "label": "API key"}], "connections": if signed_in { json!([{"type": "credential", "id": format!("cred_{id}"), "method": "key"}]) } else { json!([]) }});
        let engine = [key("opencode-go", "OpenCode Go", true), key("anthropic", "Anthropic", false), key("openai", "OpenAI", true), key("xai", "xAI", false)];
        let catalog = |listed: &[Value], agents: bool| -> Vec<Value> {
            describe(listed, agents, &Default::default(), "lokum", &BTreeSet::new())
                .into_iter()
                .map(|(account, mut facts)| {
                    facts["name"] = account["name"].clone();
                    facts["section"] = "codingAgents".into();
                    facts
                })
                .collect()
        };
        let work_queue = json!({"id": WORK_QUEUE, "name": "GitHub for Work Queue", "methods": [{"type": "oauth", "id": "device", "label": "Sign in with GitHub"}], "connections": []});
        let engine_and_kuvo: Vec<Value> = engine.iter().cloned().chain([work_queue]).collect();
        let (rows, apart) = rows(catalog(&agents, true), Some(catalog(&engine_and_kuvo, false)));
        // GitHub for Work Queue is no agent's: apart, signed in or not.
        assert_eq!(apart.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), [WORK_QUEUE]);
        let shown: Vec<(&str, &str, Option<&str>)> = rows.iter().map(|row| (row["id"].as_str().unwrap(), row["name"].as_str().unwrap(), row["side"].as_str())).collect();
        assert_eq!(shown, [
            ("claude-code", "Claude Code", None),
            ("codex-cli", "Codex", None),
            ("opencode-agent", "OpenCode", None),
            ("opencode-go", "OpenCode Go", Some("engine")),
            ("openai", "OpenCode · OpenAI", Some("engine")),
        ]);
        // Its row: Add Another Account, to the same sign-in sheet, as Codex's.
        let opencode = &rows[2];
        assert_eq!(opencode["actions"][0], json!({"id": "signIn", "label": "Add Another Account", "sheetTitle": "Sign In to OpenCode"}));
        assert_eq!(opencode["line"], "Installed");
        // Its accounts: what can be done with each, as with any signed-in account.
        let ids: Vec<&str> = rows[4]["actions"].as_array().unwrap().iter().map(|action| action["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["signInAgain", "addAnother", "disconnect"]);

        // None signed in: Sign In, and it says so as the others do.
        let (none, _) = rows_of(&agents, &[key("anthropic", "Anthropic", false)], &catalog);
        assert_eq!(none.len(), 3);
        assert_eq!((none[2]["actions"][0]["label"].as_str(), none[2]["line"].as_str()), (Some("Sign In"), Some("Not signed in")));
        // OpenCode's providers unread: no row of theirs, and nothing offered that needs them.
        let (unread, _) = super::rows(catalog(&agents, true), None);
        assert_eq!(unread.len(), 3);
        assert!(unread[2]["actions"].as_array().unwrap().iter().all(|action| action["id"] != "signIn"));

        // The sheet's choices: every provider, signed in or not, each with its own sheet's title.
        let choices = choices(&describe(&engine_and_kuvo, false, &Default::default(), "lokum", &BTreeSet::new()));
        let named: Vec<(&str, &str)> = choices.iter().map(|choice| (choice["name"].as_str().unwrap(), choice["sheetTitle"].as_str().unwrap())).collect();
        assert_eq!(named, [("OpenCode Go", "Add Another Key · OpenCode Go"), ("Anthropic", "Add Key · Anthropic"), ("OpenAI", "Add Another Key · OpenAI"), ("xAI", "Add Key · xAI")]);
        assert!(choices.iter().all(|choice| choice["side"] == "engine"));
        assert_eq!(choices[3]["service"], "grok");
    }

    /// OpenCode slow to list its providers again: those signed in stay in their rows, marked and
    /// with nothing to do, and one that isn't signed in is never offered from an older list.
    #[test]
    fn providers_being_read_again_stay_in_their_rows_with_nothing_to_do() {
        let row = |id: &str, state: &str| json!({"id": id, "name": id, "state": state, "line": "API key", "metadata": {}, "actions": [{"id": "disconnect"}]});
        let mut listed = vec![row("openai", "signedIn"), row("xai", "signedOut"), row("zai", "ended"), row(WORK_QUEUE, "signedOut")];
        assert!(being_read_again(&mut listed));
        let shown: Vec<_> = listed.iter().map(|row| (row["id"].as_str().unwrap(), row["state"].as_str().unwrap(), row["metadata"]["unchecked"] == true, row["actions"].as_array().unwrap().len())).collect();
        assert_eq!(shown, [("openai", "signedIn", true, 0), ("zai", "ended", true, 0), (WORK_QUEUE, "signedOut", false, 1)]);
        assert!(!being_read_again(&mut vec![row("xai", "signedOut"), row(WORK_QUEUE, "signedIn")]));
    }

    /// Remove on a coding agent's own row (#993): asked first, in one line (#5569) that says its
    /// program and its own sign-in stay (#5626); once removed, its row is listed last, apart,
    /// with Add.
    #[test]
    fn an_agent_is_removed_asked_first_and_listed_apart_to_add_back() {
        let agent = |id: &str, name: &str, metadata: Value| json!({ "id": id, "name": name, "methods": [{"type": "oauth", "id": "browser", "label": "Sign in"}], "connections": [{"type": "agent", "label": "sam@example.com", "method": "oauth"}], "metadata": metadata });
        let said = |account: &Value| state(account, &offered(account), true, None, "lokum", false);
        let remove = |account: &Value| said(account)["actions"].as_array().unwrap().iter().find(|action| action["id"] == "remove").cloned();
        let ours = agent("codex-cli", "Codex", json!({"agent": "codex", "installed": true, "removable": true, "signsOut": true, "signOutShared": true, "program": {"path": "~/.local/bin/codex"}}));
        let confirm = remove(&ours).expect("Remove")["confirm"].clone();
        assert_eq!(confirm["title"], "Remove Codex from Kuvo on lokum?");
        assert_eq!(confirm["label"], "Remove");
        assert_eq!(confirm["message"], "Codex leaves Accounts and the model picker on lokum; your sessions stay, to read. Codex itself stays installed and signed in, for use outside Kuvo.");
        // Its sign-in isn't the terminal's (Antigravity's is in Kuvo's folder): only its
        // program is said to stay.
        let kept = agent("antigravity", "Antigravity", json!({"agent": "antigravity", "installed": true, "removable": true, "signsOut": true, "program": {"path": "~/.local/bin/agy"}}));
        assert_eq!(remove(&kept).expect("Remove")["confirm"]["message"], "Antigravity leaves Accounts and the model picker on lokum; your sessions stay, to read. Antigravity itself stays installed, for use outside Kuvo.");
        // None on the computer (Grok Build's comes with Kuvo): nothing said to stay.
        let none = agent("cursor", "Grok Build", json!({"agent": "cursor", "installed": true, "removable": true}));
        assert_eq!(remove(&none).expect("Remove")["confirm"]["message"], "Grok Build leaves Accounts and the model picker on lokum; your sessions stay, to read.");
        // Not one you added (that's Remove Account), nor where the box doesn't say it can.
        let added = agent("claude-code@w0rk", "Claude Code · Work", json!({"agent": "claude", "installed": true, "removable": true, "accountID": "w0rk"}));
        assert_eq!(remove(&added).unwrap()["label"], "Remove Account");
        assert!(remove(&agent("codex-cli", "Codex", json!({"agent": "codex", "installed": true}))).is_none());
        // Not installed here: Install only, as with its other actions.
        let missing = agent("opencode-agent", "OpenCode", json!({"agent": "opencode", "installed": false, "install": "curl …", "removable": true}));
        let ids: Vec<Value> = said(&missing)["actions"].as_array().unwrap().iter().map(|action| action["id"].clone()).collect();
        assert_eq!(ids, [json!("install")], "an agent that isn't installed offers Install, not Remove");

        // Removed: off its place, last, under Add a Coding Agent, with Add.
        let removed = agent("codex-cli", "Codex", json!({"agent": "codex", "installed": false, "install": "curl …", "removed": true}));
        assert_eq!(said(&removed), json!({ "state": "signedOut", "line": "Removed from lokum", "actions": [{"id": "install", "label": "Add"}], "connections": [] }));
        let kept = agent("claude-code", "Claude Code", json!({"agent": "claude", "installed": true, "removed": true, "program": {"path": "/opt/homebrew/bin/claude"}}));
        assert_eq!(said(&kept)["line"], "Removed · still installed at /opt/homebrew/bin/claude");
        let row = |id: &str, section: &str| json!({ "id": id, "section": section, "state": "signedIn", "actions": [] });
        let (rows, _) = rows(vec![row("codex-cli", REMOVED_SECTION), row("claude-code", "codingAgents"), row("antigravity", "codingAgents")], Some(Vec::new()));
        let order: Vec<&str> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
        assert_eq!(order, ["claude-code", "antigravity", "codex-cli"]);
    }

    /// Signed out of Claude Code's own sign-in while an added Claude account stays signed in
    /// (#5578, hetzner): the agent's own row, always listed, is no full row of three buttons: its
    /// Sign In (where a conversation on its models is sent), its update and Remove; Add Another
    /// Account is on the signed-in account's. An agent with no other account signed in is as it
    /// was.
    #[test]
    fn an_agents_own_sign_in_signed_out_beside_a_signed_in_account_is_a_quiet_row() {
        let methods = json!([{"type": "oauth", "id": "browser", "label": "Sign in"}]);
        let own = |id: &str, name: &str, agent: &str, signed_in: bool| json!({
            "id": id, "name": name, "methods": methods,
            "connections": if signed_in { json!([{"type": "agent", "label": "sam@example.com", "method": "oauth", "status": {"status": "connected", "message": "Signed in as sam@example.com"}}]) } else { json!([]) },
            "metadata": {"source": "agent", "agent": agent, "accountID": "default", "addedAccounts": true, "installed": true, "signsOut": true, "removable": true,
                "version": "2.1.336", "latestVersion": "2.1.337", "outdated": true, "updates": true},
        });
        let added = json!({
            "id": "claude-code@5e9389de", "name": "Claude Code", "methods": methods,
            "connections": [{"type": "agent", "label": "sam@example.com", "method": "oauth", "status": {"status": "connected", "message": "Signed in as sam@example.com"}}],
            "metadata": {"source": "agent", "agent": "claude", "accountID": "5e9389de", "addedAccounts": true, "installed": true, "signsOut": true, "version": "2.1.336"},
        });
        let listed = [own("claude-code", "Claude Code", "claude", false), own("codex-cli", "Codex", "codex", false), added];
        let described = describe(&listed, true, &Default::default(), "hetzner", &BTreeSet::new());
        let actions = |id: &str| -> Vec<String> {
            let (_, facts) = described.iter().find(|(account, _)| account["id"] == id).unwrap();
            facts["actions"].as_array().unwrap().iter().map(|action| action["id"].as_str().unwrap().to_owned()).collect()
        };
        assert_eq!(actions("claude-code"), ["signIn", "update", "remove"], "its own row: no Add Another Account");
        assert_eq!(actions("claude-code@5e9389de"), ["addAnother", "signInAgain", "rename", "remove"]);
        let (_, another) = described.iter().find(|(account, _)| account["id"] == "claude-code@5e9389de").unwrap();
        let removal = &another["actions"][3];
        assert_eq!(removal["id"], "remove");
        assert!(removal["confirm"]["title"].as_str().unwrap().contains(listed[2]["connections"][0]["label"].as_str().unwrap()));
        assert!(removal["confirm"]["message"].as_str().unwrap().contains("hetzner"));
        assert_eq!(another["actions"][0], json!({"id": "addAnother", "label": "Add Another Account", "here": true, "sheetTitle": "Sign In to Claude Code"}));
        // (Codex has no other account: its own row signs in as before.)
        assert_eq!(actions("codex-cli"), ["signIn", "addAnother", "update", "remove"]);
    }

    fn rows_of(agents: &[Value], engine: &[Value], catalog: &dyn Fn(&[Value], bool) -> Vec<Value>) -> (Vec<Value>, Vec<Value>) {
        rows(catalog(agents, true), Some(catalog(engine, false)))
    }

    /// OpenCode's own name for a sign-in without one isn't who it is, and two keys aren't two accounts.
    #[test]
    fn a_sign_in_without_a_name_is_nobodys_and_keys_are_counted_as_keys() {
        let line = |connections: Value| {
            let openai = json!({"id": "openai", "name": "OpenAI", "methods": [{"type": "oauth", "id": "browser"}, {"type": "key"}], "connections": connections});
            describe(&[openai], false, &Default::default(), "Studio", &BTreeSet::new()).remove(0).1["line"].as_str().unwrap().to_owned()
        };
        let saved = |id: &str, method: &str, label: &str| json!({"type": "credential", "id": id, "method": method, "label": label});
        assert_eq!(line(json!([saved("cred_1", "oauth", "OAuth")])), "Signed in");
        assert_eq!(line(json!([saved("cred_1", "oauth", "sam@example.com")])), "Signed in as sam@example.com");
        assert_eq!(line(json!([saved("cred_1", "key", "API key"), saved("cred_2", "key", "Work")])), "API key · 2 keys");
        assert_eq!(line(json!([saved("cred_1", "oauth", "OAuth"), saved("cred_2", "key", "Work")])), "Signed in · 2 accounts");
    }

    #[test]
    fn go_lists_saved_keys_not_a_count_of_subscriptions() {
        let go = json!({
            "id": "opencode-go", "name": "OpenCode Go", "methods": [{"type": "key"}],
            "connections": [
                {"type": "credential", "id": "cred_1", "label": "OpenCode Go 2", "method": "key"},
                {"type": "credential", "id": "cred_2", "label": "OpenCode Go", "method": "key"}
            ],
        });
        let (_, facts) = describe(&[go], false, &Default::default(), "Studio", &BTreeSet::new()).remove(0);
        assert!(facts["line"].as_str().unwrap().ends_with(" · 2 saved key entries"), "{}", facts["line"]);
        assert_eq!(facts["connections"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn an_ended_sign_in_and_an_ended_subscription_each_end_the_saved_key() {
        let go = json!({
            "id": "opencode-go", "name": "OpenCode Go",
            "methods": [{"type": "api", "label": "API key"}],
            "connections": [{"type": "credential", "id": "cred_1", "method": "api"}],
        });
        let stands = |ended: Option<&str>, subscription: bool, agents: bool| {
            let ended: Map<String, Value> = ended.map(|id| ("opencode-go".to_owned(), json!(id))).into_iter().collect();
            let subscriptions: BTreeSet<String> = subscription.then(|| "opencode-go".to_owned()).into_iter().collect();
            let (_, facts) = describe(std::slice::from_ref(&go), agents, &ended, "Studio", &subscriptions).remove(0);
            (facts["state"].clone(), facts["line"].clone(), facts["connections"][0]["state"].clone())
        };
        let ended = |line: &str| (json!("ended"), json!(line), json!("ended"));
        assert_eq!(stands(Some("cred_1"), false, false), ended("Sign-in ended"));
        assert_eq!(stands(None, true, false), ended("Subscription ended"));
        // Both at once: the plan's answer names why (as the Go fix shows it).
        assert_eq!(stands(Some("cred_1"), true, false), ended("Subscription ended"));
        // Another saved sign-in that ended doesn't end this one.
        assert_ne!(stands(Some("cred_9"), false, false).0, json!("ended"));
        assert_ne!(stands(None, false, false).0, json!("ended"));
    }

    #[test]
    fn each_account_is_what_the_box_says_it_is() {
        for case in vectors()["accounts"].as_array().unwrap() {
            let agents = case["agents"] == true;
            let (listed_kind, listed) = kind(&case["account"], agents);
            assert_eq!((listed_kind, listed), (case["kind"].as_str().unwrap(), case["listed"] == true), "{}", case["about"]);
            assert_eq!(service(&case["account"], agents), case["service"].as_str(), "{}", case["about"]);
        }
    }

    #[test]
    fn a_short_account_line_never_replaces_an_unchecked_sign_in() {
        let mut account = json!({
            "id": "claude-code", "name": "Claude Code",
            "connections": [{"type":"agent","method":"oauth","label":"sam@example.test",
                "status":{"status":"connected"}}],
            "metadata":{"source":"agent","agent":"claude","installed":true,
                "accountName":"Claude Code · Ultra · sam@example.test",
                "accountShortName":"Ultra · sam@example.test"}
        });
        let line = |account: &Value| {
            let (_, facts) = describe(std::slice::from_ref(account), true, &Default::default(), "Studio", &BTreeSet::new()).remove(0);
            facts["line"].clone()
        };
        assert_eq!(line(&account), "Ultra · sam@example.test");
        account["metadata"]["unchecked"] = json!(true);
        assert_eq!(line(&account), "Couldn’t check the sign-in just now");
        account["metadata"]["unchecked"] = json!(false);
        account["metadata"].as_object_mut().unwrap().remove("accountShortName");
        assert_eq!(line(&account), "Claude Code · Ultra · sam@example.test");
        // Not read this time: what wasn't checked, then only who it was last, said once.
        account["connections"] = json!([]);
        account["metadata"]["unchecked"] = json!(true);
        account["metadata"]["accountShortName"] = json!("Plan not checked · Terminal account");
        assert_eq!(line(&account), "Couldn’t check the sign-in just now");
        account["metadata"]["lastAccountName"] = json!("sam@example.test · Work");
        assert_eq!(line(&account), "Couldn’t check the sign-in · last known: sam@example.test · Work");
    }

    #[test]
    fn each_account_stands_as_the_box_says() {
        for case in vectors()["states"].as_array().unwrap() {
            let agents = case["agents"] == true;
            let said = state(&case["account"], &case["offered"], agents, case["ended"].as_str(), case["computer"].as_str().unwrap(), false);
            for key in ["state", "line", "actions", "connections"] {
                assert_eq!(said[key], case[key], "{}: {key}", case["about"]);
            }
            assert_eq!(said.get("added"), case.get("added"), "{}", case["about"]);
            assert_eq!(is_plan(&case["offered"]), case["plan"] == true, "{}", case["about"]);
        }
    }

    #[test]
    fn opencode_is_ready_by_its_providers_never_by_work_queues_github() {
        let provider = |id: &str, state: &str| (json!({ "id": id }), json!({ "listed": true, "kind": "provider", "state": state }));
        assert!(engine_ready(&[provider("github-copilot", "signedIn")]));
        assert!(!engine_ready(&[provider("github-copilot", "signedOut")]));
        assert!(!engine_ready(&[provider(WORK_QUEUE, "signedIn")]));
        let unlisted = (json!({ "id": "tavily" }), json!({ "listed": false, "kind": "search", "state": "signedIn" }));
        assert!(!engine_ready(&[unlisted]));
    }
}
