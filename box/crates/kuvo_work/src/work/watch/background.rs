//! What still runs for a session once its own turn is over, as `run/work/background/` keeps it
//! (the coding agents write theirs, `bridge`, from `kuvo_agents::background`): a command one left
//! running, or a subagent it sent off. Read by what a lead hears, by a bot's work and by every
//! client.

use serde::{Deserialize, Serialize};

/// How long a command or subagent that never ends counts as work, from when it started (ms).
pub use kuvo_store::background::AT_WORK_LIMIT;

/// Where in its run something was first seen (`[run, step]`), to tell what began since a question.
pub type WorkOrder = (String, u64);

/// A command a session left running; `ports`: those it listens on, a service's.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub id: String,
    pub command: String,
    pub started: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<WorkOrder>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
}

impl Command {
    fn finite(&self) -> bool {
        self.ports.is_empty() && !kuvo_agents::background::service(&self.command)
    }
}

/// A subagent or another task at work for a session, since when.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Helper {
    pub id: String,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<WorkOrder>,
}

/// What runs for a session besides its own turn.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Running {
    #[serde(default)]
    pub commands: Vec<Command>,
    #[serde(default)]
    pub subagents: Vec<Helper>,
    #[serde(default)]
    pub tasks: Vec<Helper>,
}

impl Running {
    fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.subagents.is_empty() && self.tasks.is_empty()
    }

    /// What of it still counts at `now`; none for nothing.
    pub fn counting(&self, now: u64) -> Option<Running> {
        let fresh = |at: u64| now.saturating_sub(at) < AT_WORK_LIMIT;
        let kept = Running {
            commands: self
                .commands
                .iter()
                .filter(|each| fresh(each.started))
                .cloned()
                .collect(),
            subagents: self
                .subagents
                .iter()
                .filter(|each| fresh(each.since))
                .cloned()
                .collect(),
            tasks: self
                .tasks
                .iter()
                .filter(|each| fresh(each.since))
                .cloned()
                .collect(),
        };
        (!kept.is_empty()).then_some(kept)
    }

    /// What `session` left running now, as its coding agent says, that still counts; none for
    /// nothing.
    pub async fn left_by(engine: &kuvo_engine::BotEngine, session: &str) -> Option<Running> {
        Self::still(&engine.left_running(session).await?)?.for_starter()
    }

    fn for_starter(mut self) -> Option<Self> {
        // Services stay visible among processes. They never open a second
        // report to the starter or hold a build's report after it ends.
        self.commands.retain(Command::finite);
        (!self.is_empty()).then_some(self)
    }

    /// What of `left` (as its coding agent says it) still counts.
    pub(super) fn still(left: &serde_json::Value) -> Option<Running> {
        Running::deserialize(left).ok()?.counting(super::told::now())
    }

    pub(super) fn waits_for_command(&self, since: u64) -> bool {
        self.commands.iter().any(|each| each.started >= since && each.finite())
    }

    /// Whether any of what began at `since` or later ends by itself and has the session go on then:
    /// anything but a server left up.
    pub fn goes_on(&self, since: u64) -> bool {
        self.waits_for_command(since)
            || self.subagents.iter().chain(&self.tasks).any(|each| each.since >= since)
    }

    /// When nothing of it counts any more, if none of it ends before (ms).
    pub fn until(&self) -> u64 {
        let commands = self.commands.iter().map(|each| each.started);
        let helpers = self.subagents.iter().chain(&self.tasks).map(|each| each.since);
        commands.chain(helpers).max().unwrap_or(0).saturating_add(AT_WORK_LIMIT)
    }

    /// It in words, a part each: "`cargo build`", "1 subagent", "2 background tasks".
    pub fn words(&self) -> Vec<String> {
        let mut words: Vec<String> = self
            .commands
            .iter()
            .map(|each| {
                let first = each.command.lines().next().unwrap_or_default();
                let name = first.chars().take(80).collect::<String>();
                if each.ports.is_empty() {
                    format!("`{name}`")
                } else {
                    let ports: Vec<_> = each.ports.iter().map(|port| format!(":{port}")).collect();
                    format!("`{name}` on {}", ports.join(", "))
                }
            })
            .collect();
        let counted = |count: usize, one: &str, more: &str| match count {
            0 => None,
            1 => Some(format!("1 {one}")),
            count => Some(format!("{count} {more}")),
        };
        words.extend(counted(self.subagents.len(), "subagent", "subagents"));
        words.extend(counted(self.tasks.len(), "background task", "background tasks"));
        words
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(started: u64, ports: Vec<u16>) -> Command {
        Command {
            id: "cmd".into(),
            command: "npm run dev\nmore".into(),
            started,
            order: None,
            folder: None,
            ports,
        }
    }

    #[test]
    fn a_report_names_both_services_and_commands() {
        let work = Running {
            commands: vec![command(10, vec![5173]), command(20, vec![])],
            ..Running::default()
        };
        assert_eq!(work.words(), vec!["`npm run dev` on :5173", "`npm run dev`"]);
        assert_eq!(
            work.counting(20 + AT_WORK_LIMIT),
            None,
            "past its limit it doesn't count"
        );
    }
}
