//! A project's session taken along to another of your computers and home again, as both computers'
//! boxes play it (`moves.projects`): where it can go, the trip under way, and the session's row and
//! conversation at the computer it reached. A test says how far the trip is and how it ends.

use kuvo_box::transport::Request;
use serde_json::{Value, json};

use super::sign_in_waits::Agent;
use super::{StandIn, State};

/// This box's side of the trips.
#[derive(Clone, Default)]
pub(super) struct Trips {
    /// What a session leaves with (`project` of `kuvo/moves/places`).
    project: Value,
    /// This box, as the others know it.
    key: String,
    /// The computer the sessions here are away from, and its box.
    home: Option<(String, StandIn)>,
    moves: Vec<Value>,
    /// How each move ended, by its id.
    ended: Vec<(String, Value)>,
    /// Why its places can't take a project now, by key.
    refuses: Vec<(String, String)>,
    /// The agents that aren't signed in at its places, by key: until they are.
    needs: Vec<(String, Agent)>,
    /// The chosen computer takes a while to say whether it can take a trip.
    checks: bool,
    /// What the next trip asked for is refused with.
    refusal: Option<Value>,
    /// What came home, by its session (`landing` of the opened page).
    landings: Vec<(String, Value)>,
    /// What was asked of moves, in order: `{route, body}`.
    asked: Vec<Value>,
}

const HERE: &str = "key_stand_in";

impl StandIn {
    /// Projects' sessions can go to its other computers, leaving with `project`.
    pub fn set_trips(&self, project: Value) {
        let mut state = self.state();
        state.trips = Some(Trips { project, key: HERE.into(), ..Trips::default() });
        for (key, peer) in &state.peers {
            peer.state().trips = Some(Trips { project: json!({ "name": "Website", "sessions": [], "stops": [] }), key: key.clone(), home: Some((HERE.into(), self.clone())), ..Trips::default() });
        }
    }

    /// What this box is called from now on.
    pub fn set_name(&self, name: &str) {
        self.state().name = Some(name.into());
    }

    /// What a session here leaves with from now on.
    pub fn set_trip_project(&self, project: Value) {
        if let Some(trips) = &mut self.state().trips {
            trips.project = project;
        }
    }

    /// Computer `key` can't take a project now, and why.
    pub fn trip_refused(&self, key: &str, why: &str) {
        if let Some(trips) = &mut self.state().trips {
            trips.refuses.push((key.into(), why.into()));
        }
    }

    /// A trip to computer `key` needs `agent` signed in there first.
    pub fn trip_needs(&self, key: &str, agent: Agent) {
        if let Some(trips) = &mut self.state().trips {
            trips.needs.push((key.into(), agent));
        }
    }

    /// From now on a trip starts by asking the computer it goes to, until `trip_says` otherwise.
    pub fn trip_checks(&self, checks: bool) {
        if let Some(trips) = &mut self.state().trips {
            trips.checks = checks;
        }
    }

    /// The next trip asked for is refused at once, with what's said (`message`, `reason`, `field`).
    pub fn trip_refuses_next(&self, refusal: Value) {
        if let Some(trips) = &mut self.state().trips {
            trips.refusal = Some(refusal);
        }
    }

    /// Changes how the trip that's leaving this box stands (`phase`, `percent`, `progress`).
    pub fn trip_says(&self, change: Value) {
        let mut state = self.state();
        for moving in state.trips.iter_mut().flat_map(|trips| &mut trips.moves) {
            for (key, value) in change.as_object().into_iter().flatten() {
                moving[key] = value.clone();
            }
        }
    }

    /// The trip that's leaving this box ends: `state` is `done` (its sessions are on the other
    /// computer from now on) or `failed`, with the words.
    pub fn trip_ends(&self, receipt: Value) {
        let mut state = self.state();
        let Some(trips) = &mut state.trips else { return };
        let moves = std::mem::take(&mut trips.moves);
        for moving in &moves {
            let mut said = receipt.clone();
            if said["state"] == "done" {
                said["move"] = moving.clone();
                said["move"]["phase"] = json!("done");
            }
            trips.ended.push((text(moving, "id"), said));
        }
        let home = trips.home.clone();
        if receipt["state"] != "done" {
            return;
        }
        for moving in moves {
            let (session, to) = (text(&moving, "thing"), text(&moving, "to"));
            match &home {
                Some((_, home)) => {
                    let mut there = home.state();
                    copy(&mut state, &mut there, &session);
                    if let Some(facts) = there.sessions.get_mut(&session).and_then(Value::as_object_mut) {
                        facts.remove("on");
                        facts.remove("home");
                    }
                    there.list_changed();
                }
                None => {
                    let Some(peer) = state.peers.get(&to).cloned() else { continue };
                    copy(&mut state, &mut peer.state(), &session);
                    let away = json!({ "computer": HERE, "name": state.name(), "trip": moving["trip"] });
                    if let Some(facts) = state.sessions.get_mut(&session) {
                        facts["on"] = json!({ "id": to, "name": moving["place"], "away": false, "actions": ["open", "manage"] });
                        facts["home"] = away;
                    }
                }
            }
        }
        state.list_changed();
    }

