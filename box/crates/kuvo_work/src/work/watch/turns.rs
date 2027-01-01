//! A session's latest turn as its starter hears of it: past the summaries you asked for (which end
//! turns of their own, with nothing done to tell of), what began it and what it said; and the
//! starter's request it answers (`Request`), with its report. Conversations here are newest
//! first, as the agents' recent rows give them.

use kuvo_engine::BotEngine;
use serde_json::Value;

use super::{background::Running, told::{End, Open, SessionTold}};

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

impl LastReply {
    /// Whether its last turn failed or was only just cut short: it finishes once it goes on.
    pub fn may_go_on(&self) -> bool {
        self.ended_as("failed") || self.cut_short() && !self.quiet_since_its_end()
    }

    /// Whether its last turn was cut short.
    pub fn cut_short(&self) -> bool {
        self.ended_as("interrupted")
    }

    fn ended_as(&self, outcome: &str) -> bool {
        let end = last_turn_end(&self.whole).unwrap_or_default();
        !self.under_way && work_outcome(&self.whole, &end["outcome"]) == outcome
    }

    fn quiet_since_its_end(&self) -> bool {
        let ended = last_turn_end(&self.whole).and_then(|end| end["time"]["created"].as_f64()).unwrap_or(0.);
        super::told::now().saturating_sub(ended as u64) >= super::due::QUIET
    }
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
    /// Where it ended; none while it's under way.
    pub end: Option<End>,
    pub whole: Vec<Value>,
}

impl LastReply {
    /// Its newest message, as where its turn under way ends: what a stop tells goes up to there.
    pub fn so_far(&self) -> Option<End> {
        let newest = past_summaries(&self.whole).first()?["id"].as_str()?.to_owned();
        self.under_way.then(|| End { id: newest, at: super::told::now() })
    }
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
        end: from.checked_sub(1).and_then(|at| end_of(&messages[at])),
        whole,
    })
}

/// The turn's end `row` is, if it's one.
fn end_of(row: &Value) -> Option<End> {
    let id = row["id"].as_str().filter(|_| row["type"] == "idle")?;
    Some(End { id: id.to_owned(), at: time_of(Some(row))? })
}

/// Where the latest turn of `rows` (newest first) to have ended did.
fn end_in(rows: &[Value]) -> Option<End> {
    rows.iter().find(|row| row["type"] == "idle").and_then(end_of)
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

pub use kuvo_engine::preview::cut;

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
    let mut end = |turn: &mut Vec<Value>, previous: Option<&Value>| {
        if turn.iter().any(of_turn) {
            let theirs = turn
                .iter()
                .any(|row| from_starter(row, starter) || late_answer(row).is_some());
            let began = began_by(turn).kind;
            // A separate question between the request and its command's
            // result belongs to the person. Keep a retry of a failed turn,
            // a card answer and instructions given during the request.
            let personal = !theirs && began == BeganBy::You
                && previous.is_some_and(|idle| idle["outcome"] != "failed" && idle["outcome"] != "interrupted");
            turns.push(TurnSaid {
                left: !theirs && began == BeganBy::Left,
                said: if personal || only_service_results(turn) { None } else { final_message(turn) },
            });
        }
        turn.clear();
    };
    for row in rows {
        if row["type"] == "idle" {
            end(&mut turn, Some(row));
        } else {
            turn.push(row.clone());
        }
    }
    end(&mut turn, None);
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

/// A lead's request of a session it started, from what came since its conversation was last dealt
/// with (`SessionTold::through`): the newest of its starter's messages (`id`), when the first was
/// written (`at`, `order`), whether its turn has ended, and each turn since, newest first.
///
/// A request that was told of and isn't finished (`told::Open`) goes on with what came since,
/// whoever began it, and with what its starter wrote since, as one request from the first on.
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
    /// First input of this request, excluding any separate earlier request.
    pub since: Option<u64>,
    pub order: Option<super::background::WorkOrder>,
    pub ended: bool,
    pub turns: Vec<TurnSaid>,
    pub reopened: Option<String>,
    pub earlier: Option<Box<Request>>,
    /// The end of its latest turn since its last report; none for none.
    pub last_end: Option<End>,
    /// No request of its starter's: what the session did by itself since its last one was told.
    pub by_itself: bool,
    /// Up to where an older box told of it, where that's still to be noted.
    pub from: Option<End>,
}

