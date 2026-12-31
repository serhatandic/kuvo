//! A rented computer that sleeps, as the app meets it: nothing on it answers, this computer's box
//! says from what's kept here what it can (`?from=`), and what's asked of it wakes it once
//! (`connect?wait=work`), however many ask meanwhile.
//!
//! It wakes at once, unless a test holds its wakes (to see what's said meanwhile) or has them
//! refused.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Weak};

use kuvo_box::boxes::{WAKE_FAILED, Wake};
use kuvo_box::session_actions::READ_MARKS;
use kuvo_box::transport::{Request, Response};
use kuvo_box::{Error, Refusal, Result};
use serde_json::{Value, json};

use super::{Inner, Seen, StandIn, State, decoded, query};

type Told = async_channel::Sender<Result<()>>;

#[derive(Default)]
pub(super) struct Sleeping {
    /// The box that wakes it, and its key there: another of your computers.
    home: Option<(Weak<Inner>, String)>,
    /// The computers that sleep without a sandbox of theirs in `cloud`, by key.
    asleep: HashSet<String>,
    /// The wakes under way, by key, and who waits for each.
    waking: HashMap<String, Vec<Told>>,
    held: bool,
    refused: Option<String>,
    /// What was read of one that sleeps, by its key: taken along once it's up.
    pub(super) reads: Vec<(String, Read)>,
}

/// What was marked read: everything there, one project's, or one conversation.
#[derive(Clone)]
pub(super) enum Read {
    All,
    Project(String),
    Session(String),
}

impl Read {
    fn takes(&self, session: &str, facts: &Value) -> bool {
        match self {
            Read::All => true,
            Read::Project(project) => facts["project"] == json!(project),
            Read::Session(id) => id == session,
        }
    }
}

/// The rows of the computer `key` with what was read of it here counted: how many that clears.
pub(super) fn count_reads(reads: &[(String, Read)], key: &str, rows: &mut Value) -> usize {
    let mut read = 0;
    for (id, facts) in rows.as_object_mut().into_iter().flatten() {
        let taken = reads.iter().any(|(on, read)| on == key && read.takes(id, facts));
        if taken && facts.as_object_mut().and_then(|facts| facts.remove("unread")).is_some_and(|at| !at.is_null()) {
            read += 1;
        }
    }
    read
}

impl Sleeping {
    pub(super) fn has_home(&self) -> bool {
        self.home.is_some()
    }
}

impl State {
    pub(super) fn sleeps(&self, key: &str) -> bool {
        self.sleeping.asleep.contains(key)
            || self.areas.cloud.as_ref().is_some_and(|cloud| cloud.sandboxes.iter().any(|sandbox| sandbox.key.as_deref() == Some(key) && sandbox.said.get("standby").is_some()))
    }
}

impl StandIn {
    pub(super) fn is_peer_of(&self, home: &StandIn, key: &str) {
        self.state().sleeping.home = Some((Arc::downgrade(&home.inner), key.to_owned()));
    }

    /// Your computer `key` is a rented one asleep on standby: nothing on it answers until it's
    /// woken.
    pub fn peer_asleep(&self, key: &str) {
        self.state().sleeping.asleep.insert(key.to_owned());
    }

    /// Its computers that sleep wake once a test says so ([`StandIn::finish_wake`],
    /// [`StandIn::fail_wake`]).
    pub fn hold_wakes(&self) {
        self.state().sleeping.held = true;
    }

    /// Asked to wake one, it can't: `words`. None: it can again.
    pub fn refuse_wakes(&self, words: Option<&str>) {
        self.state().sleeping.refused = words.map(str::to_owned);
    }

    /// The computer `key` is up: those who waited for it are told.
    pub fn finish_wake(&self, key: &str) {
        self.up(key);
        self.tell(key, Ok(()));
    }

    /// The computer `key` didn't wake.
    pub fn fail_wake(&self, key: &str, words: &str) {
        self.tell(key, Err(refusal(words)));
    }

    /// How often it was asked to wake the computer `key`.
    pub fn wakes_asked(&self, key: &str) -> usize {
        let path = path(key);
        self.seen().iter().filter(|seen| seen.method == "POST" && seen.path == path).count()
    }

