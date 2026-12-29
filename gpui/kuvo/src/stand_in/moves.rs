//! Move receipts and places for desktop tests and shots.

use kuvo_box::transport::Request;
use serde_json::{Value, json};

use super::{StandIn, State};

#[derive(Clone, Copy)]
pub enum Scenario {
    Ready,
    /// The bot has a command running: no computer can take it until that's done.
    Busy,
    Copying,
    Failed,
    ReceiptRevoked,
    /// The bot has two side chats beside its conversation: they come along (#5645), and a
    /// computer too old to take them says so.
    SideChats,
    /// Its agent isn't signed in on Studio: it can go, and waits there.
    SignedOutThere,
    /// Where it can go can't be read the first time; the next read finds them (as `Ready`).
    PlacesFailOnce,
}

impl StandIn {
    pub fn set_move_scenario(&self, scenario: Scenario) {
        let mut state = self.state();
        state.move_scenario = Some(scenario);
        if let Some(mira) = state
            .bots
            .bots
            .iter_mut()
            .find(|bot| bot["id"] == "bot_mira")
        {
            mira.as_object_mut()
                .expect("the bot description")
                .remove("project");
        }
        state.sync_bots();
    }
}

/// How a box says that a bot's sessions stay, and how where they can come.
const STAY: &str = " Sessions it started";
const UNLESS: &str = " Unless you take them too, sessions it started";
const STAY_UNLESS: &str = " Unless you take them too, sessions it started stay on MacBook Pro. It can still reach them from Studio.";

impl StandIn {
    /// Mira's sessions there, which can go along (`companions`, as a place says them; null: none
    /// any more).
    pub fn set_move_sessions(&self, companions: Value) {
        self.state().move_sessions = Some(companions).filter(|companions| !companions.is_null());
    }

    /// What others keep of them while it sleeps, to offer them from (`companions`).
    pub fn keep_move_sessions(&self, companions: Value) {
        self.state().move_sessions_kept = Some(companions);
    }

    /// It refuses a move, in these words.
    pub fn refuse_moves(&self, words: &str) {
        self.state().moves_refused = Some(words.to_owned());
    }
}

/// What a box says from what it keeps of one that sleeps: the bot's sessions as they were when it
/// last heard of them, or only that it has some.
pub(super) fn kept(said: &mut Value, sessions: Option<&Value>) {
    for place in said["places"].as_array_mut().into_iter().flatten() {
        if let Some(sessions) = sessions.filter(|_| place["companions"].is_object()) {
            place["companions"] = sessions.clone();
            continue;
        }
        place.as_object_mut().map(|place| place.remove("companions"));
        if let Some(message) = place["confirm"]["message"].as_str().map(|message| message.replace(UNLESS, STAY)) {
            place["confirm"]["message"] = json!(message);
        }
    }
}

const RUNNING: &str = " A turn is running. The move waits up to a minute for it to finish.";

/// The words as the computer itself says them: with its own name, and with nothing running there
/// (one that slept a moment ago has no turn).
fn named(state: &State, said: &mut Value) {
    if !state.sleeping.has_home() {
        return;
    }
    for place in said["places"].as_array_mut().into_iter().flatten() {
        if let Some(message) = place["confirm"]["message"].as_str().map(|message| message.replace("MacBook Pro", &state.name()).replace(RUNNING, "")) {
            place["confirm"]["message"] = json!(message);
        }
    }
}

fn moving(phase: &str, progress: &str) -> Value {
    json!({
        "id": "mov_mira", "kind": "bot", "thing": "bot_mira", "name": "Mira",
        "from": "mac", "to": "key_studio", "place": "Studio", "role": "from",
        "stage": phase, "sessions": ["ses_mira"], "progress": progress,
    })
}

pub(super) fn answer(state: &mut State, request: &Request) -> Option<(u16, Value)> {
    let route = (request.method.as_str(), request.route());
    let body = request.body.as_ref().unwrap_or(&Value::Null);
    if route == ("POST", "kuvo/moves") && state.move_scenario.is_some() {
        if let Some(words) = &state.moves_refused {
            return Some((409, json!({ "message": words })));
        }
        let sessions = state.move_sessions.as_ref();
        if body["takeSessions"].is_string() && sessions.is_none_or(|sessions| sessions["revision"] != body["takeSessions"]) {
            return Some((409, json!({ "message": "The bot’s sessions changed. Check which ones can go and try again." })));
        }
        state.moved_with = sessions.filter(|_| body["takeSessions"].is_string()).map(|sessions| {
            let went = sessions["count"].as_u64().unwrap_or_default() - sessions["stayingCount"].as_u64().unwrap_or_default();
            let went = if went == 1 { "One session moved with the bot.".to_owned() } else { format!("{went} sessions moved with the bot.") };
            let stayed = sessions["staying"].as_array().into_iter().flatten().map(|one| format!(" “{}” stayed. {}", one["title"].as_str().unwrap_or_default(), one["why"].as_str().unwrap_or_default()));
            std::iter::once(went).chain(stayed).collect()
        });
    }
    let (status, mut said) = scenario(state, request)?;
    match route {
        ("GET", "kuvo/moves/places") => {
            if let Some(sessions) = &state.move_sessions {
                for place in said["places"].as_array_mut().into_iter().flatten().filter(|place| place["ok"] == json!(true)) {
                    place["companions"] = sessions.clone();
                    if let Some(message) = place["confirm"]["message"].as_str().map(|message| message.replace(" Vault items", &format!("{STAY_UNLESS} Vault items"))) {
                        place["confirm"]["message"] = json!(message);
                    }
                }
            }
            named(state, &mut said);
        }
        ("GET", "kuvo/moves/receipt") if said["state"] == "done" => {
            if let Some(words) = &state.moved_with {
                said["note"] = json!(words);
            }
        }
        _ => {}
    }
    Some((status, said))
}

