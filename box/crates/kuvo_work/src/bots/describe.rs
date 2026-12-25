//! Who a bot is described to in New Bot (`GET kuvo/bots/describe`): Chief, or a session on this
//! computer where Chief can't answer now or there's none, as either one's agent puts the bot on a
//! card. Said with the words and the button a client draws. What isn't known yet is said so
//! (`looking`), never guessed.
//!
//! COMPAT(2027-06-25): New Bot makes the bot itself since 0.8.0-beta.104, and asks nothing here.
//! Goes once no app from before that is left.

use kuvo_peers::{calls::BOTS_FEATURE, reach::Standing};
use kuvo_services::account_names::work_title;
use kuvo_store::{now_ms_u64, time_labels};
use serde_json::{Value, json};

use super::Bots;
use crate::work::unanswering::{self, ModelRef, Unanswering, Unanswerings};

/// What the sentence starts with where it's sent, so that any agent takes it as a bot to propose.
const ASKS: &str = "Make a bot: ";
const SEE_FIRST: &str = "You see the bot before it’s made.";

/// What's known of Chief, as far as who answers goes.
#[derive(Clone, Debug, PartialEq)]
enum Chief {
    /// None in this setup.
    Gone,
    /// Not known yet: this box, or a computer of the setup, hasn't said its bots.
    Unknown,
    There { name: String, state: State },
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Ready,
    /// Its computer (named) can't be reached, since when as it's said.
    Offline(String, Option<String>),
    Updating(String),
    /// Its computer's Kuvo is from before it could.
    Older(String),
    /// No coding agent is signed in where it lives.
    SignedOut,
    /// Its account (or its model, unnamed) has nothing left until then.
    Used(String, String),
}

/// A session here that could do it: whose agent, where that's worth saying, and its model.
#[derive(Clone, Debug, Default, PartialEq)]
struct Here {
    agent: Option<String>,
    model: Option<Value>,
}

/// `here`: none, no model answers on this computer.
fn said(chief: &Chief, here: Option<&Here>, place: &str) -> Value {
    let session = |why: &str, here: &Here| {
        let who = here.agent.as_ref().map_or_else(|| format!("A session on {place}"), |agent| format!("A session with {agent}"));
        let mut said = json!({ "to": "session", "words": format!("{why} {who} can do it now."), "button": "Start a Session", "asks": ASKS });
        if let Some(model) = &here.model { said["model"] = model.clone(); }
        said
    };
    let chief_does = |name: &str, words: String| json!({ "to": "chief", "words": words, "button": format!("Ask {name}"), "asks": ASKS });
    let sign_in = || json!({ "to": "accounts", "words": "Sign in to a coding agent to describe a bot.", "button": "Open Accounts" });
    match (chief, here) {
        (Chief::Unknown, _) => json!({ "looking": true, "words": "Looking for Chief" }),
        (Chief::Gone, Some(here)) => {
            let mut said = session("", here);
            said["words"] = json!(format!("Describe it in a session. {SEE_FIRST}"));
            said
        }
        (Chief::Gone, None) => sign_in(),
        (Chief::There { name, state }, here) => match (state, here) {
            (State::Ready, _) => chief_does(name, format!("Describe it to {name}. {SEE_FIRST}")),
            (State::Used(what, until), Some(here)) => session(&format!("{what} is at its usage limit until {until}."), here),
            // (It waits in its chat, and goes on by itself once the limit is over.)
            (State::Used(what, until), None) => chief_does(name, format!("{what} is at its usage limit until {until}. {name} starts on it then.")),
            (_, None) => sign_in(),
            (State::SignedOut, Some(here)) => session(&format!("{name} has no coding agent signed in."), here),
            (State::Offline(on, since), Some(here)) => {
                let since = since.as_ref().map(|at| format!(" since {at}")).unwrap_or_default();
                session(&format!("{name} is on {on}, offline{since}."), here)
            }
            (State::Updating(on), Some(here)) => session(&format!("{name} is on {on}, which is updating."), here),
            (State::Older(on), Some(here)) => session(&format!("{name} can do this once {on} has updated."), here),
        },
    }
}

