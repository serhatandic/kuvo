//! Authenticated calls for work that lives on another computer.

use std::{
    collections::BTreeMap,
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::Arc,
};

use kuvo_store::{age, messages::{Messages, done::{self, ANSWERED, CALL, Claim, Made}}};
use kuvo_wire::{
    keys::{decode_exact, encode},
    mail::{Envelope, MAX_PLAINTEXT},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::{
    directory::ComputerKey,
    kept,
    outbox::{Delivered, Id, IncomingLetter},
    reach::Millis,
};

const DAY: Millis = 86_400_000;
const RETRY: Millis = 60_000;
// A peer explicitly asked for the start again. Give it a heartbeat to
// obtain permission, without waiting past the caller's deadline.
const RETRY_START: Millis = 5_000;
const ANSWER_LIFE: Millis = 2 * DAY;
const MAX_RULES: usize = 300;
pub const FEATURE: &str = "work.elsewhere";
/// Session news can ask for a receipt when the starter's turn ends.
pub const ASK_TURN: &str = "work.elsewhere.ask-turn";
/// Another model for a session there, and its paused queue resumed.
pub const SWITCH_FEATURE: &str = "work.elsewhere.switch";

/// Pending outbound work mail and its next retry deadline.
pub type MailRound = (Vec<(ComputerKey, Envelope)>, Option<Millis>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    ListSessions,
    StopSession,
    CompactSession,
    SwitchModel,
    ResumeSession,
    AnswerAsk,
    StartSession,
    ListModels,
    ListProjects,
    StopWork,
    /// A bot of that computer's, for an agent here: planned, made, read or changed.
    Bots,
    /// One of that computer's conversations moved to another, once the person said yes.
    Computers,
    /// That computer's settings, read or changed for an agent here.
    Settings,
}

/// A computer that takes `Tool::Bots`.
pub const BOTS_FEATURE: &str = "bots.by-agents";
/// Validates partial looks and checks the earlier look on a held agent edit.
pub const AGENT_LOOK: &str = "bots.agent-look";
/// A computer that takes `Tool::Computers`.
/// A read by letter can ask how the last turn ended (`read: {stopped: true}`).
pub const HOW_IT_ENDED: &str = "letters-read.stopped";
pub const COMPUTERS_FEATURE: &str = "computers.by-agents";
/// A computer that takes `Tool::Settings`.
pub const SETTINGS_FEATURE: &str = "settings.by-agents";
/// Checks the name on the person's delete card under the bot's edit lock.
pub const DELETE_NAMED: &str = "bots.delete-named";
/// Says when a changed job is another one, which the person is asked about, and puts it in place
/// on their yes.
pub const JOB_ASKS: &str = "bots.job-asks";
/// The owner keeps the outcome of a requested creation or job replacement
/// and checks what would be lost before undoing a creation.
pub const REQUESTED_BOTS: &str = "bots.requested";

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Self::ListSessions => "list_sessions",
            Self::StopSession => "stop_session",
            Self::CompactSession => "compact_session",
            Self::SwitchModel => "switch_model",
            Self::ResumeSession => "resume_session",
            Self::AnswerAsk => "answer_ask",
            Self::StartSession => "start_session",
            Self::ListModels => "list_models",
            Self::ListProjects => "list_projects",
            Self::StopWork => "stop_work",
            Self::Bots => "bots",
            Self::Computers => "computers",
            Self::Settings => "settings",
        }
    }

    pub(crate) fn feature(self) -> &'static str {
        match self {
            Self::StartSession | Self::ListModels | Self::ListProjects | Self::StopWork => {
                "work.elsewhere.start"
            }
            Self::Bots => BOTS_FEATURE,
            Self::Computers => COMPUTERS_FEATURE,
            Self::Settings => SETTINGS_FEATURE,
            Self::SwitchModel | Self::ResumeSession => SWITCH_FEATURE,
            _ => FEATURE,
        }
    }

    pub(crate) fn waits(self) -> bool {
        matches!(
            self,
            Self::ListSessions | Self::StartSession | Self::ListModels | Self::ListProjects | Self::Bots | Self::Computers | Self::Settings
        )
    }

    /// Whether it changes nothing, so it can be done again at any time.
    fn reads(self) -> bool {
        matches!(self, Self::ListSessions | Self::ListModels | Self::ListProjects)
    }

    /// Whether one that was cut short is done again: a start goes on from where it got to, and
    /// what's stopped can be stopped again.
    fn goes_on(self) -> bool {
        matches!(self, Self::StartSession | Self::StopSession | Self::StopWork)
    }

    /// Whether its answer goes only to the tool that waits, whole.
    fn is_list(self) -> bool {
        matches!(
            self,
            Self::ListSessions | Self::ListModels | Self::ListProjects | Self::Bots | Self::Computers | Self::Settings
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub action: String,
    pub resource: String,
    pub effect: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Lead {
    pub name: String,
    pub free: bool,
    pub rules: Vec<Rule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bot: Option<Bot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bot {
    pub bot: String,
    pub name: String,
}

impl Lead {
    fn outgoing(&mut self) {
        if self.rules.len() > MAX_RULES {
            self.rules = vec![Rule {
                action: "*".into(),
                resource: "*".into(),
                effect: "ask".into(),
            }];
        }
    }

    fn received(&mut self) -> bool {
        if self.rules.len() > MAX_RULES || self.rules.iter().any(|rule| rule.effect.is_empty()) {
            return false;
        }
        for rule in &mut self.rules {
            rule.action = prefix(&rule.action, 200);
            rule.resource = prefix(&rule.resource, 2000);
        }
        self.name = plain(&self.name, 100);
        if self.name.is_empty() {
            self.name = "another agent".into();
        }
        self.bot = self
            .bot
            .take()
            .filter(|bot| identifier(&bot.bot, "bot_", 1, 60))
            .map(|bot| Bot {
                name: plain(&bot.name, 100),
                ..bot
            });
        true
    }
}

pub fn plain(value: &str, limit: usize) -> String {
    let stripped = value.replace(
        |c: char| {
            matches!(c,
        '\0'..='\u{1f}' | '\u{7f}' | '\u{200e}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        },
        " ",
    );
    prefix(
        &stripped.split_whitespace().collect::<Vec<_>>().join(" "),
        limit,
    )
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub tool: Tool,
    pub args: Map<String, Value>,
    #[serde(rename = "as")]
    pub lead: Lead,
}

impl Request {
    /// The asking computer checked the person and the conversation. The
    /// owner needs neither their words nor the asking agent's permissions.
    pub fn requested_bot(args: Map<String, Value>) -> Self {
        Self {
            tool: Tool::Bots,
            args,
            lead: Lead { name: String::new(), free: false, rules: vec![], bot: None, start: None },
        }
    }

    pub(crate) fn feature(&self) -> &'static str {
        if self.tool == Tool::Bots && self.args.get("do").is_some_and(|v| v == "requested") {
            REQUESTED_BOTS
        } else {
            self.tool.feature()
        }
    }

    /// Classify every tool before admission. A list, status or saved read never
    /// starts a guest or extends its idle time. A move here already names its target.
    pub(crate) fn needs_computer(&self) -> bool {
        let action = self.args.get("do").and_then(Value::as_str);
        match self.tool {
            Tool::ListSessions | Tool::ListModels | Tool::ListProjects | Tool::StopWork => false,
            Tool::Computers => action == Some("move"),
            // Undo's "check" also cancels a creation that hasn't arrived.
            // A "result" lookup after an uncertain delivery is only a read.
            Tool::Bots if action == Some("requested") => matches!(
                self.args.get("action").and_then(Value::as_str),
                Some("make" | "job" | "check" | "remove" | "undo" | "redo")
            ),
            // A look can wait with the owner's held edits, even on Undo.
            Tool::Bots => match action {
                Some("change") => !self.args.contains_key("look"),
                Some("undo") => !self.args.get("was").is_some_and(|was| was.get("look").is_some()),
                Some("make" | "replace" | "delete") => true,
                _ => false,
            },
            Tool::Settings => matches!(action, Some("change" | "apply" | "undo")),
            Tool::StartSession | Tool::StopSession | Tool::CompactSession | Tool::SwitchModel
            | Tool::ResumeSession | Tool::AnswerAsk => true,
        }
    }

    pub(crate) fn waits_for_presence(&self) -> bool {
        matches!(self.tool, Tool::StopSession | Tool::CompactSession | Tool::SwitchModel | Tool::AnswerAsk)
            && !self.unbound_answer()
    }

    /// An id-less answer belongs only to the current live call.
    fn unbound_answer(&self) -> bool {
        self.tool == Tool::AnswerAsk && !self.args.contains_key("ask")
    }

    fn allows(&self) -> bool {
        self.tool == Tool::AnswerAsk
            && self.args.get("decision").and_then(Value::as_str) == Some("allow")
    }

    fn lifetime(&self) -> Millis {
        match self.tool {
            Tool::ListSessions => 900_000,
            Tool::StartSession | Tool::ListModels | Tool::ListProjects | Tool::Bots | Tool::Computers | Tool::Settings => 120_000,
            // (Later than that it would change, or set going, a session its lead has moved on from.)
            Tool::SwitchModel | Tool::ResumeSession => DAY,
            _ if self.allows() => DAY,
            _ => 30 * DAY,
        }
    }

    pub fn session(&self) -> Option<&str> {
        self.args
            .get("session")
            .and_then(Value::as_str)
            .map(str::trim)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MailedCall {
    pub id: Id,
    pub from: String,
    pub made: Millis,
    pub at: Millis,
    #[serde(flatten)]
    pub request: Request,
}

impl MailedCall {
    /// When it was made by this computer's clock: what the other's is ahead by is taken off. (That
    /// one is behind can't be told from a letter that was long on its way.)
    fn made_here(&self, now: Millis) -> Millis {
        self.made.saturating_sub(self.at.saturating_sub(now).max(0))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Pending {
    call: Request,
    from: String,
    to: String,
    peer: String,
    at: Millis,
    #[serde(default)]
    wait: bool,
    #[serde(default)]
    quiet: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    sent_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    abandoned: Option<Millis>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    pub refused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "startedSession")]
    pub started_session: Option<kuvo_engine::StartedSession>,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "answeredSession")]
    pub answered_session: Option<kuvo_engine::StartedSession>,
}

impl Answer {
    pub fn refused(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            refused: true,
            started_session: None,
            answered_session: None,
        }
    }

    /// Keep a machine-readable rows answer within the mail budget without cutting JSON.
    pub fn rows(mut rows: Vec<Value>) -> Self {
        loop {
            let text = json!({"rows":rows}).to_string();
            if text.len() <= 22_000 {
                return Self {
                    text,
                    refused: false,
                    started_session: None,
                    answered_session: None,
                };
            }
            if rows.len() > 1 {
                rows.truncate((rows.len() * 7 / 10).max(1));
            } else if let Some(row) = rows[0].as_object_mut() {
                for field in ["lastReply", "replyBeforeStop"] {
                    row.remove(field);
                }
                for (field, max) in [("title", 100), ("asks", 200)] {
                    if let Some(value) = row.get(field).and_then(Value::as_str) {
                        row.insert(field.into(), Value::String(prefix(value, max)));
                    }
                }
                if json!({"rows":rows}).to_string().len() > 22_000 {
                    rows.clear();
                }
            } else {
                rows.clear();
            }
        }
    }
}

#[derive(Clone, Debug)]
pub enum Admission {
    Ready,
    Reject(String),
    /// Bind even an omitted or abbreviated ID to the ask that was checked. A new ask
    /// arriving between inspection and application must never inherit an answer.
    Ask { id: String, permission: Option<Permission> },
    Refused(Answer),
    Retry(String),
}

/// Computed by the local session owner from the current ask and the complete tool input.
/// Include derived command parts and both spellings of any outside-project paths.
#[derive(Clone, Debug)]
pub struct Permission {
    pub title: String,
    pub ask_first: bool,
    pub checks: Vec<Resource>,
    pub local_rules: Vec<Rule>,
}

#[derive(Clone, Debug)]
pub struct Resource {
    pub action: String,
    pub value: String,
}

impl Permission {
    pub fn refusal(&self, lead: &Lead, made: Millis, now: Millis) -> Option<Answer> {
        if self.ask_first {
            return Some(Answer::refused(format!(
                "You can't allow that: \"{}\" is in Ask First, so the user answers every ask it makes, whatever mode you're in. The user sees the ask on \"{}\" and answers it there. Tell them in a line why it's needed if it matters, and carry on with the rest. You can still deny it.",
                self.title, self.title
            )));
        }
        if now.saturating_sub(made) > DAY {
            return Some(Answer::refused(format!(
                "Your allow for \"{}\" wasn't given: this computer was away for over a day after you gave it, so it's out of date. Look at what it asks now (list_sessions), and answer again if it still should go ahead.",
                self.title
            )));
        }
        if self.checks.is_empty()
            || self.checks.iter().any(|check| {
                let shell = matches!(check.action.as_str(), "shell" | "bash");
                let file = matches!(
                    check.action.as_str(),
                    "external_directory"
                        | "edit"
                        | "write"
                        | "patch"
                        | "multiedit"
                        | "read"
                        | "list"
                        | "glob"
                        | "grep"
                );
                (shell && !lead.free)
                    || (file && check.value.contains('\\'))
                    || !allows(&lead.rules, check)
                    || !allows(&self.local_rules, check)
            })
        {
            return Some(Answer::refused(format!(
                "You can't allow that: you'd have to ask the user about it yourself. The user sees the ask on \"{}\" and answers it there. Tell them in a line why it's needed, and carry on with the rest.",
                self.title
            )));
        }
        None
    }
}

fn allows(rules: &[Rule], check: &Resource) -> bool {
    if let Some(rule) = rules.iter().rev().find(|rule| {
        (rule.action == "*" || rule.action == check.action) && matches(&rule.resource, &check.value)
    }) {
        return rule.effect == "allow";
    }
    match check.action.as_str() {
        "external_directory" | "doom_loop" => false,
        "read" => {
            check.value.ends_with(".env.example")
                || !(matches("*.env", &check.value) || matches("*.env.*", &check.value))
        }
        _ => true,
    }
}

fn matches(pattern: &str, text: &str) -> bool {
    let text: Vec<_> = text.encode_utf16().collect();
    let mut possible = vec![false; text.len() + 1];
    possible[0] = true;
    for token in pattern.encode_utf16() {
        if token == u16::from(b'*') {
            for i in 1..possible.len() {
                possible[i] |= possible[i - 1];
            }
        } else {
            for (i, c) in text.iter().copied().enumerate().rev() {
                // The TypeScript matcher uses a plain dot for '?'.
                let hit = if token == u16::from(b'?') {
                    !matches!(c, 0x000a | 0x000d | 0x2028 | 0x2029)
                } else {
                    token == c
                };
                possible[i + 1] = hit && possible[i];
            }
            possible[0] = false;
        }
    }
    possible.last().copied().unwrap_or_default()
}

pub(crate) fn prefix(value: &str, units: usize) -> String {
    let mut consumed = 0;
    value
        .chars()
        .take_while(|c| {
            consumed += c.len_utf16();
            consumed <= units
        })
        .collect()
}

fn identifier(value: &str, prefix: &str, min: usize, max: usize) -> bool {
    value.strip_prefix(prefix).is_some_and(|suffix| {
        (min..=max).contains(&suffix.len()) && suffix.bytes().all(|c| c.is_ascii_alphanumeric())
    })
}

pub(crate) fn session(id: &str) -> bool {
    identifier(id, "ses_", 1, 60)
}

fn call_id(id: &str) -> bool {
    id.strip_prefix("cal_").is_some_and(|s| {
        (16..=40).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    Unknown,
    Local,
    Frozen,
    Peer(ComputerKey),
}

/// Engine/session boundary (3.2). Inspection checks the session's ancestry, resolves its current
/// ask, and returns the derived policy checks. The open-work switch also belongs to inspection.
/// A call is claimed on disk before `apply`, which gets the same call again only for what goes on
/// from where it was cut short. An error from it says that nothing was done yet, or that it can go
/// on. Queue delivery uses the stable answer ID and follows the lead's current home when it has
/// moved (2.4).
pub trait RemoteWork: Send + Sync + 'static {
    fn inspect<'a>(
        &'a self,
        sender: ComputerKey,
        call: &'a MailedCall,
    ) -> WorkFuture<'a, Admission>;
    fn apply<'a>(&'a self, sender: ComputerKey, call: &'a MailedCall) -> WorkFuture<'a, Answer>;
    fn deliver<'a>(
        &'a self,
        id: &'a Id,
        session: &'a str,
        answer: &'a Answer,
    ) -> WorkFuture<'a, ()>;
}

pub type WorkFuture<'a, T> = Pin<Box<dyn Future<Output = io::Result<T>> + Send + 'a>>;

/// What a call came to, until the computer that asked has it.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Completed {
    at: Millis,
    sender: ComputerKey,
    lead: String,
    tool: Tool,
    session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<Answer>,
}

impl Completed {
    fn expires(&self) -> Millis {
        self.at.saturating_add(if self.tool.is_list() { ANSWER_LIFE } else { 30 * DAY })
    }
}

/// Who a call or an answer is from and for: the same ID from another isn't the same.
fn between(key: &ComputerKey, lead: &str) -> String {
    format!("{} {lead}", encode(key))
}

pub struct Calls {
    run: PathBuf,
    tries: BTreeMap<String, (Millis, Millis)>, // sent at, retry interval
    /// The answers the computers that asked don't have yet: when each was last sent, and when it
    /// no longer is.
    answers_sent: BTreeMap<String, (Millis, Millis)>,
    heard: BTreeMap<ComputerKey, Millis>,
    messages: Arc<Messages>,
    /// Whether the answers an earlier run left are in `answers_sent`.
    recovered: bool,
}

impl Calls {
    /// `run` is the home's. The resident owns one writer for call records. Letter delivery skips
    /// call records.
    pub fn open(run: &Path) -> Self {
        Self {
            run: run.into(),
            tries: BTreeMap::new(),
            answers_sent: BTreeMap::new(),
            heard: BTreeMap::new(),
            messages: Messages::of(run.parent().unwrap_or(run)),
            recovered: false,
        }
    }

    fn outgoing(&self, id: &Id) -> PathBuf {
        self.run
            .join("outbox/sending")
            .join(format!("{}.json", id.as_str()))
    }

    pub fn enqueue(
        &mut self,
        peer: ComputerKey,
        from: String,
        mut call: Request,
        wait: bool,
        quiet: bool,
        now: Millis,
    ) -> io::Result<Id> {
        if !session(&from) || (!wait && call.tool.waits()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid remote call",
            ));
        }
        call.lead.outgoing();
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|err| io::Error::other(err.to_string()))?;
        let id = Id::try_from(format!("cal_{}", encode(&random))).map_err(io::Error::other)?;
        let queued = Pending {
            call,
            from,
            to: String::new(),
            peer: encode(&peer),
            at: now,
            wait,
            quiet,
            sent_to: None,
            abandoned: None,
        };
        kept::write_durable(&self.outgoing(&id), &queued)?;
        if queued.call.unbound_answer() {
            // The first send belongs to this process. A restart can't resume it.
            self.tries.insert(id.as_str().into(), (now, 0));
        }
        Ok(id)
    }

    pub fn sent(&self, id: &Id) -> bool {
        kept::read::<Pending>(&self.outgoing(id)).is_some_and(|call| call.sent_to.is_some())
    }

    pub fn heard(&mut self, key: ComputerKey, now: Millis) {
        self.heard.insert(key, now);
    }

    fn pending(&self) -> io::Result<Vec<(Id, Pending)>> {
        let dir = self.run.join("outbox/sending");
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(error),
        };
        let mut list = vec![];
        for entry in entries {
            let file = entry?.path();
            let Some(id) = file
                .file_stem()
                .and_then(|name| name.to_str())
                .filter(|id| call_id(id))
            else {
                continue;
            };
            if file.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            if let Some(call) = kept::read::<Pending>(&file) {
                list.push((Id::try_from(id.to_owned()).map_err(io::Error::other)?, call));
            }
        }
        list.sort_by(|(id, a), (other, b)| a.at.cmp(&b.at).then(id.as_str().cmp(other.as_str())));
        Ok(list)
    }

    pub(crate) fn cancel_wait(&mut self, id: &Id, keep: bool, now: Millis) -> io::Result<()> {
        let path = self.outgoing(id);
        if let Some(mut call) = kept::read::<Pending>(&path) {
            if !keep && call.sent_to.is_none() {
                return self.remove(id);
            }
            call.wait = false;
            call.abandoned = (!keep).then_some(now);
            kept::write_durable(&path, &call)?;
        }
        Ok(())
    }

    fn remove(&mut self, id: &Id) -> io::Result<()> {
        match std::fs::remove_file(self.outgoing(id)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        self.tries.remove(id.as_str());
        Ok(())
    }

    /// Start with the oldest call for an away computer, even where it is still waiting to retry.
    /// A mail is returned only after its destination has been durably recorded.
    pub fn round(
        &mut self,
        now: Millis,
        online: bool,
        peer_state: impl Fn(ComputerKey) -> PeerState,
        home: impl Fn(&str) -> Home,
    ) -> io::Result<(Vec<Outgoing>, Option<Millis>)> {
        let mut away = std::collections::BTreeSet::new();
        let mut work = vec![];
        let mut next = None;
        for (id, mut call) in self.pending()? {
            let Some(key) = decode_exact::<32>(&call.peer) else {
                continue;
            };
            let state = peer_state(key);
            if let Some(abandoned) = call.abandoned {
                let life = if call.call.tool.is_list() {
                    ANSWER_LIFE
                } else {
                    30 * DAY
                };
                if now.saturating_sub(abandoned) > life || state == PeerState::Removed {
                    self.remove(&id)?;
                } else {
                    earlier(&mut next, abandoned.saturating_add(life).saturating_add(1));
                }
                continue;
            }
            let moved = matches!(home(&call.from), Home::Peer(_));
            let reason = if now.saturating_sub(call.at) > call.call.lifetime() {
                Some(FailureReason::Expired {
                    allow: call.call.allows(),
                })
            } else if moved {
                Some(FailureReason::Moved)
            } else if state == PeerState::Removed {
                self.remove(&id)?;
                continue;
            } else {
                None
            };
            if let Some(reason) = reason {
                if call.quiet && !call.wait {
                    self.remove(&id)?;
                } else {
                    work.push(Outgoing::Failed(Failure::new(id, key, call, reason)));
                }
                continue;
            }
            // The live-only rule governs sending. An expired or moved call
            // still owes its caller the failure above, even after a restart.
            if call.call.unbound_answer() {
                if !self.tries.contains_key(id.as_str()) || !online || state != PeerState::Online {
                    self.remove(&id)?;
                    continue;
                }
                // Never replay it on reconnect. A reply to the first send can
                // still arrive and satisfy its waiter.
                if call.sent_to.is_some() {
                    continue;
                }
            }
            earlier(&mut next, call.at.saturating_add(call.call.lifetime()).saturating_add(1));
            if matches!(state, PeerState::Unknown | PeerState::Held)
                || (state == PeerState::Away && !away.insert(key))
                || !online
            {
                continue;
            }
            if let Some(&(at, interval)) = self.tries.get(id.as_str())
                && now.saturating_sub(at) < interval
                && self.heard.get(&key).is_none_or(|heard| *heard <= at)
            {
                earlier(&mut next, at.saturating_add(interval));
                continue;
            }
            let envelope = packet(json!({"at":now, "call":MailedCall {
                id: id.clone(), from: call.from.clone(), made: call.at, at: now, request:call.call.clone(),
            }}));
            if envelope.encode().len() > MAX_PLAINTEXT {
                if call.quiet && !call.wait {
                    self.remove(&id)?;
                } else {
                    work.push(Outgoing::Failed(Failure::new(
                        id,
                        key,
                        call,
                        FailureReason::TooLong,
                    )));
                }
                continue;
            }
            if call.sent_to.as_deref() != Some(&call.peer) {
                let path = self.outgoing(&id);
                let Some(mut current) = kept::read::<Pending>(&path) else {
                    continue;
                };
                current.sent_to = Some(std::mem::take(&mut call.peer));
                kept::write_durable(&path, &current)?;
            }
            self.tries.insert(id.as_str().into(), (now, RETRY));
            work.push(Outgoing::Mail { key, envelope });
            earlier(&mut next, now.saturating_add(RETRY));
        }
        Ok((work, next))
    }

    pub fn finish(&mut self, id: &Id) -> io::Result<()> {
        self.remove(id)
    }

    pub fn receipt(
        &mut self,
        key: ComputerKey,
        receipt: &Delivered,
    ) -> io::Result<Option<Outgoing>> {
        let Some(call) = kept::read::<Pending>(&self.outgoing(&receipt.id)) else {
            return Ok(None);
        };
        if call.sent_to.as_deref() != Some(&encode(&key)) {
            return Ok(None);
        }
        if receipt.retry == Some(true) {
            if !receipt.ok && call.wait && call.call.tool == Tool::StartSession
                && let Some((_, interval)) = self.tries.get_mut(receipt.id.as_str())
            {
                *interval = RETRY_START;
            }
            return Ok(None);
        }
        if receipt.ok && call.call.tool != Tool::StopWork {
            return Ok(None);
        }
        if receipt.ok
            || (!call.wait && (call.quiet || call.call.tool.waits() || call.abandoned.is_some()))
        {
            self.remove(&receipt.id)?;
            return Ok(None);
        }
        let why = receipt
            .why
            .as_deref()
            .filter(|why| !why.is_empty())
            .map_or_else(
                || "It couldn't be done there.".into(),
                |why| prefix(why, 500),
            );
        Ok(Some(Outgoing::Failed(Failure::new(
            receipt.id.clone(),
            key,
            call,
            FailureReason::Refused(why),
        ))))
    }

    /// A call from another computer, looked at: answered at once, or to be done (`Taken::run`) and
    /// then kept (`done`). Doing it can take as long as a new checkout does, so nothing else
    /// waits for it here.
    pub async fn take(
        &self,
        key: ComputerKey,
        given: Value,
        now: Millis,
        here: &str,
        home: impl Fn(&str) -> Home,
    ) -> Received {
        let Some(id) = given
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| call_id(id))
            .and_then(|id| Id::try_from(id.to_owned()).ok())
        else {
            return Received::Answered(vec![]);
        };
        let no = |why: &str, retry| Received::Answered(vec![receipt(&id, Some((why, retry)), now)]);
        if given
            .get("at")
            .and_then(Value::as_i64)
            .is_none_or(|at| now.abs_diff(at) > DAY as u64)
        {
            return no("It's too old to deliver.", true);
        }
        if given
            .get("tool")
            .and_then(|tool| serde_json::from_value::<Tool>(tool.clone()).ok())
            .is_none()
        {
            return no(
                "That isn't something another computer can do here.",
                false,
            );
        }
        let Ok(mut call) = serde_json::from_value::<MailedCall>(given) else {
            return no("That isn't a call.", false);
        };
        if !session(&call.from) || !call.request.lead.received() {
            return no("That isn't a call.", false);
        }
        let asked = id.as_str().to_owned();
        let begun = match self.messages.read(move |db| done::find(db, CALL, &asked)).await {
            Ok(prior) => prior,
            Err(error) => return no(&not_kept(&error), true),
        };
        if let Some(prior) = &begun {
            if prior.digest.as_ref().is_some_and(|digest| *digest != between(&key, &call.from)) {
                return no(
                    "This call id already belongs to another conversation.",
                    false,
                );
            }
            if prior.at.is_some() {
                let came = prior.answer.clone().and_then(|answer| serde_json::from_value::<Completed>(answer).ok());
                return Received::Answered(reply(&id, came.as_ref(), here, now));
            }
        }
        match home(&call.from) {
            Home::Local => {
                return no(
                    "That conversation is on this computer: another can't speak for it.",
                    false,
                );
            }
            Home::Frozen => {
                return no(
                    "That conversation is moving between computers: it comes again once it's there.",
                    true,
                );
            }
            Home::Peer(peer) if peer != key => {
                return no(
                    "That conversation lives on another computer, as this one knows it: it comes again.",
                    true,
                );
            }
            _ => {}
        }
        if call.request.tool != Tool::ListSessions && let Some(why) = age::refusal(call.made_here(now), now) {
            return no(why, false);
        }
        if matches!(call.request.tool, Tool::StartSession | Tool::Bots | Tool::Computers | Tool::Settings) && now.abs_diff(call.made) > DAY as u64 {
            return no("It's too old to start now.", false);
        }
        if matches!(
            call.request.tool,
            Tool::StopSession | Tool::CompactSession | Tool::SwitchModel | Tool::ResumeSession | Tool::AnswerAsk
        ) {
            let Some(target) = call.request.session().filter(|target| session(target)) else {
                return no("Say which session.", false);
            };
            if home(target) == Home::Frozen {
                return no(
                    "It's moving between computers: it comes again once it's there.",
                    true,
                );
            }
        }
        Received::Do(Taken { id, key, call, now, begun: begun.is_some(), messages: self.messages.clone() })
    }

    /// What a call that was taken came to: kept, with the mail that says it.
    pub async fn done(
        &mut self,
        taken: Taken,
        came: Came,
        now: Millis,
        here: &str,
        home: impl Fn(&str) -> Home,
    ) -> io::Result<Vec<Envelope>> {
        let Taken { id, key, call, .. } = taken;
        // (A rented computer stays up until the answer is kept.)
        let Came { answer, _permit } = came;
        let answer = match answer {
            Ok(answer) => answer,
            Err(NotDone { why, retry }) => return Ok(vec![receipt(&id, Some((&prefix(&why, 500), retry)), now)]),
        };
        if home(&call.from) == Home::Unknown {
            note_homes(&self.run, key, now, std::iter::once(call.from.as_str()))?;
        }
        let done = Completed {
            at: now,
            sender: key,
            lead: call.from,
            tool: call.request.tool,
            session: call.request.session().map(str::to_owned),
            answer: (call.request.tool != Tool::StopWork).then_some(answer),
        };
        let (kept, digest, answer) = (id.as_str().to_owned(), between(&key, &done.lead), serde_json::to_value(&done)?);
        let waits = done.answer.is_some();
        self.messages.change(move |db| {
            done::answer(db, CALL, &kept, Some(&digest), &answer, now, Made::Lately)?;
            if waits { Ok(()) } else { done::let_answer_go(db, CALL, &kept) }
        }).await?;
        if waits {
            self.answers_sent.insert(id.as_str().into(), (now, done.expires()));
        }
        Ok(reply(&id, Some(&done), here, now))
    }

    pub(crate) async fn answer_receipt(
        &mut self,
        key: ComputerKey,
        receipt: &Delivered,
    ) -> io::Result<()> {
        if !receipt.ok && receipt.retry == Some(true) {
            return Ok(());
        }
        let Some(id) = receipt
            .id
            .as_str()
            .strip_suffix("-a")
            .filter(|id| call_id(id))
            .map(str::to_owned)
        else {
            return Ok(());
        };
        let from = format!("{} ", encode(&key));
        let kept = id.clone();
        let theirs = self.messages.change(move |db| {
            let theirs = done::find(db, CALL, &kept)?.is_some_and(|row| row.digest.is_some_and(|who| who.starts_with(&from)));
            if theirs { done::let_answer_go(db, CALL, &kept)?; }
            Ok(theirs)
        }).await?;
        if theirs {
            self.answers_sent.remove(&id);
        }
        Ok(())
    }

    /// The answers an earlier run left to send, and none that nobody waits for any more.
    async fn recover_answers(&mut self, now: Millis) -> io::Result<()> {
        let left = self.messages.change(move |db| {
            let mut left = Vec::new();
            for (id, answer) in done::answers(db, CALL)? {
                match serde_json::from_value::<Completed>(answer) {
                    Ok(done) if done.expires() >= now => left.push((id, (now.saturating_sub(RETRY), done.expires()))),
                    _ => done::let_answer_go(db, CALL, &id)?,
                }
            }
            Ok(left)
        }).await?;
        for (id, sent) in left {
            self.answers_sent.entry(id).or_insert(sent);
        }
        self.recovered = true;
        Ok(())
    }

    pub(crate) async fn retry_answers(
        &mut self,
        now: Millis,
        online: bool,
        here: &str,
    ) -> io::Result<MailRound> {
        if !self.recovered || self.answers_sent.values().any(|(_, expires)| *expires < now) {
            self.answers_sent.retain(|_, (_, expires)| *expires >= now);
            self.recover_answers(now).await?;
        }
        let mut messages = vec![];
        let mut next = None;
        if online {
            let due: Vec<_> = self
                .answers_sent
                .iter()
                .filter(|(_, (sent, _))| now.saturating_sub(*sent) >= RETRY)
                .map(|(id, _)| id.clone())
                .collect();
            for id in due {
                let kept = id.clone();
                let done = self.messages.read(move |db| done::find(db, CALL, &kept)).await?
                    .and_then(|row| serde_json::from_value::<Completed>(row.answer?).ok());
                let letter = done.as_ref().and_then(|done| {
                    let id = Id::try_from(id.clone()).ok()?;
                    Some((done.sender, answer_letter(&id, done, here, now)?))
                });
                if let Some(letter) = letter {
                    messages.push(letter);
                    self.answers_sent.entry(id).and_modify(|(sent, _)| *sent = now);
                } else {
                    self.answers_sent.remove(&id);
                }
            }
            for (sent, _) in self.answers_sent.values() {
                earlier(&mut next, sent.saturating_add(RETRY));
            }
        }
        for (_, expires) in self.answers_sent.values() {
            earlier(&mut next, expires.saturating_add(1));
        }
        Ok((messages, next))
    }

    /// The call made here that `mail` answers; none for any other letter. Such an answer is only
    /// `remote_work`'s: it goes to the tool that waits for it, or its conversation is told. An error
    /// where that isn't known yet.
    pub(crate) async fn asked(&self, key: ComputerKey, mail: &IncomingLetter) -> io::Result<Option<Asked>> {
        let Some(call) = mail.letter.answers.as_ref().filter(|call| call_id(call.as_str())) else { return Ok(None) };
        if mail.id.as_str() != format!("{}-a", call.as_str()) {
            return Ok(None);
        }
        // (In this order: an answer is noted before its call goes.)
        let queued = kept::read::<Pending>(&self.outgoing(call));
        let answered = call.as_str().to_owned();
        if let Some(prior) = self.messages.read(move |db| done::find(db, ANSWERED, &answered)).await? {
            return Ok((prior.digest == Some(between(&key, &mail.letter.to))).then_some(Asked::Answered));
        }
        Ok(queued
            .filter(|queued| {
                queued.sent_to.as_deref() == Some(&encode(&key))
                    && queued.from == mail.letter.to
                    && queued.call.tool != Tool::StopWork
                    && mail.letter.read.is_some() == queued.call.tool.is_list()
            })
            .map(|queued| Asked::Waits(Box::new(queued))))
    }

    pub(crate) async fn answer(
        &self,
        key: ComputerKey,
        mail: IncomingLetter,
        now: Millis,
    ) -> io::Result<Option<ReceivedAnswer>> {
        let asked = self.asked(key, &mail).await?;
        Ok(asked.and_then(|asked| Self::answered(key, asked, mail, now)))
    }

    fn answered(key: ComputerKey, asked: Asked, mail: IncomingLetter, now: Millis) -> Option<ReceivedAnswer> {
        let ack = |message| ReceivedAnswer::Ack(receipt(&mail.id, message, now));
        let queued = match asked {
            Asked::Answered => return Some(ack(None)),
            Asked::Waits(queued) => queued,
        };
        let call = mail.letter.answers.as_ref()?;
        if mail.refusal(now.max(0) as u64).is_some() {
            return Some(ack(Some(("That isn't a current call answer.", true))));
        }
        Some(ReceivedAnswer::New {
            call: call.clone(),
            letter: mail.id,
            lead: mail.letter.to,
            words: mail
                .letter
                .note
                .as_ref()
                .and_then(|note| note.get("words"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            answer: Answer {
                text: mail.letter.text,
                refused: mail.letter.refused,
                started_session: (queued.call.tool == Tool::StartSession && !mail.letter.refused)
                    .then(|| mail.letter.other.get("startedSession"))
                    .flatten()
                    .and_then(|value| serde_json::from_value::<kuvo_engine::StartedSession>(value.clone()).ok())
                    .filter(|started| session(&started.session) && started.computer.id == encode(&key)),
                answered_session: (queued.call.tool == Tool::AnswerAsk && !mail.letter.refused)
                    .then(|| mail.letter.other.get("answeredSession")).flatten()
                    .and_then(|value| serde_json::from_value::<kuvo_engine::StartedSession>(value.clone()).ok())
                    .filter(|answered| session(&answered.session)
                        && queued.call.session() == Some(answered.session.as_str())
                        && answered.computer.id == encode(&key)),
            },
            note: !queued.call.tool.is_list(),
        })
    }

    pub(crate) async fn accept_answer(&mut self, key: ComputerKey, call: &Id, lead: &str) -> io::Result<()> {
        let (id, digest) = (call.as_str().to_owned(), between(&key, lead));
        self.messages.change(move |db| done::claim(db, ANSWERED, &id, Some(&digest), Made::Lately).map(drop)).await?;
        self.remove(call)
    }
}

/// Why something wasn't begun: what this computer notes first couldn't be saved.
fn not_kept(error: &io::Error) -> String {
    format!("Nothing was done there: {}", done::not_begun(error))
}

fn earlier(next: &mut Option<Millis>, at: Millis) {
    *next = Some(next.map_or(at, |before| before.min(at)));
}

/// Where a call made here stands (`Calls::asked`).
pub(crate) enum Asked {
    Waits(Box<Pending>),
    Answered,
}

/// What `Calls::take` makes of a call.
pub enum Received {
    Answered(Vec<Envelope>),
    Do(Taken),
}

/// A call from another computer that may be done here.
#[derive(Clone)]
pub struct Taken {
    pub id: Id,
    pub key: ComputerKey,
    call: MailedCall,
    now: Millis,
    /// Claimed already: it was cut short.
    begun: bool,
    messages: Arc<Messages>,
}

/// What came of doing a call, for `Calls::done`.
pub struct Came {
    answer: Result<Answer, NotDone>,
    _permit: Option<kuvo_os::rental::Permit>,
}

/// Why a call wasn't done, and whether it may come again.
struct NotDone {
    why: String,
    retry: bool,
}

impl Taken {
    /// Whether it only reads, so it needn't wait for what the same computer asked before.
    pub fn reads(&self) -> bool {
        self.call.request.tool.reads()
    }

    pub async fn run(&self, work: &dyn RemoteWork) -> Came {
        // The guest can start draining just as the caller sends its request.
        let _permit = if self.call.request.needs_computer() {
            match kuvo_os::rental::try_start() {
                Ok(permit) => permit,
                Err(_) => {
                    let why = "The rented computer cannot take work right now.".into();
                    return Came { answer: Err(NotDone { why, retry: true }), _permit: None };
                }
            }
        } else { None };
        Came { answer: self.apply(work).await, _permit }
    }

    async fn apply(&self, work: &dyn RemoteWork) -> Result<Answer, NotDone> {
        let again = |why: String| NotDone { why, retry: true };
        let call = &self.call;
        let temporary = |error| again(format!("It couldn't be done now: {error}"));
        let tool = call.request.tool;
        if self.begun && !tool.goes_on() {
            return Ok(Answer::refused(CUT_SHORT));
        }
        let mut resolved;
        let mut call = call;
        match work.inspect(self.key, call).await.map_err(temporary)? {
            Admission::Reject(why) => return Err(NotDone { why, retry: false }),
            Admission::Retry(why) => return Err(again(why)),
            Admission::Refused(answer) => return Ok(answer),
            Admission::Ask { id, permission } => {
                if call.request.allows() {
                    let Some(check) = permission else {
                        return Ok(Answer::refused("That isn't a permission."));
                    };
                    if let Some(answer) = check.refusal(&call.request.lead, call.made, self.now) {
                        return Ok(answer);
                    }
                }
                resolved = call.clone();
                resolved.request.args.insert("ask".into(), Value::String(id));
                call = &resolved;
            }
            Admission::Ready if call.request.allows() => {
                return Ok(Answer::refused(
                    "You can't allow that: the current ask couldn't be checked.",
                ));
            }
            _ => {}
        }
        if !tool.reads() && !self.claim().await? {
            return Ok(Answer::refused(CUT_SHORT));
        }
        #[cfg(debug_assertions)]
        if !tool.reads() { kuvo_store::test_stop::at("call-claimed"); }
        let came = work.apply(self.key, call).await;
        #[cfg(debug_assertions)]
        if !tool.reads() { kuvo_store::test_stop::at("call-done"); }
        if came.is_err() && !tool.reads() && !tool.goes_on() {
            // (It didn't begin. Were this not saved either, it's only refused when it comes again.)
            let id = self.id.as_str().to_owned();
            let _ = self.messages.change(move |db| done::forget(db, CALL, &id)).await;
        }
        came.map_err(temporary)
    }

    /// On disk before anything is done. False: it may have been done already.
    async fn claim(&self) -> Result<bool, NotDone> {
        let (id, digest, made) = (self.id.as_str().to_owned(), between(&self.key, &self.call.from), self.call.made_here(self.now));
        let (tool, now) = (self.call.request.tool, self.now);
        self.messages.change(move |db| Ok(match done::claim(db, CALL, &id, Some(&digest), Made::Lately)? {
            // (It may have been done, and its row be lost.)
            Claim::New => matches!(tool, Tool::StopSession | Tool::StopWork) || !done::lost(db, made, now)?,
            Claim::Known(row) => tool.goes_on() && row.at.is_none(),
            // (Its age was asked as it came in: `take`.)
            Claim::Other | Claim::Refused(_) => false,
        })).await.map_err(|error| NotDone {
            why: not_kept(&error),
            // (A full disk can stay full for long: the one who asked hears of it now.)
            retry: error.kind() == io::ErrorKind::WouldBlock,
        })
    }
}

const CUT_SHORT: &str = "Kuvo can't tell there whether this was already done: it stopped in the middle of it, or its record of it was lost. Check how things stand there before you ask again.";

pub(crate) enum ReceivedAnswer {
    Ack(Envelope),
    New {
        call: Id,
        letter: Id,
        lead: String,
        answer: Answer,
        note: bool,
        words: Option<String>,
    },
}

pub enum Outgoing {
    Mail {
        key: ComputerKey,
        envelope: Envelope,
    },
    Failed(Failure),
}

pub struct Failure {
    pub id: Id,
    pub key: ComputerKey,
    pub lead: String,
    tool: Tool,
    target: String,
    reason: FailureReason,
    notify: bool,
}

enum FailureReason {
    Expired { allow: bool },
    Moved,
    Refused(String),
    TooLong,
}

impl Failure {
    fn new(id: Id, key: ComputerKey, call: Pending, reason: FailureReason) -> Self {
        Self {
            id,
            key,
            lead: call.from,
            tool: call.call.tool,
            target: call.call.session().unwrap_or_default().into(),
            reason,
            notify: !call.quiet && !call.call.tool.waits(),
        }
    }

    pub(crate) fn notifies(&self) -> bool {
        self.notify
    }

    pub fn why(&self) -> &str {
        match &self.reason {
            FailureReason::Expired { .. } => "that computer wasn't back in time.",
            FailureReason::Moved => {
                "you moved to another computer before it could go. Ask again from there."
            }
            FailureReason::Refused(why) => why,
            FailureReason::TooLong => "It's too long to send.",
        }
    }

    pub(crate) fn queued_words(&self, computer: &str) -> String {
        let tool = self.tool.name();
        let session = &self.target;
        let why = self.why();
        match self.reason {
            FailureReason::Expired { allow } => {
                let further = if allow {
                    " An allow waits a day at most, as what it was for may have changed. Look at what it asks with list_sessions once it's back."
                } else {
                    ""
                };
                format!(
                    "[Not done] Your {tool} for {session} on {computer} wasn't done: {why}{further}"
                )
            }
            FailureReason::Moved => {
                format!("[Not done] Your {tool} for {session} wasn't done: {why}")
            }
            FailureReason::Refused(_) | FailureReason::TooLong => {
                format!("[Not done] Your {tool} for {session} on {computer}: {why}")
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerState {
    Online,
    Away,
    /// Known peer on a release handoff: do not send even an away probe.
    Held,
    Unknown,
    Removed,
}

fn packet(value: Value) -> Envelope {
    Envelope(value.as_object().expect("call mail object").clone())
}

pub(crate) fn receipt(id: &Id, refused: Option<(&str, bool)>, now: Millis) -> Envelope {
    let (why, retry) = refused.unzip();
    Delivered {
        id: id.clone(),
        ok: why.is_none(),
        why: why.map(str::to_owned),
        retry: retry.filter(|retry| *retry),
        answer: None,
        lives: None,
    }
    .envelope(now.max(0) as u64)
}

fn reply(id: &Id, done: Option<&Completed>, here: &str, now: Millis) -> Vec<Envelope> {
    let mut messages = vec![];
    if let Some(letter) = done.and_then(|done| answer_letter(id, done, here, now)) {
        messages.push(letter);
    }
    messages.push(receipt(id, None, now));
    messages
}

fn answer_letter(id: &Id, done: &Completed, here: &str, now: Millis) -> Option<Envelope> {
    let answer = done.answer.as_ref()?;
    let here = plain(here, 100);
    let mut letter = json!({
        "id":format!("{}-a", id.as_str()), "to":done.lead, "answers":id,
        "at":now, "text":answer.text, "refused":answer.refused,
    });
    if let Some(started) = &answer.started_session {
        letter["startedSession"] = json!(started);
    }
    if let Some(answered) = &answer.answered_session {
        letter["answeredSession"] = json!(answered);
    }
    if done.tool.is_list() {
        letter["read"] = json!({});
        if packet(json!({"letter":letter, "at":now})).encode().len() > MAX_PLAINTEXT {
            letter["text"] = json!(r#"{"rows":[]}"#);
        }
    } else {
        let words = prefix(&answer.text, 4000);
        letter["text"] = json!(format!("[On {here}] {words}"));
        letter["note"] = json!({
            "from":here, "words":words,
            "line":prefix(&answer.text, 300), "delivery":"queue",
        });
        if let Some(session) = &done.session {
            letter["note"]["about"] = json!([session]);
        }
        letter["made"] = done.at.into();
    }
    if (letter.get("startedSession").is_some() || letter.get("answeredSession").is_some())
        && packet(json!({"letter":letter, "at":now})).encode().len() > MAX_PLAINTEXT
    {
        // An exceptionally long title must not stop the existing tool answer reaching its lead.
        // (Long answers leave its name.)
        if let Some(answered) = letter.get_mut("answeredSession").and_then(Value::as_object_mut) { answered.remove("answer"); }
    }
    if (letter.get("startedSession").is_some() || letter.get("answeredSession").is_some())
        && packet(json!({"letter":letter, "at":now})).encode().len() > MAX_PLAINTEXT
    {
        if let Some(fields) = letter.as_object_mut() { fields.remove("startedSession"); fields.remove("answeredSession"); }
    }
    Some(packet(json!({"letter":letter, "at":now})))
}

#[derive(Serialize, Deserialize)]
struct KeptHome {
    key: String,
    at: Millis,
}

pub fn known_home(run: &Path, session: &str) -> Option<ComputerKey> {
    let homes = kept::read::<BTreeMap<String, KeptHome>>(&run.join("work/homes.json"))?;
    decode_exact(&homes.get(session)?.key)
}

pub fn note_homes<'a>(
    run: &Path,
    key: ComputerKey,
    at: Millis,
    sessions: impl Iterator<Item = &'a str>,
) -> io::Result<()> {
    let path = run.join("work/homes.json");
    let mut homes = kept::read::<BTreeMap<String, KeptHome>>(&path).unwrap_or_default();
    let key = encode(&key);
    let mut changed = false;
    for session in sessions {
        if homes
            .get(session)
            .is_none_or(|home| home.at <= at && home.key != key)
        {
            homes.insert(
                session.to_owned(),
                KeptHome {
                    key: key.clone(),
                    at,
                },
            );
            changed = true;
        }
    }
    if changed {
        kept::write(&path, &homes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_look_mail_cost() {
        let now = 1_798_462_100_123;
        let id = Id::try_from("cal_8vfUuyjm2LqdjuY2a70lSA".to_owned()).unwrap();
        let from = "ses_53b19f3c00004bQCi7uRG2eC8Z";
        let mut bots: Vec<_> = (0..5000).map(|i| json!({"id":format!("bot_{i:010}")})).collect();
        bots[2356] = json!({"id":"bot_z5f8m2gak7","name":"Scout",
            "look":{"color":"graphite","paint":"graphite","shape":"gem","face":"wink","material":"flat"},
            "history":(0..10000).map(|i| format!("Earlier message {i}")).collect::<Vec<_>>()});
        let row = &bots[2356];
        let mut look = row["look"].clone();
        look["paint"] = json!("white");
        let args = json!({"do":"change","bot":row["id"],"asks":true,"look":{"color":"graphite","paint":"white"}});
        let mut request = Request::requested_bot(args.as_object().unwrap().clone());
        request.lead.name = "Studio".into();
        request.lead.free = true;
        assert!(!request.needs_computer());
        let call = MailedCall { id:id.clone(), from:from.into(), made:now, at:now, request };
        let result = json!({"name":row["name"], "was":{"look":row["look"]}, "now":{"look":look},
            "changes":[{"key":"look","title":"Look","style":"line","was":"graphite, gem, wink, flat","now":"white, gem, wink, flat"}],
            "stopped":null,"asks":null});
        let completed = Completed {
            at: now, sender:[3; 32], lead:from.into(), tool:Tool::Bots, session:None,
            answer:Some(Answer {text:result.to_string(), refused:false, started_session:None, answered_session:None}),
        };
        let mut mail = vec![packet(json!({"at":now,"call":call}))];
        mail.extend(reply(&id, Some(&completed), "Lab", now));
        mail.push(receipt(&Id::try_from(format!("{}-a", id.as_str())).unwrap(), None, now));
        assert_eq!(mail.iter().map(|e| e.encode().len()).collect::<Vec<_>>(), [323, 659, 96, 98]);
        look["agentBase"] = json!([row["look"]]);
        let held = packet(json!({"at":now,"scopedBotEdit":{"id":"bte_8vfUuyjm2LqdjuY2a70lSA","bot":row["id"],
            "ages":{"look":30000},"at":now-30000,"change":{"look":look},
            "scope":{"setup":"01a2c84c-511b-7c91-a7ce-3b9cb414724e","submitter":{"kind":"computer"}}}}));
        assert_eq!(held.encode().len(), 444);
    }

    #[test]
    fn only_an_immediate_operation_needs_a_start() {
        use Tool::*;
        for (tool, action, wakes) in [
            (ListSessions, "", false), (ListProjects, "", false), (ListModels, "", false),
            (Bots, "read", false), (Settings, "read", false), (Computers, "stands", false), (Computers, "place", false),
            (StartSession, "", true), (ResumeSession, "", true), (Computers, "move", true),
            (Bots, "delete", true), (Settings, "apply", true),
        ] {
            let request = Request {
                tool, args: Map::from_iter([("do".into(), json!(action))]),
                lead: Lead { name: "Lee".into(), free: false, rules: vec![], bot: None, start: None },
            };
            assert_eq!(request.needs_computer(), wakes, "{tool:?} {action}");
        }
    }

    #[test]
    fn a_requested_bot_needs_its_owner_except_for_receipt_lookups() {
        for action in ["make", "job", "check", "remove", "undo", "redo", "result", "unknown"] {
            let request = Request::requested_bot(Map::from_iter([
                ("do".into(), json!("requested")), ("action".into(), json!(action)),
            ]));
            assert_eq!(request.needs_computer(), !matches!(action, "result" | "unknown"), "{action}");
            assert_eq!(request.feature(), REQUESTED_BOTS);
        }
    }

    #[test]
    fn requested_bot_mail_cost() {
        let now = 1_798_462_100_123;
        let id = Id::try_from("cal_8vfUuyjm2LqdjuY2a70lSA".to_owned()).unwrap();
        let answer = Id::try_from(format!("{}-a", id.as_str())).unwrap();
        let from = "ses_53b19f3c00004bQCi7uRG2eC8Z";
        let request = "01a2c84c-511b-7c91-a7ce-3b9cb414724e";
        let job = "Check the release board every weekday. Compare open items with the milestone and flag any blocker that could delay the next release. Tell me who owns it and link to the issue. Leave the board and the project files as they are.";
        let mut bots: Vec<_> = (0..5000).map(|i| json!({"id":format!("bot_{i:010}"),"name":format!("Bot {i}")})).collect();
        bots[2356] = json!({"id":"bot_z5f8m2gak7","name":"Scout","job":job,
            "history":(0..10000).map(|i| format!("Earlier message {i}")).collect::<Vec<_>>()});
        let row = &bots[2356];
        for (action, want) in [("make", [735, 336, 96, 98]), ("job", [574, 264, 96, 98])] {
            let mut result = json!({"bot":row["id"],"name":row["name"]});
            let input = if action == "make" {
                result["look"] = json!({"color":"mint","shape":"pebble","face":"curious"});
                json!({"id":row["id"],"name":row["name"],"job":row["job"],"project":"Website",
                    "model":"antigravity/gemini-3-pro","wakes":[{"when":"2027-01-04T09:00","every":"weekdays","note":"Check the release board."}]})
            } else {
                json!({"bot":row["id"],"job":row["job"]})
            };
            let args = json!({"do":"requested","action":action,"request":request,"input":input});
            let call = MailedCall {
                id: id.clone(), from: from.into(), made: now, at: now,
                request: Request::requested_bot(args.as_object().unwrap().clone()),
            };
            let completed = Completed {
                at: now, sender: [3; 32], lead: from.into(), tool: Tool::Bots, session: None,
                answer: Some(Answer { text: result.to_string(), refused: false, started_session: None, answered_session: None }),
            };
            let mut mail = vec![packet(json!({"at":now,"call":call}))];
            mail.extend(reply(&id, Some(&completed), "Lab", now));
            mail.push(receipt(&answer, None, now));
            assert_eq!(mail.iter().map(|e| e.encode().len()).collect::<Vec<_>>(), want);
            let bytes: usize = mail.iter().map(|e| e.packed_frame_size().unwrap()).sum();
            eprintln!("{action} across computers, four packed frames, {bytes} bytes");
            assert!(bytes <= if action == "make" { 1200 } else { 1050 });
        }
    }

    /// An answer's words go along to its lead's computer; too long for a letter, they stay behind
    /// and the session it answered is still named.
    #[test]
    fn a_long_answers_words_never_cost_the_name_of_the_session_it_answered() {
        let id = Id::try_from("call_answer1".to_owned()).unwrap();
        let sent = |words: String| {
            let done = Completed {
                at: 1, sender: [3; 32], lead: "ses_lead".into(), tool: Tool::AnswerAsk, session: Some("ses_child".into()),
                answer: Some(Answer { text: "Answered \"Child\".".into(), refused: false, started_session: None, answered_session: Some(kuvo_engine::StartedSession {
                    session: "ses_child".into(), title: "Child".into(),
                    computer: kuvo_engine::StartedComputer { id: "here".into(), name: "Lab".into() },
                    answer: Some(kuvo_engine::AnswerWords { line: "Yes; No".into(), words }),
                }) }),
            };
            answer_letter(&id, &done, "Lab", 2).unwrap().0["letter"]["answeredSession"].clone()
        };
        assert_eq!(sent("short".into())["answer"], json!({ "line": "Yes; No", "words": "short" }));
        let long = sent("x".repeat(MAX_PLAINTEXT));
        assert_eq!((&long["session"], &long["title"], long.get("answer")), (&json!("ses_child"), &json!("Child"), None));
    }
}
