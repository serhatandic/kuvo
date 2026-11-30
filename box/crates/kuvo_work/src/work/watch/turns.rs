//! A session's latest turn as its starter hears of it: past the summaries you asked for (which end
//! turns of their own, with nothing done to tell of), what began it, what it said, and whether
//! that's news to whoever started the session. Conversations here are newest first, as the
//! agents' recent rows give them.

use kuvo_engine::BotEngine;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::told::SessionTold;

/// What a turn its own wake-up began must say, once a session's finish was told, to be told too
/// (its length in characters): a timer's "nothing new yet" isn't news.
pub const SUBSTANCE: usize = 200;
/// The most of a final message a finish carries (a report, whole; past this, read the rest).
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
pub fn latest_turn(messages: &[Value]) -> &[Value] {
    let (from, before) = turn_in(messages);
    &messages[from..before.unwrap_or(messages.len())]
}

/// Where a session's last turn of work ended.
pub fn last_turn_end(rows: &[Value]) -> Option<Value> {
    past_summaries(rows)
        .into_iter()
        .find(|row| row["type"] == "idle")
}

/// Messages the box writes of its own accord, or passes on: none of them written by you.
const NOT_YOURS: &[&str] = &[
    "[Message from ",
    "[Wake-up]",
    "[Work from ",
    "[Session ",
    "[Goal started]",
    "[Goal changed]",
    "[Goal's end]",
    "[Goal resumed]",
    "[Goal] Nothing of the goal is at work now.",
    "[Not now]",
    "[Limit reset]",
    "[The user answered]",
];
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
    !message["metadata"]["kuvo"]["note"].is_object()
        && !NOT_YOURS.iter().any(|start| text.starts_with(start))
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
        if timer { BeganBy::Timer } else { BeganBy::Word }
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

/// What said it, as a hash: whether a reply says the same again.
pub fn hashed(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))[..16].to_owned()
}

/// Whether a finished turn is news to whoever started the session. One the user started by writing
/// to it directly never is; the first it hears of it always is; what it says of what it left
/// running is, once told before that was over; after that a turn someone asked for is, and one
/// that began on its own only with something to say: not nothing, not the same again, not a line
/// or two. Told last while its reply couldn't be read, a reply it had written by then was told.
pub fn is_news(was: &SessionTold, last: &LastReply) -> bool {
    if last.id.is_some() && last.id == was.reply {
        return false;
    }
    if was.unread
        && was
            .upto
            .is_some_and(|upto| last.at.is_some_and(|at| at <= upto))
    {
        return false;
    }
    match last.began.kind {
        BeganBy::You => false,
        _ if was.at.is_none() && was.reply.is_none() => true,
        // (Its own wake-up's turn, with nothing much to say: no result.)
        BeganBy::Timer if !was.early => {
            last.text.chars().count() >= SUBSTANCE && Some(hashed(&last.text)) != was.said
        }
        // Every other turn's end is its result: someone's, or its own carrying on (what it left
        // running ended), unless it only says the same again.
        BeganBy::Asked | BeganBy::Word => true,
        _ => last.text.is_empty() || Some(hashed(&last.text)) != was.said,
    }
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