    fn tell(&self, key: &str, outcome: Result<()>) {
        let waiting = self.state().sleeping.waking.remove(key).unwrap_or_default();
        for told in waiting {
            let _ = told.try_send(outcome.clone());
        }
    }

    fn up(&self, key: &str) {
        let (peer, bots, reads) = {
            let mut state = self.state();
            state.sleeping.asleep.remove(key);
            let (reads, others) = std::mem::take(&mut state.sleeping.reads).into_iter().partition::<Vec<_>, _>(|(on, _)| on == key);
            state.sleeping.reads = others;
            if let Some(cloud) = state.areas.cloud.as_mut() {
                for sandbox in cloud.sandboxes.iter_mut().filter(|sandbox| sandbox.key.as_deref() == Some(key)) {
                    for name in ["standby", "botStatus"] {
                        sandbox.said.as_object_mut().map(|said| said.remove(name));
                    }
                    for name in ["reach", "title"] {
                        sandbox.row.as_object_mut().map(|row| row.remove(name));
                    }
                }
            }
            let bots: Vec<String> = state.bots.elsewhere.iter().filter(|bot| bot["box"] == json!(key)).filter_map(|bot| bot["id"].as_str().map(str::to_owned)).collect();
            (state.peers.get(key).cloned(), bots, reads)
        };
        if let Some(peer) = peer {
            peer.set_down(false);
            let mut state = peer.state();
            for (id, facts) in state.sessions.iter_mut() {
                if reads.iter().any(|(_, read)| read.takes(id, facts)) {
                    facts.as_object_mut().map(|facts| facts.remove("unread"));
                }
            }
            state.list_changed();
        }
        for bot in bots {
            self.bot_computer_away(&bot, None);
        }
    }

    fn home(&self) -> Option<(StandIn, String)> {
        let (home, key) = self.state().sleeping.home.clone()?;
        Some((StandIn { inner: home.upgrade()? }, key))
    }

    pub(super) fn is_asleep(&self) -> bool {
        self.home().is_some_and(|(home, key)| home.state().sleeps(&key))
    }

    pub(super) fn rents(&self, key: &str) -> bool {
        let home = self.home().map_or_else(|| self.clone(), |(home, _)| home);
        let state = home.state();
        state.sleeping.asleep.contains(key) || state.areas.cloud.as_ref().is_some_and(|cloud| cloud.sandboxes.iter().any(|sandbox| sandbox.key.as_deref() == Some(key)))
    }

    pub(super) fn is_waking(&self) -> bool {
        self.home().is_some_and(|(home, key)| home.state().sleeping.waking.contains_key(&key))
    }

    /// Nothing is sent to one that sleeps.
    pub(super) fn answers_asleep(&self) -> Result<()> {
        if self.is_asleep() {
            return Err(Error::Unreachable(format!("{} is asleep.", self.state().name())));
        }
        Ok(())
    }

    pub(super) fn wake_for_work(&self) -> Option<Wake> {
        let (home, key) = self.home()?;
        let (tell, told) = async_channel::bounded(1);
        let at_once = {
            let mut state = home.state();
            if let Some(waiting) = state.sleeping.waking.get_mut(&key) {
                waiting.push(tell);
                return Some(Wake::stand_in(told));
            }
            if !state.sleeps(&key) {
                return None;
            }
            state.seen.push(Seen { method: "POST".into(), path: path(&key), body: Some(json!({})) });
            state.sleeping.waking.insert(key.clone(), vec![tell]);
            match state.sleeping.refused.clone() {
                Some(words) => Some(Err(refusal(&words))),
                None => (!state.sleeping.held).then_some(Ok(())),
            }
        };
        match at_once {
            Some(Ok(())) => home.finish_wake(&key),
            Some(refused) => home.tell(&key, refused),
            None => {}
        }
        Some(Wake::stand_in(told))
    }
}

impl StandIn {
    /// Asked to wake one as a box is ([`kuvo_box::boxes::Boxes`] asks by its route): up once it's
    /// answered, or refused. A held wake is only for clients that wait on [`StandIn::wake_for_work`].
    pub(super) fn wakes_by_route(&self, request: &Request) -> Option<Response> {
        let key = request.path.strip_prefix("kuvo/computers/")?.strip_suffix("/connect?wait=work").map(decoded)?;
        let refused = {
            let mut state = self.state();
            if request.method != "POST" || !state.sleeps(&key) {
                return None;
            }
            state.seen.push(Seen { method: "POST".into(), path: path(&key), body: request.body.clone() });
            state.sleeping.refused.clone()
        };
        let (status, said) = match refused {
            Some(words) => (503, json!({ "message": words, "reason": WAKE_FAILED })),
            None => {
                self.finish_wake(&key);
                (202, json!({}))
            }
        };
        Some(Response { status, content_type: Some("application/json".into()), body: said.to_string().into_bytes() })
    }
}

