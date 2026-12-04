//! What a turn's analytics say of it, gathered as its events go by, for every agent alike:
//! when it started and first answered, its tokens, and how many calls of each kind of tool.
//! Only counts and words of the published list leave here; a tool's input is read to count
//! lines, commits and pull requests, and goes no further.

use std::{collections::BTreeMap, time::Instant};

use kuvo_telemetry::{
    catalog::{
        self, AgentCrashed, ConversationCompacted, LimitHit, StartedBy, ToolKind, ToolUsed,
        Trigger, TurnEnd, TurnFinished,
    },
    classify,
    values::{Count, Model, Ms, Tokens},
};

use crate::{
    accounts::{AgentKind, Provider},
    session::{FinishedTool, LimitScope, ModelRef, Outcome, TextKind, TurnEvent, TurnInput, TurnKind, Usage},
};

/// What the last turn of a conversation that stopped at a limit ran on, and when; and when each
/// agent's program last ended under a turn. Kept only while this box runs.
static AFTER: std::sync::Mutex<Afters> = std::sync::Mutex::new(Afters { limits: BTreeMap::new(), crashes: BTreeMap::new() });

/// Each conversation's agent, as its last turn ran it, for what's counted outside a turn's
/// events (its asks, approvals and reverts).
static AGENTS: std::sync::Mutex<BTreeMap<String, catalog::Agent>> = std::sync::Mutex::new(BTreeMap::new());

/// The agent conversation `session` last ran on.
pub(crate) fn agent_in(session: &str) -> Option<catalog::Agent> {
    AGENTS.lock().ok()?.get(session).copied()
}

struct Afters {
    limits: BTreeMap<String, (ModelRef, Instant)>,
    crashes: BTreeMap<&'static str, Instant>,
}

pub(crate) struct TurnFacts {
    session: String,
    began: Instant,
    model: ModelRef,
    started_by: Option<StartedBy>,
    queue_wait: Option<std::time::Duration>,
    compacting: bool,
    agent_started: Option<Instant>,
    first_output: Option<Instant>,
    usage: Usage,
    used: bool,
    tools: BTreeMap<ToolKind, u64>,
    lines: (u64, u64),
    commits: u64,
    pull_requests: u64,
    compaction: Option<u64>,
    /// A compaction that ended, its size before, waiting for the next reading of the context.
    compacted: Option<Option<u64>>,
    context: Option<u64>,
}

impl TurnFacts {
    pub(crate) fn new(session: &str, input: &TurnInput) -> Self {
        // Where its message was handed over said who sent it; else it's yours.
        let started_by = match &input.kind {
            TurnKind::Prompt(_) => Some(kuvo_telemetry::origins::take(session).unwrap_or(StartedBy::User)),
            TurnKind::AgentStarted => Some(StartedBy::Agent),
            TurnKind::Recover { .. } => Some(StartedBy::Continuation),
            TurnKind::Compact => None,
        };
        if let (Some(agent), Ok(mut agents)) = (who(&input.model).0, AGENTS.lock()) {
            if agents.len() >= 1024 {
                agents.pop_first();
            }
            agents.insert(session.to_owned(), agent);
        }
        let queue_wait = match &input.kind {
            TurnKind::Prompt(prompt) => kuvo_telemetry::origins::waited(&prompt.id),
            _ => None,
        };
        Self {
            session: session.to_owned(),
            began: Instant::now(),
            model: input.model.clone(),
            started_by,
            queue_wait,
            compacting: matches!(input.kind, TurnKind::Compact),
            agent_started: None,
            first_output: None,
            usage: Usage::default(),
            used: false,
            tools: BTreeMap::new(),
            lines: (0, 0),
            commits: 0,
            pull_requests: 0,
            compaction: None,
            compacted: None,
            context: None,
        }
    }

    pub(crate) fn agent_started(&mut self) {
        self.agent_started.get_or_insert_with(Instant::now);
    }

    pub(crate) fn heard(&mut self, event: &TurnEvent) {
        match event {
            TurnEvent::TextDelta { kind: TextKind::Text, .. } | TurnEvent::Tool { .. } => {
                self.first_output.get_or_insert_with(Instant::now);
            }
            TurnEvent::StepEnded { usage: Some(usage), .. } => {
                self.used = true;
                self.usage.input += usage.input;
                self.usage.output += usage.output + usage.reasoning;
                self.usage.cache_read += usage.cache_read;
                self.usage.cache_write += usage.cache_write;
            }
            TurnEvent::Context { used, .. } => {
                self.context = used.or(self.context);
                if let Some(before) = self.compacted.take() {
                    self.compacted(before, *used);
                }
            }
            TurnEvent::CompactionStarted => self.compaction = self.context,
            TurnEvent::CompactionEnded { succeeded: true } => {
                self.compacted = Some(self.compaction.take());
            }
            _ => {}
        }
        if let Some(call) = FinishedTool::of(event) {
            self.tool(&call);
        }
    }

