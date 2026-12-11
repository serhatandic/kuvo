//! COMPAT(2027-03-11): Legacy async cards were answered by an untagged turn/steer. Unlike a
//! blocking native request, the card's agentMessage stays in the journal even
//! after its answer. Recover positive evidence before replay can publish it.
//! Goes when supported upgrades, restores and rollbacks no longer need the old records.

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::BufRead,
};

#[derive(Default)]
pub(super) struct SettledQuestions {
    turns: HashMap<String, (String, HashSet<String>)>,
}

struct Turn {
    native: String,
    began: bool,
    open: HashSet<String>,
    settled: HashSet<String>,
    answers: HashSet<[u8; 32]>,
}

impl SettledQuestions {
    pub(super) fn read(turns: &Map<String, Value>, journal: &mut dyn BufRead) -> Self {
        let mut turns: HashMap<String, Turn> = turns
            .iter()
            .filter_map(|(thread, note)| {
                Some((
                    thread.clone(),
                    Turn {
                        native: note["state"]["codexTurn"].as_str()?.into(),
                        began: false,
                        open: HashSet::new(),
                        settled: HashSet::new(),
                        answers: HashSet::new(),
                    },
                ))
            })
            .collect();
        let mut line = String::new();
        loop {
            line.clear();
            if !journal.read_line(&mut line).is_ok_and(|n| n > 0) || !line.ends_with('\n') {
                break;
            }
            if !line.contains(r#""item/completed""#) && !line.contains(r#""turn/started""#) {
                continue;
            }
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                break;
            };
            let params = &message["params"];
            let Some(thread) = params["threadId"].as_str() else {
                continue;
            };
            let Some(turn) = turns.get_mut(thread) else {
                continue;
            };
            let native = params["turnId"]
                .as_str()
                .or_else(|| params["turn"]["id"].as_str());
            if native != Some(turn.native.as_str()) {
                continue;
            }
            match message["method"].as_str() {
                Some("turn/started") => turn.began = true,
                Some("item/completed") if turn.began => turn.item(&params["item"]),
                _ => {}
            }
        }
        Self {
            turns: turns
                .into_iter()
                .filter(|(_, turn)| !turn.settled.is_empty())
                .map(|(thread, turn)| (thread, (turn.native, turn.settled)))
                .collect(),
        }
    }

    pub(super) fn contains(&self, thread: &str, turn: &str, item: &str) -> bool {
        self.turns
            .get(thread)
            .is_some_and(|(native, settled)| native == turn && settled.contains(item))
    }
}

impl Turn {
    fn item(&mut self, item: &Value) {
        let Some(id) = item["id"].as_str() else {
            return;
        };
        if item["type"] == "agentMessage"
            && item["questions"]
                .as_array()
                .is_some_and(|questions| !questions.is_empty())
        {
            if !self.settled.contains(id) {
                self.open.insert(id.to_owned());
            }
        } else if item["type"] == "userMessage" && item["clientId"].is_null() {
            let Some(text) = item["content"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|part| part["type"] == "text")
                .and_then(|part| part["text"].as_str())
                .filter(|text| !text.is_empty() && !text.starts_with(super::thread::ANSWERED))
            else {
                return;
            };
            // An untagged answer with several outstanding questions is
            // ambiguous. Nor may a retry/reminder for an earlier answer
            // settle a later question. Preserve those asks rather than guess.
            let digest: [u8; 32] = Sha256::digest(text.as_bytes()).into();
            if self.answers.insert(digest) && self.open.len() == 1 {
                self.settled.extend(self.open.drain());
            }
        }
        // Arbitrary work and even turn/completed are NOT settlement evidence:
        // async questions can legitimately outlive both. Claude's blocking
        // control requests and OpenCode's native pending forms already come
        // from their respective request authorities, not historical items.
    }
}
