//! What a turn's analytics say of it, gathered as its events go by, for every agent alike:
//! when it started and first answered, its tokens, and how many calls of each kind of tool.
//! Only counts and words of the published list leave here; a tool's input is read to count
//! lines, commits and pull requests, and goes no further.

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Instant,
};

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

/// What the last turn of a conversation that stopped at a limit ran on, and when (kept on disk
/// across restarts while analytics are on); and when each agent's program last ended under a turn.
static AFTER: std::sync::Mutex<Afters> = std::sync::Mutex::new(Afters {
    limits: BTreeMap::new(),
    crashes: BTreeMap::new(),
    limits_loaded: false,
});

/// Each conversation's agent, as its last turn ran it, for what's counted outside a turn's
/// events (its asks, approvals and reverts).
static AGENTS: Mutex<BTreeMap<String, catalog::Agent>> = Mutex::new(BTreeMap::new());

type AutoApprovals = Arc<Mutex<BTreeMap<catalog::Decision, u64>>>;

/// Automatic (rule-based) approval counts gathered per active turn, keyed by session.
static AUTO_APPROVALS: Mutex<BTreeMap<String, AutoApprovals>> = Mutex::new(BTreeMap::new());

/// The agent conversation `session` last ran on.
pub(crate) fn agent_in(session: &str) -> Option<catalog::Agent> {
    AGENTS.lock().ok()?.get(session).copied()
}

struct LimitAfter {
    model: ModelRef,
    at: u64,
}

struct Afters {
    limits: BTreeMap<String, LimitAfter>,
    crashes: BTreeMap<&'static str, Instant>,
    limits_loaded: bool,
}

fn telemetry_store() -> Option<&'static kuvo_telemetry::store::Store> {
    let analytics = kuvo_telemetry::send::current()?;
    analytics.status().sending.then(|| analytics.store())
}

fn load_limits(after: &mut Afters) {
    if after.limits_loaded {
        return;
    }
    let Some(store) = telemetry_store() else { return };
    after.limits_loaded = true;
    for pending in store.limits() {
        after.limits.insert(
            pending.session,
            LimitAfter {
                model: ModelRef { provider: pending.provider, id: pending.model, variant: None },
                at: pending.at,
            },
        );
    }
}

fn save_limits(after: &Afters) {
    let Some(store) = telemetry_store() else { return };
    let limits: Vec<_> = after
        .limits
        .iter()
        .map(|(session, limit)| kuvo_telemetry::store::PendingLimit {
            session: session.clone(),
            provider: limit.model.provider.clone(),
            model: limit.model.id.clone(),
            at: limit.at,
        })
        .collect();
    let _ = store.keep_limits(&limits);
}

pub(crate) struct TurnFacts {
    session: String,
    began: Instant,
    model: ModelRef,
    /// Models reported by the agent during this turn, with total output tokens per model.
    reported_models: Vec<(String, u64)>,
    auto_approvals: AutoApprovals,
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
    last_step_used: Option<u64>,
    retries_exhausted: bool,
}

impl TurnFacts {
    pub(crate) fn new(session: &str, input: &TurnInput) -> Self {
        // Where its message was handed over said who sent it; else it's yours.
        let started_by = match &input.kind {
            TurnKind::Prompt(_) => Some(kuvo_telemetry::origins::take(session).unwrap_or(StartedBy::User)),
            TurnKind::AgentStarted => Some(StartedBy::Agent),
            TurnKind::Recover { .. } => Some(StartedBy::Continuation),
            TurnKind::Compact { .. } => None,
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
        let auto_approvals = Arc::new(Mutex::new(BTreeMap::new()));
        if let Ok(mut active) = AUTO_APPROVALS.lock() {
            active.insert(session.to_owned(), auto_approvals.clone());
        }
        Self {
            session: session.to_owned(),
            began: Instant::now(),
            model: input.model.clone(),
            reported_models: Vec::new(),
            auto_approvals,
            started_by,
            queue_wait,
            compacting: matches!(input.kind, TurnKind::Compact { .. }),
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
            last_step_used: None,
            retries_exhausted: false,
        }
    }

    /// The turn ended after its bounded process restarts were used up.
    pub(crate) fn retries_exhausted(&mut self) {
        self.retries_exhausted = true;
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
                let output = usage.output + usage.reasoning;
                let used = usage.input + usage.output + usage.reasoning + usage.cache_read + usage.cache_write;
                if used > 0 {
                    self.last_step_used = Some(used);
                }
                self.usage.input += usage.input;
                self.usage.output += output;
                self.usage.cache_read += usage.cache_read;
                self.usage.cache_write += usage.cache_write;
                if let Some(model) = usage
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|model| !model.is_empty())
                {
                    if let Some((_, tokens)) = self
                        .reported_models
                        .iter_mut()
                        .find(|(seen, _)| seen == model)
                    {
                        *tokens += output;
                    } else {
                        self.reported_models.push((model.to_owned(), output));
                    }
                }
            }
            TurnEvent::Context { used, .. } => {
                self.context = used.or(self.context);
                if let Some(before) = self.compacted.take() {
                    self.compacted(before, *used);
                }
            }
            TurnEvent::CompactionStarted => self.compaction = self.context.or(self.last_step_used),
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
                let command = shell_command(&call.input);
                self.commits += command.matches("git commit").count() as u64;
                self.pull_requests +=
                    (command.matches("gh pr create").count() + command.matches("gh pr new").count()) as u64;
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

