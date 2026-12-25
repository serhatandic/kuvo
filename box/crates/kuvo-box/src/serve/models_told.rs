//! The models this computer can run now, as your other computers are told them (`models.told`), read
//! when something of them changed, never on a clock. Told as far as they're known: no agent is
//! started to say them. A picker opened on this computer, also from another one, asks its agents,
//! and what they answer is told then.

use std::{collections::{BTreeMap, BTreeSet}, sync::Arc, time::Duration};

use kuvo_engine::{Engine, LocalSessions};
use kuvo_os::timer_fires::{self, Timer};
use kuvo_peers::{lists::{Catalog, ToldModels}, setup_lists::Reader};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast::error::RecvError, watch};

/// An agent says so once for each account that changed: those of one moment are read once.
const SETTLES: Duration = Duration::from_secs(5);

pub(super) type Told = Option<Arc<ToldModels>>;

pub(super) async fn follow(
    home: std::path::PathBuf,
    engine: Engine,
    sessions: LocalSessions,
    mut computers: Reader,
    agents: Option<kuvo_agents::resident::ResidentAgents>,
    told: watch::Sender<Told>,
) {
    // COMPAT(2027-06-24): (since 2026-12-24) the models as kept by the box before the Rust one,
    // which nothing wrote again. Goes after every computer has started once without it.
    let _ = tokio::fs::remove_file(home.join("run/lists/runs-on.json")).await;
    let mut events = agents.as_ref().map(|agents| agents.feed().subscribe());
    let mut files = engine.sign_in_files(Vec::new()).await;
    loop {
        // (A computer alone has nobody to tell.)
        while computers.view().roster.members.is_empty() {
            tokio::select! {
                () = told.closed() => return,
                changed = computers.changed() => if changed.is_err() { return },
            }
        }
        let before = told.borrow().clone();
        let read = read(&engine, &sessions, before.as_deref()).await;
        told.send_if_modified(|prior| {
            if prior.as_ref().is_some_and(|prior| prior.catalog == read) { return false }
            *prior = Some(Arc::new(ToldModels::new(read)));
            true
        });
        // (One look at the files, however much the agents say meanwhile.)
        let saved = files.changed();
        tokio::pin!(saved);
        loop {
            tokio::select! {
                () = told.closed() => return,
                event = async {
                    match events.as_mut() {
                        Some(events) => events.recv().await,
                        None => std::future::pending().await,
                    }
                } => match event {
                    Ok(event) if matches!(event.kind.as_str(), "model.updated" | "integration.updated" | "kuvo.agent.account.changed") => break,
                    Err(RecvError::Lagged(_)) => break,
                    Err(RecvError::Closed) => events = None,
                    Ok(_) => {}
                },
                () = &mut saved => break,
            }
        }
        timer_fires::sleep(Timer::ModelsTold, SETTLES).await;
        if let Some(events) = events.as_mut() {
            // (What came meanwhile is in what's read next.)
            while !matches!(events.try_recv(), Err(tokio::sync::broadcast::error::TryRecvError::Empty | tokio::sync::broadcast::error::TryRecvError::Closed)) {}
        }
    }
}

/// Where neither OpenCode nor the coding agents can say: nothing of it is known.
async fn read(engine: &Engine, sessions: &LocalSessions, before: Option<&ToldModels>) -> Catalog {
    let before = before.map(|before| json!(before.catalog)).unwrap_or_default();
    let offered = engine.known_here(sessions).await;
    offered.and_then(|offered| serde_json::from_value(told_of(&offered, &before)).ok()).unwrap_or_default()
}

/// An agent's or provider's own ID, without the account's.
fn base(id: &Value) -> &str {
    id.as_str().and_then(|id| id.split('@').next()).unwrap_or_default()
}

fn list<'a>(of: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    of[key].as_array().into_iter().flatten()
}

/// `row` with only `fields`, `id` among them named without its account.
fn only(row: &Value, id: &str, fields: &[&str]) -> Value {
    let kept = fields.iter().filter_map(|field| Some(((*field).to_owned(), row.get(*field)?.clone())));
    let mut kept = Value::Object(kept.collect::<Map<_, _>>());
    kept[id] = json!(base(&row[id]));
    kept
}

