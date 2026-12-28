//! Search this computer's conversations, with their text kept by each one's revision
//! (`search_words`).

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    future::Future,
    io::ErrorKind,
    pin::Pin,
    sync::Arc,
    time::{Duration, Instant},
};

use http::StatusCode;
use kuvo_protocol::routes::{get_kuvo_search as route, get_kuvo_setup_search as setup};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::{AgentSessionSource, Engine, search_words::Kept, sessions};

pub(crate) const MOST_TEXT: usize = 400_000;
/// How long a search reads conversations that changed since their text was kept, before it answers
/// with what it has.
const MOST_READING: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SearchResult {
    pub session: String,
    pub snippet: String,
    pub info: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subagent: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub computer: Option<SearchComputer>,
}

impl SearchResult {
    /// Without the conversation's whole header, which can be far longer than what was found: only
    /// what orders it among the others. Its name is in the list a client follows.
    pub fn brief(mut self) -> Self {
        let short = |header: &Value| json!({"id": header["id"], "title": header["title"], "time": {"updated": header["time"]["updated"]}});
        self.info = short(&self.info);
        self.subagent = self.subagent.as_ref().map(short);
        self
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SearchComputer {
    pub id: String,
    pub name: String,
}

/// What a search found.
#[derive(Debug, Default)]
pub struct SearchFound {
    pub results: Vec<SearchResult>,
    /// Some conversations weren't read yet: a search in a moment may find more.
    pub incomplete: bool,
    /// A copy may be missing until its owner returns. Asking again now cannot complete it.
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub enum SearchAvailability {
    Ready,
    Away,
    Unavailable,
}

pub struct SearchPeer {
    pub key: crate::ComputerKey,
    pub computer: SearchComputer,
    pub availability: SearchAvailability,
}

pub type PeerSearch<'a> =
    Pin<Box<dyn Future<Output = Result<SearchFound, SearchAvailability>> + Send + 'a>>;

pub trait SearchPeers: Send + Sync {
    fn local(&self) -> SearchComputer;
    fn peers(&self) -> Vec<SearchPeer>;
    fn moved(&self, sessions: &[&str]) -> BTreeMap<String, crate::ComputerKey>;
    /// What another computer finds, each result brief where it can (`SearchResult::brief`): an
    /// older one answers them whole.
    fn search(&self, key: crate::ComputerKey, words: String, limit: usize, brief: bool) -> PeerSearch<'_>;
}

fn string<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or_default()
}

fn updated(session: &Value) -> u64 {
    session["time"]["updated"].as_u64().unwrap_or_default()
}

/// A conversation as the search orders it.
pub(crate) struct Listed<'a> {
    pub(crate) id: &'a str,
    pub(crate) parent: &'a str,
    pub(crate) updated: u64,
    /// Kuvo's own, or a part of another.
    pub(crate) hidden: bool,
}

impl<'a> Listed<'a> {
    pub(crate) fn of(header: &'a Map<String, Value>) -> Self {
        let text = |key| header.get(key).and_then(Value::as_str).unwrap_or_default();
        let kuvo = header.get("metadata").map_or(&Value::Null, |notes| &notes["kuvo"]);
        Self {
            id: text("id"),
            parent: text("parentID"),
            updated: header.get("time").and_then(|time| time["updated"].as_u64()).unwrap_or_default(),
            hidden: ["engineFor", crate::old_seat::NOTE, "reviewPart", "skillDraft", crate::sessions::SIDE_OF]
                .iter()
                .any(|key| match &kuvo[*key] {
                    Value::Null | Value::Bool(false) => false,
                    Value::String(value) => !value.is_empty(),
                    Value::Number(value) => value.as_f64() != Some(0.),
                    _ => true,
                }),
        }
    }
}

/// `text` as it's compared: small letters without marks and accents, one for each of its own. The
/// kept trigrams are made of it, so a change here needs a new version of them.
pub(crate) fn fold(text: &str) -> String {
    let mut folded = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let plain = rest.bytes().position(|byte| !byte.is_ascii()).unwrap_or(rest.len());
        let from = folded.len();
        folded.push_str(&rest[..plain]);
        folded[from..].make_ascii_lowercase();
        let other = rest[plain..].bytes().position(|byte| byte.is_ascii()).unwrap_or(rest.len() - plain);
        folded.extend(rest[plain..plain + other].chars().map(folded_letter));
        rest = &rest[plain + other..];
    }
    folded
}

