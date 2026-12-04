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
    }
    described
}

/// Plans whose current sign-in needs attention during first run. Reuse the same account
/// state and visibility rules as Accounts rather than inferring them from model availability.
pub(super) fn needing(
    accounts: &[Value],
    agents: bool,
    ended: &Map<String, Value>,
    computer: &str,
) -> Vec<String> {
    accounts.iter().filter_map(|account| {
        let id = account["id"].as_str().filter(|id| !id.is_empty())?;
        let offered = offered(account);
        if !kind(account, agents).1 || !is_plan(&offered) {
            return None;
        }
        let said = state(account, &offered, agents, ended.get(id).and_then(Value::as_str), computer, false);
        (said["added"] != true && matches!(said["state"].as_str(), Some("ended" | "problem")))
            .then(|| id.to_owned())
    }).collect()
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
    // (A key named after its provider, or only "API key", says what it is once.)
    let who = if !label.is_empty() && label != name && label.to_lowercase() != kind.to_lowercase() { label } else { String::new() };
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
    let trouble = if status["status"] == "failed" { plain(&status["message"]) } else { String::new() };
    let id = connection["id"]
        .as_str()
        .filter(|id| connection["type"] == "credential" && !id.is_empty())
        .map(str::to_owned);
    let standing = if ended || status["status"] == "needs_auth" {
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
        Standing::NotInstalled => format!("Not installed on {computer}"),
        Standing::Ended if subscription_ended => "Subscription ended".into(),
        Standing::Ended => "Sign-in ended".into(),
        Standing::Problem => in_use.map(|said| said.trouble.clone()).unwrap_or_default(),
        Standing::Unchecked => "Couldn’t check just now".into(),
        Standing::SignedIn => {
            let said = in_use.expect("signed in with one");
            if agents && flag("unchecked") && said.who.is_empty() {
                "Couldn’t check just now".into()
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
        }
        if !added && !installs && flag("signsOut") && (!said.is_empty() || standing == Standing::Ended) {
            let stays = match flag("signOutStops") {
                true => "A turn running on it stops; your sessions stay",
                false => "Your sessions stay",
            };
            let message = match flag("signOutShared") {
                true => format!("{name} is signed out on {computer}, in other apps that use the same sign-in, and its models leave the model picker. {stays}; sign in again to use it."),
                false => format!("{name} is signed out in Kuvo Code on {computer}, and its models leave the model picker. {stays}; sign in again to use it. Outside Kuvo Code, {name} stays as it is."),
            };
            actions.push(confirm("signOut", "Sign Out", format!("Sign out of {name}?"), message));
        }
        if added {
            actions.push(action("rename", "Rename", false));
            actions.push(confirm(
                "remove",
                "Remove Account",
                format!("Remove {name}?"),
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

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../../../../protocol/vectors/sign-in.json")).unwrap()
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
}