impl Bots {
    /// Who New Bot's sentence goes to now.
    pub(super) async fn describe(&self) -> Value {
        let bots = self.clone();
        let Ok((list, _)) = tokio::task::spawn_blocking(move || bots.said()).await else {
            return said(&Chief::Unknown, None, "");
        };
        let held = Unanswerings::new(&self.inner.run).now();
        let (chief, row) = self.chief_now(&list, &held);
        let offered = self.inner.engine.offered_models().await;
        let used = matches!(&chief, Chief::There { state: State::Used(..), .. });
        let here = room(&offered.models, &held, used.then(|| row.as_ref().map(|row| &row["model"])).flatten());
        // (Not said yet which models run here: that's no "sign in". Chief at its limit starts later
        // either way, which is said meanwhile.)
        let unread = offered.engine == Some(false) || offered.agents == Some(false) || offered.agents_listing;
        let mut answer = if here.is_none() && unread && !matches!(chief, Chief::There { state: State::Ready | State::Used(..), .. }) {
            json!({ "looking": true, "words": "Looking for an agent that can do it" })
        } else {
            said(&chief, here.as_ref(), if self.inner.is_mac { "this Mac" } else { "this computer" })
        };
        if let Some(row) = row {
            answer["bot"] = row["id"].clone();
            answer["session"] = row["session"].clone();
        }
        answer
    }

    fn chief_now(&self, list: &Value, held: &[Unanswering]) -> (Chief, Option<Value>) {
        let Some(id) = list["primaryBot"].as_str() else {
            let waiting = list["pendingComputers"].as_array().is_some_and(|computers| !computers.is_empty()) || list.get("elsewhere").is_none();
            return (if waiting { Chief::Unknown } else { Chief::Gone }, None);
        };
        let find = |key: &str| list[key].as_array().into_iter().flatten().find(|row| row["id"] == id).cloned();
        let there = |row: &Value, state| Chief::There { name: row["name"].as_str().filter(|name| !name.is_empty()).unwrap_or("Chief").to_owned(), state };
        let signed_out = list["primaryGuide"].get("signIn").is_some();
        let zone = time_labels::display_zone(&self.inner.home);
        let at = |ms: u64| time_labels::card_moment(ms, now_ms_u64(), &zone).map(|at| at.words);
        if let Some(row) = find("bots") {
            let state = if signed_out {
                State::SignedOut
            } else if let Some(until) = limit(&row["model"], held).and_then(at) {
                let account = work_title(row["model"]["providerID"].as_str().unwrap_or_default(), "", None);
                let name = row["name"].as_str().unwrap_or("Chief");
                State::Used(if account.is_empty() { format!("{name}’s model") } else { format!("{name}’s {account} account") }, until)
            } else {
                State::Ready
            };
            return (there(&row, state), Some(row));
        }
        let Some(row) = find("elsewhere") else { return (Chief::Unknown, None) };
        let view = self.inner.peers.view();
        let Some(member) = view.roster.members.iter().find(|member| row["box"].as_str() == Some(&kuvo_wire::keys::encode(&member.key))) else {
            return (Chief::Unknown, None);
        };
        let on = member.name.clone();
        let state = match view.standing(member.key, self.inner.peers.now()) {
            Standing::Away { last_seen } => State::Offline(on, last_seen.and_then(|seen| at(u64::try_from(seen).ok()?))),
            Standing::Updating => State::Updating(on),
            Standing::Live if !view.relay_connected => return (Chief::Unknown, Some(row)),
            Standing::Live if !view.advertises(&member.key, BOTS_FEATURE) => State::Older(on),
            Standing::Live if signed_out => State::SignedOut,
            Standing::Live => State::Ready,
        };
        (there(&row, state), Some(row))
    }
}