    fn tool(&mut self, call: &FinishedTool) {
        let kind = classify::tool(&call.name);
        *self.tools.entry(kind).or_default() += 1;
        let text = |key: &str| call.input.get(key).and_then(|value| value.as_str()).unwrap_or_default();
        let lines = |text: &str| if text.is_empty() { 0 } else { text.lines().count() as u64 };
        match kind {
            ToolKind::Edit => {
                self.lines.0 += lines(text("newString"));
                self.lines.1 += lines(text("oldString"));
            }
            ToolKind::Write => self.lines.0 += lines(text("content")),
            ToolKind::Shell => {
                let command = text("command");
                self.commits += command.matches("git commit").count() as u64;
                self.pull_requests += command.matches("gh pr create").count() as u64;
            }
            _ => {}
        }
    }

    fn compacted(&self, before: Option<u64>, after: Option<u64>) {
        kuvo_telemetry::record(ConversationCompacted {
            agent: who(&self.model).0,
            trigger: Some(if self.compacting { Trigger::Manual } else { Trigger::Auto }),
            tokens_before: before.and_then(Tokens::new),
            tokens_after: after.and_then(Tokens::new),
        });
    }

    /// A native process ended under the turn, which may still resume successfully.
    pub(crate) fn process_exited(&self) {
        let agent = who(&self.model).0;
        kuvo_telemetry::record(AgentCrashed { agent });
        if let Some(name) = agent.map(kuvo_telemetry::values::Word::text)
            && let Ok(mut after) = AFTER.lock()
        {
            after.crashes.entry(name).or_insert_with(Instant::now);
        }
    }

    /// The turn is over: what it was, sent once, from this computer.
    pub(crate) fn finish(mut self, outcome: Option<&Outcome>, cancelled: bool) {
        if let Some(before) = self.compacted.take() {
            self.compacted(before, None);
        }
        let (agent, provider) = who(&self.model);
        if self.compacting {
            return;
        }
        let since = |at: Option<Instant>| at.and_then(|at| Ms::new(at.duration_since(self.began).as_millis() as u64));
        let (end, cause) = match outcome {
            Some(Outcome::Succeeded) => (TurnEnd::Completed, None),
            Some(Outcome::Interrupted) | None if cancelled => (TurnEnd::Cancelled, None),
            Some(Outcome::Interrupted) => (TurnEnd::Interrupted, None),
            Some(Outcome::Failed(error)) => {
                if let Some(limit) = &error.limit {
                    kuvo_telemetry::record(LimitHit {
                        agent,
                        provider: Some(provider),
                        scope: Some(match limit.scope {
                            LimitScope::Provider => catalog::LimitScope::Provider,
                            LimitScope::Model => catalog::LimitScope::Model,
                        }),
                    });
                }
                (TurnEnd::Failed, Some(classify::cause(&error.kind, error.status, &error.message)))
            }
            Some(Outcome::AgentExited(_)) => {
                kuvo_telemetry::record(AgentCrashed { agent });
                (TurnEnd::Failed, Some(catalog::Cause::AgentExited))
            }
            None => (TurnEnd::Failed, Some(catalog::Cause::AgentStartFailed)),
        };
        self.after(agent, outcome);
        kuvo_telemetry::routines::ended(&self.session, end == TurnEnd::Completed);
        let tokens = |n: u64| self.used.then_some(n).and_then(Tokens::new);
        for (tool, calls) in &self.tools {
            kuvo_telemetry::record(ToolUsed { agent, tool: Some(*tool), calls: Count::new(*calls) });
        }
        kuvo_telemetry::record(TurnFinished {
            agent,
            provider: Some(provider),
            model: Some(Model::priced(&self.model.id)),
            started_by: self.started_by,
            end: Some(end),
            cause,
            retries_exhausted: None,
            duration_ms: Ms::new(self.began.elapsed().as_millis() as u64),
            queue_wait_ms: self.queue_wait.and_then(|wait| Ms::new(wait.as_millis() as u64)),
            agent_start_ms: since(self.agent_started),
            first_output_ms: since(self.first_output),
            tokens_input: tokens(self.usage.input),
            tokens_cached: tokens(self.usage.cache_read),
            tokens_cache_written: tokens(self.usage.cache_write),
            tokens_output: tokens(self.usage.output),
            cost_usd: None,
            tool_calls: Count::new(self.tools.values().sum()),
            lines_added: Count::new(self.lines.0),
            lines_removed: Count::new(self.lines.1),
            commits: Count::new(self.commits),
            pull_requests: Count::new(self.pull_requests),
        });
    }
}