fn scenario(state: &mut State, request: &Request) -> Option<(u16, Value)> {
    use Scenario::*;
    let scenario = state.move_scenario;
    Some(match (request.method.as_str(), request.route(), scenario) {
        ("GET", "kuvo/moves", Some(Copying)) => {
            let mut copy = moving("copying", "Moving to Studio…");
            copy["sent"] = json!(14_000_000);
            copy["size"] = json!(32_000_000);
            (200, json!({ "moves": [copy], "away": [] }))
        }
        ("GET", "kuvo/moves", _) => (200, json!({ "moves": [], "away": [] })),
        ("GET", "kuvo/moves/places", Some(PlacesFailOnce)) => {
            state.move_scenario = Some(Ready);
            (503, json!({}))
        }
        ("GET", "kuvo/moves/places", Some(Busy)) => {
            let why = "Mira has a command running. Wait for it to finish, or stop it, then move Mira.";
            (200, json!({ "places": [
                { "key": "key_studio", "name": "Studio", "kind": "machine", "ok": false, "why": why },
                { "key": "key_macbook", "name": "MacBook Air", "kind": "mac", "ok": false, "why": why },
                { "key": "key_lab", "name": "lab", "kind": "machine", "ok": false, "why": why },
            ]}))
        }
        ("GET", "kuvo/moves/places", Some(SideChats)) => (
            200,
            json!({ "places": [
                { "key": "key_studio", "name": "Studio", "kind": "machine", "ok": true, "confirm": {
                    "title": "Move “Mira” to Studio?",
                    "message": "Its memory, files, wake-ups and conversation move with it. Its 2 side chats move with it too and open beside it there. New messages and wake-ups wait during the move. Vault items, integrations and browser sign-ins stay on MacBook Pro. The original goes to the Trash on MacBook Pro.",
                    "label": "Move",
                }},
                { "key": "key_lab", "name": "lab", "kind": "machine", "ok": false,
                  "why": "lab needs a newer version of Kuvo to take side chats. It updates by itself: move “Mira” once it has.", "note": "Needs a Kuvo update" },
            ]}),
        ),
        ("GET", "kuvo/moves/places", Some(SignedOutThere)) => (
            200,
            json!({ "places": [{ "key": "key_studio", "name": "Studio", "kind": "machine", "ok": true, "needs": super::sign_in_waits::CLAUDE.needs(false), "confirm": {
                "title": "Move “Mira” to Studio?",
                "message": "Its memory, files, wake-ups and conversation move with it. New messages and wake-ups wait during the move. Vault items, integrations and browser sign-ins stay on MacBook Pro. The original goes to the Trash on MacBook Pro. Claude Code isn’t signed in on Studio yet, so Mira waits there until you sign in.",
                "label": "Move",
            }}]}),
        ),
        ("GET", "kuvo/moves/places", Some(_)) => (
            200,
            json!({ "places": [
                { "key": "key_studio", "name": "Studio", "kind": "machine", "ok": true, "confirm": {
                    "title": "Move “Mira” to Studio?",
                    "message": "Its memory, files, wake-ups and conversation move with it. A turn is running. The move waits up to a minute for it to finish. New messages and wake-ups wait during the move. Vault items, integrations and browser sign-ins stay on MacBook Pro.",
                    "label": "Move",
                }},
                { "key": "key_macbook", "name": "MacBook Air", "kind": "mac", "ok": false,
                  "why": "MacBook Air isn’t connected. Connect to it, then try again.", "note": "Can’t be reached" },
            ]}),
        ),
        ("POST", "kuvo/moves", Some(_)) => (
            202,
            json!({ "move": moving("holding", "Getting ready to move to Studio…") }),
        ),
        ("GET", "kuvo/moves/receipt", Some(ReceiptRevoked)) => {
            (403, json!({"message": "Access was revoked."}))
        }
        ("GET", "kuvo/moves/receipt", Some(Failed)) => (
            200,
            json!({
                "state": "failed", "message": "The engine on Studio isn’t running. Try again once it is.",
            }),
        ),
        ("GET", "kuvo/moves/receipt", Some(Ready)) => {
            state.bots.move_away("bot_mira", "Studio");
            state.sync_bots();
            (
                200,
                json!({ "state": "done", "move": moving("finishing", "Finishing the move to Studio…"), "message": "Moved to Studio." }),
            )
        }
        _ => return None,
    })
}