fn folded_letter(letter: char) -> char {
    let mut plain = letter.to_lowercase().nfd().filter(|ch| !is_combining_mark(*ch)).nfc();
    let ch = match (plain.next(), plain.next()) {
        (Some(ch), None) => ch,
        _ => letter,
    };
    let code = u32::from(ch);
    if code <= 0xffff { ch } else { char::from_u32(0xe000 + code % 0x1900).expect("private use character") }
}

fn raw_words(written: &str) -> String {
    let mut words = written.trim();
    let mut kept = Vec::new();
    while let Some((start, inside, size)) = [
        "attached-files",
        "review-comments",
        "named-agents",
        "from-widget",
        "from-phone",
    ]
    .into_iter()
    .find_map(|tag| {
        let body = words.strip_suffix(&format!("\n</{tag}>"))?;
        let open = format!("<{tag}>\n");
        let start = body.rfind(&open)?;
        (start == 0 || body.as_bytes()[start - 1] == b'\n').then_some((
            tag,
            body[start + open.len()..].trim(),
            start,
        ))
    }) {
        if start == "review-comments" {
            kept.push(inside.to_owned());
        }
        if start == "attached-files" {
            kept.push(
                inside
                    .lines()
                    .filter_map(|line| {
                        std::path::Path::new(line.trim())
                            .file_name()
                            .and_then(|name| name.to_str())
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        words = words[..size].trim();
    }
    std::iter::once(words.to_owned())
        .chain(kept.into_iter().rev())
        .filter(|block| !block.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn user_text(message: &Value) -> Option<String> {
    let text = string(message, "text");
    if message
        .pointer("/metadata/kuvo/note")
        .is_some_and(Value::is_object)
        || text.starts_with("[The user answered] ")
        || ["finished", "still working", "failed", "asks", "stopped"]
            .iter()
            .any(|what| text.starts_with(&format!("[Session {what}] \"")))
    {
        return None;
    }
    if let Some(wake) = text.strip_prefix("[Wake-up] ") {
        return Some(wake.to_owned());
    }
    if let Some((heading, body)) = text.split_once("\n\n") {
        if heading.starts_with("[Message from ")
            && heading.contains(" · ")
            && heading.ends_with(')')
        {
            return Some(body.to_owned());
        }
        if heading.starts_with("[Work from ") && heading.contains(" · ") && heading.ends_with(']')
        {
            return Some(
                body.split("\n\n---\n")
                    .next()
                    .unwrap_or(body)
                    .trim()
                    .to_owned(),
            );
        }
    }
    let files = message["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|file| file["name"].as_str())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>()
        .join(", ");
    Some(
        [raw_words(text), files]
            .into_iter()
            .filter(|block| !block.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n"),
    )
}

/// What's searched of a conversation, made of its messages in order: what was said, the latest
/// `MOST_TEXT` characters of it, then its steps in the room that leaves.
struct SearchText {
    folder: String,
    /// The message it was rewound to: from there on, it isn't part of the conversation.
    cut: Option<String>,
    /// A bot's messages since its last turn that was over: of its chat, only what that shows is
    /// searched (a hit in the rest would lead nowhere), which is told of whole turns.
    turn: Option<Vec<Value>>,
    said: Tail,
    steps: Tail,
}

/// The end of a text that's too long to keep whole.
#[derive(Default)]
struct Tail(String);

impl Tail {
    fn push(&mut self, block: &str) {
        if block.is_empty() {
            return;
        }
        if !self.0.is_empty() {
            self.0.push_str("\n\n");
        }
        self.0.push_str(block);
        // (A letter is at most four bytes.)
        if self.0.len() > 8 * MOST_TEXT {
            keep_tail(&mut self.0, MOST_TEXT);
        }
    }
}

impl SearchText {
    fn of(session: &Value) -> Self {
        let folder = session.pointer("/location/directory").and_then(Value::as_str);
        Self {
            folder: format!("{}/", folder.unwrap_or_else(|| string(session, "directory"))),
            cut: session.pointer("/revert/messageID").and_then(Value::as_str).map(str::to_owned),
            turn: kuvo_store::bot_note::is_bot(session).then(Vec::new),
            said: Tail::default(),
            steps: Tail::default(),
        }
    }

    fn add(&mut self, message: Value) {
        if self.cut.is_some() && (self.cut.as_deref() == Some("") || message["id"].as_str() == self.cut.as_deref()) {
            // (Nothing after it either.)
            self.cut = Some(String::new());
            return;
        }
        let Some(turn) = &mut self.turn else { return self.put(&message) };
        // (One that failed may go on after it, as one turn: `bot_turns::start_of`.)
        let over = message["type"] == "idle" && message["outcome"] != "failed";
        turn.push(message);
        if over {
            self.put_turn();
        }
    }

    fn put_turn(&mut self) {
        let mut turn = self.turn.as_mut().map(std::mem::take).unwrap_or_default();
        crate::conversation::bot_turns::leave_whats_shown(&mut turn);
        turn.iter().for_each(|message| self.put(message));
    }

    fn put(&mut self, message: &Value) {
        match string(message, "type") {
            "user" => self.said.push(&user_text(message).unwrap_or_default()),
            "assistant" => {
                for part in message["content"].as_array().into_iter().flatten() {
                    match string(part, "type") {
                        "text" => self.said.push(string(part, "text").trim()),
                        "tool" => self.steps.push(&self.step(&part["state"]["input"])),
                        _ => {}
                    }
                }
            }
            "shell" => {
                let output: String = string(&message["output"], "output").trim().chars().take(2_000).collect();
                let blocks = [string(message, "command"), &output];
                self.said.push(&blocks.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n"));
            }
            _ => {}
        }
    }

    fn step(&self, input: &Value) -> String {
        let files = ["filePath", "path"]
            .into_iter()
            .filter_map(|key| input[key].as_str())
            .map(|file| file.strip_prefix(&self.folder).unwrap_or(file));
        let words = ["command", "pattern", "query", "url", "description"]
            .into_iter()
            .filter_map(|key| input[key].as_str());
        files.chain(words).map(|value| value.split('\n').next().unwrap_or(value)).collect::<Vec<_>>().join(" ")
    }

    fn done(mut self) -> String {
        self.put_turn();
        let (mut said, mut steps) = (self.said.0, self.steps.0);
        keep_tail(&mut said, MOST_TEXT);
        keep_tail(&mut steps, MOST_TEXT.saturating_sub(said.chars().count() + 2));
        [said, steps].into_iter().filter(|block| !block.is_empty()).collect::<Vec<_>>().join("\n\n")
    }
}

fn keep_tail(text: &mut String, count: usize) {
    if let Some((at, _)) = text.char_indices().rev().nth(count) {
        let tail = at
            + text[at..]
                .chars()
                .next()
                .expect("character boundary")
                .len_utf8();
        text.drain(..tail);
    }
}

fn snippet(text: &str, at: usize, length: usize) -> String {
    let chars: Vec<_> = text.chars().collect();
    let gap = |index: usize| chars.get(index..index + 2) == Some(&['\n', '\n']);
    let mut left = at;
    while left > 0 && (left < 2 || !gap(left - 2)) {
        left -= 1;
    }
    let mut right = at + length;
    while right < chars.len() && !gap(right) {
        right += 1;
    }
    let space = |index: usize| {
        chars
            .get(index)
            .is_none_or(|character| character.is_whitespace())
    };
    let mut start = left.max(at.saturating_sub(16));
    if let Some(boundary) = (left..=start)
        .rev()
        .take(12)
        .find(|&back| back == 0 || space(back - 1))
    {
        start = boundary;
    }
    while start > left && start < at && !space(start - 1) {
        start += 1;
    }
    let mut end = right.min(at + length + 80);
    while end < right && end > at + length && !space(end) {
        end -= 1;
    }
    let words: String = chars[start..end]
        .iter()
        .filter(|&&ch| !matches!(ch, '*' | '`' | '#' | '>'))
        .collect();
    format!(
        "{}{}{}",
        if start > left { "…" } else { "" },
        words.split_whitespace().collect::<Vec<_>>().join(" "),
        if end < right { "…" } else { "" }
    )
}

/// What was read of a conversation.
pub(crate) struct ReadText {
    pub(crate) text: String,
    /// Whether it's kept for the next search.
    pub(crate) kept: bool,
}

/// The text of a conversation as its header says it is now, kept if it wasn't: none where it can't
/// be read. `quiet`: nobody waits for it.
pub(crate) async fn read_text(engine: &Engine, source: &dyn AgentSessionSource, session: &Value, quiet: bool) -> Option<ReadText> {
    let (id, revision) = (string(session, "id"), updated(session));
    let _turn = engine.turn(&format!("search:{id}")).await;
    if let Ok(Some(text)) = engine.kept_words(id, revision, quiet).await {
        return Some(ReadText { text, kept: true });
    }
    let reading = engine.search_words.read_begins();
    let text = Arc::new(std::sync::Mutex::new(Some(SearchText::of(session))));
    let each = text.clone();
    let visit = Box::new(move |message| {
        if let Some(text) = &mut *each.lock().expect("search text") {
            text.add(message);
        }
    });
    let read = source.visit_messages(id, quiet, visit).await;
    let text = text.lock().expect("search text").take().filter(|_| matches!(read, Ok(Some(()))));
    let Some(text) = text.map(SearchText::done) else {
        // (Busy, or a message is being edited: another time it can be.)
        let lasting = match &read {
            Ok(_) => true,
            Err(error) => matches!(error.kind(), ErrorKind::InvalidData | ErrorKind::UnexpectedEof),
        };
        engine.search_words.failed(id, revision, lasting);
        return None;
    };
    let (text, kept) = engine.keep_words(id, revision, text, reading, quiet).await.ok()?;
    // (Deleted with the conversation it's of, which alone says so, while it was read.)
    if source.confirm_deleted(id).await.unwrap_or(false) && matches!(source.session(id).await, Ok(None)) {
        engine.forget_words(id);
    }
    Some(ReadText { text, kept })
}

/// The words around the first place in `text` that has `words`, marks and accents aside.
pub fn words_around(text: &str, words: &str) -> Option<String> {
    let wanted = fold(words.trim());
    if wanted.is_empty() { None } else { around(text, &wanted) }
}

/// As `words_around`, for `wanted` folded already.
pub(crate) fn around(text: &str, wanted: &str) -> Option<String> {
    let folded = fold(text);
    let at = folded.find(wanted)?;
    Some(snippet(text, folded[..at].chars().count(), wanted.chars().count()))
}

/// The conversations a search looks in, by their places in `rows`: the one changed last first, each
/// with its subagents'.
pub(crate) fn searched(rows: &[Listed<'_>]) -> Vec<(usize, Vec<usize>)> {
    let shown: BTreeMap<_, _> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| sessions::valid_id(row.id) && !row.hidden)
        .map(|(at, row)| (row.id, at))
        .collect();
    let mut tops: BTreeMap<_, _> =
        shown.iter().filter(|(_, at)| rows[**at].parent.is_empty()).map(|(id, at)| (*id, (*at, Vec::new()))).collect();
    for at in shown.values().filter(|at| !rows[**at].parent.is_empty()) {
        let mut above = &rows[*at];
        for _ in 0..100 {
            if above.parent.is_empty() {
                if let Some((_, children)) = tops.get_mut(above.id) {
                    children.push(*at);
                }
                break;
            }
            let Some(next) = shown.get(above.parent) else { break };
            above = &rows[*next];
        }
    }
    let mut conversations: Vec<_> = tops.into_values().collect();
    for (_, children) in &mut conversations {
        children.sort_by_key(|at| std::cmp::Reverse(rows[*at].updated));
    }
    conversations.sort_by_key(|(top, _)| std::cmp::Reverse(rows[*top].updated));
    conversations
}

/// A search on its way through the conversations, in their order.
struct Look {
    /// Each one's ID, when it was changed, and the conversation it's of.
    list: Vec<(String, u64, usize)>,
    wanted: String,
    limit: usize,
    /// When these words were first asked for.
    began: Instant,
    /// When it stops reading and answers with what's kept (none: not before it has read them all).
    until: Option<Instant>,
    /// What's kept of each, and those that may have the words: read as it begins.
    kept: Option<(HashMap<String, Kept>, Option<HashSet<i64>>)>,
    at: usize,
    /// Which had the words, and what's around them.
    found: Vec<(usize, String)>,
    incomplete: bool,
}

impl Look {
    /// Nothing can be kept (no room for it, say), so another search wouldn't get further: this one
    /// reads every conversation, however long that takes.
    fn reads_all(&mut self) {
        self.until = None;
    }

    fn is_late(&self) -> bool {
        self.until.is_some_and(|until| Instant::now() >= until)
    }

    fn has(&mut self, text: &str) {
        if let Some(words) = around(text, &self.wanted) {
            self.found.push((self.at, words));
        }
    }

    /// Goes on through what's kept: to its end, or to one that's to be read first (`at`).
    fn go_on(&mut self, engine: &Engine) -> bool {
        let words = &engine.search_words;
        while self.at < self.list.len() && self.found.len() < self.limit {
            // (Holding what's kept for a moment at a time, as others want it too.)
            let held = words.with(|db| self.some(engine, db));
            match held {
                Ok(true) => return true,
                Ok(false) => {}
                Err(error) => {
                    words.tell(&error);
                    self.kept = Some(Default::default());
                    self.reads_all();
                    return true;
                }
            }
        }
        false
    }

    fn some(&mut self, engine: &Engine, db: &rusqlite::Connection) -> rusqlite::Result<bool> {
        let words = &engine.search_words;
        if self.kept.is_none() {
            self.kept = Some((crate::search_words::all(db)?, crate::search_words::likely(db, &self.wanted)?));
        }
        let begun = Instant::now();
        while self.at < self.list.len() && self.found.len() < self.limit && begun.elapsed() < Duration::from_millis(50) {
            let (id, updated, top) = &self.list[self.at];
            if self.found.last().is_some_and(|(at, _)| self.list[*at].2 == *top) {
                self.at += 1;
                continue;
            }
            let (all, likely) = self.kept.as_ref().expect("read above");
            let kept = all.get(id);
            let mut fresh = kept.is_some_and(|kept| kept.updated == *updated);
            let text = match kept {
                Some(kept) if likely.as_ref().is_none_or(|likely| likely.contains(&kept.n)) => {
                    let text = crate::search_words::text(db, id, kept.n)?;
                    fresh &= text.is_some();
                    text
                }
                _ => None,
            };
            if !fresh {
                if !self.is_late() {
                    return Ok(true);
                }
                if words.is_unreadable(id, *updated) {
                    self.at += 1;
                    continue;
                }
                self.incomplete |= kept.is_none() || !words.is_read_since(id, self.began);
            }
            if let Some(text) = text {
                self.has(&text);
            }
            self.at += 1;
        }
        Ok(false)
    }
}

async fn query(
    engine: &Engine,
    source: &Arc<dyn AgentSessionSource>,
    headers: Vec<Map<String, Value>>,
    words: &str,
    limit: usize,
) -> SearchFound {
    let listed: Vec<_> = headers.iter().map(Listed::of).collect();
    // (Each with the conversation it's of.)
    let rows: Vec<_> =
        searched(&listed).into_iter().flat_map(|(top, children)| [top].into_iter().chain(children).map(move |at| (top, at))).collect();
    let wanted = fold(words);
    let mut look = Look {
        list: rows.iter().map(|(top, at)| (listed[*at].id.to_owned(), listed[*at].updated, *top)).collect(),
        began: engine.search_words.search_begins(&wanted),
        wanted,
        limit,
        until: Some(Instant::now() + MOST_READING),
        kept: None,
        at: 0,
        found: Vec::new(),
        incomplete: false,
    };
    let header = |at: usize| Value::Object(headers[at].clone());
    loop {
        let engine_here = engine.clone();
        let gone_on = tokio::task::spawn_blocking(move || {
            let reads = look.go_on(&engine_here);
            (look, reads)
        });
        let Ok((back, reads)) = gone_on.await else {
            return SearchFound { incomplete: true, ..Default::default() };
        };
        look = back;
        if !reads {
            break;
        }
        // (On its own: one that takes longer than this search has is kept for the next.)
        let reading = tokio::spawn({
            let (engine, source, header) = (engine.clone(), source.clone(), header(rows[look.at].1));
            async move { read_text(&engine, source.as_ref(), &header, false).await }
        });
        let read = match look.until {
            Some(until) => match tokio::time::timeout_at(until.into(), reading).await {
                Ok(read) => read,
                // (It's gone past again, with what's kept of it.)
                Err(_) => continue,
            },
            None => reading.await,
        };
        match read.ok().flatten() {
            Some(read) => {
                look.has(&read.text);
                if !read.kept {
                    look.reads_all();
                }
            }
            None => {
                let row = &listed[rows[look.at].1];
                look.incomplete |= !engine.search_words.is_unreadable(row.id, row.updated);
            }
        }
        look.at += 1;
    }
    engine.search_words.search_ends(&look.wanted, look.began, look.incomplete);
    let results = look.found.into_iter().map(|(at, snippet)| {
        let (top, row) = rows[at];
        SearchResult {
            session: listed[top].id.to_owned(),
            info: header(top),
            snippet,
            subagent: (row != top).then(|| header(row)),
            computer: None,
        }
    });
    SearchFound { results: results.collect(), incomplete: look.incomplete, note: None }
}

fn limit(value: Option<&str>) -> usize {
    value
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|value| !value.is_nan() && *value != 0.)
        .unwrap_or(20.)
        .clamp(1., 50.) as usize
}

fn missing_words() -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, "Say what to search for (q).")
}

impl Engine {
    pub async fn search_conversations(
        &self,
        words: &str,
        limit: usize,
    ) -> Result<SearchFound, Refusal> {
        let words = words.trim();
        if words.is_empty() {
            return Err(missing_words());
        }
        let unavailable = || {
            Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "This computer's coding agents aren't answering yet. Search again in a moment.",
            )
        };
        let source = self.agent_sessions.get().ok_or_else(unavailable)?;
        let rows = source.inventory().await.map_err(|_| unavailable())?;
        let headers = rows.into_iter().map(|row| row.header).collect();
        Ok(query(self, source, headers, words, limit.clamp(1, 50)).await)
    }

    pub fn register_setup_search(&self, peers: Arc<dyn SearchPeers>, routes: &mut Registry) {
        let engine = self.clone();
        routes.register::<setup::Spec, _, _>(Access::Any, move |call| {
            let engine = engine.clone();
            let peers = peers.clone();
            async move {
                let words = crate::query(&call.request.path, "q").unwrap_or_default();
                let words = words.trim();
                if words.is_empty() || words.encode_utf16().count() > 512 {
                    return Err(missing_words());
                }
                let limit = limit(crate::query(&call.request.path, "limit").as_deref());
                let brief = crate::query(&call.request.path, "brief").as_deref() == Some("1");
                let value = search_setup(&engine, peers.as_ref(), words, limit, brief);
                let result = call
                    .cancel
                    .run_until_cancelled(value)
                    .await
                    .ok_or_else(|| {
                        Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The search was stopped.")
                    })?;
                Ok(RouteReply::json::<200>(sessions::typed(result)?))
            }
        });
    }
}

async fn search_setup(
    engine: &Engine,
    peers: &dyn SearchPeers,
    words: &str,
    limit: usize,
    brief: bool,
) -> Value {
    let reads = peers.peers().into_iter().map(|peer| async move {
        let results = match peer.availability {
            SearchAvailability::Ready => peers.search(peer.key, words.to_owned(), limit, brief).await,
            unavailable => Err(unavailable),
        };
        (peer.computer, results)
    });
    let (local, remote) = futures_util::future::join(
        engine.search_conversations(words, limit),
        futures_util::future::join_all(reads),
    )
    .await;
    let here = peers.local();
    let mut away = Vec::new();
    let mut unavailable = Vec::new();
    let mut incomplete = Vec::new();
    let mut notes = Vec::new();
    let mut results = Vec::new();
    let mut add = |computer: SearchComputer, found: SearchFound| {
        for mut row in found.results {
            row.computer = Some(computer.clone());
            results.push(row);
        }
        notes.extend(found.note);
        if found.incomplete {
            incomplete.push(computer);
        }
    };
    match local {
        Ok(found) => add(here, found),
        Err(_) => unavailable.push(here),
    }
    for (computer, found) in remote {
        match found {
            Ok(found) => add(computer, found),
            Err(SearchAvailability::Away) => away.push(computer),
            Err(_) => unavailable.push(computer),
        }
    }
    let sessions = results
        .iter()
        .map(|row| row.session.as_str())
        .collect::<Vec<_>>();
    let moved = peers.moved(&sessions);
    results.retain(|row| {
        moved.get(&row.session).is_none_or(|key| {
            row.computer
                .as_ref()
                .is_some_and(|computer| kuvo_wire::keys::encode(key) == computer.id)
        })
    });
    results.sort_by(|a, b| {
        updated(&b.info)
            .cmp(&updated(&a.info))
            .then_with(|| compare_ids(&a.session, &b.session))
            .then_with(|| {
                let a = a.computer.as_ref().map_or("", |computer| &computer.id);
                let b = b.computer.as_ref().map_or("", |computer| &computer.id);
                compare_ids(a, b)
            })
    });
    let mut seen = BTreeSet::new();
    results.retain(|row| seen.insert(row.session.clone()));
    results.truncate(limit);
    if brief {
        results = results.into_iter().map(SearchResult::brief).collect();
    }
    let mut answer = json!({ "results": results, "awayComputers": away, "unavailableComputers": unavailable,
        "incompleteComputers": incomplete });
    if !notes.is_empty() { answer["searchNotes"] = json!(notes); }
    answer
}

// Session IDs and encoded computer keys use ASCII. Their order follows the
// reference's default collation for that alphabet.
fn compare_ids(a: &str, b: &str) -> Ordering {
    let primary = |byte: u8| match byte {
        b'_' => 0,
        b'-' => 1,
        _ => byte.to_ascii_lowercase(),
    };
    a.bytes()
        .map(primary)
        .cmp(b.bytes().map(primary))
        .then_with(|| b.cmp(a))
}

pub(crate) fn register(engine: &Engine, routes: &mut Registry) {
    let engine = engine.clone();
    routes.register::<route::Spec, _, _>(Access::Any, move |call| {
        let engine = engine.clone();
        async move {
            let words = crate::query(&call.request.path, "q").unwrap_or_default();
            let limit = limit(crate::query(&call.request.path, "limit").as_deref());
            let found = engine.search_conversations(&words, limit).await?;
            Ok(RouteReply::json::<200>(sessions::typed(
                json!({ "results": found.results, "incomplete": found.incomplete }),
            )?))
        }
    });
}
