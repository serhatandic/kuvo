//! The first run's coding agents (`kuvo/setup/ready`'s `welcome`, #5629): one row per agent, the
//! same for every agent, with how it stands in three plain states (ready, signed out, not
//! installed), its words and the one thing it offers (Sign In, Install, with the words it says
//! while that goes); in order, ready first, every ready agent its own row (#5653); the words of
//! the fold of agents to install, and the card's own title, line and
//! way on. A client only draws them. Held to protocol/vectors/first-run-agents.json.
//!
//! COMPAT(2027-06-27): drawn by the first run of an app up to 0.8.0-beta.104; goes with them. A newer
//! app's first minutes go by the account catalog (`kuvo_protocol::welcome`).

use serde_json::{Value, json};

use super::account_facts::PROVIDERS_AGENT_ID;

/// The card's words while no coding agent is installed.
const NONE_TITLE: &str = "Install a coding agent to get started";
const NONE_LINE: &str = "Pick any agent below—you can add more anytime.";
const TITLE: &str = "Welcome to Kuvo";

/// The welcome's agents, from the coding agents' accounts as listed (`listed`) and OpenCode's
/// providers (none where they couldn't be read just now); none where no agent is listed at all
/// (a client then shows no rows rather than an empty list). `ended`: the saved sign-ins the box
/// saw end; `computer`: this computer as named in a sentence.
pub fn of_accounts(listed: &[Value], providers: Option<&[Value]>, ended: &serde_json::Map<String, Value>, computer: &str) -> Option<Value> {
    let agents: Vec<Value> = super::account_facts::describe(listed, true, &Default::default(), computer, &Default::default())
        .into_iter()
        .filter(|(account, facts)| facts["listed"] == true && account["name"].is_string())
        .map(|(account, mut facts)| {
            facts["name"] = account["name"].clone();
            if account["metadata"]["removed"] == true {
                facts["removed"] = true.into();
            }
            facts
        })
        .collect();
    let engine_ready = providers.map(|providers| engine_ready(&super::account_facts::describe(providers, false, ended, computer, &Default::default())));
    let answer = welcome(&agents, engine_ready);
    answer["agents"].as_array().is_some_and(|rows| !rows.is_empty()).then_some(answer)
}