fn path(key: &str) -> String {
    format!("kuvo/computers/{key}/connect?wait=work")
}

fn refusal(words: &str) -> Error {
    Error::Refused(Refusal::from_answer(503, json!({ "message": words, "reason": WAKE_FAILED }).to_string().as_bytes()))
}

/// What this computer's box answers for one that sleeps, from what it keeps of it.
pub(super) fn answer(state: &mut State, request: &Request) -> Option<(u16, Value)> {
    let on = query(&request.path, "computer").map(decoded).filter(|on| state.sleeps(on));
    match (request.method.as_str(), on) {
        ("GET", None) => kept(state, request, &query(&request.path, "from").map(decoded)?),
        ("GET", Some(on)) if request.route() == "kuvo/projects/remove" => {
            let directory = query(&request.path, "directory").map(decoded)?;
            // (Whether its folder can be deleted is only that computer's to say: offered to one
            // that asks it again before anything is.)
            let mut said = state.peers.get(&on)?.state().removal_said(&directory, None);
            if query(&request.path, "confirm") != Some("kept") {
                said.as_object_mut().map(|said| said.remove("deleteFolder"));
            }
            Some((200, said))
        }
        ("POST", Some(on)) if !state.lacks.iter().any(|lacks| lacks == READ_MARKS) => {
            let read = match request.route().split('/').collect::<Vec<_>>()[..] {
                ["kuvo", "sessions", "read"] => query(&request.path, "project").map_or(Read::All, |project| Read::Project(decoded(project))),
                ["kuvo", "sessions", session, "read"] => Read::Session(session.to_owned()),
                _ => return None,
            };
            let one = matches!(read, Read::Session(_));
            let mut rows = json!(state.peers.get(&on)?.state().sessions);
            count_reads(&state.sleeping.reads, &on, &mut rows);
            let more = count_reads(&[(on.clone(), read.clone())], &on, &mut rows);
            state.sleeping.reads.push((on, read));
            state.list_changed();
            Some((200, if one { json!({ "read": more > 0 }) } else { json!({ "read": more }) }))
        }
        _ => None,
    }
}

/// Of something on the computer `from`: where it can move and what's asked first, and what its menu
/// offers.
fn kept(state: &State, request: &Request, from: &str) -> Option<(u16, Value)> {
    match request.route().split('/').collect::<Vec<_>>()[..] {
        ["kuvo", "moves", "places"] => {
            let said = state.peers.get(from).and_then(|peer| {
                let mut owner = peer.state();
                let (status, mut said) = super::moves::answer(&mut owner, request)?;
                super::moves::kept(&mut said, owner.move_sessions_kept.as_ref());
                Some((status, said))
            });
            said.or_else(|| {
                let mut places = vec![json!({ "key": "key_stand_in", "name": state.name(), "kind": "mac", "ok": true })];
                let mut others: Vec<(&String, &StandIn)> = state.peers.iter().filter(|(key, _)| *key != from).collect();
                others.sort_by(|a, b| a.0.cmp(b.0));
                places.extend(others.into_iter().map(|(key, peer)| json!({ "key": key, "name": peer.state().name(), "kind": "machine", "ok": true })));
                Some((200, json!({ "places": places })))
            })
        }
        ["kuvo", "sessions", session, "actions"] => {
            let (status, mut said) = state.peers.get(from)?.state().session_actions_response(session);
            // The standby list has no count of waiting messages.
            if let Some(seen) = said["seen"].as_object_mut() {
                seen.remove("waiting");
            }
            // (What of a worktree goes with it is only that computer's to say.)
            for action in said["actions"].as_array_mut().into_iter().flatten().filter(|action| action["id"] == "delete") {
                action["confirm"]["message"] = json!("This can’t be undone.");
            }
            Some((status, said))
        }
        _ => None,
    }
}
