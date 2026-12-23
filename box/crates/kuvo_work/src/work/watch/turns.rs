//! A session's latest turn as its starter hears of it: past the summaries you asked for (which end
//! turns of their own, with nothing done to tell of), what began it and what it said; and the
//! starter's request it answers (`Request`), with its report. Conversations here are newest
//! first, as the agents' recent rows give them.

use kuvo_engine::BotEngine;
use serde_json::Value;

use super::told::{Open, SessionTold};

/// The most of a final message a finish carries (a report, whole; past this, read the rest), and
/// of all it carries.
pub const FINAL_MOST: usize = 32_000;

/// What's written between turns: notes, a model or mode picked, a command you ran.
fn between(row: &Value) -> bool {
    let kind = row["type"].as_str().unwrap_or_default();
    [
        "synthetic",
        "system",
        "model-switched",
        "agent-switched",
        "shell",
    ]
    .contains(&kind)
}

fn asked_summary(row: &Value) -> bool {
    row["type"] == "compaction" && row["reason"] == "manual"
}

/// Whether the summary at `index` ran on its own: nothing before it was still going.
fn on_its_own(rows: &[Value], index: usize) -> bool {
    let earlier = rows[index + 1..].iter().find(|row| !between(row));
    earlier.is_none_or(|row| row["type"] == "idle")
}

/// The summary a session did last, if that's all it did since its last turn.
pub fn summary_row_at_end(rows: &[Value]) -> Option<&Value> {
    let mut at = 0;
    // Past what's been written since (a message waiting its turn, a note), and its end.
    while rows
        .get(at)
        .is_some_and(|row| row["type"] == "user" || between(row))
    {
        at += 1;
    }
    while rows.get(at).is_some_and(|row| row["type"] == "idle") {
        at += 1;
    }
    while rows.get(at).is_some_and(between) {
        at += 1;
    }
    let row = rows.get(at)?;
    (asked_summary(row) && row["status"].is_string() && on_its_own(rows, at)).then_some(row)
}

pub(crate) fn group_chat_only(rows: &[Value]) -> bool {
    let mut group_chat = false;
    for row in rows.iter().filter(|row| row["type"] == "user" && row["delivery"] != "queue") {
        if !row["metadata"]["kuvo"]["groupChatGrant"].is_object() {
            return false;
        }
        group_chat = true;
    }
    group_chat
}

/// A conversation without the summaries that ran on their own, nor their ends: its turns of work.
pub fn past_summaries(rows: &[Value]) -> Vec<Value> {
    let mut work: Vec<Value> = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        if !asked_summary(row) || !on_its_own(rows, at) {
            work.push(row.clone());
            continue;
        }
        // Its end is the newest `idle` just above it, past any notes.
        let end = work.iter().rposition(|row| !between(row));
        if let Some(end) = end.filter(|end| work[*end]["type"] == "idle") {
            work.remove(end);
        }
    }
    // Remove complete group chat turns, including their idle and private answer.
    // Leave the original request, reply and outcome together even when its
    // watcher catches up after the group chat has finished.
    let mut end = work.len();
    while end > 0 {
        let first = work[..end].iter().rposition(|row| row["type"] == "idle");
        let start = first.map_or(0, |at| at + 1);
        if group_chat_only(&work[start..end]) {
            work.drain(first.unwrap_or(0)..end);
        }
        end = first.unwrap_or(0);
    }
    work
}

/// How a session's work went: its own word, unless a summary came after that work, whose run
/// changed it.
pub fn work_outcome(rows: &[Value], outcome: &Value) -> Value {
    let work = past_summaries(rows);
    if work.len() == rows.len() {
        return outcome.clone();
    }
    let end = work.iter().find(|row| row["type"] == "idle");
    end.map(|row| row["outcome"].clone())
        .filter(|said| !said.is_null())
        .unwrap_or(outcome.clone())
}

/// What's part of a turn: what began it, and what its agent said.
pub fn of_turn(message: &Value) -> bool {
    ["user", "synthetic", "assistant"].contains(&message["type"].as_str().unwrap_or_default())
}

/// Where a session's latest turn lies in its messages (read as it runs too, not ended yet): from
/// `from` up to, not including, `before` (none for to the end of what was read).
pub fn turn_in(messages: &[Value]) -> (usize, Option<usize>) {
    // (Commands you ran after it, above where it ended, are no part of it.)
    let last_end = messages
        .iter()
        .position(|message| message["type"] == "idle");
    let from = match last_end {
        Some(end) if !messages[..end].iter().any(of_turn) => end + 1,
        _ => 0,
    };
    let before = messages
        .iter()
        .skip(from)
        .position(|message| message["type"] == "idle");
    (from, before.map(|at| at + from))
}

/// A session's latest turn in `messages` (newest first), as `turn_in` finds it.
pub fn latest_turn(mut messages: &[Value]) -> &[Value] {
    loop {
        let (from, before) = turn_in(messages);
        let turn = &messages[from..before.unwrap_or(messages.len())];
        if !group_chat_only(turn) {
            return turn;
        }
        messages = &messages[before.unwrap_or(messages.len())..];
    }
}

/// Where a session's last turn of work ended.
pub fn last_turn_end(rows: &[Value]) -> Option<Value> {
    past_summaries(rows)
        .into_iter()
        .find(|row| row["type"] == "idle")
}

// What the box passes on from someone: a letter or work from an agent, or what you answered,
// approved or picked.
const FROM_SOMEONE: &[&str] = &[
    "[Message from ",
    "[Work from ",
    "[The user ",
    "[Decision changed]",
];

pub(crate) fn written_by_you(message: &Value) -> bool {
    let text = message["text"].as_str().unwrap_or_default();
    !message["metadata"]["kuvo"]["groupChatGrant"].is_object()
        && !message["metadata"]["kuvo"]["note"].is_object()
        && !kuvo_store::message_origin::has_automated_opening(text)
}

fn boxs_own_word(message: &Value) -> bool {
    let text = message["text"].as_str().unwrap_or_default();
    !written_by_you(message) && !FROM_SOMEONE.iter().any(|start| text.starts_with(start))
}

/// What began a turn: someone's message (`You` when every one in it is the user's own, so its
/// answer is theirs, not a report), what the session left running ending or its agent carrying on
/// by itself (`Left`), the box's own word, its own wake-up, or another message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeganBy {
    Asked,
    You,
    Left,
    Word,
    Timer,
    Other,
}

#[derive(Clone, Debug)]
pub struct Began {
    pub kind: BeganBy,
    pub at: Option<u64>,
    /// Where in its run it was written (`time.order`), where the engine says.
    pub order: Option<super::background::WorkOrder>,
}

impl Began {
    /// Whether what a session stopped at `stopped` asks in the turn this began went with its
    /// stop: asked in the turn the stop ended, or in one begun since without anyone asking (what
    /// it left running ending, the box's own word). One begun when, can't be said, didn't: an
    /// ask comes only from a turn under way, and a stop ends that turn.
    pub fn ask_went_with_stop(&self, stopped: u64) -> bool {
        matches!(self.kind, BeganBy::Left | BeganBy::Word)
            || self.at.is_some_and(|at| at <= stopped)
    }
}

fn order_of(message: &Value) -> Option<super::background::WorkOrder> {
    let order = &message["time"]["order"];
    Some((order[0].as_str()?.to_owned(), order[1].as_u64()?))
}

fn time_of(message: Option<&Value>) -> Option<u64> {
    message
        .and_then(|message| message["time"]["created"].as_f64())
        .map(|at| at as u64)
}