/// The welcome's agents. `agents`: the coding agents' accounts as Accounts describes them, each
/// with its `name` (and `removed` where it was taken out of Kuvo on this computer).
/// `engine_ready`: whether one of OpenCode's providers is signed in (its accounts are OpenCode's);
/// none where they couldn't be read just now (OpenCode then says it couldn't check).
pub fn welcome(agents: &[Value], engine_ready: Option<bool>) -> Value {
    let (mut ready, mut signed_out, mut not_installed) = (Vec::new(), Vec::new(), Vec::new());
    // Each agent's own row: one you added beside it isn't another agent.
    for agent in agents.iter().filter(|row| row["id"].is_string() && row["added"] != true && row["removed"] != true) {
        let service = &agent["service"];
        let opencode = agent["id"] == PROVIDERS_AGENT_ID;
        let state = agent["state"].as_str().unwrap_or_default();
        // (Signed in with an account added beside its own counts as ready.)
        let added_in = service.is_string() && agents.iter().any(|each| each["added"] == true && each["service"] == *service && each["state"] == "signedIn");
        let mut row = json!({ "id": agent["id"], "name": agent["name"] });
        if service.is_string() {
            row["icon"] = service.clone();
        }
        let actions = agent["actions"].as_array().map(Vec::as_slice).unwrap_or_default();
        let offered = |ids: &[&str]| actions.iter().find(|action| action["id"].as_str().is_some_and(|id| ids.contains(&id)));
        let action = |id: &str, label: &str, busy: &str, from: Option<&Value>| {
            let mut action = json!({ "id": id, "label": label, "busy": busy });
            if from.is_some_and(|from| from["here"] == true) {
                action["here"] = true.into();
            }
            action
        };
        if state == "notInstalled" {
            row["state"] = "notInstalled".into();
            row["words"] = "Not installed".into();
            if let Some(install) = offered(&["install"]) {
                row["action"] = action("install", "Install", "Installing…", Some(install));
            }
            not_installed.push(row);
        } else if if opencode { engine_ready == Some(true) } else { state == "signedIn" || added_in } {
            row["state"] = "ready".into();
            row["words"] = "Ready".into();
            ready.push(row);
        } else {
            row["state"] = "signedOut".into();
            row["words"] = match state {
                _ if opencode && engine_ready.is_none() => "Couldn’t check",
                "ended" => "Sign-in ended",
                "unchecked" => "Couldn’t check",
                "problem" => "Sign-in problem",
                _ => "Signed out",
            }
            .into();
            // (OpenCode signs in to one of its providers, chosen in its sign-in.)
            let sign_in = offered(&["signIn", "signInAgain"]);
            if sign_in.is_some() || opencode {
                row["action"] = action("signIn", "Sign In", "Signing in…", sign_in);
            }
            signed_out.push(row);
        }
    }
    let installed = ready.len() + signed_out.len();
    let mut answer = json!({
        "title": if installed == 0 { NONE_TITLE } else { TITLE },
        "next": if ready.is_empty() { json!({ "label": "Skip for now", "quiet": true }) } else { json!({ "label": "Continue", "quiet": false }) },
    });
    if installed == 0 {
        answer["line"] = NONE_LINE.into();
    }
    // (With none installed, those to install are the list itself, open.)
    if installed > 0 && !not_installed.is_empty() {
        answer["installFold"] = json!({ "words": format!("Install more agents ({})", not_installed.len()) });
    }
    answer["agents"] = ready.into_iter().chain(signed_out).chain(not_installed).collect::<Vec<_>>().into();
    answer
}