/// Of the picker's answer (`offered`), only what says which models run here: each provider, and its
/// models with their names and levels. Every account of an agent runs the same ones, so they're said
/// once, by one that listed them. In one order, so the same models are the same list. An agent none
/// of whose accounts has listed them (after a sign-in, say) is told as it was `before`.
fn told_of(offered: &Value, before: &Value) -> Value {
    let unlisted: BTreeSet<_> = list(offered, "listing").filter_map(Value::as_str).collect();
    let account = |model: &Value| model["providerID"].as_str().is_some_and(|id| unlisted.contains(id));
    let listed: BTreeSet<_> = list(offered, "models").filter(|model| !account(model)).map(|model| base(&model["providerID"])).collect();
    let unknown: BTreeSet<_> = list(offered, "listing").map(base).filter(|id| !listed.contains(id)).collect();
    let asked: BTreeSet<_> = list(&before["offered"], "listing").map(base).collect();
    let as_before: BTreeSet<_> = list(&before["offered"], "models").map(|model| base(&model["providerID"]))
        .filter(|id| unknown.contains(id) && !asked.contains(id)).collect();
    let in_order = |rows: &mut dyn Iterator<Item = Value>| {
        let mut rows: Vec<_> = rows.collect();
        rows.sort_by_cached_key(Value::to_string);
        rows.dedup();
        rows
    };
    // (The usual aliases of an agent that listed none stand in only where nothing else is known.)
    let models = list(offered, "models")
        .filter(|model| { let id = base(&model["providerID"]); !account(model) || unknown.contains(id) && !as_before.contains(id) })
        .chain(list(&before["offered"], "models").filter(|model| as_before.contains(base(&model["providerID"]))))
        .map(|model| only(model, "providerID", &["providerID", "id", "name", "side", "aliases", "efforts"]));
    let mut agents = BTreeMap::new();
    // (A provider that's an agent's by the agent's name, not by an account's.)
    let mut providers: BTreeMap<_, _> = list(offered, "providers").map(|row| {
        let account = &row["account"];
        if let (Some(agent), Some(name)) = (account["agent"].as_str(), account["agentName"].as_str()) {
            agents.insert(agent, json!({ "id": agent, "name": name }));
        }
        let name = if account["agentName"].is_string() { &account["agentName"] } else { &row["name"] };
        (base(&row["id"]), json!({ "id": base(&row["id"]), "name": name }))
    }).collect();
    for row in list(&before["offered"], "providers").filter(|row| as_before.contains(base(&row["id"]))) {
        providers.entry(base(&row["id"])).or_insert_with(|| row.clone());
        for agent in list(before, "agents").filter(|agent| agent["name"] == row["name"]) {
            agents.entry(base(&agent["id"])).or_insert_with(|| agent.clone());
        }
    }
    let mut told = json!({
        "known": offered["known"],
        "models": in_order(&mut { models }),
        "providers": providers.into_values().collect::<Vec<_>>(),
    });
    if offered["unavailable"].is_array() {
        told["unavailable"] = json!(in_order(&mut list(offered, "unavailable").map(|row| only(row, "id", &["id", "state"]))));
    }
    let listing: Vec<_> = unknown.difference(&as_before).collect();
    if !listing.is_empty() {
        told["listing"] = json!(listing);
    }
    json!({ "offered": told, "agents": agents.into_values().collect::<Vec<_>>() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_person_does_with_the_models_is_not_a_change_of_them() {
        let model = |id: &str| json!({"providerID":"codex-cli","id":id,"name":id,"side":"agents","aliases":[],"efforts":["low"],"speeds":[{"id":"fast","name":"Fast"}]});
        let provider = json!({"id":"codex-cli","name":"Codex","speed":"fast","account":{"agent":"codex","agentName":"Codex","id":"default","name":"Codex","shortName":"Codex","plan":"Pro"}});
        let known = json!({"engine":false,"agents":true});
        let one = told_of(&json!({"known":known,"models":[model("sol"),model("astra")],"providers":[provider],"starred":[],"starting":{"providerID":"codex-cli","id":"sol"}}), &Value::Null);
        let mut slower = provider.clone();
        slower.as_object_mut().unwrap().remove("speed");
        let other = told_of(&json!({"known":known,"models":[model("astra"),model("sol")],"providers":[slower],"starred":[{"providerID":"codex-cli","id":"sol"}],"starting":{"providerID":"codex-cli","id":"astra"},"generations":{"codex":"2"}}), &Value::Null);
        assert_eq!(one, other);
        assert_eq!(one["agents"], json!([{"id":"codex","name":"Codex"}]));
        let read: Catalog = serde_json::from_value(one.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), one);
        assert_ne!(one, told_of(&json!({"known":known,"models":[model("sol")],"providers":[provider]}), &Value::Null));
    }

    #[test]
    fn an_agents_accounts_say_its_models_once() {
        let model = |provider: &str| json!({"providerID":provider,"id":"sol","name":"Sol","side":"agents","aliases":[],"efforts":["low"]});
        let provider = |id: &str, name: &str| json!({"id":id,"name":name,"label":name,"account":{"agent":"codex","agentName":"Codex","id":id,"name":name}});
        let told = told_of(&json!({
            "known":{"engine":true,"agents":true},
            "models":[model("codex-cli@work"),model("codex-cli")],
            "providers":[provider("codex-cli","Home"),provider("codex-cli@work","Work"),{"id":"openai","name":"OpenAI"}],
            "listing":["claude-code@a","claude-code"],
            "unavailable":[{"id":"cursor-cli","state":"signedOut","why":"x"},{"id":"cursor-cli@b","state":"signedOut"},{"id":"agy","state":"notInstalled"}],
        }), &Value::Null);
        assert_eq!(told["offered"], json!({
            "known":{"engine":true,"agents":true},
            "models":[model("codex-cli")],
            "providers":[{"id":"codex-cli","name":"Codex"},{"id":"openai","name":"OpenAI"}],
            "listing":["claude-code"],
            "unavailable":[{"id":"agy","state":"notInstalled"},{"id":"cursor-cli","state":"signedOut"}],
        }));
        let read: Catalog = serde_json::from_value(told.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), told);
    }

    /// Nobody asks an agent for its list to tell it: one signed in to since may stay unlisted for days.
    #[test]
    fn an_agent_that_hasnt_listed_its_models_stays_as_it_was_and_holds_up_no_other() {
        let model = |provider: &str, id: &str| json!({"providerID":provider,"id":id,"name":id,"side":"agents","aliases":[],"efforts":[]});
        let provider = |id: &str, agent: &str| json!({"id":id,"name":agent,"account":{"agent":agent,"agentName":agent,"id":id,"name":agent}});
        let known = json!({"engine":true,"agents":true});
        let before = told_of(&json!({"known":known,"models":[model("codex-cli","sol"),model("claude-code","opus")],
            "providers":[provider("codex-cli","codex"),provider("claude-code","claude")]}), &Value::Null);
        // Codex was signed in to anew and lists none; Claude has a new one.
        let after = told_of(&json!({"known":known,"models":[model("claude-code","opus"),model("claude-code","sonnet")],
            "providers":[provider("claude-code","claude")],"listing":["codex-cli"]}), &before);
        assert_eq!(after["offered"]["models"], json!([model("claude-code","opus"),model("claude-code","sonnet"),model("codex-cli","sol")]));
        assert_eq!((&after["offered"]["providers"], &after["agents"], after["offered"].get("listing")), (&before["offered"]["providers"], &before["agents"], None));
        // Where it was never known, that's what is said: never that it has none.
        let never = told_of(&json!({"known":known,"models":[model("claude-code","default")],"providers":[],"listing":["codex-cli","claude-code"]}), &Value::Null);
        assert_eq!((&never["offered"]["listing"], &never["offered"]["models"]), (&json!(["claude-code","codex-cli"]), &json!([model("claude-code","default")])));
        // One account that listed them speaks for all.
        let more = told_of(&json!({"known":known,"models":[model("claude-code","opus"),model("claude-code@work","default")],"providers":[],"listing":["claude-code@work"]}), &never);
        assert_eq!((more["offered"].get("listing"), &more["offered"]["models"]), (None, &json!([model("claude-code","opus")])));
        // Signed out, it has none.
        let out = told_of(&json!({"known":known,"models":[],"providers":[],"unavailable":[{"id":"codex-cli","state":"signedOut"}]}), &before);
        assert_eq!(out["offered"]["models"], json!([]));
    }
}