    fn chosen_model(&self) -> (&str, bool) {
        let mut best: Option<(&str, u64)> = None;
        for (model, output) in &self.reported_models {
            if best.is_none_or(|(_, top)| *output > top) {
                best = Some((model.as_str(), *output));
            }
        }
        match best {
            Some((model, _)) => (model, true),
            None => (self.model.id.as_str(), false),
        }
    }

    fn flush_auto_approvals(&mut self) {
        if let Ok(mut active) = AUTO_APPROVALS.lock()
            && active
                .get(&self.session)
                .is_some_and(|current| Arc::ptr_eq(current, &self.auto_approvals))
        {
            active.remove(&self.session);
        }
        let counts = match self.auto_approvals.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => return,
        };
        let agent = who(&self.model).0;
        for (decision, count) in counts {
            if count > 0 {
                kuvo_telemetry::record(catalog::ApprovalDecided {
                    agent,
                    decision: Some(decision),
                    by: Some(catalog::DecidedBy::Rule),
                    count: Count::new(count),
                });
            }
        }
    }

    /// The turn is over: what it was, sent once, from this computer.
    pub(crate) fn finish(mut self, outcome: Option<&Outcome>, cancelled: bool) {
        self.flush_auto_approvals();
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
        let (model_name, reported) = self.chosen_model();
        let model = if reported { Model::reported(model_name) } else { Model::priced(model_name) };
        kuvo_telemetry::record(TurnFinished {
            agent,
            provider: Some(provider),
            model: Some(model),
            started_by: self.started_by,
            end: Some(end),
            cause,
            retries_exhausted: Some(self.retries_exhausted),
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

impl Drop for TurnFacts {
    fn drop(&mut self) {
        self.flush_auto_approvals();
    }
}

impl TurnFacts {
    /// After a limit, whether the next turn you started switched or waited; after a crash, the
    /// agent's first turn that worked again.
    fn after(&self, agent: Option<catalog::Agent>, outcome: Option<&Outcome>) {
        let Ok(mut after) = AFTER.lock() else { return };
        let limited = matches!(outcome, Some(Outcome::Failed(error)) if error.limit.is_some());
        if kuvo_telemetry::send::sending() {
            load_limits(&mut after);
            if limited {
                after.limits.insert(
                    self.session.clone(),
                    LimitAfter { model: self.model.clone(), at: kuvo_telemetry::send::now_ms() },
                );
                if after.limits.len() > 256 {
                    after.limits.pop_first();
                }
                save_limits(&after);
            } else if self.started_by == Some(StartedBy::User)
                && let Some(limit) = after.limits.remove(&self.session)
            {
                let choice = if who(&limit.model).0 != agent {
                    catalog::LimitChoice::SwitchedAgent
                } else if limit.model.id != self.model.id {
                    catalog::LimitChoice::SwitchedModel
                } else {
                    catalog::LimitChoice::Waited
                };
                kuvo_telemetry::record(catalog::LimitFollowed {
                    agent,
                    choice: Some(choice),
                    after_ms: Ms::new(kuvo_telemetry::send::now_ms().saturating_sub(limit.at)),
                });
                save_limits(&after);
            }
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

/// A shell call's command, from the shapes the agents send (a string, an argv list, or `cmd`).
fn shell_command(input: &serde_json::Value) -> String {
    for key in ["command", "cmd", "commandLine"] {
        match &input[key] {
            serde_json::Value::String(text) => return text.clone(),
            serde_json::Value::Array(parts) => {
                return parts.iter().filter_map(serde_json::Value::as_str).collect::<Vec<_>>().join(" ");
            }
            _ => {}
        }
    }
    String::new()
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
/// Your own decisions go out immediately (`count: 1`); automatic rule decisions are gathered
/// during the turn and sent once per decision kind when it ends.
pub(crate) fn decided(session: &str, decision: crate::session::Decision, by_you: bool) {
    use crate::session::Decision;
    let decision = match decision {
        Decision::Once => catalog::Decision::Once,
        Decision::Always => catalog::Decision::Always,
        Decision::Reject => catalog::Decision::Reject,
    };
    if by_you {
        kuvo_telemetry::record(catalog::ApprovalDecided {
            agent: agent_in(session),
            decision: Some(decision),
            by: Some(catalog::DecidedBy::User),
            count: Count::new(1),
        });
        return;
    }
    if let Ok(active) = AUTO_APPROVALS.lock()
        && let Some(counts) = active.get(session).cloned()
    {
        drop(active);
        if let Ok(mut counts) = counts.lock() {
            *counts.entry(decision).or_default() += 1;
            return;
        }
    }
    kuvo_telemetry::record(catalog::ApprovalDecided {
        agent: agent_in(session),
        decision: Some(decision),
        by: Some(catalog::DecidedBy::Rule),
        count: Count::new(1),
    });
}

pub(crate) fn agent_of(model: &ModelRef) -> Option<catalog::Agent> {
    who(model).0
}

/// An agent handed a task to another; `key` names the child conversation so a resumed turn
/// doesn't start it again.
pub(crate) fn task_started(key: &str, agent: Option<catalog::Agent>) {
    kuvo_telemetry::tasks::started(key, agent);
}

pub(crate) fn task_finished(key: &str, agent: Option<catalog::Agent>, began: Instant, outcome: &Outcome) {
    let status = match outcome {
        Outcome::Succeeded => catalog::TaskStatus::Completed,
        Outcome::Interrupted => catalog::TaskStatus::Cancelled,
        Outcome::Failed(_) | Outcome::AgentExited(_) => catalog::TaskStatus::Failed,
    };
    kuvo_telemetry::tasks::finished(key, agent, status, began.elapsed().as_millis() as u64);
}

/// An account for an agent's provider added or removed.
pub(crate) fn provider_changed(kind: AgentKind, connected: bool) {
    let model = ModelRef { provider: kind.provider().to_owned(), id: String::new(), variant: None };
    kuvo_telemetry::record(catalog::ProviderChanged {
        provider: Some(who(&model).1),
        change: Some(if connected { catalog::ProviderChange::Connected } else { catalog::ProviderChange::Disconnected }),
    });
}

#[cfg(test)]
pub(crate) fn reload_limits_for_test() {
    if let Ok(mut after) = AFTER.lock() {
        after.limits.clear();
        after.crashes.clear();
        after.limits_loaded = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{Decision, PermissionMode, Prompt, ToolState, TurnKind};
    use kuvo_telemetry::{Analytics, Config};
    use serde_json::{Value, json};
    use std::collections::{HashMap, HashSet};
    use std::sync::OnceLock;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    struct Harness {
        analytics: Analytics,
        events: Arc<Mutex<Vec<Value>>>,
        lock: tokio::sync::Mutex<()>,
        _dir: tempfile::TempDir,
    }

    static HARNESS: OnceLock<Harness> = OnceLock::new();

    fn harness() -> &'static Harness {
        HARNESS.get_or_init(|| {
            let events = Arc::new(Mutex::new(Vec::<Value>::new()));
            let dir = tempfile::tempdir().unwrap();
            let folder = dir.path().join("analytics");
            let (ready_tx, ready_rx) = std::sync::mpsc::channel();
            let kept = events.clone();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                    let url = format!(
                        "http://127.0.0.1:{}/analytics/v1/batch",
                        listener.local_addr().unwrap().port()
                    );
                    let capture = kept.clone();
                    tokio::spawn(async move {
                        while let Ok((mut stream, _)) = listener.accept().await {
                            let capture = capture.clone();
                            tokio::spawn(async move {
                                let mut bytes = Vec::new();
                                let mut buffer = [0u8; 8192];
                                let body = loop {
                                    let Ok(read) = stream.read(&mut buffer).await else { return };
                                    if read == 0 {
                                        return;
                                    }
                                    bytes.extend_from_slice(&buffer[..read]);
                                    let text = String::from_utf8_lossy(&bytes).to_string();
                                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                                        let length: usize = head
                                            .lines()
                                            .find_map(|line| {
                                                line.to_ascii_lowercase()
                                                    .strip_prefix("content-length:")
                                                    .map(|n| n.trim().parse().unwrap())
                                            })
                                            .unwrap_or(0);
                                        if body.len() >= length {
                                            break body[..length].to_owned();
                                        }
                                    }
                                };
                                let batch: Value = serde_json::from_str(&body).unwrap();
                                if let Some(list) = batch["events"].as_array() {
                                    capture.lock().unwrap().extend(list.iter().cloned());
                                }
                                let _ = stream
                                    .write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}")
                                    .await;
                            });
                        }
                    });
                    let config = Config::from_env("0.8.1", move |name| match name {
                        "KUVO_TEST_ANALYTICS_URL" => Some(url.clone()),
                        "KUVO_TEST_ANALYTICS_BATCH_MS" => Some("0".into()),
                        _ => None,
                    });
                    let (analytics, _) = Analytics::start(folder, config);
                    // Pricer matching the box's production contract: exact/dated lookup for picked
                    // ids; exact/dated plus explicit alias rules (never `default`/`auto` or fuzzy)
                    // for agent-reported models.
                    analytics.price_with(Arc::new(|model, reported, [input, _, _, output]| {
                        let rates: HashMap<&str, (f64, f64)> = HashMap::from([
                            ("claude-opus-5-5", (4.0, 20.0)),
                            ("claude-opus-4-6", (5.0, 25.0)),
                            ("claude-sonnet-4-6", (3.0, 15.0)),
                            ("claude-haiku-4-5-20251001", (1.0, 5.0)),
                            ("gpt-5.4", (2.5, 15.0)),
                            ("gpt-6-sol", (2.0, 10.0)),
                            ("grok-4.7", (2.0, 6.0)),
                        ]);
                        let canonical = if reported && model == "cursor-grok-4.7-high" {
                            "grok-4.7"
                        } else {
                            model
                        };
                        let (in_rate, out_rate) = rates.get(canonical)?;
                        let cost = (input as f64 * in_rate + output as f64 * out_rate) / 1_000_000.0;
                        Some((canonical.to_owned(), Some(cost)))
                    }));
                    analytics.change(None, true).await.unwrap();
                    analytics.install();
                    analytics.flush().await;
                    kept.lock().unwrap().clear();
                    let _ = ready_tx.send(analytics);
                    std::future::pending::<()>().await;
                });
            });
            let analytics = ready_rx.recv().unwrap();
            Harness {
                analytics,
                events,
                lock: tokio::sync::Mutex::new(()),
                _dir: dir,
            }
        })
    }

    fn turn_input(provider: &str, model_id: &str) -> TurnInput {
        TurnInput {
            id: "turn_1".into(),
            kind: TurnKind::Prompt(Prompt {
                id: "msg_1".into(),
                text: "hi".into(),
                files: Vec::new(),
                synthetic: false,
                card_answer: None,
            }),
            model: ModelRef {
                provider: provider.into(),
                id: model_id.into(),
                variant: None,
            },
            instructions: String::new(),
            permissions: PermissionMode::ApproveAll,
            plan: false,
            start_cancel: tokio_util::sync::CancellationToken::new(),
            bot: false,
        }
    }

    fn claude_stream_step(
        projection: &mut crate::claude::projection::Projection,
        picked: &ModelRef,
        state: &mut crate::session::VendorState,
        noticed: &mut HashSet<String>,
        msg_id: &str,
        model: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) -> Vec<TurnEvent> {
        let mut events = Vec::new();
        for frame in [
            json!({
                "type": "stream_event",
                "event": {
                    "type": "message_start",
                    "message": {
                        "id": msg_id,
                        "model": model,
                        "usage": { "input_tokens": input_tokens, "output_tokens": 1 }
                    }
                }
            }),
            json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": { "type": "text_delta", "text": "hello" }
                }
            }),
            json!({
                "type": "stream_event",
                "event": {
                    "type": "message_delta",
                    "delta": { "stop_reason": "end_turn" },
                    "usage": { "output_tokens": output_tokens }
                }
            }),
            json!({
                "type": "stream_event",
                "event": { "type": "message_stop" }
            }),
            json!({
                "type": "assistant",
                "message": {
                    "id": msg_id,
                    "model": model,
                    "content": [{ "type": "text", "text": "hello" }],
                    "usage": { "input_tokens": input_tokens, "output_tokens": output_tokens }
                }
            }),
        ] {
            events.extend(projection.frame(&frame, picked, state, noticed));
        }
        events
    }

    #[tokio::test]
    async fn claude_code_turn_picked_as_opus_sends_reported_model_not_alias() {
        let h = harness();
        let _guard = h.lock.lock().await;
        h.events.lock().unwrap().clear();

        let input = turn_input("claude-code", "opus");
        let mut facts = TurnFacts::new("ses_claude_opus", &input);
        let mut projection = crate::claude::projection::Projection::new(false, false);
        let (mut state, mut noticed) = (crate::session::VendorState::new(), HashSet::new());
        for event in claude_stream_step(
            &mut projection,
            &input.model,
            &mut state,
            &mut noticed,
            "msg_1",
            "claude-opus-5-5",
            100_000,
            50_000,
        ) {
            facts.heard(&event);
        }
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;

        let captured = h.events.lock().unwrap().clone();
        let turn = captured
            .iter()
            .find(|event| event["name"] == "turn_finished")
            .expect("turn_finished");
        assert_eq!(turn["properties"]["agent"], "claude");
        assert_eq!(turn["properties"]["provider"], "anthropic");
        assert_eq!(turn["properties"]["model"], "claude-opus-5-5");
        assert_eq!(turn["properties"]["cost_usd"], 1.4);

        // Non-streamed assistant message with model and usage also reports its model.
        h.events.lock().unwrap().clear();
        let mut facts = TurnFacts::new("ses_claude_nonstream", &input);
        let mut projection = crate::claude::projection::Projection::new(false, false);
        let frame = json!({
            "type": "assistant",
            "message": {
                "id": "msg_2",
                "model": "claude-opus-4-6",
                "stop_reason": "end_turn",
                "content": [{ "type": "text", "text": "done" }],
                "usage": { "input_tokens": 100_000, "output_tokens": 20_000 }
            }
        });
        for event in projection.frame(&frame, &input.model, &mut state, &mut noticed) {
            facts.heard(&event);
        }
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;

        let captured = h.events.lock().unwrap().clone();
        let turn = captured
            .iter()
            .find(|event| event["name"] == "turn_finished")
            .expect("turn_finished");
        assert_eq!(turn["properties"]["model"], "claude-opus-4-6");
        assert_eq!(turn["properties"]["cost_usd"], 1.0);
    }

    #[tokio::test]
    async fn other_agents_send_the_model_they_reported() {
        let h = harness();
        let _guard = h.lock.lock().await;

        // OpenCode picked as `default`, reporting `claude-sonnet-4-6` on its step.
        h.events.lock().unwrap().clear();
        let input = turn_input("opencode-agent", "default");
        let mut facts = TurnFacts::new("ses_opencode_model", &input);
        let mut oc = crate::opencode::events::Projection::default();
        for event in oc.on(
            crate::opencode::server::Kind::StepStarted,
            &json!({"assistantMessageID": "a1", "model": {"providerID": "anthropic", "id": "claude-sonnet-4-6"}}),
        ) {
            facts.heard(&event);
        }
        for event in oc.on(
            crate::opencode::server::Kind::StepEnded,
            &json!({"assistantMessageID": "a1", "finish": "stop", "tokens": {"input": 100_000, "output": 10_000, "reasoning": 0, "cache": {"read": 0, "write": 0}}}),
        ) {
            facts.heard(&event);
        }
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let captured = h.events.lock().unwrap().clone();
        let turn = captured.iter().find(|e| e["name"] == "turn_finished").unwrap();
        assert_eq!(turn["properties"]["agent"], "opencode");
        assert_eq!(turn["properties"]["provider"], "opencode");
        assert_eq!(turn["properties"]["model"], "claude-sonnet-4-6");
        assert_eq!(turn["properties"]["cost_usd"], 0.45);

        // Codex picked as `gpt-5.4`, rerouted to `gpt-6-sol`.
        h.events.lock().unwrap().clear();
        let input = turn_input("codex-cli", "gpt-5.4");
        let mut facts = TurnFacts::new("ses_codex_rerouted", &input);
        let mut lane = crate::codex::projection::Lane::new("t1", "gpt-5.4", false);
        lane.notification("model/rerouted", &json!({"fromModel": "gpt-5.4", "toModel": "gpt-6-sol"}));
        lane.notification(
            "thread/tokenUsage/updated",
            &json!({"tokenUsage": {"last": {"inputTokens": 100_000, "outputTokens": 20_000}}}),
        );
        for event in lane.take() {
            facts.heard(&event);
        }
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let captured = h.events.lock().unwrap().clone();
        let turn = captured.iter().find(|e| e["name"] == "turn_finished").unwrap();
        assert_eq!(turn["properties"]["agent"], "codex");
        assert_eq!(turn["properties"]["model"], "gpt-6-sol");
        assert_eq!(turn["properties"]["cost_usd"], 0.4);

        // Cursor picked as `default`, reporting `cursor-grok-4.7-high` -> resolved via reported flag.
        h.events.lock().unwrap().clear();
        let input = turn_input("cursor", "default");
        let mut facts = TurnFacts::new("ses_cursor_reported", &input);
        let mut cursor = crate::cursor::projection::Projection::default();
        for event in cursor.update(&json!({
            "type": "turn-ended",
            "model": "cursor-grok-4.7-high",
            "usage": { "inputTokens": 100_000, "outputTokens": 50_000 }
        })) {
            facts.heard(&event);
        }
        let (end_events, _) = cursor.finish_result(&json!({}), false, "default", 0);
        for event in end_events {
            facts.heard(&event);
        }
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let captured = h.events.lock().unwrap().clone();
        let turn = captured.iter().find(|e| e["name"] == "turn_finished").unwrap();
        assert_eq!(turn["properties"]["agent"], "cursor");
        assert_eq!(turn["properties"]["model"], "grok-4.7");
        assert_eq!(turn["properties"]["cost_usd"], 0.5);
    }

    #[tokio::test]
    async fn turn_with_two_models_picks_the_one_with_most_output_tokens() {
        let h = harness();
        let _guard = h.lock.lock().await;
        h.events.lock().unwrap().clear();

        let input = turn_input("claude-code", "opus");
        let mut facts = TurnFacts::new("ses_two_models", &input);
        let mut projection = crate::claude::projection::Projection::new(false, false);
        let (mut state, mut noticed) = (crate::session::VendorState::new(), HashSet::new());
        // Helper model runs twice (40 + 50 = 90 output tokens); main model runs once (300 output tokens).
        for (id, model, out) in [
            ("m1", "claude-haiku-4-5-20251001", 40),
            ("m2", "claude-opus-5-5", 300),
            ("m3", "claude-haiku-4-5-20251001", 50),
        ] {
            for event in claude_stream_step(
                &mut projection,
                &input.model,
                &mut state,
                &mut noticed,
                id,
                model,
                1_000,
                out,
            ) {
                facts.heard(&event);
            }
        }
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let captured = h.events.lock().unwrap().clone();
        let turn = captured.iter().find(|e| e["name"] == "turn_finished").unwrap();
        assert_eq!(turn["properties"]["model"], "claude-opus-5-5");

        // Switch midway: second model writes more output tokens and wins.
        h.events.lock().unwrap().clear();
        let mut facts = TurnFacts::new("ses_switch_midway", &input);
        let mut projection = crate::claude::projection::Projection::new(false, false);
        for (id, model, out) in [("m1", "claude-sonnet-4-6", 80), ("m2", "claude-opus-4-6", 220)] {
            for event in claude_stream_step(
                &mut projection,
                &input.model,
                &mut state,
                &mut noticed,
                id,
                model,
                1_000,
                out,
            ) {
                facts.heard(&event);
            }
        }
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let captured = h.events.lock().unwrap().clone();
        let turn = captured.iter().find(|e| e["name"] == "turn_finished").unwrap();
        assert_eq!(turn["properties"]["model"], "claude-opus-4-6");
    }

    #[tokio::test]
    async fn turn_without_reported_model_uses_exact_picked_id_or_other_with_no_cost() {
        let h = harness();
        let _guard = h.lock.lock().await;

        // Alias picked (`opus`), agent says no model -> `other`, with no `cost_usd`.
        h.events.lock().unwrap().clear();
        let input = turn_input("claude-code", "opus");
        let mut facts = TurnFacts::new("ses_no_model_alias", &input);
        facts.heard(&TurnEvent::StepEnded {
            usage: Some(Usage {
                input: 100_000,
                output: 20_000,
                ..Usage::default()
            }),
            finish: Some("stop".into()),
            error: None,
        });
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let captured = h.events.lock().unwrap().clone();
        let turn = captured.iter().find(|e| e["name"] == "turn_finished").unwrap();
        assert_eq!(turn["properties"]["model"], "other");
        assert!(turn["properties"].get("cost_usd").is_none());

        // Exact listed model picked (`gpt-5.4`), agent says no model -> `gpt-5.4` with cost.
        h.events.lock().unwrap().clear();
        let input = turn_input("codex-cli", "gpt-5.4");
        let mut facts = TurnFacts::new("ses_no_model_exact", &input);
        facts.heard(&TurnEvent::StepEnded {
            usage: Some(Usage {
                input: 100_000,
                output: 20_000,
                ..Usage::default()
            }),
            finish: Some("stop".into()),
            error: None,
        });
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let captured = h.events.lock().unwrap().clone();
        let turn = captured.iter().find(|e| e["name"] == "turn_finished").unwrap();
        assert_eq!(turn["properties"]["model"], "gpt-5.4");
        assert_eq!(turn["properties"]["cost_usd"], 0.55);
    }

    #[tokio::test]
    async fn automatic_approvals_are_batched_per_turn_and_sent_when_cut_off() {
        let h = harness();
        let _guard = h.lock.lock().await;
        h.events.lock().unwrap().clear();

        let input = turn_input("claude-code", "opus");
        let session = "ses_approvals";
        let facts = TurnFacts::new(session, &input);
        for _ in 0..5 {
            decided(session, Decision::Once, false);
        }
        for _ in 0..2 {
            decided(session, Decision::Reject, false);
        }
        decided(session, Decision::Always, true);
        h.analytics.flush().await;

        // Before the turn ends: only the person's own decision was sent (with count: 1).
        let during: Vec<_> = h
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["name"] == "approval_decided")
            .cloned()
            .collect();
        assert_eq!(during.len(), 1);
        assert_eq!(during[0]["properties"]["by"], "user");
        assert_eq!(during[0]["properties"]["decision"], "always");
        assert_eq!(during[0]["properties"]["count"], 1);

        // When the turn ends: one event per automatic decision kind, with its total count.
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let approvals: Vec<_> = h
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["name"] == "approval_decided")
            .cloned()
            .collect();
        assert_eq!(approvals.len(), 3);
        let rules: Vec<_> = approvals
            .iter()
            .filter(|e| e["properties"]["by"] == "rule")
            .map(|e| {
                (
                    e["properties"]["decision"].as_str().unwrap().to_owned(),
                    e["properties"]["count"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(rules, vec![("once".into(), 5), ("reject".into(), 2)]);

        // A turn cut off (interrupted or dropped) still sends what it gathered.
        h.events.lock().unwrap().clear();
        let session = "ses_approvals_cutoff";
        let facts = TurnFacts::new(session, &input);
        for _ in 0..3 {
            decided(session, Decision::Once, false);
        }
        facts.finish(Some(&Outcome::Interrupted), true);
        h.analytics.flush().await;
        let cutoff: Vec<_> = h
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["name"] == "approval_decided")
            .cloned()
            .collect();
        assert_eq!(cutoff.len(), 1);
        assert_eq!(cutoff[0]["properties"]["by"], "rule");
        assert_eq!(cutoff[0]["properties"]["decision"], "once");
        assert_eq!(cutoff[0]["properties"]["count"], 3);

        h.events.lock().unwrap().clear();
        let session = "ses_approvals_dropped";
        {
            let _facts = TurnFacts::new(session, &input);
            decided(session, Decision::Once, false);
            decided(session, Decision::Once, false);
        }
        h.analytics.flush().await;
        let dropped: Vec<_> = h
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["name"] == "approval_decided")
            .cloned()
            .collect();
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0]["properties"]["count"], 2);
    }

    #[tokio::test]
    async fn a_limit_followed_after_a_restart_is_saved_and_reported_once() {
        let h = harness();
        let _guard = h.lock.lock().await;
        h.events.lock().unwrap().clear();

        let session = "ses_limit_saved";
        let limited = Outcome::Failed(crate::session::TurnError {
            kind: "limit".into(),
            message: "The limit was reached.".into(),
            status: None,
            limit: Some(crate::session::Limit {
                scope: LimitScope::Provider,
                resets_at: None,
                brief: false,
            }),
        });
        let first = turn_input("claude-code", "claude-opus-5-5");
        TurnFacts::new(session, &first).finish(Some(&limited), false);
        h.analytics.flush().await;
        assert!(h.events.lock().unwrap().iter().any(|e| e["name"] == "limit_hit"));
        assert_eq!(h.analytics.store().limits().len(), 1, "the pending limit is kept for the next start");

        // A new box run finds the pending limit on disk and counts the model switch once.
        reload_limits_for_test();
        h.events.lock().unwrap().clear();
        let switched = turn_input("claude-code", "claude-sonnet-4-6");
        TurnFacts::new(session, &switched).finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let followed: Vec<_> = h
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["name"] == "limit_followed")
            .cloned()
            .collect();
        assert_eq!(followed.len(), 1);
        assert_eq!(followed[0]["properties"]["choice"], "switched_model");
        assert_eq!(followed[0]["properties"]["agent"], "claude");
        assert!(followed[0]["properties"]["after_ms"].is_u64());
        assert!(h.analytics.store().limits().is_empty());

        // A second turn without a limit adds nothing.
        h.events.lock().unwrap().clear();
        TurnFacts::new(session, &switched).finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        assert!(h.events.lock().unwrap().iter().all(|e| e["name"] != "limit_followed"));
    }

    #[tokio::test]
    async fn turn_finished_reports_retries_exhausted_and_every_shell_command_shape() {
        let h = harness();
        let _guard = h.lock.lock().await;
        h.events.lock().unwrap().clear();
        let input = turn_input("claude-code", "claude-opus-5-5");

        // Normal turns say retries were not exhausted; a bounded failure says they were.
        let facts = TurnFacts::new("ses_retries_false", &input);
        facts.finish(Some(&Outcome::Succeeded), false);
        let mut facts = TurnFacts::new("ses_retries_true", &input);
        facts.retries_exhausted();
        facts.finish(
            Some(&Outcome::Failed(crate::session::TurnError {
                kind: "agent".into(),
                message: "kept stopping".into(),
                status: None,
                limit: None,
            })),
            false,
        );
        h.analytics.flush().await;
        let turns: Vec<_> = h
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e["name"] == "turn_finished")
            .cloned()
            .collect();
        assert_eq!(turns[0]["properties"]["retries_exhausted"], false);
        assert_eq!(turns[1]["properties"]["retries_exhausted"], true);

        // Shell commands count commits and PRs whether a string, an argv list or `cmd`.
        h.events.lock().unwrap().clear();
        let facts = TurnFacts::new("ses_shell_shapes", &input);
        let tool = |id: &str, input: serde_json::Value| TurnEvent::Tool {
            id: id.into(),
            name: "shell".into(),
            state: ToolState::Completed { input, content: Vec::new() },
            metadata: serde_json::Map::new(),
        };
        let mut facts = facts;
        facts.heard(&tool("one", json!({"command": ["gh", "pr", "create", "--fill"]})));
        facts.heard(&tool("two", json!({"cmd": "git commit -m x && gh pr new"})));
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let turn = h
            .events
            .lock()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "turn_finished")
            .cloned()
            .unwrap();
        assert_eq!(turn["properties"]["commits"], 1);
        assert_eq!(turn["properties"]["pull_requests"], 2);
    }

    #[tokio::test]
    async fn compaction_without_a_context_reading_uses_the_last_step_tokens() {
        let h = harness();
        let _guard = h.lock.lock().await;
        h.events.lock().unwrap().clear();
        let input = turn_input("claude-code", "claude-opus-5-5");
        let mut facts = TurnFacts::new("ses_compact_before", &input);
        facts.heard(&TurnEvent::StepEnded {
            usage: Some(Usage {
                input: 1_000,
                output: 200,
                reasoning: 100,
                cache_read: 5_000,
                cache_write: 300,
                cost: None,
                model: None,
            }),
            finish: Some("stop".into()),
            error: None,
        });
        facts.heard(&TurnEvent::CompactionStarted);
        facts.heard(&TurnEvent::CompactionEnded { succeeded: true });
        facts.heard(&TurnEvent::Context { used: Some(900), window: None });
        facts.finish(Some(&Outcome::Succeeded), false);
        h.analytics.flush().await;
        let compacted = h
            .events
            .lock()
            .unwrap()
            .iter()
            .find(|e| e["name"] == "conversation_compacted")
            .cloned()
            .expect("conversation_compacted");
        assert_eq!(compacted["properties"]["tokens_before"], 6_600);
        assert_eq!(compacted["properties"]["tokens_after"], 900);
        assert_eq!(compacted["properties"]["trigger"], "auto");
    }
}