/// Whether any of OpenCode's providers is signed in: `engine`, its accounts as Accounts
/// describes them.
pub fn engine_ready(engine: &[(Value, Value)]) -> bool {
    engine.iter().any(|(account, facts)| facts["listed"] == true && facts["kind"] == "provider" && account["id"] != super::account_facts::WORK_QUEUE && facts["state"] == "signedIn")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_mix_of_agents_is_the_welcome_the_vectors_say() {
        let vectors: Value = serde_json::from_str(include_str!("../../../../../protocol/vectors/first-run-agents.json")).unwrap();
        for case in vectors["cases"].as_array().unwrap() {
            let agents = case["agents"].as_array().unwrap();
            let engine_ready = case["engineReady"].as_bool();
            assert_eq!(welcome(agents, engine_ready), case["welcome"], "{}", case["about"]);
        }
    }

    /// Every ready agent is its own row, however many there are: nothing folds them behind
    /// "N more ready", a row with no agent of its own (#5653).
    #[test]
    fn every_ready_agent_is_its_own_row() {
        let ready = |count: usize| -> Vec<Value> { (0..count).map(|at| json!({ "id": format!("agent-{at}"), "name": format!("Agent {at}"), "state": "signedIn", "actions": [] })).collect() };
        for count in [4, 8] {
            let welcome = welcome(&ready(count), Some(false));
            assert!(welcome.get("readyFold").is_none(), "{welcome}");
            let rows: Vec<(&str, &str)> = welcome["agents"].as_array().unwrap().iter().map(|row| (row["name"].as_str().unwrap(), row["state"].as_str().unwrap())).collect();
            assert_eq!(rows, (0..count).map(|at| (format!("Agent {at}"), "ready")).collect::<Vec<_>>().iter().map(|(name, state)| (name.as_str(), *state)).collect::<Vec<_>>());
        }
    }

    #[test]
    fn with_no_agent_installed_the_card_asks_for_one() {
        let answer = welcome(&[json!({ "id": "codex-cli", "name": "Codex", "state": "notInstalled", "actions": [{ "id": "install", "label": "Install" }] })], Some(false));
        assert_eq!(answer["title"], NONE_TITLE);
        assert_eq!(answer["line"], NONE_LINE);
        assert_eq!(answer["next"], json!({ "label": "Skip for now", "quiet": true }));
        assert!(answer.get("installFold").is_none());
    }

    fn account(id: &str, name: &str, connections: Value, metadata: Value) -> Value {
        json!({ "id": id, "name": name, "connections": connections, "metadata": metadata, "methods": [{ "type": "oauth", "id": "browser", "label": "Sign in" }] })
    }

    /// From the agents' accounts as the bridge lists them: an added account isn't a row, a removed
    /// agent isn't listed, OpenCode by its providers; with no agent listed, no welcome at all.
    #[test]
    fn the_welcome_is_made_from_the_accounts_as_listed() {
        let signed_in = json!([{ "type": "credential", "id": "c1", "label": "sam@example.com", "method": "oauth" }]);
        let listed = [
            account("claude-code", "Claude Code", json!([]), json!({ "agent": "claude", "installed": true })),
            account("claude-code@w0rk", "Claude Code · Work", signed_in.clone(), json!({ "agent": "claude", "installed": true, "accountID": "w0rk" })),
            account("antigravity", "Antigravity", json!([]), json!({ "agent": "antigravity", "installed": false, "install": "npm i -g agy" })),
            account("cursor", "Grok Build", json!([]), json!({ "agent": "cursor", "installed": true, "removed": true })),
            account("opencode-agent", "OpenCode", json!([]), json!({ "agent": "opencode", "programOnly": true, "installed": true })),
        ];
        let providers = [json!({ "id": "openrouter", "name": "OpenRouter", "connections": [{ "type": "credential", "id": "k1", "label": "Team key", "method": "key" }], "metadata": {}, "methods": [{ "type": "key", "label": "API key" }] })];
        let rows = |answer: &Value| answer["agents"].as_array().unwrap().iter().map(|row| (row["id"].as_str().unwrap().to_owned(), row["state"].as_str().unwrap().to_owned(), row["words"].as_str().unwrap().to_owned())).collect::<Vec<_>>();
        let said = of_accounts(&listed, Some(&providers), &Default::default(), "this Mac").unwrap();
        let row = |id: &str, state: &str, words: &str| (id.to_owned(), state.to_owned(), words.to_owned());
        assert_eq!(rows(&said), [row("claude-code", "ready", "Ready"), row("opencode-agent", "ready", "Ready"), row("antigravity", "notInstalled", "Not installed")]);
        assert_eq!(said["installFold"], json!({ "words": "Install more agents (1)" }));
        // OpenCode's providers unread: it says it couldn't check, never that it's signed out.
        let unread = of_accounts(&listed, None, &Default::default(), "this Mac").unwrap();
        assert!(rows(&unread).contains(&row("opencode-agent", "signedOut", "Couldn’t check")));
        // No agent listed (or only one removed here): no welcome, never an empty list.
        assert!(of_accounts(&[], Some(&providers), &Default::default(), "this Mac").is_none());
        assert!(of_accounts(&listed[3..4], Some(&providers), &Default::default(), "this Mac").is_none());
    }

    #[test]
    fn opencode_is_ready_by_its_providers_never_by_work_queues_github() {
        let provider = |id: &str, state: &str| (json!({ "id": id }), json!({ "listed": true, "kind": "provider", "state": state }));
        assert!(engine_ready(&[provider("github-copilot", "signedIn")]));
        assert!(!engine_ready(&[provider("github-copilot", "signedOut")]));
        assert!(!engine_ready(&[provider(super::super::account_facts::WORK_QUEUE, "signedIn")]));
        let unlisted = (json!({ "id": "tavily" }), json!({ "listed": false, "kind": "search", "state": "signedIn" }));
        assert!(!engine_ready(&[unlisted]));
    }
}