    /// `session`'s files that came home here, as its page says it from now on.
    pub fn set_landing(&self, session: &str, landing: Option<Value>) {
        let mut state = self.state();
        let Some(trips) = &mut state.trips else { return };
        trips.landings.retain(|(of, _)| of != session);
        trips.landings.extend(landing.map(|landing| (session.to_owned(), landing)));
        state.emit("project.updated", json!({ "sessionID": session }));
    }

    /// What was asked of trips here, in order: `{route, body}`.
    pub fn trip_calls(&self) -> Vec<Value> {
        self.state().trips.as_ref().map(|trips| trips.asked.clone()).unwrap_or_default()
    }
}

impl Trips {
    pub(super) fn landing(&self, session: &str) -> Option<&Value> {
        self.landings.iter().find(|(of, _)| of == session).map(|(_, landing)| landing)
    }
}

/// Undo takes a landing out, Put Back lands it again, Try Again combines it again, Use a Separate
/// Folder lands it beside where its own folder was.
fn act(trips: &mut Trips, id: &str, body: &Value) -> (u16, Value) {
    let action = text(body, "action");
    trips.asked.push(json!({ "route": format!("kuvo/landings/{id}/action"), "body": body }));
    let Some((_, landing)) = trips.landings.iter_mut().find(|(_, landing)| landing["id"] == json!(id)) else { return (404, json!({ "message": "That isn’t kept any more." })) };
    let said = match action.as_str() {
        "undo" => json!({ "stays": null, "state": "undone", "title": null, "words": "Taken out of Website again.", "actions": [{ "id": "putBack", "label": "Put Back" }] }),
        "putBack" => json!({ "state": "landed", "title": "Back on This Mac", "words": "4 files changed in Website.", "actions": [{ "id": "undo", "label": "Undo" }] }),
        "retry" => json!({ "state": "combining", "title": "You both changed 2 files", "words": "Claude Code is combining them.", "why": null, "actions": [] }),
        "separateFolder" => json!({ "state": "landed", "title": "Back on This Mac", "words": "Website is in a folder of its own now, Website 2.", "why": null, "actions": [] }),
        _ => return (400, json!({ "message": "There’s no such action." })),
    };
    for (key, value) in said.as_object().into_iter().flatten() {
        landing[key] = value.clone();
    }
    (200, json!({ "landing": landing }))
}

fn text(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_owned()
}

/// The conversation as it goes along: its messages, what waits in it, and whether it works.
fn copy(from: &mut State, to: &mut State, session: &str) {
    if let Some(mut facts) = from.sessions.get(session).cloned() {
        facts.as_object_mut().expect("facts").remove("on");
        to.sessions.insert(session.into(), facts);
    }
    if let Some(messages) = from.messages.get(session).cloned() {
        to.messages.insert(session.into(), messages);
    }
    let model = from.models.get(session).cloned().unwrap_or(json!({ "providerID": "anthropic", "id": "claude-opus-5-5", "variant": "high" }));
    to.models.insert(session.into(), model);
    if from.running.contains(session) {
        to.running.insert(session.into());
    } else {
        to.running.remove(session);
    }
}

fn place(key: &str, name: &str, home: bool) -> Value {
    let (title, label) = if home { ("Bring this session home?".to_owned(), "Bring Home") } else { (format!("Take this session to {name}?"), "Take Along") };
    let mut place = json!({ "key": key, "name": name, "kind": "machine", "ok": true, "confirm": { "title": title, "message": "Its conversation and files go with it.", "label": label } });
    if home {
        place["home"] = json!(true);
    }
    place
}

