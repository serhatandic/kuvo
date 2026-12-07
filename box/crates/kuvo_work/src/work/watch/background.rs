//! What still runs for a session once its own turn is over, as `run/work/background.json` keeps it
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

    /// What of it its session waits on, services left out; none for nothing.
    pub fn awaited(&self) -> Option<Running> {
        let commands = self
            .commands
            .iter()
            .filter(|each| each.ports.is_empty())
            .cloned()
            .collect();
        let left = Running {
            commands,
            ..self.clone()
        };
        (!left.is_empty()).then_some(left)
    }

    /// Whether any of it started at `at` (ms) or since (in its run's order, where both say one).
    pub fn started_since(&self, at: u64, order: Option<&WorkOrder>) -> bool {
        let since = |started: u64, seen: Option<&WorkOrder>| match (order, seen) {
            (Some(order), Some(seen)) if order.0 == seen.0 => seen.1 >= order.1,
            _ => started >= at,
        };
        self.commands
            .iter()
            .any(|each| since(each.started, each.order.as_ref()))
            || self
                .subagents
                .iter()
                .any(|each| since(each.since, each.order.as_ref()))
            || self
                .tasks
                .iter()
                .any(|each| since(each.since, each.order.as_ref()))
    }

    /// Whether any of it started at `at` or since (none: whenever), and before `before` (in its
    /// run's order, where both say one).
    pub fn started_between(
        &self,
        at: Option<u64>,
        order: Option<&WorkOrder>,
        before: u64,
        before_order: Option<&WorkOrder>,
    ) -> bool {
        let after = |started: u64, seen: Option<&WorkOrder>| match (order, seen) {
            (Some(order), Some(seen)) if order.0 == seen.0 => seen.1 >= order.1,
            _ => at.is_none_or(|at| started >= at),
        };
        let earlier = |started: u64, seen: Option<&WorkOrder>| match (before_order, seen) {
            (Some(before), Some(seen)) if before.0 == seen.0 => seen.1 < before.1,
            _ => started < before,
        };
        let within = |started: u64, seen: Option<&WorkOrder>| after(started, seen) && earlier(started, seen);
        self.commands
            .iter()
            .any(|each| within(each.started, each.order.as_ref()))
            || self
                .subagents
                .iter()
                .any(|each| within(each.since, each.order.as_ref()))
            || self
                .tasks
                .iter()
                .any(|each| within(each.since, each.order.as_ref()))
    }

    /// What `session` left running now, as its coding agent says, that still counts; none for
    /// nothing.
    pub async fn left_by(engine: &kuvo_engine::BotEngine, session: &str) -> Option<Running> {
        let work = engine.left_running(session).await?;
        let work: Running = serde_json::from_value(work).ok()?;
        work.counting(super::told::now())
    }

    /// It in words, a part each: "`cargo build`", "1 subagent", "2 background tasks".
    pub fn words(&self) -> Vec<String> {
        let mut words: Vec<String> = self
            .commands
            .iter()
            .map(|each| {
                let first = each.command.lines().next().unwrap_or_default();
                format!("`{}`", first.chars().take(80).collect::<String>())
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

    /// The services among it, in words: "`npm run dev` on :5173".
    pub fn services_words(&self) -> Vec<String> {
        let services = self
            .commands
            .iter()
            .filter(|each| !each.ports.is_empty())
            .take(3);
        let word = |each: &Command| {
            let first: String = each
                .command
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(80)
                .collect();
            let ports: Vec<String> = each.ports.iter().map(|port| format!(":{port}")).collect();
            format!("`{first}` on {}", ports.join(", "))
        };
        services.map(word).collect()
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
    fn what_a_finish_waits_on_and_what_it_says_is_still_serving() {
        let work = Running {
            commands: vec![command(10, vec![5173]), command(20, vec![])],
            ..Running::default()
        };
        assert_eq!(
            work.awaited().map(|left| left.commands.len()),
            Some(1),
            "a service isn't waited on"
        );
        assert_eq!(work.services_words(), vec!["`npm run dev` on :5173"]);
        assert!(work.started_since(15, None));
        assert!(!work.started_since(25, None));
        let ordered = Running {
            tasks: vec![Helper {
                id: "t".into(),
                since: 1,
                order: Some(("run".into(), 4)),
            }],
            ..Running::default()
        };
        assert!(
            ordered.started_since(99, Some(&("run".into(), 3))),
            "its run's order goes before the clock"
        );
        assert_eq!(
            work.counting(20 + AT_WORK_LIMIT),
            None,
            "past its limit it doesn't count"
        );
        let served = Running {
            commands: vec![command(10, vec![80])],
            ..Running::default()
        };
        assert_eq!(served.awaited(), None);
    }
}
