//! The models this computer can run now, as your other computers are told them (`models.told`), read
//! when something of them changed, never on a clock.

use std::{collections::{BTreeMap, BTreeSet}, sync::Arc, time::Duration};

use kuvo_engine::{Engine, LocalSessions};
use kuvo_os::timer_fires::{self, Timer};
use kuvo_peers::lists::{Catalog, ToldModels};
use serde_json::{Map, Value, json};
use tokio::sync::{broadcast::error::RecvError, watch};

/// An agent says so once for each account that changed: those of one moment are read once.
const SETTLES: Duration = Duration::from_secs(5);

pub(super) type Told = Option<Arc<ToldModels>>;

pub(super) async fn follow(
    home: std::path::PathBuf,
    engine: Engine,
    sessions: LocalSessions,
    agents: Option<kuvo_agents::resident::ResidentAgents>,
    told: watch::Sender<Told>,
) {
    // COMPAT(2027-06-24): (since 2026-12-24) the models as kept by the box before the Rust one,
    // which nothing wrote again. Goes after every computer has started once without it.
    let _ = tokio::fs::remove_file(home.join("run/lists/runs-on.json")).await;
    let mut events = agents.as_ref().map(|agents| agents.feed().subscribe());
    let mut files = engine.sign_in_files(Vec::new()).await;
    loop {
        let read = read(&engine, &sessions).await;
        told.send_if_modified(|prior| {
            // (An account being asked again: as it was, until it answered.)
            let asking = prior.is_some() && read.offered.listing.as_ref().is_some_and(|listing| !listing.is_empty());
            if asking || prior.as_ref().is_some_and(|prior| prior.catalog == read) { return false }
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
async fn read(engine: &Engine, sessions: &LocalSessions) -> Catalog {
    let offered = engine.offered_here(sessions, None, false).await;
    offered.and_then(|offered| serde_json::from_value(told_of(&offered)).ok()).unwrap_or_default()
}

fn only(row: &Value, fields: &[&str]) -> Value {
    let kept = fields.iter().filter_map(|field| Some(((*field).to_owned(), row.get(*field)?.clone())));
    Value::Object(kept.collect::<Map<_, _>>())
}

/// Of the picker's answer (`offered`), only what says which models run here: each provider, and its
/// models with their names and levels. Every account of an agent runs the same ones, so they're said
/// once. In one order, so the same models are the same list.
fn told_of(offered: &Value) -> Value {
    let base = |id: &Value| json!(id.as_str().unwrap_or_default().split('@').next());
    let rows = |key: &str, id: &str, fields: &[&str]| {
        let mut rows: Vec<Value> = offered[key].as_array().into_iter().flatten().map(|row| {
            let mut row = only(row, fields);
            row[id] = base(&row[id]);
            row
        }).collect();
        rows.sort_by_cached_key(Value::to_string);
        rows.dedup();
        rows
    };
    let mut agents = BTreeMap::new();
    // (A provider that's an agent's by the agent's name, not by an account's.)
    let providers: BTreeMap<_, _> = offered["providers"].as_array().into_iter().flatten().map(|row| {
        let account = &row["account"];
        if let (Some(agent), Some(name)) = (account["agent"].as_str(), account["agentName"].as_str()) {
            agents.insert(agent, json!({ "id": agent, "name": name }));
        }
        let id = base(&row["id"]);
        let name = if account["agentName"].is_string() { &account["agentName"] } else { &row["name"] };
        (id.to_string(), json!({ "id": id, "name": name }))
    }).collect();
    let mut told = json!({
        "known": offered["known"],
        "models": rows("models", "providerID", &["providerID", "id", "name", "side", "aliases", "efforts"]),
        "providers": providers.into_values().collect::<Vec<_>>(),
    });
    if offered["unavailable"].is_array() {
        told["unavailable"] = json!(rows("unavailable", "id", &["id", "state"]));
    }
    if let Some(listing) = offered["listing"].as_array() {
        told["listing"] = json!(listing.iter().filter_map(|id| id.as_str()?.split('@').next()).collect::<BTreeSet<_>>());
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
        let one = told_of(&json!({"known":known,"models":[model("sol"),model("astra")],"providers":[provider],"starred":[],"starting":{"providerID":"codex-cli","id":"sol"}}));
        let mut slower = provider.clone();
        slower.as_object_mut().unwrap().remove("speed");
        let other = told_of(&json!({"known":known,"models":[model("astra"),model("sol")],"providers":[slower],"starred":[{"providerID":"codex-cli","id":"sol"}],"starting":{"providerID":"codex-cli","id":"astra"},"generations":{"codex":"2"}}));
        assert_eq!(one, other);
        assert_eq!(one["agents"], json!([{"id":"codex","name":"Codex"}]));
        let read: Catalog = serde_json::from_value(one.clone()).unwrap();
        assert_eq!(serde_json::to_value(read).unwrap(), one);
        assert_ne!(one, told_of(&json!({"known":known,"models":[model("sol")],"providers":[provider]})));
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
        }));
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
}