pub(super) fn answer(state: &mut State, request: &Request) -> Option<(u16, Value)> {
    let route = request.route().to_owned();
    if let Some(id) = route.strip_prefix("kuvo/landings/").and_then(|rest| rest.strip_suffix("/action")) {
        return state.trips.as_mut().map(|trips| act(trips, id, request.body.as_ref().unwrap_or(&Value::Null)));
    }
    if !route.starts_with("kuvo/moves") {
        return None;
    }
    let body = request.body.clone().unwrap_or(Value::Null);
    let session = match request.method.as_str() {
        "GET" => request.path.split_once("&id=").map(|(_, id)| id.to_owned()).unwrap_or_default(),
        _ => text(&body, "id"),
    };
    let ours = state.sessions.get(&session).is_some_and(|facts| facts["kind"] == "project");
    let mut others: Vec<(String, String)> = state.peers.iter().map(|(key, peer)| (key.clone(), peer.state().name())).collect();
    others.sort();
    // (Signed in there since: nothing is needed any more.)
    let needs: Vec<(String, Value)> = state.trips.as_ref()?.needs.iter().filter(|(key, agent)| state.peers.get(key).is_none_or(|peer| !peer.state().is_in(agent))).map(|(key, agent)| (key.clone(), agent.needs(false))).collect();
    let trips = state.trips.as_mut()?;
    let ended = |trips: &Trips, id: &str| trips.ended.iter().find(|(each, _)| each == id).map(|(_, said)| said.clone());
    Some(match (request.method.as_str(), route.as_str()) {
        ("GET", "kuvo/moves") => (200, json!({ "moves": trips.moves, "away": [] })),
        ("GET", "kuvo/moves/places") if ours => {
            let mut places: Vec<Value> = match &trips.home {
                Some((key, home)) => vec![place(key, &home.state().name(), true)],
                None => others.iter().map(|(key, name)| place(key, name, false)).collect(),
            };
            for place in &mut places {
                if let Some((_, needs)) = needs.iter().find(|(key, _)| place["key"] == json!(key)) {
                    place["needs"] = needs.clone();
                }
                if let Some((_, why)) = trips.refuses.iter().find(|(key, _)| place["key"] == json!(key)) {
                    *place = json!({ "key": place["key"], "name": place["name"], "kind": "machine", "ok": false, "why": why });
                }
            }
            let mut project = trips.project.clone();
            if let Some(sessions) = project["sessions"].as_array_mut() {
                sessions.retain(|other| other["id"] != json!(session));
            }
            (200, json!({ "places": places, "project": project }))
        }
        ("POST", "kuvo/moves") if ours => {
            trips.asked.push(json!({ "route": route, "body": body }));
            if let Some(refusal) = trips.refusal.take() {
                return Some((409, refusal));
            }
            if body["env"] == json!(true)
                && (body["envFiles"] != trips.project["env"]["files"]
                    || body["envIdentity"] != trips.project["env"]["identity"])
            {
                return Some((409, json!({ "message": "The settings files changed.", "reason": "settings" })));
            }
            let to = text(&body, "to");
            let place = match &trips.home {
                Some((_, home)) => home.state().name(),
                None => others.iter().find(|(key, _)| *key == to).map(|(_, name)| name.clone()).unwrap_or_default(),
            };
            let checks = trips.checks;
            let with = body["with"].as_array().cloned().unwrap_or_default();
            let trip = format!("trp_{}", trips.asked.len());
            trips.moves = std::iter::once(json!(session)).chain(with).map(|thing| json!({
                "id": format!("mov_{}_{}", trips.asked.len(), thing.as_str().unwrap_or_default()), "kind": "chat", "thing": thing, "name": "A session", "from": trips.key, "to": to, "place": place, "role": "from",
                "stage": "copying", "sessions": [thing], "trip": trip, "phase": if checks { "checking" } else { "copying" }, "keepOpen": true, "going": if trips.home.is_some() { "home" } else { "away" },
                "title": if checks || trips.home.is_some() { json!(null) } else { json!("Keep this Mac open") }, "percent": 0,
                "progress": if checks { format!("Checking {place}…") } else if trips.home.is_some() { "Website is coming home…".to_owned() } else { format!("Website is going to {place}…") },
            })).collect();
            (202, json!({ "move": trips.moves[0] }))
        }
        ("GET", "kuvo/moves/receipt") => {
            let id = request.path.split_once("id=").map(|(_, id)| id).unwrap_or_default();
            match (trips.moves.iter().find(|moving| moving["id"] == json!(id)), ended(trips, id)) {
                (Some(moving), _) => (200, json!({ "state": "moving", "move": moving })),
                (None, Some(said)) => (200, said),
                (None, None) => return None,
            }
        }
        ("POST", route) if route.ends_with("/cancel") => {
            trips.asked.push(json!({ "route": route }));
            if trips.moves.iter().any(|moving| moving["phase"] == "starting") {
                return Some((409, json!({ "message": "It’s starting there already." })));
            }
            trips.moves.clear();
            (200, json!({}))
        }
        _ => return None,
    })
}