/// When the usage limit `model` is at ends, where that's known.
fn limit(model: &Value, held: &[Unanswering]) -> Option<u64> {
    let model = ModelRef::new(model["providerID"].as_str()?, model["id"].as_str()?);
    unanswering::hold_of(&model, &[], held)?.resets()
}

/// A session here that can answer now: on this computer's own choice of model, or, where Chief's
/// (`used`) has nothing left, on the first one of another account that has.
fn room(models: &[Value], held: &[Unanswering], used: Option<&Value>) -> Option<Here> {
    let answers = |model: &&Value| {
        let aliases: Vec<String> = model["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        let mut named = ModelRef::new(model["providerID"].as_str().unwrap_or_default(), model["id"].as_str().unwrap_or_default());
        named.free = Some(model["free"] == true);
        model["retiring"] != true && model["hidden"] != true && unanswering::hold_of(&named, &aliases, held).is_none()
    };
    let Some(used) = used else { return models.iter().any(|model| answers(&model)).then(Here::default) };
    let other = models.iter().filter(answers).find(|model| model["providerID"] != used["providerID"])?;
    let provider = other["providerID"].as_str()?;
    let agent = work_title(provider, other["name"].as_str().unwrap_or(provider), None);
    Some(Here { agent: Some(agent), model: Some(json!({ "providerID": provider, "id": other["id"] })) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chief(state: State) -> Chief {
        Chief::There { name: "Chief".into(), state }
    }

    fn line(chief: &Chief, here: Option<&Here>) -> (String, String) {
        let said = said(chief, here, "this Mac");
        (said["words"].as_str().unwrap().into(), said["button"].as_str().unwrap_or_default().into())
    }

    #[test]
    fn says_who_takes_it_and_why_not_chief() {
        let here = Here::default();
        let codex = Here { agent: Some("Codex".into()), model: Some(json!({ "providerID": "codex-cli", "id": "gpt" })) };
        let used = State::Used("Chief’s Claude account".into(), "17:40".into());
        for (chief, here, words, button) in [
            (chief(State::Ready), Some(&here), "Describe it to Chief. You see the bot before it’s made.", "Ask Chief"),
            (chief(State::Offline("studio-mini".into(), Some("12:03".into()))), Some(&here), "Chief is on studio-mini, offline since 12:03. A session on this Mac can do it now.", "Start a Session"),
            (chief(State::Older("studio-mini".into())), Some(&here), "Chief can do this once studio-mini has updated. A session on this Mac can do it now.", "Start a Session"),
            (chief(used.clone()), Some(&codex), "Chief’s Claude account is at its usage limit until 17:40. A session with Codex can do it now.", "Start a Session"),
            (chief(used), None, "Chief’s Claude account is at its usage limit until 17:40. Chief starts on it then.", "Ask Chief"),
            (Chief::Gone, Some(&here), "Describe it in a session. You see the bot before it’s made.", "Start a Session"),
            (Chief::Gone, None, "Sign in to a coding agent to describe a bot.", "Open Accounts"),
            (Chief::Unknown, Some(&here), "Looking for Chief", ""),
        ] {
            assert_eq!(line(&chief, here), (words.into(), button.into()));
        }
    }

    #[test]
    fn a_session_takes_another_account_only_where_chiefs_is_used_up() {
        let models = [json!({ "providerID": "claude-code", "id": "opus" }), json!({ "providerID": "codex-cli", "id": "gpt" })];
        let held: Vec<Unanswering> = serde_json::from_value(json!([{ "key": "claude-code", "scope": "provider", "why": "used up", "at": 1, "until": 9 }])).unwrap();
        assert_eq!(room(&models, &[], None), Some(Here::default()));
        assert_eq!(room(&models, &held, Some(&models[0])).unwrap().agent.as_deref(), Some("Codex"));
        assert_eq!(room(&models[..1], &held, Some(&models[0])), None);
    }
}