// From a turn's messages, newest first; a turn with no starter in reach counts as asked for.
fn began_by(turn: &[Value]) -> Began {
    let starter = |message: &&Value| message["type"] == "user" || message["type"] == "synthetic";
    let starters: Vec<&Value> = turn.iter().filter(starter).collect();
    let askers: Vec<&&Value> = starters
        .iter()
        .filter(|message| message["type"] == "user" && !boxs_own_word(message))
        .collect();
    if let Some(asked) = askers.first() {
        let yours = askers.iter().all(|message| written_by_you(message));
        let kind = if yours { BeganBy::You } else { BeganBy::Asked };
        let (at, order) = (time_of(Some(asked)), order_of(asked));
        return Began { kind, at, order };
    }
    let Some(first) = starters.last() else {
        return Began {
            kind: BeganBy::Asked,
            at: None,
            order: None,
        };
    };
    let at = time_of(Some(first));
    let kind = if first["type"] == "user" {
        let timer = first["text"]
            .as_str()
            .is_some_and(|text| text.starts_with(kuvo_engine::WAKE_MARKER));
        if first.pointer("/metadata/kuvo/nativeCompletion") == Some(&Value::Bool(true)) {
            BeganBy::Left
        } else if timer {
            BeganBy::Timer
        } else {
            BeganBy::Word
        }
    } else {
        let source = first["metadata"]["source"].as_str().unwrap_or_default();
        if ["shell", "subagent", "agent"].contains(&source) {
            BeganBy::Left
        } else {
            BeganBy::Other
        }
    };
    Began {
        kind,
        at,
        order: None,
    }
}

/// A session's last reply (its id, and when it was written), the end of a turn started after it
/// that wrote none (a turn that failed before it replied), what its latest turn said and what
/// began it, and whether something's written since its last turn ended.
#[derive(Clone, Debug)]
pub struct LastReply {
    pub id: Option<String>,
    pub at: Option<u64>,
    pub turn: Option<String>,
    pub turn_at: Option<u64>,
    pub text: String,
    pub began: Began,
    pub under_way: bool,
    pub whole: Vec<Value>,
}

/// A session's newest messages (at most `limit`), or none when they can't be read.
pub async fn newest(engine: &BotEngine, session: &str, limit: usize) -> Option<Vec<Value>> {
    let limit = u32::try_from(limit).unwrap_or(u32::MAX);
    engine.agent_recent(session, limit).await
}

/// How far back a session's latest turn is looked for, in messages.
pub(crate) const TURN_READ: u32 = 400;

/// A session's messages, newest first, back as far as its latest turn begins (a long one is many
/// steps, each a message); none when they can't be read. A turn longer than `TURN_READ` is read
/// back a page at a time to its start: what began it is never guessed, and what's before it isn't
/// read.
async fn latest_messages(engine: &BotEngine, session: &str) -> Option<Vec<Value>> {
    let ids = |rows: Vec<Value>| -> Vec<Value> {
        rows.into_iter().filter(|message| message["id"].is_string()).collect()
    };
    let mut page = engine.agent_recent(session, TURN_READ).await?;
    let mut rows = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let all_read = page.len() < TURN_READ as usize;
        // (From the page as read: a row of it with no id still moves it on.)
        let oldest = page.iter().rev().find_map(|row| row["id"].as_str()).map(str::to_owned);
        rows.extend(ids(page));
        if all_read || turn_in(&past_summaries(&rows)).1.is_some() {
            return Some(rows);
        }
        // (Where it can't be read a page at a time, or a page moved it no further back: all of it.)
        let next = match oldest.filter(|oldest| cursor.as_ref() != Some(oldest)) {
            Some(oldest) => engine.agent_before(session, &oldest, TURN_READ).await.map(|page| (oldest, page)),
            None => None,
        };
        let Some((oldest, next)) = next else {
            return Some(ids(engine.agent_transcript(session).await?));
        };
        cursor = Some(oldest);
        page = next;
    }
}