impl Request {
    /// It, as told of now and still to finish, with `running` left going on.
    pub fn told_with(&self, running: &Running) -> Open {
        Open {
            request: self.id.clone(),
            since: self.at,
            at: Some(super::told::now()),
            until: Some(running.until()),
        }
    }

    /// It, as still to finish though its turn failed: `was` it told of before that?
    pub fn failed(&self, was: Option<&Open>) -> Open {
        Open { request: self.id.clone(), since: self.at, at: was.and_then(|open| open.at), until: None }
    }

    /// The request whose newest message is at `newest` in `news` (newest first, past the
    /// summaries), the first of its messages at `first`; with one still `open`, that one going on.
    fn at(news: &[Value], newest: usize, first: usize, starter: &str, open: Option<&Open>) -> Option<Self> {
        let asked = &news[first];
        let at = open.and_then(|open| open.since).or(time_of(Some(asked)));
        let from = if open.is_some() { news.len() } else { first + 1 };
        let next = next_request(news, newest, first, starter);
        let earlier = next.and_then(|next| {
            let own_newest = (next + 1..=first).find(|at| from_starter(&news[*at], starter))?;
            let rows = &news[next + 1..from];
            Some(Box::new(Self {
                id: news[own_newest]["id"].as_str()?.to_owned(),
                at,
                since: time_of(Some(asked)),
                order: order_of(asked),
                ended: true,
                turns: turns_in(rows, starter),
                reopened: None,
                earlier: None,
                last_end: end_in(rows),
                by_itself: false,
                from: None,
            }))
        });
        // (From the next one on, where the first is a request of its own.)
        let from = next.filter(|_| earlier.is_some()).map_or(from, |next| next + 1);
        let last_end = end_in(&news[..newest]);
        Some(Self {
            id: news[newest]["id"].as_str()?.to_owned(),
            at,
            since: time_of(news.get(next.unwrap_or(first))),
            order: order_of(asked),
            ended: last_end.is_some(),
            turns: turns_in(&news[..from], starter),
            reopened: None,
            earlier,
            last_end,
            by_itself: false,
            from: None,
        })
    }

    /// The one still `open`, with what came since its last report (`news`).
    fn going_on(open: &Open, news: &[Value], starter: &str) -> Self {
        Self {
            id: open.request.clone(),
            at: open.since,
            since: open.since,
            order: None,
            ended: true,
            turns: turns_in(news, starter),
            reopened: None,
            earlier: None,
            last_end: end_in(news),
            by_itself: false,
            from: None,
        }
    }

