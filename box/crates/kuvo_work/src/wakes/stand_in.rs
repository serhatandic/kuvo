//! A stand-in for this computer's coding agents, for tests: each conversation is there, asks before
//! its commands, and has a person who says yes.

use std::sync::{Arc, Mutex};

use kuvo_engine::{AgentCall, AgentSessionRead, AgentSessionSource, Engine};
use serde_json::{Map, Value, json};

#[derive(Default)]
pub(super) struct Agents {
    /// The commands the person was asked about.
    pub asked: Mutex<Vec<String>>,
}

impl AgentSessionSource for Agents {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, id: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(async move { Ok(json!({ "id": id }).as_object().cloned()) })
    }

    fn approve_command<'a>(
        &'a self, _: &'a str, _: &'a str, command: &'a str, _: Option<&'a str>, _: Option<&'a str>, _: Option<&'a str>,
        _: Option<&'a str>, _: tokio_util::sync::CancellationToken,
    ) -> AgentCall<'a, bool> {
        self.asked.lock().unwrap().push(command.to_owned());
        Box::pin(async { Ok(true) })
    }
}

/// An engine at `home` with them.
pub(super) fn engine(home: &std::path::Path) -> (Engine, Arc<Agents>) {
    let agents = Arc::new(Agents::default());
    (Engine::new(home.to_owned(), Default::default()).unwrap().with_agent_sessions(agents.clone()), agents)
}
