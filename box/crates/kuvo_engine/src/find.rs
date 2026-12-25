//! Finding words in one conversation, however long: which of its messages say them, and how often,
//! as its chat shows them (`kuvo_words::shown`). All of it is looked through where it's kept, so
//! whoever looks is sent only the places, and reads the ones it goes to.

use std::{
    collections::{HashMap, HashSet},
    io,
    sync::{Arc, Mutex, PoisonError},
};

use kuvo_store::bot_turns::ON_A_CARD;
use kuvo_words::{find::Words, shown};
use memchr::memmem;
use serde_json::Value;
use tokio::{sync::mpsc, task::JoinSet};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::{AgentSessionSource, Engine, MessageScan, Scanned, conversation::{bot_turns, step_groups::rows_of, turn_words}};

/// How many messages one answer names: the rest are asked for as they're gone to.
pub const PLACES: usize = 500;
/// How many conversations' last finds are kept, for a letter more or the next places.
const KEPT: usize = 4;
/// How many rows are put in words at a time, and how many such lots at once.
const LOT: usize = 32;
const LOTS: usize = 8;
/// How many whole turns of a bot's at a time.
const TURNS: usize = 16;
/// How far a turn's end is looked for, past words that may only say it reached its limit.
const TO_ITS_END: u32 = 8;
/// A turn's end is a short row.
const SHORT: usize = 8 * 1024;

/// A message that says the words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    position: i64,
    pub id: Box<str>,
    pub count: usize,
}

/// Where a conversation says some words.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// How often, and in how many messages.
    pub matches: usize,
    pub messages: usize,
    /// Up to [`PLACES`] of them, newest first, from the `from`th; `newer`: how many matches are in
    /// those before it.
    pub from: usize,
    pub newer: usize,
    pub places: Vec<Place>,
}

/// What a find is asked with, beside its words.
#[derive(Default)]
pub struct Finding {
    /// Who looks: what it asks next stops this.
    pub by: Option<String>,
    /// How many of the newest messages found to pass over.
    pub from: usize,
}

/// The finds under way and lately done.
#[derive(Default)]
pub(crate) struct Finds {
    by: Mutex<HashMap<String, CancellationToken>>,
    /// The last used last.
    kept: Mutex<Vec<(String, Arc<Kept>)>>,
}

/// What a conversation's last find found. Good up to the turn that ended at `settled` while its
/// earlier rows are as they were (`rewrites`); what's after is looked through again.
struct Kept {
    words: Words,
    rewrites: u64,
    settled: i64,
    /// Oldest first.
    places: Vec<Place>,
    ends: Vec<End>,
}

/// Where a turn ended, and whether it failed: one that did may have gone on.
#[derive(Clone, Copy)]
struct End {
    position: i64,
    failed: bool,
}