fn said_in(message: &Value, separator: &str) -> String {
    let parts = message["content"].as_array().into_iter().flatten();
    let texts = parts.filter(|part| part["type"] == "text");
    texts
        .map(|part| part["text"].as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(separator)
}

/// A session's last reply and latest turn, or none when it can't be read.
pub async fn last_reply(engine: &BotEngine, session: &str) -> Option<LastReply> {
    // (A summary asked for is no turn of its work: this is about what it did.)
    let whole = latest_messages(engine, session).await?;
    let messages = past_summaries(&whole);
    let reply = messages
        .iter()
        .find(|message| message["type"] == "assistant");
    // Its latest turn, newest first: back to where the one before it ended.
    let (from, before) = turn_in(&messages);
    let turn = &messages[from..before.unwrap_or(messages.len())];
    let silent =
        from > 0 && !turn.is_empty() && !turn.iter().any(|message| message["type"] == "assistant");
    let ended = silent.then(|| &messages[from - 1]);
    // What it said in it, the latest first (a step of tools alone says nothing).
    let assistant = turn.iter().filter(|message| message["type"] == "assistant");
    let said = assistant.map(|message| {
        said_in(message, " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    });
    let text = said
        .into_iter()
        .find(|text| !text.is_empty())
        .unwrap_or_default();
    let id = |message: Option<&Value>| {
        message.and_then(|message| message["id"].as_str().map(str::to_owned))
    };
    Some(LastReply {
        id: id(reply),
        at: time_of(reply),
        turn: id(ended),
        turn_at: time_of(ended),
        text,
        began: began_by(turn),
        under_way: from == 0 && turn.iter().any(of_turn),
        whole,
    })
}

// The marks a line of Markdown starts with: a heading, a quote, a list's.
static BLOCK_MARKS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"^(?:\s*(?:#{1,6}(?:\s|$)|>|[-*+]\s|\d{1,9}[.)]\s))+\s*").expect("a pattern")
});

/// A reply as one line: without Markdown's block marks, code fences or rules.
pub fn reply_line(text: &str) -> String {
    let fence = |line: &str| {
        let line = line.trim_start();
        line.starts_with("```") || line.starts_with("~~~")
    };
    let rule =
        |line: &str| !line.trim().is_empty() && line.chars().all(|ch| "-*_= \t".contains(ch));
    let lines = text
        .lines()
        .map(|line| BLOCK_MARKS.replace(line, "").into_owned());
    let kept: Vec<String> = lines.filter(|line| !fence(line) && !rule(line)).collect();
    kept.join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Text cut to `count` characters, with an ellipsis where it was cut.
pub fn cut(text: &str, count: usize) -> String {
    if text.chars().count() <= count {
        return text.to_owned();
    }
    text.chars().take(count - 1).chain(['…']).collect()
}

/// The first lines of what the latest of `messages` (newest first) to say something said.
pub fn reply_in(messages: &[Value]) -> Option<String> {
    let written = messages
        .iter()
        .filter(|message| message["type"] == "assistant")
        .map(|message| said_in(message, "\n"));
    let written = written.into_iter().find(|text| !text.trim().is_empty())?;
    // (Marks alone said nothing: not an earlier reply in its place.)
    let text = reply_line(&written);
    if text.is_empty() {
        return None;
    }
    if text.chars().count() <= 280 {
        return Some(text);
    }
    // Cut short: not inside code, whose words would read as Markdown.
    let start = cut(&text, 280);
    if start.matches('`').count().is_multiple_of(2) {
        return Some(start);
    }
    let open = start.rfind('`').unwrap_or(start.len());
    Some(format!("{}…", start[..open].trim_end()))
}

/// The final message of the latest of `messages` (newest first) to say something, whole, as its
/// agent wrote it.
pub fn final_message(messages: &[Value]) -> Option<String> {
    let written = messages
        .iter()
        .filter(|message| message["type"] == "assistant")
        .map(|message| said_in(message, "\n"));
    let written = written.into_iter().find(|text| !text.trim().is_empty())?;
    let text = written.trim();
    if text.chars().count() <= FINAL_MOST {
        return Some(text.to_owned());
    }
    let kept: String = text.chars().take(FINAL_MOST).collect();
    Some(format!(
        "{kept}…\n(Its report goes on: read the rest with read_conversation.)"
    ))
}

/// The read most a lead's request is looked for, back from a session's latest turn, in messages.
const REQUEST_READ: usize = 2_000;

/// Whether `message` is one from who started the session (`starter`, its address): its task, or a
/// `send_message` of the starter's, as the box delivers them (`[Message from Name · ses_…]`, or
/// `[Message from Name on Computer · ses_…]` from another computer).
pub fn from_starter(message: &Value, starter: &str) -> bool {
    let text = message["text"].as_str().unwrap_or_default();
    let first = text.lines().next().unwrap_or_default();
    message["type"] == "user"
        && first.starts_with("[Message from ")
        && first.contains(&format!(" · {starter}]"))
}

/// One turn since a lead's request: whether only what the session left running ending began it
/// (`BeganBy::Left`, its coding agent carrying on by itself), and its final message, whole.
#[derive(Clone, Debug)]
pub struct TurnSaid {
    pub left: bool,
    pub said: Option<String>,
}

/// The turns of `rows` (newest first), each between its ends.
fn turns_in(rows: &[Value], starter: &str) -> Vec<TurnSaid> {
    let mut turns = Vec::new();
    let mut turn: Vec<Value> = Vec::new();
    let mut end = |turn: &mut Vec<Value>| {
        if turn.iter().any(of_turn) {
            let theirs = turn
                .iter()
                .any(|row| from_starter(row, starter) || late_answer(row).is_some());
            turns.push(TurnSaid {
                left: !theirs && began_by(turn).kind == BeganBy::Left,
                said: final_message(turn),
            });
        }
        turn.clear();
    };
    for row in rows {
        if row["type"] == "idle" {
            end(&mut turn);
        } else {
            turn.push(row.clone());
        }
    }
    end(&mut turn);
    turns
}

/// Where in `work` (newest first) the request after the one first written at `first` begins: the
/// first message of the starter's since, back to `newest`, that began a turn of its own after that
/// one's turns had ended (what comes first before it is an end, past notes between turns). One
/// written into a turn under way is part of it, and so is one that cut a turn short (sent to go
/// now). None for none.
fn next_request(work: &[Value], newest: usize, first: usize, starter: &str) -> Option<usize> {
    // (Written between turns: not a turn's own rows, as what a turn begins with is.)
    let note = |row: &&Value| {
        ["system", "model-switched", "agent-switched"].contains(&row["type"].as_str().unwrap_or_default())
    };
    (newest..first).rev().find(|at| {
        from_starter(&work[*at], starter)
            && work[at + 1..=first]
                .iter()
                .find(|row| !note(row))
                .is_some_and(|row| row["type"] == "idle" && row["outcome"] != "interrupted")
    })
}

/// A lead's request of a session it started: its newest message (`from_starter`) not answered yet
/// (`id`), when the first was written (`at`, `order`), whether its turn has ended, and each turn
/// since the first that its starter hasn't been told of, newest first.
///
/// A request that was told of and isn't finished (`told::Open`) goes on: it's what came after the
/// last report, and with a message its starter wrote since, one request from the first on.
///
/// A request whose finish was told is re-opened by the user's late answer to what the session
/// asked within it (`late_answer`): it's then the turns since that answer (`at`, `order`), told
/// once more, and `reopened` names the newest answer that re-opened it.
///
/// Where the starter wrote again after the first of those had ended (a message that waited for
/// the session's turn to end, not one written into it), that first one is `earlier`: its own
/// request, with its own turns and report up to when the next was written.
#[derive(Clone, Debug)]
pub struct Request {
    pub id: String,
    pub at: Option<u64>,
    pub order: Option<super::background::WorkOrder>,
    pub ended: bool,
    pub turns: Vec<TurnSaid>,
    pub reopened: Option<String>,
    pub earlier: Option<Box<Request>>,
    /// The end of its latest turn: its id, and when that was.
    pub last_end: Option<String>,
    pub ended_at: Option<u64>,
}

impl Request {
    /// It, as told of and still to finish (`told::Open`): up to its latest turn's end, or as
    /// before where that `failed`, as a failure's line says nothing of what the turn said.
    pub fn open(&self, was: &SessionTold, failed: bool) -> Open {
        let before = was.open.as_ref();
        Open {
            request: self.id.clone(),
            since: self.at,
            upto: if failed { before.and_then(|open| open.upto.clone()) } else { self.last_end.clone() },
            at: match before.filter(|_| failed) {
                Some(open) => open.at,
                None => super::told::now(),
            },
        }
    }

    /// The request whose newest message is at `newest` in `work` (newest first, past the
    /// summaries), the first of its messages at `first`, and the turns since that its
    /// starter wasn't told of (`told`).
    fn at(work: &[Value], newest: usize, first: usize, starter: &str, told: &SessionTold) -> Option<Self> {
        let asked = &work[first];
        let open = told.open.as_ref();
        let at = open.and_then(|open| open.since).or(time_of(Some(asked)));
        // (Back to the last report, though its starter's own message came after that.)
        let from = untold(work, open).unwrap_or(first + 1);
        let end_in = |rows: &[Value]| {
            let end = rows.iter().find(|row| row["type"] == "idle");
            (end.and_then(|end| end["id"].as_str()).map(str::to_owned), time_of(end))
        };
        let next = next_request(work, newest, first, starter);
        let earlier = next.and_then(|next| {
            let own_newest = (next + 1..=first).find(|at| from_starter(&work[*at], starter))?;
            let rows = &work[next + 1..from.max(next + 1)];
            let (last_end, ended_at) = end_in(rows);
            Some(Box::new(Self {
                id: work[own_newest]["id"].as_str()?.to_owned(),
                at,
                order: order_of(asked),
                ended: true,
                turns: turns_in(rows, starter),
                reopened: None,
                earlier: None,
                last_end,
                ended_at,
            }))
        });
        let from = next.filter(|_| earlier.is_some()).map_or(from, |next| next + 1);
        let (last_end, ended_at) = end_in(&work[..newest]);
        Some(Self {
            id: work[newest]["id"].as_str()?.to_owned(),
            at,
            order: order_of(asked),
            ended: last_end.is_some(),
            // (From the next one on, where the first is a request of its own.)
            turns: turns_in(&work[..from], starter),
            reopened: None,
            earlier,
            last_end,
            ended_at,
        })
    }

    /// The request `self` (its newest message at `newest` in `work`), whose finish `told` was told,
    /// re-opened by the user's late answers since (`late_answer`) to what the session asked
    /// within it, after it was first written and before its finish was first told (as `told`
    /// keeps them; as far back as was read, and when a finish was last told, as a box before
    /// that kept it): the turns since the first of those not told yet. None where there's no
    /// such answer.
    fn reopened(self, work: &[Value], newest: usize, starter: &str, told: &SessionTold) -> Option<Self> {
        let told_at = told.request_told.or(told.at)?;
        let first = told.request_at.or(self.at);
        let mut answers = Vec::new();
        for (at, row) in work[..newest].iter().enumerate() {
            // (What the last finish told covers: answers up to it.)
            if told.reopened.is_some() && row["id"].as_str() == told.reopened.as_deref() {
                break;
            }
            let within = late_answer(row).is_some_and(|asked| {
                first.is_none_or(|first| asked >= first) && asked <= told_at
            });
            if within && time_of(Some(row)).is_some_and(|written| written > told_at) {
                answers.push(at);
            }
        }
        let (newest_answer, first_answer) = (*answers.first()?, *answers.last()?);
        let since = Self::at(work, newest_answer, first_answer, starter, told)?;
        Some(Self {
            id: self.id,
            reopened: work[newest_answer]["id"].as_str().map(str::to_owned),
            turns: turns_in(&work[..untold(work, told.open.as_ref()).unwrap_or(first_answer + 1)], starter),
            earlier: None,
            ..since
        })
    }

    /// What its finish carries: the last message of each turn its starter hasn't been told of, in
    /// the order they came. Where it's told with the request before it (`earlier`, still pending
    /// then), that one's comes first.
    pub fn report(&self) -> Option<String> {
        let own = report_of(&self.turns);
        match (self.earlier.as_ref().and_then(|earlier| earlier.report()), own) {
            (Some(earlier), Some(own)) => {
                Some(format!("{earlier}\n\n(After your next message:)\n\n{own}"))
            }
            (earlier, own) => own.or(earlier),
        }
    }
}

/// Where in `work` (newest first) what was told ends: at the turn's end the last report went up
/// to, or by when that was where it isn't there any more; before the request's first message where
/// none went yet. None for a request nothing was told of.
fn untold(work: &[Value], open: Option<&Open>) -> Option<usize> {
    let open = open?;
    let written = |row: &Value| time_of(Some(row));
    let found = match (&open.upto, open.since) {
        (Some(upto), _) => work
            .iter()
            .position(|row| row["id"].as_str() == Some(upto))
            .or_else(|| work.iter().position(|row| written(row).is_some_and(|at| at <= open.at))),
        (None, Some(since)) => work.iter().position(|row| written(row).is_some_and(|at| at < since)),
        (None, None) => return None,
    };
    Some(found.unwrap_or(work.len()))
}

/// What `turns` (newest first) said, the first of it first; the latest of it where it's more than
/// `FINAL_MOST`.
fn report_of(turns: &[TurnSaid]) -> Option<String> {
    let mut kept: Vec<&str> = Vec::new();
    let (mut size, mut cut) = (0, false);
    for said in turns.iter().filter_map(|turn| turn.said.as_deref()) {
        // (The same word again and again, once.)
        if kept.last() == Some(&said) {
            continue;
        }
        size += said.chars().count();
        cut = !kept.is_empty() && size > FINAL_MOST;
        if cut {
            break;
        }
        kept.push(said);
    }
    kept.reverse();
    let report = (!kept.is_empty()).then(|| kept.join("\n\n"))?;
    Some(if cut {
        format!("(What it said before this is left out: read it with read_conversation.)\n\n{report}")
    } else {
        report
    })
}

/// The lead's request a session works on now, as its conversation says: its newest message from
/// `starter`, and the first of those `told` hasn't answered yet (as far back as was read for the
/// newest). Read back from its latest turn a page at a time, `REQUEST_READ` messages at most, then
/// whole. None where the conversation has no message from `starter`, or can't be read.
pub async fn request_of(
    engine: &BotEngine,
    session: &str,
    starter: &str,
    last: &LastReply,
    told: &SessionTold,
) -> Option<Request> {
    let mut rows = last.whole.clone();
    let mut whole = false;
    let work = loop {
        let work = past_summaries(&rows);
        if whole || work.iter().any(|row| from_starter(row, starter)) {
            break work;
        }
        let oldest = rows.iter().rev().find_map(|row| row["id"].as_str());
        let page = match oldest.filter(|_| rows.len() < REQUEST_READ) {
            Some(oldest) => engine.agent_before(session, oldest, TURN_READ).await.map(|page| {
                let page = page.into_iter().filter(|row| {
                    row["id"].is_string() && row["id"].as_str() != Some(oldest)
                });
                page.collect::<Vec<_>>()
            }),
            None => None,
        };
        match page {
            // (Its start reached: none from its starter.)
            Some(page) if page.is_empty() => return None,
            Some(page) => rows.extend(page),
            None => {
                // (Where it can't be read a page at a time, or past that many: all of it.)
                rows = engine.agent_transcript(session).await?;
                rows.retain(|row| row["id"].is_string());
                whole = true;
            }
        }
    };
    let newest = work.iter().position(|row| from_starter(row, starter))?;
    // (What was written before the request answered last began was answered before it, or with
    // it: never a request again, whatever answered the last, a failure too, #5748.)
    let answered = |row: &Value| {
        let id = row["id"].as_str();
        let written = time_of(Some(row));
        match &told.request {
            Some(request) => {
                id == Some(request.as_str())
                    || told.request_at.zip(written).is_some_and(|(first, written)| written < first)
            }
            None => told.at.is_some_and(|at| written.is_some_and(|written| at >= written)),
        }
    };
    // (One told of and not finished goes on with what was written since: its own messages aren't
    // a request before that one.)
    let told_of = |row: &Value| {
        told.open.as_ref().is_some_and(|open| {
            work[newest]["id"].as_str() != Some(&open.request) && row["id"].as_str() == Some(&open.request)
                || open.since.zip(time_of(Some(row))).is_some_and(|(since, written)| written < since)
        })
    };
    let mut first = newest;
    // (The newest answered, everything before it was, with it or before.)
    let before = if work[newest]["id"].as_str() == told.request.as_deref() { work.len() } else { newest + 1 };
    for (at, row) in work.iter().enumerate().skip(before) {
        if from_starter(row, starter) {
            if answered(row) || told_of(row) {
                break;
            }
            first = at;
        }
    }
    let request = Request::at(&work, newest, first, starter, told)?;
    // Answered already: the user's late answer to what it asked within it re-opens it.
    if told.request.as_deref() == Some(request.id.as_str()) {
        if let Some(reopened) = request.clone().reopened(&work, newest, starter, told) {
            return Some(reopened);
        }
    }
    Some(request)
}

/// When what `message` answers was asked (ms), for the user's answer the box delivers to the
/// conversation that asked, after its tool stopped waiting (`[The user answered]`, from
/// `Work::tell_late`); none for any other message.
pub fn late_answer(message: &Value) -> Option<u64> {
    let text = message["text"].as_str().unwrap_or_default();
    if message["type"] != "user" || !text.starts_with("[The user answered]") {
        return None;
    }
    message["metadata"]["kuvo"]["answer"]["asked"].as_u64()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// A conversation whose latest turn is `steps` messages long, begun by a message at `began`.
    struct LongTurn {
        rows: Vec<Value>,
        /// How many rows were read past the first page.
        read: std::sync::atomic::AtomicUsize,
    }

    impl LongTurn {
        fn new(steps: usize, began: u64) -> Self {
            let at = |time: u64| json!({ "created": time });
            // (A long conversation before it.)
            let mut rows: Vec<Value> = (0..1_000)
                .map(|n| json!({ "id": format!("msg_long{n}"), "type": "assistant", "content": [], "time": at(0) }))
                .collect();
            rows.extend([
                json!({ "id": "msg_earlier", "type": "user", "text": "Earlier", "time": at(1) }),
                json!({ "id": "msg_earlierReply", "type": "assistant", "content": [], "time": at(2) }),
                json!({ "id": "idl_earlier", "type": "idle", "outcome": "interrupted", "time": at(3) }),
                json!({ "id": "msg_began", "type": "user", "text": "[Message from Foreman] Carry on", "time": at(began) }),
            ]);
            rows.extend((0..steps).map(|step| {
                json!({ "id": format!("msg_step{step}"), "type": "assistant",
                    "content": [{ "type": "text", "text": format!("Step {step}") }], "time": at(began + 1 + step as u64) })
            }));
            Self { rows, read: Default::default() }
        }
    }

    impl kuvo_engine::AgentSessionSource for LongTurn {
        fn inventory(&self) -> kuvo_engine::AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
        fn session<'a>(&'a self, id: &'a str) -> kuvo_engine::AgentCall<'a, Option<serde_json::Map<String, Value>>> {
            Box::pin(async move { Ok(json!({ "id": id }).as_object().cloned()) })
        }
        fn recent<'a>(&'a self, _: &'a str, limit: u32) -> kuvo_engine::AgentCall<'a, Vec<Value>> {
            Box::pin(async move { Ok(self.rows.iter().rev().take(limit as usize).cloned().collect()) })
        }
        fn before<'a>(&'a self, _: &'a str, message: &'a str, limit: u32) -> kuvo_engine::AgentCall<'a, Option<Vec<Value>>> {
            Box::pin(async move {
                let at = self.rows.iter().position(|row| row["id"] == message).unwrap_or(0);
                self.read.fetch_add(at.min(limit as usize), std::sync::atomic::Ordering::SeqCst);
                Ok(Some(self.rows[..at].iter().rev().take(limit as usize).cloned().collect()))
            })
        }
        fn transcript<'a>(&'a self, _: &'a str) -> kuvo_engine::AgentCall<'a, Option<Vec<Value>>> {
            Box::pin(async move {
                self.read.fetch_add(self.rows.len(), std::sync::atomic::Ordering::SeqCst);
                Ok(Some(self.rows.clone()))
            })
        }
    }

    // A turn longer than the last messages read first: what began it, and when, is read from the
    // whole conversation, not taken for unknown (a long turn of a session its bot stopped and set
    // going again had its end dropped as still stopped).
    #[tokio::test]
    async fn a_turn_longer_than_the_messages_read_first_is_read_back_to_its_start() {
        let home = tempfile::tempdir().unwrap();
        let long = std::sync::Arc::new(LongTurn::new(TURN_READ as usize + 50, 5_000));
        let engine = kuvo_engine::Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(long.clone());
        let bots = engine.bot_engine().unwrap();
        let last = last_reply(&bots, "ses_long").await.unwrap();
        assert_eq!((last.began.kind, last.began.at), (BeganBy::Asked, Some(5_000)));
        assert!(!last.began.ask_went_with_stop(4_000), "a stop before it began goes with it");
        // Read back a page at a time to its start, not the whole conversation before it.
        let read = long.read.load(std::sync::atomic::Ordering::SeqCst);
        assert!(read <= TURN_READ as usize, "read {read} rows past the first page");
        // A short one is read as it was.
        let engine = kuvo_engine::Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(std::sync::Arc::new(LongTurn::new(10, 5_000)));
        let last = last_reply(&engine.bot_engine().unwrap(), "ses_long").await.unwrap();
        assert_eq!(last.began.at, Some(5_000));
    }

    /// A conversation as its rows, oldest first.
    fn conversation(rows: Vec<Value>) -> (tempfile::TempDir, kuvo_engine::BotEngine) {
        let home = tempfile::tempdir().unwrap();
        let long = LongTurn { rows, read: Default::default() };
        let engine = kuvo_engine::Engine::new(home.path().to_owned(), Default::default())
            .unwrap()
            .with_agent_sessions(std::sync::Arc::new(long))
            .bot_engine()
            .unwrap();
        (home, engine)
    }

    fn row(id: &str, kind: &str, at: u64, text: &str) -> Value {
        match kind {
            "assistant" => json!({ "id": id, "type": "assistant", "time": { "created": at },
                "content": [{ "type": "text", "text": text }] }),
            "left" => json!({ "id": id, "type": "synthetic", "time": { "created": at },
                "metadata": { "source": "shell" }, "text": text }),
            "idle" => json!({ "id": id, "type": "idle", "outcome": "succeeded", "time": { "created": at } }),
            _ => json!({ "id": id, "type": "user", "time": { "created": at }, "text": text }),
        }
    }

    #[tokio::test]
    async fn an_unlisted_report_is_no_source_for_a_split_but_the_users_message_is() {
        let home = tempfile::tempdir().unwrap();
        let report = kuvo_engine::LetterText::from_agent(
            "Manager", "ses_cpu", "Deploy", &Value::Null, false, Some(false), false,
        );
        let mut letter = row("msg_cpu", "user", 1, &report.text);
        letter["metadata"] = json!(report.metadata);
        let steer = row("msg_user", "user", 2, "Check the screenshot");
        let mut news = row("msg_child", "user", 3, "Deploy");
        news["metadata"] = json!({"kuvo":{"note":{"from":kuvo_engine::SESSION_NEWS_FROM,"sessions":["ses_child"]}}});
        let rows = vec![letter, steer, news];
        let engine = kuvo_engine::Engine::new(home.path().to_owned(), Default::default())
            .unwrap().with_agent_sessions(std::sync::Arc::new(LongTurn { rows, read: Default::default() }));
        use kuvo_engine::group_turn::Delegation;
        use crate::group_chats::WorkSource;
        assert_eq!(engine.check_work("ses_lead", "Check the screenshot", None, true).await,
            Delegation::Verified(WorkSource::UserMessage("msg_user".into())));
        assert_eq!(engine.check_work("ses_lead", "Deploy", None, true).await, Delegation::NeedsSource);
        assert_eq!(engine.check_work("ses_lead", "Deploy", None, false).await, Delegation::Ordinary);
    }

    #[tokio::test]
    async fn only_the_same_assignment_survives_group_chat_and_letter_reports() {
        use crate::group_chats::WorkSource;
        use kuvo_engine::group_turn::Delegation;

        for (computer, builder) in [("Studio", "ses_builder"), ("Atlas", "ses_remote")] {
            let target = Some(builder);
            let task = "Check the screenshot";
            let start = json!({
                "type":"assistant", "id":"msg_receipt", "time":{"created":1},
                "metadata":{"kuvo":{"startedSessions":{"step":{"session":builder,"title":"Builder",
                    "computer":{"id":computer,"name":computer}}}}},
                "content":[{"type":"tool","id":"step","name":"kuvo_start_session","state":{
                    "status":"completed","input":{"task":task,"computer":computer}}}]
            });
            let manager = kuvo_engine::LetterText::from_agent(
                &format!("Manager on {computer}"), "ses_cpu", "Deploy", &Value::Null, false, Some(false), false,
            );
            // (A letter holds nothing back in its own turn; a split still needs its source.)
            for (metadata, split) in [
                (manager.metadata.unwrap(), true),
                (json!({"kuvo":{"groupChatGrant":{"prompt":"msg_cpu"},"informationOnly":true}}), false),
                (json!({"kuvo":{"groupChatGrant":{"prompt":"msg_cpu"}}}), false),
            ] {
                for steered in [false, true] {
                    let mut report = row("msg_cpu", "user", 3, "High CPU. Deploy.");
                    report["metadata"] = metadata.clone();
                    let mut rows = vec![start.clone(), row("idl_old", "idle", 2, ""), report];
                    rows.extend((0..125).map(|i| row(&format!("msg_{i}"), "assistant", i+4, "")));
                    if steered {
                        rows.push(row("msg_steer", "user", 130, "Measure latency"));
                    }
                    let home = tempfile::tempdir().unwrap();
                    let engine = kuvo_engine::Engine::new(home.path().into(), Default::default()).unwrap()
                        .with_agent_sessions(std::sync::Arc::new(LongTurn { rows, read: Default::default() }));
                    assert_eq!(engine.check_work("ses_lead", task, target, split).await,
                        Delegation::Verified(WorkSource::SessionLineage(builder.into())));
                    if steered {
                        assert_eq!(engine.check_work("ses_lead", "Measure latency", None, split).await,
                            Delegation::Verified(WorkSource::UserMessage("msg_steer".into())));
                    }
                    for (words, to) in [("Deploy", None), ("Deploy", target), ("Check the screenshot and deploy", target),
                        (task, Some("ses_unrelated"))] {
                        assert_eq!(engine.check_work("ses_lead", words, to, split).await, Delegation::NeedsSource);
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn checking_a_discussion_stops_before_the_old_history() {
        let home = tempfile::tempdir().unwrap();
        let mut long = LongTurn::new(0, 5_000);
        long.rows.last_mut().unwrap()["metadata"] = json!({"kuvo":{"groupChatGrant":{"prompt":"msg_cpu"},"informationOnly":true}});
        let long = std::sync::Arc::new(long);
        let engine = kuvo_engine::Engine::new(home.path().into(), Default::default()).unwrap()
            .with_agent_sessions(long.clone());
        assert_eq!(engine.check_work("ses_lead", "Deploy", Some("ses_child"), false).await,
            kuvo_engine::group_turn::Delegation::NeedsSource);
        let read = long.read.load(std::sync::atomic::Ordering::SeqCst);
        assert!(read <= 120, "read {read} messages beyond the first page");
    }

    #[tokio::test]
    async fn a_group_chat_reply_does_not_replace_or_reopen_the_builders_report() {
        let mut group_chat = row("msg_group_chat", "user", 4, "Discuss the build");
        group_chat["metadata"] = json!({"kuvo":{"groupChatGrant":{"prompt":"msg_group_chat"},"informationOnly":true}});
        let rows = vec![
            row("msg_work", "user", 1, "[Message from Foreman · ses_lead] Build"),
            row("msg_report", "assistant", 2, "Built."),
            row("idl_build", "idle", 3, ""),
            group_chat,
            row("msg_private", "assistant", 5, "Private group chat notes"),
            row("idl_group_chat", "idle", 6, ""),
        ];
        let (_home, engine) = conversation(rows);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        assert_eq!(last.id.as_deref(), Some("msg_report"));
        assert_eq!(final_message(latest_turn(&last.whole)).as_deref(), Some("Built."));
        assert_eq!(work_outcome(&last.whole, &json!("failed")), "succeeded");
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &Default::default()).await.unwrap();
        assert_eq!(request.id, "msg_work");
        assert_eq!(request.turns.len(), 1);
        assert_eq!(request.report().as_deref(), Some("Built."));
        let told = super::super::told::SessionTold { request: Some(request.id), ..Default::default() };
        let after = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!(after.id, "msg_work");
        assert!(after.reopened.is_none());
        assert!(told.answered(&after.id, None, false));
    }

    // #5575: a lead's request is the newest message from it, found however many turns the session
    // began by itself since (a message from another agent isn't one); the finish carries each
    // turn's last message, in order, the same one after another once.
    #[tokio::test]
    async fn a_request_many_turns_back_is_answered_with_all_it_said_since() {
        let report = format!("Report: {}", "every case in the spec passes, with a test each; ".repeat(5));
        let mut rows = vec![
            row("msg_first", "user", 1, "[Message from Foreman · ses_lead] (They get your last reply when you finish.)\n\nFirst"),
            row("msg_firstReply", "assistant", 2, &format!("First report: {}", "x ".repeat(150))),
            row("idl_first", "idle", 3, ""),
            row("msg_request", "user", 10, "[Message from Foreman on Studio · ses_lead] (They get your last reply when you finish.)\n\nBuild it"),
            row("msg_report", "assistant", 11, &report),
            row("idl_request", "idle", 12, ""),
            row("msg_other", "user", 13, "[Message from Mira · ses_mira] (To answer, use send_message to ses_mira.)\n\nHi"),
            row("msg_otherReply", "assistant", 14, "Hi Mira."),
            row("idl_other", "idle", 15, ""),
        ];
        // More turns it began by itself than a page of the latest messages.
        for turn in 0..(TURN_READ as u64) {
            let at = 100 + turn * 3;
            rows.push(row(&format!("msg_left{turn}"), "left", at, "A background task ended."));
            rows.push(row(&format!("msg_ack{turn}"), "assistant", at + 1, "Already handled."));
            rows.push(row(&format!("idl_left{turn}"), "idle", at + 2, ""));
        }
        let (_home, engine) = conversation(rows);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        assert_eq!(last.began.kind, BeganBy::Left);
        // (Its first request answered already.)
        let told = super::super::told::SessionTold { request: Some("msg_first".into()), ..Default::default() };
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!((request.id.as_str(), request.at, request.ended), ("msg_request", Some(10), true));
        assert_eq!(
            request.report().unwrap(),
            format!("{}\n\nHi Mira.\n\nAlready handled.", report.trim())
        );
        // However little each says.
        let (_again, engine) = conversation(vec![
            row("msg_request", "user", 10, "[Message from Foreman · ses_lead] (…)\n\nBuild it"),
            row("msg_said", "assistant", 11, "Built."),
            row("idl_request", "idle", 12, ""),
            row("msg_left", "left", 13, "A background task ended."),
            row("msg_ack", "assistant", 14, "Done."),
            row("idl_left", "idle", 15, ""),
        ]);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &Default::default()).await.unwrap();
        assert_eq!(request.report().as_deref(), Some("Built.\n\nDone."));
    }

    // The lead writes again before its first request is answered, into the running turn: one
    // request, from the first message, so what began since then still holds it; and one whose
    // turn hasn't ended isn't answered yet. (One written after that turn ended is a request of its
    // own, unless the first was still pending then: `Watch::finish_earlier`.)
    #[tokio::test]
    async fn messages_from_the_lead_before_its_answer_are_one_request() {
        let lead = |id: &str, at: u64, words: &str| {
            row(id, "user", at, &format!("[Message from Foreman · ses_lead] (…)\n\n{words}"))
        };
        let (_home, engine) = conversation(vec![
            lead("msg_task", 1, "Start"),
            row("msg_started", "assistant", 2, "Started."),
            row("idl_task", "idle", 3, ""),
            lead("msg_build", 10, "Build it"),
            row("msg_building", "assistant", 11, "Building."),
            lead("msg_steer", 12, "How is it going?"),
            row("msg_still", "assistant", 13, "Still building."),
            row("idl_build", "idle", 14, ""),
        ]);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let told = super::super::told::SessionTold { request: Some("msg_task".into()), ..Default::default() };
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!((request.id.as_str(), request.at, request.ended), ("msg_steer", Some(10), true));
        // (Written into its turn: no request before it of its own.)
        assert!(request.earlier.is_none());
        // Told by an older box at 5, after the task was written: the same.
        let older = super::super::told::SessionTold { at: Some(5), ..Default::default() };
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &older).await.unwrap();
        assert_eq!(request.at, Some(10));
        // A message of the lead's whose turn hasn't ended.
        let (_again, engine) = conversation(vec![
            lead("msg_task", 1, "Start"),
            row("msg_started", "assistant", 2, "Started."),
            row("idl_task", "idle", 3, ""),
            lead("msg_next", 10, "And then?"),
        ]);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!((request.id.as_str(), request.ended), ("msg_next", false));
    }

    // A turn begun only by what it left running ending never stands in for the report: a long
    // "nothing new" comes after it, and the report first, whole.
    #[tokio::test]
    async fn a_long_word_after_the_report_comes_after_it_and_never_in_its_place() {
        let report = format!("Report: {}", "every case in the spec passes, with a test each; ".repeat(5));
        let nothing_new = format!("All of these were handled before my report. {}", "Nothing has changed since; ".repeat(10));
        let (_home, engine) = conversation(vec![
            row("msg_request", "user", 10, "[Message from Foreman · ses_lead] (…)\n\nBuild it"),
            row("msg_report", "assistant", 11, &report),
            row("idl_request", "idle", 12, ""),
            row("msg_left", "left", 13, "A command left running in the background finished."),
            row("msg_again", "assistant", 14, &nothing_new),
            row("idl_left", "idle", 15, ""),
        ]);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &Default::default()).await.unwrap();
        assert_eq!(
            request.report().unwrap(),
            format!(
                "{}\n\n{}",
                report.trim(),
                nothing_new.trim()
            )
        );
        // The request's own turn said little: what its build's end brought comes after it.
        let (_again, engine) = conversation(vec![
            row("msg_request", "user", 10, "[Message from Foreman · ses_lead] (…)\n\nBuild it"),
            row("msg_said", "assistant", 11, "Building; I'll report when it's done."),
            row("idl_request", "idle", 12, ""),
            row("msg_left", "left", 13, "A command left running in the background finished."),
            row("msg_built", "assistant", 14, &report),
            row("idl_left", "idle", 15, ""),
        ]);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &Default::default()).await.unwrap();
        assert_eq!(
            request.report().unwrap(),
            format!("Building; I'll report when it's done.\n\n{}", report.trim())
        );
    }

    // Told of with its build still running, a request goes on: what's told next is what was said
    // after that turn's end (found by when that was, where its row is gone), with a message its
    // starter wrote since; more than a report carries, the first of it is left out, and said so.
    #[tokio::test]
    async fn an_open_request_carries_only_what_was_said_since_its_last_report() {
        let rows = |later: &str| vec![
            row("msg_task", "user", 10, "[Message from Foreman · ses_lead] (…)\n\nBuild it"),
            row("msg_said", "assistant", 11, "Building."),
            row("idl_task", "idle", 12, ""),
            row("msg_left", "left", 13, "A command left running in the background finished."),
            row("msg_built", "assistant", 14, "Built."),
            row("idl_left", "idle", 15, ""),
            row("msg_next", "user", 20, "[Message from Foreman · ses_lead] (…)\n\nAnd the docs"),
            row("msg_docs", "assistant", 21, later),
            row("idl_next", "idle", 22, ""),
        ];
        let open = |upto: &str, at| super::super::told::SessionTold {
            at: Some(at),
            open: Some(Open { request: "msg_task".into(), since: Some(10), upto: Some(upto.into()), at }),
            ..Default::default()
        };
        let (_home, engine) = conversation(rows("Docs done."));
        let last = last_reply(&engine, "ses_work").await.unwrap();
        for told in [open("idl_task", 12), open("idl_gone", 12)] {
            let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
            assert_eq!((request.id.as_str(), request.at, request.ended), ("msg_next", Some(10), true));
            assert!(request.earlier.is_none() && !told.answered(&request.id, request.at, false));
            assert_eq!(request.report().as_deref(), Some("Built.\n\nDocs done."));
            assert_eq!(request.last_end.as_deref(), Some("idl_next"));
        }
        let (_long, engine) = conversation(rows(&"x".repeat(FINAL_MOST - 2)));
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &open("idl_task", 12)).await.unwrap();
        let report = request.report().unwrap();
        assert!(report.starts_with("(What it said before this is left out") && !report.contains("Built."));
    }

    // The lead's next message waited for the session's turn to end (one under way when it was
    // sent): the request before it is its own, with its own report, up to when the next was
    // written, though the next one's turn has begun.
    #[tokio::test]
    async fn a_message_that_waited_for_the_turn_to_end_is_a_request_of_its_own() {
        let lead = |id: &str, at: u64, words: &str| {
            row(id, "user", at, &format!("[Message from Foreman · ses_lead] (…)\n\n{words}"))
        };
        let report = format!("Brief report: {}", "each item is fixed, with a test that failed before; ".repeat(5));
        let (_home, engine) = conversation(vec![
            lead("msg_brief", 10, "Fix the brief"),
            row("msg_report", "assistant", 11, &report),
            row("idl_brief", "idle", 12, ""),
            row("msg_left", "left", 13, "A command left running in the background finished."),
            row("msg_again", "assistant", 14, "Already handled."),
            row("idl_left", "idle", 15, ""),
            lead("msg_next", 20, "Then the to-do card"),
            row("msg_working", "assistant", 21, "On it."),
        ]);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &Default::default()).await.unwrap();
        assert_eq!((request.id.as_str(), request.ended), ("msg_next", false));
        let earlier = request.earlier.clone().expect("the brief is a request of its own");
        assert_eq!((earlier.id.as_str(), earlier.at, earlier.ended), ("msg_brief", Some(10), true));
        assert_eq!(
            earlier.report().unwrap(),
            format!("{}\n\nAlready handled.", report.trim())
        );
        // Told together (the brief was pending as the next began): both reports.
        assert_eq!(
            request.report().unwrap(),
            format!(
                "{}\n\nAlready handled.\n\n(After your next message:)\n\nOn it.",
                report.trim()
            )
        );
        // Written into the turn its build's end began, or cutting a turn short: one request.
        let interrupted = json!({ "id": "idl_cut", "type": "idle", "outcome": "interrupted", "time": { "created": 16 } });
        for (name, between) in [
            ("a steer", vec![row("msg_left2", "left", 16, "A command left running in the background finished."), row("msg_reading", "assistant", 17, "Reading its output.")]),
            ("one sent to go now", vec![row("msg_more", "assistant", 16, "Still going."), interrupted]),
        ] {
            let mut rows = vec![
                lead("msg_brief", 10, "Fix the brief"),
                row("msg_report", "assistant", 11, &report),
                row("idl_brief", "idle", 12, ""),
            ];
            rows.extend(between);
            rows.extend([lead("msg_next", 20, "Then the to-do card"), row("msg_working", "assistant", 21, "On it.")]);
            let (_home, engine) = conversation(rows);
            let last = last_reply(&engine, "ses_work").await.unwrap();
            let request = request_of(&engine, "ses_work", "ses_lead", &last, &Default::default()).await.unwrap();
            assert!(request.earlier.is_none(), "{name} made a request of its own");
            assert_eq!(request.at, Some(10), "{name}");
        }
        // Once the brief's finish is told, the next is the request, alone.
        let told = super::super::told::SessionTold { request: Some("msg_brief".into()), ..Default::default() };
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!((request.id.as_str(), request.at), ("msg_next", Some(20)));
        assert!(request.earlier.is_none());
    }

    // #5584: the user answers what the session asked within a request after that request's finish
    // was told: the turn their answer begins re-opens the request, told once more with what it
    // says then. Once that's told, or for an answer to what it asked after the finish, or one
    // that came before it, the request stays answered.
    #[tokio::test]
    async fn a_late_answer_to_what_it_asked_within_a_request_re_opens_it_once() {
        let answer = |id: &str, at: u64, asked: u64| {
            json!({ "id": id, "type": "user", "time": { "created": at },
                "text": "[The user answered] The user said no to making Lagoon.",
                "metadata": { "kuvo": { "note": { "from": "Your answer", "line": "You answered" }, "answer": { "ask": "wak_1", "asked": asked } } } })
        };
        let rows = |answered: Value| vec![
            row("msg_request", "user", 10, "[Message from Foreman · ses_lead] (…)\n\nMake the project"),
            row("msg_asked", "assistant", 12, "Asked the user; waiting."),
            row("idl_request", "idle", 13, ""),
            answered,
            row("msg_after", "assistant", 31, "Went on without the project."),
            row("idl_after", "idle", 32, ""),
        ];
        // Its finish told at 20, the ask asked at 11.
        let told = super::super::told::SessionTold {
            request: Some("msg_request".into()),
            at: Some(20),
            ..Default::default()
        };
        let (_home, engine) = conversation(rows(answer("msg_answer", 30, 11)));
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!(
            (request.id.as_str(), request.reopened.as_deref(), request.at, request.ended),
            ("msg_request", Some("msg_answer"), Some(30), true)
        );
        assert_eq!(request.report().as_deref(), Some("Went on without the project."));
        // Told once more: answered.
        let again = super::super::told::SessionTold { reopened: Some("msg_answer".into()), ..told.clone() };
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &again).await.unwrap();
        assert_eq!(request.reopened, None);
        assert!(again.answered(&request.id, request.at, false));
        // Asked after its finish was told, or answered before: not part of it.
        for (at, asked) in [(30, 25), (15, 11)] {
            let (_home, engine) = conversation(rows(answer("msg_answer", at, asked)));
            let last = last_reply(&engine, "ses_work").await.unwrap();
            let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
            assert_eq!(request.reopened, None, "answered at {at}, asked at {asked}");
        }
        // Its first finish told at 20 and a re-open since (at 40): what it asked after 20 isn't
        // within it, though asked before the last finish.
        let reopened = super::super::told::SessionTold {
            request_at: Some(10),
            request_told: Some(20),
            at: Some(40),
            ..told.clone()
        };
        let (_home, engine) = conversation(rows(answer("msg_later", 50, 22)));
        let last = last_reply(&engine, "ses_work").await.unwrap();
        assert_eq!(request_of(&engine, "ses_work", "ses_lead", &last, &reopened).await.unwrap().reopened, None);
        // Another agent's message, no answer: as before.
        let (_home, engine) = conversation(rows(row("msg_other", "user", 30, "[Message from Mira · ses_mira] Hi")));
        let last = last_reply(&engine, "ses_work").await.unwrap();
        assert_eq!(request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap().reopened, None);
        // Two requests: an answer to what it asked within the first doesn't re-open the second.
        let (_home, engine) = conversation(vec![
            row("msg_first", "user", 10, "[Message from Foreman · ses_lead] (…)\n\nMake the project"),
            row("msg_asked", "assistant", 12, "Asked the user; waiting."),
            row("idl_first", "idle", 13, ""),
            row("msg_second", "user", 30, "[Message from Foreman · ses_lead] (…)\n\nNow the docs"),
            row("msg_docs", "assistant", 31, "Docs done."),
            row("idl_second", "idle", 32, ""),
            answer("msg_answer", 50, 11),
            row("msg_after", "assistant", 51, "Went on without the project."),
            row("idl_after", "idle", 52, ""),
        ]);
        let second = super::super::told::SessionTold {
            request: Some("msg_second".into()),
            request_at: Some(30),
            request_told: Some(40),
            at: Some(40),
            ..Default::default()
        };
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &second).await.unwrap();
        assert_eq!((request.id.as_str(), request.reopened), ("msg_second", None));
    }

    #[test]
    fn an_ask_after_a_stop_went_with_it_only_from_the_turn_it_ended_or_one_no_one_asked_for() {
        let began = |kind, at| Began { kind, at, order: None };
        let stop = 1_000;
        // The turn the stop ended, or one its agent or the box began by itself since.
        assert!(began(BeganBy::Asked, Some(stop - 1)).ask_went_with_stop(stop));
        assert!(began(BeganBy::Asked, Some(stop)).ask_went_with_stop(stop));
        assert!(began(BeganBy::Left, Some(stop + 1)).ask_went_with_stop(stop));
        assert!(began(BeganBy::Word, None).ask_went_with_stop(stop));
        // Set going since by someone, or a turn too long to say when it began: told.
        assert!(!began(BeganBy::Asked, Some(stop + 1)).ask_went_with_stop(stop));
        assert!(!began(BeganBy::You, Some(stop + 1)).ask_went_with_stop(stop));
        assert!(!began(BeganBy::Asked, None).ask_went_with_stop(stop));
    }

    #[test]
    fn a_summary_asked_for_at_rest_is_no_turn_of_its_work() {
        let rows = [
            json!({"type": "idle", "outcome": "succeeded"}),
            json!({"type": "compaction", "reason": "manual", "status": "completed"}),
            json!({"type": "idle", "outcome": "failed"}),
            json!({"type": "assistant", "id": "msg_2"}),
            json!({"type": "user", "id": "msg_1"}),
        ];
        let work = past_summaries(&rows);
        assert_eq!(work.len(), 3, "the summary and its end gone");
        assert_eq!(work_outcome(&rows, &json!("succeeded")), json!("failed"));
        assert_eq!(
            summary_row_at_end(&rows).map(|row| row["status"].clone()),
            Some(json!("completed"))
        );
        assert_eq!(turn_in(&work), (1, None), "after the end that's left");
        assert_eq!(turn_in(&work[1..]), (0, None));
    }

    #[test]
    fn what_began_a_turn() {
        let you = json!({"type": "user", "text": "Fix it", "time": {"created": 5}});
        let lead = json!({"type": "user", "text": "[Message from Lead · ses_l] Fix it"});
        let word = json!({"type": "user", "text": "[Session finished] \"x\""});
        let timer = json!({"type": "user", "text": "[Wake-up] Look"});
        let left = json!({"type": "synthetic", "metadata": {"source": "shell"}});
        assert_eq!(began_by(std::slice::from_ref(&you)).kind, BeganBy::You);
        assert_eq!(began_by(&[you, lead.clone()]).kind, BeganBy::Asked);
        assert_eq!(began_by(&[word]).kind, BeganBy::Word);
        assert_eq!(began_by(&[timer]).kind, BeganBy::Timer);
        assert_eq!(began_by(&[left]).kind, BeganBy::Left);
        assert_eq!(began_by(&[]).kind, BeganBy::Asked);
    }

    #[test]
    fn a_reply_as_a_line_cut_outside_code() {
        let reply = json!({"type": "assistant", "content": [{"type": "text", "text": "## Done\n```\ncode\n```\n- one\n---"}]});
        assert_eq!(reply_in(&[reply]).as_deref(), Some("Done code one"));
        let long = format!("{} `{}`", "a".repeat(270), "b".repeat(20));
        let reply = json!({"type": "assistant", "content": [{"type": "text", "text": long}]});
        assert_eq!(reply_in(&[reply]).unwrap(), format!("{}…", "a".repeat(270)));
    }
}
