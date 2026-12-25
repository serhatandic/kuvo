//! Authenticated calls for work that lives on another computer.

use std::{
    collections::BTreeMap,
    future::Future,
    io,
    path::{Path, PathBuf},
    pin::Pin,
};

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

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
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
    Permission(Permission),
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
/// Effects recheck session authority, use the call ID as a durable idempotency key, and return
/// the same answer on replay. Queue delivery uses the stable answer ID and follows the lead's
/// current home when it has moved (2.4).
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

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Completed {
    #[serde(default)]
    at: Millis,
    #[serde(default)]
    acknowledged: bool,
    sender: ComputerKey,
    lead: String,
    tool: Tool,
    session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    answer: Option<Answer>,
}

pub struct Calls {
    run: PathBuf,
    tries: BTreeMap<String, (Millis, Millis)>, // sent at, retry interval
    answers_sent: BTreeMap<String, Millis>,
    heard: BTreeMap<ComputerKey, Millis>,
    prune_at: Option<Millis>,
    scan_results: bool,
}

impl Calls {
    /// The resident owns one writer for call records. Letter delivery skips call records.
    pub fn open(run: &Path) -> Self {
        Self {
            run: run.into(),
            tries: BTreeMap::new(),
            answers_sent: BTreeMap::new(),
            heard: BTreeMap::new(),
            prune_at: None,
            scan_results: true,
        }
    }

    fn outgoing(&self, id: &Id) -> PathBuf {
        self.run
            .join("outbox/sending")
            .join(format!("{}.json", id.as_str()))
    }

