//! The model a turn under way goes on with once the step it's at is done, kept beside its line so a
//! resident that takes the turn up does it too.

use super::{SessionStore, read_agent};
use crate::session::ModelRef;
use kuvo_store::files;
use serde_json::{Value, json};
use std::io;

/// In `agent.json`: `{turn, model}`. It counts for that turn only, so one left there says nothing
/// of another. (An older box keeps it, and doesn't read it.)
const SWITCHING: &str = "switching";

impl SessionStore {
    /// `turn` goes on on `model`; none, and it ends on its own.
    pub(crate) async fn keep_switching(&self, session: &str, turn: &str, model: Option<&ModelRef>) -> io::Result<()> {
        let kept = model.map(|model| json!({ "turn": turn, "model": model }));
        self.mutate_existing_with(session, move |folder| {
            let mut agent = read_agent(folder)?;
            let before = match &kept {
                Some(kept) => agent.insert(SWITCHING.into(), kept.clone()),
                None => agent.remove(SWITCHING),
            };
            if before != kept {
                files::write_atomic(&folder.join("agent.json"), &serde_json::to_vec(&agent)?)?;
            }
            Ok(())
        })
        .await
        .map(drop)
    }

    /// The model `turn` was last put on while it ran.
    pub(crate) async fn switching(&self, session: &str, turn: &str) -> io::Result<Option<ModelRef>> {
        let turn = turn.to_owned();
        let kept = self
            .mutate_existing_with(session, move |folder| Ok(read_agent(folder)?.remove(SWITCHING)))
            .await?
            .flatten()
            .filter(|kept: &Value| kept["turn"] == turn.as_str());
        // (One a newer box wrote otherwise is left: the turn ends on its own model.)
        Ok(kept.and_then(|mut kept| serde_json::from_value(kept["model"].take()).ok()))
    }
}