fn lock<T>(held: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Reads rows for the words, on the scan's threads.
struct Look {
    words: Words,
    bot: bool,
    stop: CancellationToken,
    /// Whether it notes the turns' ends.
    ends: Option<Mutex<Vec<End>>>,
    found: Mutex<Vec<Place>>,
    /// In a bot's chat, the rows that could say them: what of each shows is its turn's to say.
    could: Mutex<Vec<i64>>,
    /// Those a page puts in words of its own first.
    worded: mpsc::Sender<(i64, Value)>,
}

impl MessageScan for Look {
    fn wants(&self, position: i64, body: &[u8]) -> bool {
        // (A step may have been given those words too.)
        if let Some(ends) = &self.ends && body.len() < SHORT && memmem::find(body, br#""type":"idle""#).is_some()
            && let Ok(row) = serde_json::from_slice::<Value>(body) && row["type"] == "idle" {
            lock(ends).push(End { position, failed: row["outcome"] == "failed" });
            return false;
        }
        // (An error is said in the box's words, and so is a session that ended without any.)
        let could = self.words.may_be_in(body)
            || memmem::find(body, br#""error":{"#).is_some()
            || memmem::find(body, br#""error":""#).is_some()
            || memmem::find(body, b"[Session ").is_some();
        could
    }

    fn take(&self, position: i64, row: Value) {
        if self.bot {
            if !says_nothing(&row, &self.words) {
                lock(&self.could).push(position);
            }
        } else if worded(&row) {
            let _ = self.worded.blocking_send((position, row));
        } else if let Some(place) = place(position, &row, &self.words, false) {
            lock(&self.found).push(place);
        }
    }

    fn stopped(&self) -> bool {
        self.stop.is_cancelled() || self.worded.is_closed()
    }
}

/// Gathers whole turns.
struct Turns {
    /// Oldest first, none in another.
    ranges: Vec<(i64, i64)>,
    rows: Mutex<HashMap<usize, Vec<(i64, Value)>>>,
    whole: mpsc::Sender<Vec<(i64, Value)>>,
    stop: CancellationToken,
}

impl MessageScan for Turns {
    fn wants(&self, _: i64, _: &[u8]) -> bool {
        true
    }

    fn take(&self, position: i64, mut row: Value) {
        leave_what_steps_printed(&mut row);
        let at = self.ranges.partition_point(|(_, to)| *to < position);
        let mut rows = lock(&self.rows);
        rows.entry(at).or_default().push((position, row));
        if self.ranges.get(at).is_some_and(|(_, to)| *to == position) && let Some(turn) = rows.remove(&at) {
            drop(rows);
            let _ = self.whole.blocking_send(turn);
        }
    }

    fn stopped(&self) -> bool {
        self.stop.is_cancelled() || self.whole.is_closed()
    }
}

/// Whether a page has more to say of `row` than is kept: a message's parts and cards, a step that
/// failed, what one of Kuvo's own tools did, and words that may only say its turn reached a limit.
fn worded(row: &Value) -> bool {
    row["type"] == "user"
        || row["type"] == "assistant" && (!row["error"].is_null() || row["metadata"]["kuvo"].is_object() || row["content"].as_array().is_some_and(|parts| {
            parts.iter().any(kuvos)
        }) || of_a_limit(row))
}

/// Whether a row of a bot's says the words nowhere its chat could show them, whatever its turn: only
/// in a step, or in what came to it.
fn says_nothing(row: &Value, words: &Words) -> bool {
    let kuvo = &row["metadata"]["kuvo"];
    let as_kept = match row["type"].as_str() {
        Some("user") => kuvo["note"].is_object() || kuvo["parts"].is_object(),
        Some("assistant") => row["error"].is_null() && !kuvo.is_object(),
        _ => false,
    };
    as_kept && place(0, row, words, true).is_none()
}

/// Whether it's a step with one of Kuvo's own tools, by any of its names.
fn kuvos(part: &Value) -> bool {
    part["name"].as_str().is_some_and(|name| name.contains("kuvo") || name.contains("find_tools") || name.contains("call_tool"))
}

/// Takes what a bot's steps printed off its row: its chat shows none of it. (What Kuvo's own tools
/// answered says what of the turn is for the person.)
fn leave_what_steps_printed(row: &mut Value) {
    if row["type"] != "assistant" {
        return;
    }
    for part in row["content"].as_array_mut().into_iter().flatten().filter(|part| part["type"] == "tool" && !kuvos(part)) {
        // (One that put a card before the person is for them.)
        if part["state"]["content"].as_array().into_iter().flatten().any(|each| each["text"].as_str().is_some_and(|text| memmem::find(text.as_bytes(), ON_A_CARD.as_bytes()).is_some())) {
            continue;
        }
        if let Some(state) = part["state"].as_object_mut() {
            state.remove("content");
            state.remove("metadata");
        }
    }
}

fn of_a_limit(row: &Value) -> bool {
    let last = row["content"].as_array().and_then(|parts| parts.iter().rev().find_map(|part| part["text"].as_str().filter(|text| !text.trim().is_empty())));
    last.is_some_and(|text| text.len() <= 600 && kuvo_protocol::usage_limit::limit_reached(text))
}

fn place(position: i64, row: &Value, words: &Words, bot: bool) -> Option<Place> {
    let count = shown::words(row, bot).iter().map(|text| words.count(text)).sum();
    (count > 0).then(|| Place { position, id: row["id"].as_str().unwrap_or_default().into(), count })
}

/// The turns `could`'s rows are in, each from its start to its end, those that went on after
/// failing whole. `first`: where the first of them starts, as nothing before it is known of here.
fn turns_of(mut could: Vec<i64>, ends: &[End], first: i64) -> Vec<(i64, i64)> {
    could.sort_unstable();
    let mut ranges: Vec<(i64, i64)> = Vec::new();
    for position in could {
        if ranges.last().is_some_and(|(_, to)| position <= *to) {
            continue;
        }
        let at = ends.partition_point(|end| end.position < position);
        let from = ends[..at].iter().rev().find(|end| !end.failed).map_or(first, |end| end.position + 1);
        let to = ends[at..].iter().find(|end| !end.failed).map_or(i64::MAX, |end| end.position);
        ranges.push((from, to));
    }
    ranges
}

/// `positions` as the stretches they make.
fn stretches(positions: impl Iterator<Item = i64>) -> Vec<(i64, i64)> {
    let mut stretches: Vec<(i64, i64)> = Vec::new();
    for position in positions {
        match stretches.last_mut() {
            Some((_, to)) if *to + 1 == position => *to = position,
            _ => stretches.push((position, position)),
        }
    }
    stretches
}

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Another search took its place.")
}

impl Engine {
    /// Where `session` says `words`. None: it isn't here. An `Interrupted` error: whoever asked
    /// asks for something else by now.
    pub async fn find_in(&self, session: &str, words: Words, finding: Finding) -> io::Result<Option<Found>> {
        // (Before anything's waited for, so the one asked last is the one that goes on.)
        let stop = CancellationToken::new();
        // (Dropped as whoever asked goes away.)
        let _gone: DropGuard = stop.clone().drop_guard();
        if let Some(by) = &finding.by {
            let mut asked = lock(&self.finds.by);
            asked.retain(|_, asked| !asked.is_cancelled());
            if let Some(before) = asked.insert(by.clone(), stop.clone()) {
                before.cancel();
            }
        }
        let Some((_, header)) = self.agent_session(session).await.map_err(|_| io::Error::from(io::ErrorKind::WouldBlock))? else { return Ok(None) };
        let Some(source) = self.agent_source() else { return Ok(None) };
        let bot = kuvo_store::bot_note::is_bot(&Value::Object(header));
        // (At once, whatever it waits for: all it holds goes with it.)
        let kept = tokio::select! {
            biased;
            () = stop.cancelled() => return Err(stopped()),
            kept = self.look(&source, session, words, bot, &stop) => kept?,
        };
        let Some(kept) = kept else { return Ok(None) };
        let places = &kept.places;
        let from = finding.from.min(places.len());
        let newest = || places.iter().rev();
        Ok(Some(Found {
            matches: places.iter().map(|place| place.count).sum(),
            messages: places.len(),
            from,
            newer: newest().take(from).map(|place| place.count).sum(),
            places: newest().skip(from).take(PLACES).cloned().collect(),
        }))
    }

    async fn look(&self, source: &Arc<dyn AgentSessionSource>, session: &str, words: Words, bot: bool, stop: &CancellationToken) -> io::Result<Option<Arc<Kept>>> {
        let rewrites = source.rewrites(session);
        let before = lock(&self.finds.kept).iter().find(|(id, _)| id == session).map(|(_, kept)| kept.clone())
            .filter(|kept| Some(kept.rewrites) == rewrites && words.narrows(&kept.words));
        let settled = before.as_ref().map_or(-1, |kept| kept.settled);
        let (mut places, mut ends) = (Vec::new(), Vec::new());
        if let Some(kept) = &before {
            let found = kept.places.iter().filter(|place| place.position <= settled);
            ends.extend(kept.ends.iter().filter(|end| end.position <= settled).copied());
            if kept.words.narrows(&words) {
                places.extend(found.cloned());
            } else {
                let within = Scanned::Only(stretches(found.map(|place| place.position)));
                let Some((found, _)) = self.scan(source, session, &words, bot, within, Some(&ends), stop).await? else { return Ok(None) };
                places.extend(found);
            }
        }
        let after = if before.is_some() { Scanned::After(settled) } else { Scanned::All };
        let Some((found, new)) = self.scan(source, session, &words, bot, after, None, stop).await? else { return Ok(None) };
        places.extend(found);
        ends.extend(new);
        places.sort_unstable_by_key(|place| place.position);
        let settled = ends.iter().rev().find(|end| !end.failed).map_or(-1, |end| end.position);
        let kept = Arc::new(Kept { words, rewrites: rewrites.unwrap_or_default(), settled, places, ends });
        // (Not where something was changed while it was read.)
        if rewrites.is_some() && source.rewrites(session) == rewrites {
            let mut all = lock(&self.finds.kept);
            all.retain(|(id, _)| id != session);
            all.push((session.to_owned(), kept.clone()));
            let over = all.len().saturating_sub(KEPT);
            all.drain(..over);
        }
        Ok(Some(kept))
    }

    /// The places in the rows `scanned` says, and the turns that end in them. `ends`: those known
    /// already, where only some of the rows are read.
    #[allow(clippy::too_many_arguments)]
    async fn scan(&self, source: &Arc<dyn AgentSessionSource>, session: &str, words: &Words, bot: bool, scanned: Scanned, ends: Option<&[End]>, stop: &CancellationToken) -> io::Result<Option<(Vec<Place>, Vec<End>)>> {
        let first = if let Scanned::After(after) = scanned { after + 1 } else { 0 };
        let (worded, mut to_word) = mpsc::channel(LOT * LOTS);
        let look = Arc::new(Look {
            words: words.clone(), bot, stop: stop.clone(), ends: ends.is_none().then(Mutex::default),
            found: Mutex::default(), could: Mutex::default(), worded,
        });
        let scan = async {
            // (Its last hold on the channel goes with it.)
            let look = look;
            let read = source.scan_messages(session, scanned, look.clone()).await;
            let ends = look.ends.as_ref().map(|ends| std::mem::take(&mut *lock(ends)));
            read.map(|read| read.map(|()| (std::mem::take(&mut *lock(&look.found)), std::mem::take(&mut *lock(&look.could)), ends)))
        };
        // (The channel is its own: where it fails, the threads that fill it aren't left waiting.)
        let word = async move {
            let (mut found, mut lots) = (Vec::new(), JoinSet::new());
            let mut lot = Vec::with_capacity(LOT);
            while to_word.recv_many(&mut lot, LOT).await > 0 {
                self.put_in_words(&mut lots, &mut found, session, std::mem::take(&mut lot), words, false).await?;
            }
            while let Some(done) = lots.join_next().await {
                found.extend(done??);
            }
            io::Result::Ok(found)
        };
        let (read, more) = tokio::join!(scan, word);
        if stop.is_cancelled() {
            return Err(stopped());
        }
        let Some((mut found, could, new)) = read? else { return Ok(None) };
        found.extend(more?);
        let mut new = new.unwrap_or_default();
        new.sort_unstable_by_key(|end| end.position);
        if bot && !could.is_empty() {
            found.extend(self.in_turns(source, session, words, turns_of(could, ends.unwrap_or(&new), first), stop).await?);
        }
        Ok(Some((found, new)))
    }

    /// The places in these turns of a bot's.
    async fn in_turns(&self, source: &Arc<dyn AgentSessionSource>, session: &str, words: &Words, ranges: Vec<(i64, i64)>, stop: &CancellationToken) -> io::Result<Vec<Place>> {
        let (whole, mut to_word) = mpsc::channel(LOTS * TURNS);
        let turns = Arc::new(Turns { ranges: ranges.clone(), rows: Mutex::default(), whole, stop: stop.clone() });
        let scan = async {
            let turns = turns;
            // (The newest is read first.)
            source.scan_messages(session, Scanned::Only(ranges.into_iter().rev().collect()), turns.clone()).await?;
            let left: Vec<_> = lock(&turns.rows).drain().map(|(_, turn)| turn).collect();
            for turn in left {
                let _ = turns.whole.send(turn).await;
            }
            io::Result::Ok(())
        };
        let word = async move {
            let (mut found, mut lots) = (Vec::new(), JoinSet::new());
            let mut lot = Vec::with_capacity(TURNS);
            while to_word.recv_many(&mut lot, TURNS).await > 0 {
                let mut turns = std::mem::take(&mut lot);
                turns.sort_unstable_by_key(|turn: &Vec<(i64, Value)>| turn.first().map(|(position, _)| *position));
                self.put_in_words(&mut lots, &mut found, session, turns.into_iter().flatten().collect(), words, true).await?;
            }
            while let Some(done) = lots.join_next().await {
                found.extend(done??);
            }
            io::Result::Ok(found)
        };
        let (read, found) = tokio::join!(scan, word);
        if stop.is_cancelled() {
            return Err(stopped());
        }
        read?;
        found
    }

    async fn put_in_words(&self, lots: &mut JoinSet<io::Result<Vec<Place>>>, found: &mut Vec<Place>, session: &str, rows: Vec<(i64, Value)>, words: &Words, bot: bool) -> io::Result<()> {
        if lots.len() >= LOTS && let Some(done) = lots.join_next().await {
            found.extend(done??);
        }
        let (engine, session, words) = (self.clone(), session.to_owned(), words.clone());
        lots.spawn(async move { engine.places_in(&session, rows, words, bot).await });
        Ok(())
    }

    /// The places in `rows`, put in words as their page has them; a `bot`'s are whole turns.
    async fn places_in(&self, session: &str, rows: Vec<(i64, Value)>, words: Words, bot: bool) -> io::Result<Vec<Place>> {
        let (positions, rows): (Vec<i64>, Vec<Value>) = rows.into_iter().unzip();
        let limited: Vec<usize> = if bot { Vec::new() } else { (0..rows.len()).filter(|at| rows[*at]["type"] == "assistant" && of_a_limit(&rows[*at])).collect() };
        let mut limits = Vec::new();
        for at in limited {
            let id = rows[at]["id"].as_str().unwrap_or_default();
            let mut turn = vec![rows[at].clone()];
            turn.extend(self.agent_source().ok_or(io::ErrorKind::NotFound)?.after(session, id, TO_ITS_END).await?);
            limits.push((at, turn));
        }
        let mut page = self.page_of(session, rows).await;
        tokio::task::spawn_blocking(move || {
            // (Only what a whole turn says is told by the rows round one.)
            turn_words::rows_words(&mut page, bot);
            let mut rows = rows_of(page);
            for (at, mut turn) in limits {
                turn_words::limits(&mut turn);
                let marks = turn[0]["metadata"]["kuvo"]["limitWords"].take();
                turn_words::kuvo_marks(&mut rows[at]).insert("limitWords".into(), marks);
            }
            if !bot {
                return positions.iter().zip(&rows).filter_map(|(position, row)| place(*position, row, &words, false)).collect();
            }
            let at: HashMap<String, i64> = rows.iter().zip(&positions).filter_map(|(row, position)| Some((row["id"].as_str()?.to_owned(), *position))).collect();
            let groups: HashSet<String> = bot_turns::of_groups(&rows);
            bot_turns::leave_whats_theirs(&mut rows);
            rows.iter().filter_map(|row| {
                let id = row["id"].as_str().filter(|id| !groups.contains(*id))?;
                place(*at.get(id)?, row, &words, true)
            }).collect()
        }).await.map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests;