    fn result(&self, id: &Id) -> PathBuf {
        self.run
            .join("work/call-results")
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
    pub fn take(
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
        if let Some(prior) = kept::read::<Completed>(&self.result(&id)) {
            if prior.sender != key || prior.lead != call.from {
                return no(
                    "This call id already belongs to another conversation.",
                    false,
                );
            }
            return Received::Answered(reply(&id, &prior, here, now));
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
        if call.request.tool != Tool::ListSessions && now.saturating_sub(call.made) > 31 * DAY {
            return no("It's too old to deliver.", false);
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
        Received::Do(Taken { id, key, call, now })
    }

    /// What a call that was taken came to: kept, with the mail that says it.
    pub fn done(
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
            acknowledged: false,
            sender: key,
            lead: call.from,
            tool: call.request.tool,
            session: call.request.session().map(str::to_owned),
            answer: (call.request.tool != Tool::StopWork).then_some(answer),
        };
        kept::write_durable(&self.result(&id), &done)?;
        earlier(&mut self.prune_at, now.saturating_add(31 * DAY + 1));
        if done.tool != Tool::StopWork {
            self.answers_sent.insert(id.as_str().into(), now);
        }
        Ok(reply(&id, &done, here, now))
    }

    pub(crate) fn answer_receipt(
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
        else {
            return Ok(());
        };
        let path = self.result(&Id::try_from(id.to_owned()).map_err(io::Error::other)?);
        if let Some(mut done) = kept::read::<Completed>(&path)
            && done.sender == key
            && !done.acknowledged
        {
            done.acknowledged = true;
            done.answer = None;
            kept::write_durable(&path, &done)?;
            self.answers_sent.remove(id);
        }
        Ok(())
    }

    pub(crate) fn invalidate_results(&mut self) { self.scan_results = true; }

    pub(crate) fn retry_answers(
        &mut self,
        now: Millis,
        online: bool,
        here: &str,
    ) -> io::Result<MailRound> {
        if self.scan_results || self.prune_at.is_some_and(|at| at <= now) {
            let mut prune_at = None;
            for (id, path, done) in self.records::<Completed>("work/call-results")? {
                if now.saturating_sub(done.at) > 31 * DAY {
                    self.answers_sent.remove(id.as_str());
                    remove(&path)?;
                } else {
                    earlier(&mut prune_at, done.at.saturating_add(31 * DAY + 1));
                    if !done.acknowledged && done.tool != Tool::StopWork {
                        let life = if done.tool.is_list() { ANSWER_LIFE } else { 30 * DAY };
                        if now.saturating_sub(done.at) <= life {
                            self.answers_sent.entry(id.into()).or_insert(now.saturating_sub(RETRY));
                        }
                    }
                }
            }
            for (_, path, answer) in self.records::<AnswerFrom>("work/call-answers")? {
                if now.saturating_sub(answer.at) > 31 * DAY {
                    remove(&path)?;
                } else {
                    earlier(&mut prune_at, answer.at.saturating_add(31 * DAY + 1));
                }
            }
            self.prune_at = prune_at;
            self.scan_results = false;
        }
        let mut messages = vec![];
        if !online {
            return Ok((messages, self.prune_at));
        }
        let due: Vec<_> = self
            .answers_sent
            .iter()
            .filter(|(_, at)| now.saturating_sub(**at) >= RETRY)
            .map(|(id, _)| Id::try_from(id.clone()).expect("validated call id"))
            .collect();
        for id in due {
            let Some(done) = kept::read::<Completed>(&self.result(&id)).filter(|done| {
                !done.acknowledged
                    && now.saturating_sub(done.at)
                        <= if done.tool.is_list() {
                            ANSWER_LIFE
                        } else {
                            30 * DAY
                        }
            }) else {
                self.answers_sent.remove(id.as_str());
                continue;
            };
            if let Some(letter) = answer_letter(&id, &done, here, now) {
                messages.push((done.sender, letter));
                self.answers_sent.insert(id.into(), now);
            } else {
                self.answers_sent.remove(id.as_str());
            }
        }
        let mut next = self.prune_at;
        for at in self.answers_sent.values() {
            earlier(&mut next, at.saturating_add(RETRY));
        }
        Ok((messages, next))
    }

    fn records<T: serde::de::DeserializeOwned>(
        &self,
        directory: &str,
    ) -> io::Result<Vec<(Id, PathBuf, T)>> {
        let listing = match std::fs::read_dir(self.run.join(directory)) {
            Ok(listing) => listing,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
            Err(error) => return Err(error),
        };
        let mut records = vec![];
        for entry in listing {
            let path = entry?.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let Some(id) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .filter(|id| call_id(id))
                .and_then(|id| Id::try_from(id.to_owned()).ok())
            else {
                continue;
            };
            if let Some(value) = kept::read::<T>(&path) {
                records.push((id, path, value));
            }
        }
        Ok(records)
    }

    fn received_answer(&self, id: &Id) -> PathBuf {
        self.run
            .join("work/call-answers")
            .join(format!("{}.json", id.as_str()))
    }

    /// The call made here that `mail` answers; none for any other letter. Such an answer is only
    /// `remote_work`'s: it goes to the tool that waits for it, or its conversation is told.
    pub(crate) fn asked(&self, key: ComputerKey, mail: &IncomingLetter) -> Option<Asked> {
        let call = mail.letter.answers.as_ref()?;
        if !call_id(call.as_str()) || mail.id.as_str() != format!("{}-a", call.as_str()) {
            return None;
        }
        // (In this order: an answer is noted before its call goes.)
        let queued = kept::read::<Pending>(&self.outgoing(call));
        if let Some(prior) = kept::read::<AnswerFrom>(&self.received_answer(call)) {
            return (prior.key == key && prior.lead == mail.letter.to).then_some(Asked::Answered);
        }
        queued
            .filter(|queued| {
                queued.sent_to.as_deref() == Some(&encode(&key))
                    && queued.from == mail.letter.to
                    && queued.call.tool != Tool::StopWork
                    && mail.letter.read.is_some() == queued.call.tool.is_list()
            })
            .map(|queued| Asked::Waits(Box::new(queued)))
    }

    pub(crate) fn answer(
        &self,
        key: ComputerKey,
        mail: IncomingLetter,
        now: Millis,
    ) -> Option<ReceivedAnswer> {
        let ack = |message| ReceivedAnswer::Ack(receipt(&mail.id, message, now));
        let queued = match self.asked(key, &mail)? {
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

    pub(crate) fn accept_answer(
        &mut self,
        key: ComputerKey,
        call: &Id,
        lead: String,
        now: Millis,
    ) -> io::Result<()> {
        kept::write_durable(
            &self.received_answer(call),
            &AnswerFrom { key, lead, at: now },
        )?;
        earlier(&mut self.prune_at, now.saturating_add(31 * DAY + 1));
        self.remove(call)
    }
}

fn earlier(next: &mut Option<Millis>, at: Millis) {
    *next = Some(next.map_or(at, |before| before.min(at)));
}

#[derive(Serialize, Deserialize)]
struct AnswerFrom {
    key: ComputerKey,
    lead: String,
    at: Millis,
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
        matches!(self.call.request.tool, Tool::ListSessions | Tool::ListModels | Tool::ListProjects)
    }

    pub async fn run(&self, work: &dyn RemoteWork) -> Came {
        // A new session must cross the same standby fence as one started over HTTP.
        let _permit = if matches!(self.call.request.tool, Tool::StartSession | Tool::Bots | Tool::Computers | Tool::Settings) {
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
        match work.inspect(self.key, call).await.map_err(temporary)? {
            Admission::Reject(why) => return Err(NotDone { why, retry: false }),
            Admission::Retry(why) => return Err(again(why)),
            Admission::Refused(answer) => return Ok(answer),
            Admission::Permission(check) if call.request.allows() => {
                if let Some(answer) = check.refusal(&call.request.lead, call.made, self.now) {
                    return Ok(answer);
                }
            }
            Admission::Ready if call.request.allows() => {
                return Ok(Answer::refused(
                    "You can't allow that: the current ask couldn't be checked.",
                ));
            }
            _ => {}
        }
        work.apply(self.key, call).await.map_err(temporary)
    }
}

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

fn reply(id: &Id, done: &Completed, here: &str, now: Millis) -> Vec<Envelope> {
    let mut messages = vec![];
    if let Some(letter) = answer_letter(id, done, here, now) {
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

fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An answer's words go along to its lead's computer; too long for a letter, they stay behind
    /// and the session it answered is still named.
    #[test]
    fn a_long_answers_words_never_cost_the_name_of_the_session_it_answered() {
        let id = Id::try_from("call_answer1".to_owned()).unwrap();
        let sent = |words: String| {
            let done = Completed {
                at: 1, acknowledged: false, sender: [3; 32], lead: "ses_lead".into(), tool: Tool::AnswerAsk, session: Some("ses_child".into()),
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
