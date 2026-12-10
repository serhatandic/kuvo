//! What each agent is given of the relay, in one place: Kuvo Code's tools and the computer's
//! servers for a conversation, and what tells one set of them from another. Each agent writes
//! them out in its own format; which ones it gets and how they're keyed is decided here.

use super::{AgentTools, Holder, RelayedServer, ToolRelay};
use kuvo_os::platform::Environment;
use std::{ffi::OsString, io, path::Path};

/// How an agent takes what the relay gives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Wiring {
    /// Kuvo Code's tools straight from the relay over HTTP, never as a program it starts (an
    /// agent with one process for every conversation, where a program per conversation would be
    /// many).
    pub http_only: bool,
    /// Whether it takes the computer's servers (over HTTP, through the relay).
    pub servers: bool,
    /// It gives up its whole session when one of the computer's servers doesn't start, so their
    /// starts are brief.
    pub brief: bool,
}

/// A conversation's tools and servers, as its agent is given them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wired {
    /// Kuvo Code's tools: none until the box knows where they are.
    pub tools: Option<AgentTools>,
    /// The computer's servers, through the relay.
    pub servers: Vec<RelayedServer>,
    /// What tells the computer's servers given now from those given before: a change means its
    /// agent is given them afresh.
    pub servers_key: String,
}

impl Wired {
    /// What tells Kuvo Code's tools as given now from those given before.
    pub fn tools_key(&self) -> Option<&str> {
        self.tools.as_ref().map(AgentTools::key)
    }

    /// What tells this whole set from another.
    pub fn key(&self) -> String {
        format!("{}|{}", self.tools_key().unwrap_or_default(), self.servers_key)
    }
}

impl AgentTools {
    /// What names how they're set up: a change starts them again.
    pub fn key(&self) -> &str {
        match self {
            Self::Http { key, .. } | Self::Stdio { key, .. } => key,
        }
    }
}

/// A program's arguments, as text for an agent's settings.
pub fn args_text(args: &[OsString]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string_lossy().into_owned()).collect()
}

/// A program's environment, as text for an agent's settings.
pub fn env_text(env: Environment) -> Vec<(String, String)> {
    env.into_iter()
        .map(|(name, value)| (name.to_string_lossy().into_owned(), value.to_string_lossy().into_owned()))
        .collect()
}

impl ToolRelay {
    /// Kuvo Code's tools and the computer's servers for `session`, whose commands run in
    /// `directory`, as `holder`'s agent takes them (`wiring`), and what tells them apart.
    pub async fn wire(
        &self,
        session: &str,
        holder: Holder,
        directory: &Path,
        wiring: Wiring,
    ) -> io::Result<Wired> {
        let tools = match wiring.http_only {
            true => self.http_tools(session, holder).await?,
            false => self.agent_tools(session, holder, false).await?,
        };
        if !wiring.servers {
            return Ok(Wired { tools, ..Wired::default() });
        }
        let found = self.computer_servers(directory).await;
        let servers_key = self.servers_key(session, &found).await;
        let servers = self
            .relayed_servers(session, holder, directory, &found, wiring.brief)
            .await?;
        Ok(Wired { tools, servers, servers_key })
    }
}