    /// The request whose finish `told` was told, re-opened by the user's late answers since
    /// (`late_answer`) to what the session asked within it, after it was first written (`asked`,
    /// where `told` doesn't keep that) and before its finish was first told: the turns since the
    /// first of those not told yet. None where there's no such answer.
    fn reopened(news: &[Value], asked: Option<u64>, starter: &str, told: &SessionTold) -> Option<Self> {
        let id = told.request.clone()?;
        let told_at = told.request_told.or(told.at)?;
        let first = told.request_at.or(asked);
        // (What the last finish told covers: answers up to it.)
        let since = news.iter().take_while(|row| told.reopened.is_none() || row["id"].as_str() != told.reopened.as_deref());
        let answers: Vec<usize> = since
            .enumerate()
            .filter(|(_, row)| {
                late_answer(row).is_some_and(|asked| first.is_none_or(|first| asked >= first) && asked <= told_at)
                    && time_of(Some(row)).is_some_and(|written| written > told_at)
            })
            .map(|(at, _)| at)
            .collect();
        let (newest, first) = (*answers.first()?, *answers.last()?);
        let last_end = end_in(&news[..newest]);
        Some(Self {
            id,
            at: time_of(Some(&news[first])),
            since: time_of(Some(&news[first])),
            order: order_of(&news[first]),
            ended: last_end.is_some(),
            turns: turns_in(&news[..=first], starter),
            reopened: news[newest]["id"].as_str().map(str::to_owned),
            earlier: None,
            last_end,
            by_itself: false,
            from: None,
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

/// Where in `work` (newest first) what was dealt with begins, as `told` keeps it: the end of the
/// turn it was told through, or the request answered last (a stop answers one before its turn
/// ends), by when that was where the row is gone. None where what was read doesn't reach it.
/// `held`: a finish waits.
fn dealt_with(work: &[Value], starter: &str, told: &SessionTold, held: bool) -> Option<usize> {
    let ended = |by: u64, how: fn(&Value) -> bool| {
        work.iter().position(|row| end_of(row).is_some_and(|end| end.at <= by) && how(row))
    };
    if told.through.is_some() || told.request.is_some() {
        let through = told.through.as_ref().map(|end| end.id.as_str());
        let marks = [through, told.request.as_deref()];
        let marked = work.iter().position(|row| row["id"].is_string() && marks.contains(&row["id"].as_str()));
        let by = told.through.as_ref().map(|end| end.at).or(told.request_told).or(told.at);
        return marked.or_else(|| ended(by?, |_| true));
    }
    // COMPAT(2027-03-11): As older boxes kept it: only when a finish or failure was told, its request not noted
    // (one waiting is of the newest message); or nothing at all, as they let go of the oldest,
    // though what ended well by then was told.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    match told.at {
        _ if told.open.is_some() => None,
        Some(_) if held => work.iter().position(|row| from_starter(row, starter)).map(|at| at + 1),
        Some(at) => ended(at, |_| true),
        None if held => None,
        None => ended(told.told_until?, |row| row["outcome"] == "succeeded"),
    }
}

/// A session's messages (newest first, past the summaries), read back from `last` to where what
/// was dealt with begins (`dealt_with`), and where that is: a page at a time, `REQUEST_READ`
/// messages at most, then whole. An error where they can't be read.
async fn since_told(
    engine: &BotEngine,
    session: &str,
    starter: &str,
    last: &LastReply,
    told: &SessionTold,
    held: bool,
) -> Result<(Vec<Value>, usize), ()> {
    let mut rows = last.whole.clone();
    let mut whole = false;
    loop {
        let work = past_summaries(&rows);
        if let Some(at) = dealt_with(&work, starter, told, held) {
            return Ok((work, at));
        }
        let oldest = rows.iter().rev().find_map(|row| row["id"].as_str()).map(str::to_owned);
        if whole || oldest.is_none() {
            let all = work.len();
            return Ok((work, all));
        }
        let page = match oldest.filter(|_| rows.len() < REQUEST_READ) {
            Some(oldest) => engine.agent_before(session, &oldest, TURN_READ).await.map(|page| {
                let page = page.into_iter().filter(|row| {
                    row["id"].is_string() && row["id"].as_str() != Some(&oldest)
                });
                page.collect::<Vec<_>>()
            }),
            None => None,
        };
        match page {
            // (Its start reached.)
            Some(page) if page.is_empty() => whole = true,
            Some(page) => rows.extend(page),
            None => {
                // (Where it can't be read a page at a time, or past that many: all of it.)
                rows = engine.agent_transcript(session).await.ok_or(())?;
                rows.retain(|row| row["id"].is_string());
                whole = true;
            }
        }
    }
}

/// The request of `starter`'s that a session works on now: what it wrote since its conversation was
/// last dealt with, one still open, or one the user's late answer re-opened. None where nothing of
/// its starter's is still to be told; an error where its conversation can't be read. `held`: a
/// finish of it waits.
pub async fn request_of(
    engine: &BotEngine,
    session: &str,
    starter: &str,
    last: &LastReply,
    told: &SessionTold,
    held: bool,
) -> Result<Option<Request>, ()> {
    let (work, dealt) = since_told(engine, session, starter, last, told, held).await?;
    let news = &work[..dealt];
    let open = told.open.as_ref();
    // (Told of as its turn failed, its own message isn't a new one.)
    let told_of = open.and_then(|open| news.iter().position(|row| row["id"].as_str() == Some(&open.request)));
    let asked = |at: &usize| from_starter(&news[*at], starter);
    let newest = (0..told_of.unwrap_or(dealt)).find(asked);
    let first = (0..told_of.unwrap_or(dealt)).rfind(asked);
    if let (Some(newest), Some(first)) = (newest, first) {
        return Ok(Request::at(news, newest, first, starter, open));
    }
    if let Some(open) = open {
        return Ok(Some(Request::going_on(open, news, starter)));
    }
    let written = work.iter().find(|row| row["id"].is_string() && row["id"].as_str() == told.request.as_deref());
    if let Some(reopened) = Request::reopened(news, time_of(written), starter, told) {
        return Ok(Some(reopened));
    }
    by_itself(engine, session, &work, dealt, told).await
}

// The owner still hears the exit of a service. Its starter already
// received the answer, so that exit alone isn't another report.
fn only_service_results(turn: &[Value]) -> bool {
    let mut inputs = turn.iter().filter(|row| matches!(row["type"].as_str(), Some("user" | "synthetic"))).peekable();
    inputs.peek().is_some() && inputs.all(|row| row["metadata"]["kuvo"]["serviceResult"] == true)
}

/// Whose a turn is, by who wrote in it: the person (false, also with an agent's message in it), or
/// another agent, the starter among them (true). None where nobody did: it goes on with what the
/// last of them asked, as an answer to what it asked itself does.
fn anothers(turn: &[Value]) -> Option<bool> {
    let answers = |row: &Value| {
        let text = row["text"].as_str().unwrap_or_default();
        ["[The user ", "[Decision changed]"].iter().any(|start| text.starts_with(start))
    };
    if turn.iter().any(|row| kuvo_store::message_origin::persons_word(row) && !answers(row)) {
        return Some(false);
    }
    let by_agent = |row: &Value| {
        let text = row["text"].as_str().unwrap_or_default();
        row["type"] == "user" && ["[Message from ", "[Work from "].iter().any(|start| text.starts_with(start))
    };
    turn.iter().any(by_agent).then_some(true)
}

/// As `anothers`, of what was written last before `rows` (newest first) and what's before them:
/// where nobody is found, it's the starter's, whose task began the conversation. An error where
/// that can't be read.
async fn anothers_before(engine: &BotEngine, session: &str, rows: &[Value], read: Option<&str>) -> Result<bool, ()> {
    let whose = |rows: &[Value]| rows.iter().find_map(|row| anothers(std::slice::from_ref(row)));
    let mut found = whose(rows);
    let mut oldest = read.map(str::to_owned);
    while found.is_none() {
        let Some(before) = oldest.take() else { break };
        let page = engine.agent_before(session, &before, TURN_READ).await.ok_or(())?;
        found = whose(&page);
        oldest = page.iter().rev().find_map(|row| row["id"].as_str()).filter(|id| *id != before).map(str::to_owned);
    }
    Ok(found.unwrap_or(true))
}

/// What a session whose request was answered did since, all but the person's own turns and what
/// follows from them, where any of it says something new. `work`: its messages, newest first,
/// `dealt` where what was dealt with begins.
async fn by_itself(engine: &BotEngine, session: &str, work: &[Value], dealt: usize, told: &SessionTold) -> Result<Option<Request>, ()> {
    let mut dealt = dealt;
    let mut by = 0;
    let mut from_there = None;
    if told.through.is_none() {
        // COMPAT(2027-03-11): As older boxes kept it: up to the reply they noted, and all that ended by when they
        // last told of it, was dealt with, as was the request's own turn.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        let first = work[..dealt].iter().rev().find_map(end_of).map(|end| end.at);
        let reply = work.iter().position(|row| row["id"].is_string() && row["id"].as_str() == told.reply.as_deref());
        if let Some(end) = reply.and_then(|reply| work[..reply].iter().rposition(|row| row["type"] == "idle")) {
            dealt = dealt.min(end);
        }
        by = told.request_told.max(told.at).max(told.told_until).max(first.filter(|_| told.request.is_some())).unwrap_or(0);
        let told_by = |(at, row): (usize, &Value)| end_of(row).filter(|end| at >= dealt || end.at <= by);
        from_there = work.iter().enumerate().find_map(told_by);
    }
    let (told_of, news) = (&work[dealt..], &work[..dealt]);
    let before = final_message(latest_turn(told_of));
    let oldest = work.iter().rev().find_map(|row| row["id"].as_str());
    let mut theirs: Option<bool> = None;
    let mut turns = Vec::new();
    let (mut first, mut last_end, mut ended) = (None, None, true);
    let mut from = news.len();
    // (The oldest first, each with where it ended.)
    let ends = (0..news.len()).rev().filter(|at| news[*at]["type"] == "idle").map(Some).chain([None]);
    for end in ends {
        let turn = &news[end.map_or(0, |at| at + 1)..from];
        from = end.unwrap_or(0);
        let its_end = end.and_then(|at| end_of(&news[at]));
        if !turn.iter().any(of_turn) {
            continue;
        }
        if only_service_results(turn) {
            continue;
        }
        let whose = match anothers(turn).or(theirs) {
            Some(whose) => whose,
            None => anothers_before(engine, session, told_of, oldest).await?,
        };
        theirs = Some(whose);
        if !whose || its_end.as_ref().is_some_and(|end| end.at <= by) {
            continue;
        }
        let said = final_message(turn).filter(|said| Some(said) != before.as_ref());
        first = first.or(turn.last());
        ended = its_end.is_some();
        last_end = its_end.or(last_end);
        turns.push(TurnSaid { left: began_by(turn).kind == BeganBy::Left, said });
    }
    turns.reverse();
    if ended && turns.iter().all(|turn| turn.said.is_none()) {
        return Ok(None);
    }
    let Some(first) = first else { return Ok(None) };
    let Some(id) = told.request.clone().or_else(|| first["id"].as_str().map(str::to_owned)) else { return Ok(None) };
    Ok(Some(Request {
        id,
        at: time_of(Some(first)),
        // (Whatever still runs, it goes on with that.)
        since: Some(0),
        order: None,
        ended,
        turns,
        reopened: None,
        earlier: None,
        last_end,
        by_itself: true,
        from: from_there,
    }))
}

/// What an open request that was over at `until` still has to say: of the turns since its last
/// report that began by then. None where the session's latest turn did too, or it can't be read.
pub async fn said_by(
    engine: &BotEngine,
    session: &str,
    starter: &str,
    last: &LastReply,
    told: &SessionTold,
) -> Option<Request> {
    let open = told.open.as_ref()?;
    let until = open.until?;
    if last.began.at.is_none_or(|began| began <= until) {
        return None;
    }
    let (work, dealt) = since_told(engine, session, starter, last, told, false).await.ok()?;
    let (mut from, mut began) = (dealt, None);
    for (at, row) in work[..dealt].iter().enumerate().rev() {
        if row["type"] == "idle" {
            (from, began) = (at, None);
        } else if began.is_none() && of_turn(row) {
            began = time_of(Some(row));
            if began.is_some_and(|began| began > until) {
                break;
            }
        }
    }
    Some(Request::going_on(open, &work[from..dealt], starter))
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

    async fn request_of(engine: &BotEngine, session: &str, starter: &str, last: &LastReply, told: &SessionTold) -> Option<Request> {
        super::request_of(engine, session, starter, last, told, false).await.unwrap()
    }

    fn end(id: &str, at: u64) -> Option<End> {
        Some(End { id: id.into(), at })
    }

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
    async fn a_group_chat_reply_does_not_replace_or_reopen_the_builders_report() {
        let mut group_chat = row("msg_group_chat", "user", 4, "Discuss the build");
        group_chat["metadata"] = json!({"kuvo":{"groupChatGrant":{"prompt":"msg_group_chat"}}});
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
        let told = SessionTold { request: Some(request.id), ..Default::default() };
        assert!(request_of(&engine, "ses_work", "ses_lead", &last, &told).await.is_none());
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
        let told = SessionTold { request: Some("msg_first".into()), ..Default::default() };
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
        let told = SessionTold { request: Some("msg_task".into()), ..Default::default() };
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!((request.id.as_str(), request.at, request.ended), ("msg_steer", Some(10), true));
        assert_eq!(request.since, Some(10));
        // (Written into its turn: no request before it of its own.)
        assert!(request.earlier.is_none());
        // Told by an older box at 5, after the task was written: the same.
        let older = SessionTold { at: Some(5), ..Default::default() };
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
        let open = |upto: &str, at| SessionTold {
            at: Some(at),
            through: end(upto, at),
            open: Some(Open { request: "msg_task".into(), since: Some(10), at: Some(at), until: None }),
            ..Default::default()
        };
        let (_home, engine) = conversation(rows("Docs done."));
        let last = last_reply(&engine, "ses_work").await.unwrap();
        for told in [open("idl_task", 12), open("idl_gone", 12)] {
            let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
            assert_eq!((request.id.as_str(), request.at, request.ended), ("msg_next", Some(10), true));
            assert_eq!(request.since, Some(20));
            assert!(request.earlier.is_none());
            assert_eq!(request.report().as_deref(), Some("Built.\n\nDocs done."));
            assert_eq!(request.last_end, end("idl_next", 22));
        }
        let (_long, engine) = conversation(rows(&"x".repeat(FINAL_MOST - 2)));
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &open("idl_task", 12)).await.unwrap();
        let report = request.report().unwrap();
        assert!(report.starts_with("(What it said before this is left out") && !report.contains("Built."));
    }

    // As older boxes kept it: only when the last finish was told, or nothing at all of a session,
    // as they let go of the oldest. What ended by then was told, unless its finish still waits.
    #[tokio::test]
    async fn what_an_older_box_told_isnt_a_request_again() {
        let lead = |id: &str, at: u64| row(id, "user", at, "[Message from Foreman · ses_lead] (…)\n\nBuild it");
        let (_home, engine) = conversation(vec![
            lead("msg_task", 450),
            row("msg_built", "assistant", 470, "Built."),
            row("idl_task", "idle", 480, ""),
            row("msg_you", "user", 600, "What's this?"),
            row("msg_this", "assistant", 610, "Private."),
            row("idl_you", "idle", 620, ""),
        ]);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let of = |told: SessionTold, held: bool| {
            let (engine, last) = (&engine, &last);
            async move { super::request_of(engine, "ses_work", "ses_lead", last, &told, held).await.unwrap().map(|request| request.id) }
        };
        let told = |at| SessionTold { at: Some(at), ..Default::default() };
        assert_eq!(of(told(500), false).await, None, "told after its turn ended");
        assert_eq!(of(told(500), true).await.as_deref(), Some("msg_task"), "its finish still waits");
        assert_eq!(of(told(400), false).await.as_deref(), Some("msg_task"), "asked after the finish told");
        let none = |until| SessionTold { told_until: Some(until), ..Default::default() };
        assert_eq!(of(none(500), false).await, None);
        assert_eq!(of(none(460), false).await.as_deref(), Some("msg_task"), "under way as the older box stopped");
        assert_eq!(of(none(500), true).await.as_deref(), Some("msg_task"));
    }

    // Several requests, each told of on its own, are one to finish: what its end tells is only what
    // came after the last report, and none of them comes back as one of its own.
    #[tokio::test]
    async fn requests_told_of_apart_finish_as_one() {
        let lead = |id: &str, at: u64| row(id, "user", at, "[Message from Foreman · ses_lead] (…)\n\nNext");
        let mut rows = Vec::new();
        for (n, name) in ["a", "b", "c"].into_iter().enumerate() {
            let at = 10 * (n as u64 + 1);
            rows.extend([
                lead(&format!("msg_{name}"), at),
                row(&format!("msg_{name}Said"), "assistant", at + 1, &format!("{name} said.")),
                row(&format!("idl_{name}"), "idle", at + 2, ""),
            ]);
        }
        rows.extend([
            row("msg_left", "left", 40, "It ended."),
            row("msg_built", "assistant", 41, "Built."),
            row("idl_left", "idle", 42, ""),
        ]);
        let (_home, engine) = conversation(rows);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let told = SessionTold {
            request: Some("msg_a".into()),
            request_at: Some(10),
            request_told: Some(12),
            through: end("idl_c", 32),
            open: Some(Open { request: "msg_c".into(), since: Some(20), at: Some(33), until: Some(99) }),
            ..Default::default()
        };
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!((request.id.as_str(), request.at), ("msg_c", Some(20)));
        assert!(request.earlier.is_none());
        assert_eq!(request.report().as_deref(), Some("Built."));
    }

    // More than a page came since the last report, then its starter wrote again: all of it is told.
    #[tokio::test]
    async fn all_since_the_last_report_is_read_however_far_back_that_is() {
        let mut rows = vec![
            row("msg_task", "user", 10, "[Message from Foreman · ses_lead] (…)\n\nBuild it"),
            row("msg_said", "assistant", 11, "Building."),
            row("idl_task", "idle", 12, ""),
        ];
        for turn in 0..3u64 {
            let at = 1_000 * (turn + 1);
            rows.push(row(&format!("msg_left{turn}"), "left", at, "It went on."));
            rows.extend((0..TURN_READ as u64 / 2).map(|step| row(&format!("msg_{turn}step{step}"), "assistant", at + 1 + step, "")));
            rows.push(row(&format!("msg_part{turn}"), "assistant", at + 800, &format!("Part {turn}.")));
            rows.push(row(&format!("idl_left{turn}"), "idle", at + 900, ""));
        }
        rows.extend([
            row("msg_next", "user", 9_000, "[Message from Foreman · ses_lead] (…)\n\nAnd the docs"),
            row("msg_docs", "assistant", 9_001, "Docs done."),
            row("idl_next", "idle", 9_002, ""),
        ]);
        let (_home, engine) = conversation(rows);
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let told = SessionTold {
            through: end("idl_task", 12),
            open: Some(Open { request: "msg_task".into(), since: Some(10), at: Some(12), until: None }),
            ..Default::default()
        };
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!(request.report().as_deref(), Some("Part 0.\n\nPart 1.\n\nPart 2.\n\nDocs done."));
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
        let told = SessionTold { request: Some("msg_brief".into()), ..Default::default() };
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
        assert_eq!((request.id.as_str(), request.at), ("msg_next", Some(20)));
        assert!(request.earlier.is_none());
    }

    // #5584: the user answers what the session asked within a request after that request's finish
    // was told: the turn their answer begins re-opens the request, told once more with what it
    // says then. Once that's told, or for an answer to what it asked after the finish, or one
    // that came before it, the request stays answered, and what it says is told on its own.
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
        let told = SessionTold {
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
        let again = SessionTold { reopened: Some("msg_answer".into()), at: Some(33), ..told.clone() };
        assert!(request_of(&engine, "ses_work", "ses_lead", &last, &again).await.is_none());
        // Asked after its finish was told, or answered before: not part of it.
        for (at, asked) in [(30, 25), (15, 11)] {
            let (_home, engine) = conversation(rows(answer("msg_answer", at, asked)));
            let last = last_reply(&engine, "ses_work").await.unwrap();
            let request = request_of(&engine, "ses_work", "ses_lead", &last, &told).await.unwrap();
            assert!(request.by_itself && request.reopened.is_none(), "answered at {at}, asked at {asked}");
        }
        // Its first finish told at 20 and a re-open since (at 40): what it asked after 20 isn't
        // within it, though asked before the last finish.
        let reopened = SessionTold {
            request_at: Some(10),
            request_told: Some(20),
            at: Some(40),
            ..told.clone()
        };
        let (_home, engine) = conversation(rows(answer("msg_later", 50, 22)));
        let last = last_reply(&engine, "ses_work").await.unwrap();
        assert_eq!(request_of(&engine, "ses_work", "ses_lead", &last, &reopened).await.map(|request| request.id), None);
        // Another agent's message, no answer: told of, on its own.
        let (_home, engine) = conversation(rows(row("msg_other", "user", 30, "[Message from Mira · ses_mira] Hi")));
        let last = last_reply(&engine, "ses_work").await.unwrap();
        assert!(request_of(&engine, "ses_work", "ses_lead", &last, &told).await.is_some_and(|request| request.by_itself));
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
        let second = SessionTold {
            request: Some("msg_second".into()),
            request_at: Some(30),
            request_told: Some(40),
            at: Some(40),
            ..Default::default()
        };
        let last = last_reply(&engine, "ses_work").await.unwrap();
        let request = request_of(&engine, "ses_work", "ses_lead", &last, &second).await.unwrap();
        assert!(request.by_itself && request.reopened.is_none());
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
