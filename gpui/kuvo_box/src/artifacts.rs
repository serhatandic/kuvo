//! The outputs recorded for a conversation, as its artifact list names them.
use serde::Deserialize;

use crate::error::{Error, Refusal, Result};
use crate::follow::{Followed, follow_lines};
use crate::paths::segment;
use crate::transport::Request;
use crate::{BoxClient, Follow};

#[derive(Clone, Debug, Deserialize)]
pub struct Outputs {
    #[serde(default, rename = "pendingComputers")]
    pub pending_computers: Vec<crate::areas::SetupComputer>,
    pub artifacts: Vec<Artifact>,
    pub next: Option<String>,
    /// How many outputs match in all, and how many of them are pictures, before paging (they don't
    /// change with `before`). None where the box can't say exactly (a computer away, or an older
    /// one): not zero, and never to be worked out from the pages read.
    #[serde(default)]
    pub total: Option<usize>,
    #[serde(default, rename = "imageTotal")]
    pub image_total: Option<usize>,
    /// Each computer asked and how it answered; one that didn't (away, older, failed) says so in
    /// its `message`, and none of its outputs are listed.
    #[serde(default)]
    pub computers: Vec<OutputsComputer>,
}

/// How a computer answered for the outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputsState {
    Here,
    There,
    Away,
    Older,
    #[serde(other)]
    Failed,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct OutputsComputer {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub here: bool,
    pub state: OutputsState,
    #[serde(default)]
    pub message: Option<String>,
}

impl OutputsComputer {
    /// The box's words for it, where it says any (one that didn't answer says so).
    pub fn note(&self) -> Option<&str> {
        self.message.as_deref().filter(|_| self.state != OutputsState::Here)
    }
}

impl Outputs {
    /// The box's words for its computers, in its order.
    pub fn notes(&self) -> impl Iterator<Item = &str> {
        self.computers.iter().filter_map(OutputsComputer::note)
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Artifact {
    pub id: String,
    #[serde(rename = "artifactId")]
    pub artifact_id: Option<String>,
    pub path: String,
    pub name: String,
    pub kind: String,
    /// The Outputs shelf its box files it on (`images`, `data`, `code`, `docs`); none from a box
    /// before it did.
    #[serde(default)]
    pub shelf: Option<String>,
    #[serde(rename = "type")]
    pub media_type: String,
    pub gone: Option<f64>,
    pub latest: Version,
    pub computer: Option<OutputComputer>,
    #[serde(default)]
    pub away: bool,
    #[serde(rename = "lastSeen")]
    pub last_seen: Option<u64>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct OutputComputer {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub here: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Version {
    pub n: u32,
    pub hash: Option<String>,
    pub reason: Option<String>,
}

impl BoxClient {
    pub fn session_outputs(&self, session: &str, before: Option<&str>) -> Result<Outputs> {
        let mut route = format!("kuvo/setup/outputs?session={}", segment(session));
        if let Some(before) = before {
            route.push_str(&format!("&before={}", segment(before)));
        }
        self.setup_reader().get(&route)
    }

    pub fn follow_session_outputs(&self, session: &str) -> Follow<Followed<Outputs>> {
        let id = segment(session);
        follow_lines(&self.setup_reader(), format!("kuvo/setup/outputs/events?session={id}"))
    }

    /// Recent pictures are independent of the mixed outputs page, where supported.
    pub fn session_output_pictures(&self, session: &str, before: Option<&str>) -> Option<Result<Outputs>> {
        let client = self.setup_reader();
        client.has_feature("outputs.kind").unwrap_or(false).then(|| {
            let mut route = format!("kuvo/setup/outputs?session={}&kind=picture", segment(session));
            if let Some(before) = before {
                route.push_str(&format!("&before={}", segment(before)));
            }
            client.get(&route)
        })
    }

    pub fn follow_session_output_pictures(&self, session: &str) -> Option<Follow<Followed<Outputs>>> {
        let client = self.setup_reader();
        client.has_feature("outputs.kind").unwrap_or(false).then(|| {
            follow_lines(&client, format!("kuvo/setup/outputs/events?session={}&kind=picture", segment(session)))
        })
    }

    pub fn artifact_bytes(&self, artifact: &Artifact) -> Result<Vec<u8>> {
        let id = segment(artifact.artifact_id.as_deref().unwrap_or(&artifact.id));
        let n = artifact.latest.n;
        let preview = if artifact.kind == "image" { "?preview=1" } else { "" };
        let setup = self.setup_reader();
        let owner = match &artifact.computer {
            Some(computer) if artifact.away => return Err(Error::Unreachable(computer.name.clone())),
            Some(computer) if !computer.here => setup.peer(&computer.id).ok_or_else(|| Error::Unreachable(computer.name.clone()))?,
            Some(_) => setup,
            None => self.clone(),
        };
        let response = owner.send(&Request::get(format!("kuvo/artifacts/{id}/versions/{n}{preview}")))?;
        if response.is_success() {
            Ok(response.body)
        } else {
            Err(Error::Refused(Refusal::from_answer(response.status, &response.body)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_boxs_words_for_a_computer_are_its_note_and_an_unknown_state_is_one_that_failed() {
        let outputs: Outputs = serde_json::from_value(serde_json::json!({
            "artifacts": [], "next": null,
            "computers": [
                { "id": "k1", "name": "MacBook Pro", "here": true, "state": "here" },
                { "id": "k2", "name": "Mac Studio", "state": "there" },
                { "id": "k3", "name": "lokum", "state": "away", "message": "lokum didn’t answer, so its outputs aren’t included." },
                { "id": "k4", "name": "mini", "state": "busy", "message": "mini couldn’t say." },
            ],
        }))
        .unwrap();
        assert_eq!(outputs.computers[3].state, OutputsState::Failed);
        assert_eq!(outputs.notes().collect::<Vec<_>>(), ["lokum didn’t answer, so its outputs aren’t included.", "mini couldn’t say."]);
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // (An older box says nothing of its computers.)
        let older: Outputs = serde_json::from_value(serde_json::json!({ "artifacts": [], "next": null })).unwrap();
        assert!(older.computers.is_empty());
    }
}