impl TurnFacts {
    /// After a limit, whether the next turn you started switched or waited; after a crash, the
    /// agent's first turn that worked again.
    fn after(&self, agent: Option<catalog::Agent>, outcome: Option<&Outcome>) {
        let Ok(mut after) = AFTER.lock() else { return };
        let limited = matches!(outcome, Some(Outcome::Failed(error)) if error.limit.is_some());
        if limited {
            after.limits.insert(self.session.clone(), (self.model.clone(), Instant::now()));
            if after.limits.len() > 256 {
                after.limits.pop_first();
            }
        } else if self.started_by == Some(StartedBy::User)
            && let Some((model, at)) = after.limits.remove(&self.session)
        {
            let choice = if who(&model).0 != agent {
                catalog::LimitChoice::SwitchedAgent
            } else if model.id != self.model.id {
                catalog::LimitChoice::SwitchedModel
            } else {
                catalog::LimitChoice::Waited
            };
            kuvo_telemetry::record(catalog::LimitFollowed {
                agent,
                choice: Some(choice),
                after_ms: Ms::new(at.elapsed().as_millis() as u64),
            });
        }
        let Some(name) = agent.map(kuvo_telemetry::values::Word::text) else { return };
        match outcome {
            Some(Outcome::AgentExited(_)) => {
                after.crashes.entry(name).or_insert_with(Instant::now);
            }
            Some(Outcome::Succeeded) => {
                if let Some(at) = after.crashes.remove(name) {
                    kuvo_telemetry::record(catalog::AgentRecovered {
                        agent,
                        recovery_ms: Ms::new(at.elapsed().as_millis() as u64),
                    });
                }
            }
            _ => {}
        }
    }
}

/// The agent a model runs on, and its provider: a coding agent's maker, or OpenCode's own.
fn who(model: &ModelRef) -> (Option<catalog::Agent>, catalog::Provider) {
    let kind = Provider::of_model(&model.provider).map(|provider| provider.kind);
    let provider = match kind {
        Some(AgentKind::Claude) => catalog::Provider::Anthropic,
        Some(AgentKind::Codex) => catalog::Provider::OpenAi,
        Some(AgentKind::Cursor) => catalog::Provider::Cursor,
        Some(AgentKind::Grok) => catalog::Provider::Xai,
        Some(AgentKind::Antigravity) => catalog::Provider::Google,
        Some(AgentKind::OpenCode) | None => {
            classify::provider(model.provider.split_once('@').map_or(&*model.provider, |(base, _)| base))
        }
    };
    (kind.and_then(|kind| classify::agent(kind.name())), provider)
}

/// An agent's ask, settled: answered, or withdrawn.
pub(crate) fn asked(session: &str, kind: catalog::AskKind, at: Instant, answered: bool) {
    kuvo_telemetry::record(catalog::AskFinished {
        agent: agent_in(session),
        kind: Some(kind),
        outcome: Some(if answered { catalog::AskOutcome::Answered } else { catalog::AskOutcome::Cancelled }),
        wait_ms: Ms::new(at.elapsed().as_millis() as u64),
    });
}

/// A request for permission, decided by you or by a rule.
pub(crate) fn decided(session: &str, decision: crate::session::Decision, by_you: bool) {
    use crate::session::Decision;
    kuvo_telemetry::record(catalog::ApprovalDecided {
        agent: agent_in(session),
        decision: Some(match decision {
            Decision::Once => catalog::Decision::Once,
            Decision::Always => catalog::Decision::Always,
            Decision::Reject => catalog::Decision::Reject,
        }),
        by: Some(if by_you { catalog::DecidedBy::User } else { catalog::DecidedBy::Rule }),
    });
}

pub(crate) fn agent_of(model: &ModelRef) -> Option<catalog::Agent> {
    who(model).0
}

/// An agent handed a task to another.
pub(crate) fn task_started(agent: Option<catalog::Agent>) {
    kuvo_telemetry::record(catalog::AgentTaskStarted { agent });
}

pub(crate) fn task_finished(agent: Option<catalog::Agent>, began: Instant, outcome: &Outcome) {
    let status = match outcome {
        Outcome::Succeeded => catalog::TaskStatus::Completed,
        Outcome::Interrupted => catalog::TaskStatus::Cancelled,
        Outcome::Failed(_) | Outcome::AgentExited(_) => catalog::TaskStatus::Failed,
    };
    kuvo_telemetry::record(catalog::AgentTaskFinished {
        agent,
        status: Some(status),
        duration_ms: Ms::new(began.elapsed().as_millis() as u64),
    });
}

/// An account for an agent's provider added or removed.
pub(crate) fn provider_changed(kind: AgentKind, connected: bool) {
    let model = ModelRef { provider: kind.provider().to_owned(), id: String::new(), variant: None };
    kuvo_telemetry::record(catalog::ProviderChanged {
        provider: Some(who(&model).1),
        change: Some(if connected { catalog::ProviderChange::Connected } else { catalog::ProviderChange::Disconnected }),
    });
}
