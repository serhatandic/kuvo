//! What of a bot's own chat is for the person (#6705), decided here once for its page, its dot, the
//! bots list's line, its notification and what's suggested to write next.
//!
//! Its chat holds the conversation with them. What they wrote in, or asked for (a group chat's
//! result), shows with all the bot said from there on. In a turn they didn't start, quiet is the
//! rule: only what the bot marked for them shows (`[for you]`, `bot_note`), and what needs them or
//! that they'd miss, whoever forgot the mark: a question, a card, a picture or file, a changed job,
//! a turn that failed; and the last message of one that answers them late, that they set the
//! wake-up of, that started work, or that a session's failure or question began and that did
//! nothing about it. What a group chat's turn says is said there.
//!
//! It reads a conversation's rows as the box gives them, the marks read (`bot_note::read`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::{
    message_origin::{BACKGROUND_COMMAND, goes_on, groups_word, persons_word},
    own_tools::{self, bare_tool},
    shown::{blank, shown_in_flow},
};

/// What a turn that ended is to the person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Says {
    Message,
    Quiet,
    /// A group chat's turn: what it says there is said there.
    Private,
}

/// What the turn that ended at `end` in `rows` (newest first) is. `whole`: they reach back to the
/// conversation's start; a turn whose start is out of reach may answer the person, so it counts as
/// a message.
pub fn says(rows: &[Value], end: usize, whole: bool) -> Says {
    let rows: Vec<&Value> = rows.iter().rev().collect();
    let end = rows.len() - 1 - end;
    let (from, begun) = start_of(&rows, end);
    said(&rows[from..=end], begun || whole)
}

/// Whether the turn that ended at `end` in `rows` (newest first) is a message to the person only
/// for what its sessions ask, which it left open: each of those is then theirs, and says so itself.
pub fn only_of_asks(rows: &[Value], end: usize, whole: bool) -> bool {
    let without: Vec<Value> = rows.iter().cloned().map(|mut row| {
        if came(&row) && let Some(text) = row["text"].as_str().map(|text| text.replace(SESSION_ASKS, "")) {
            row["text"] = Value::String(text);
        }
        row
    }).collect();
    says(rows, end, whole) == Says::Message && says(&without, end, whole) != Says::Message
}

/// What the turn that ended at `end` in `rows` (newest first) tells the person: what it marked for
/// them, else its last message that shows; where they asked, its last.
pub fn last_words(rows: &[Value], end: usize) -> String {
    let rows: Vec<&Value> = rows.iter().rev().collect();
    let end = rows.len() - 1 - end;
    let turn = &rows[start_of(&rows, end).0..=end];
    let told = judged(turn, true).told;
    if told.is_empty() { says_last(turn) } else { told }
}

/// Whether the person asked for what the turn that ended at `end` in `rows` (newest first) says:
/// they wrote in it, or it tells the result of what they asked for.
pub fn asked_for(rows: &[Value], end: usize) -> bool {
    let rows: Vec<&Value> = rows.iter().rev().collect();
    let end = rows.len() - 1 - end;
    let (from, _) = start_of(&rows, end);
    rows[from..=end].iter().any(|row| persons(row) || answers(row))
}

/// The last report on what the person asked for: what the bot says to it is their answer.
fn answers(row: &Value) -> bool {
    came(row) && row["metadata"]["kuvo"]["answersYou"] == true
}

/// Whether `rows` (newest first) reach back to where the turn that ended at `end` began.
pub fn begins(rows: &[Value], end: usize) -> bool {
    let rows: Vec<&Value> = rows.iter().rev().collect();
    start_of(&rows, rows.len() - 1 - end).1
}

/// The person's word, or what they asked for coming back.
pub fn persons(row: &Value) -> bool {
    !waits(row) && (persons_word(row) || row["metadata"]["kuvo"]["groupResult"].is_object())
}

/// Where the turn that ends at `end` begins in `rows` (oldest first), and whether that's its
/// start. One that went on after a usage limit is the same turn still.
pub fn start_of(rows: &[&Value], end: usize) -> (usize, bool) {
    let mut went_on = went_on_at(rows[end]);
    for at in (0..end).rev() {
        let row = rows[at];
        if row["type"] == "idle" {
            if went_on && row["outcome"] == "failed" {
                went_on = false;
                continue;
            }
            return (at + 1, true);
        }
        if row["type"] == "user" && !waits(row) {
            went_on = goes_on(row);
        }
    }
    (0, false)
}

/// The message that has a turn go on after a usage limit.
pub fn went_on_at(row: &Value) -> bool {
    row["type"] == "user" && !waits(row) && goes_on(row)
}

/// Something the person wrote of their own, not their answer to a group chat.
pub fn yours(row: &Value) -> bool {
    !waits(row) && persons_word(row) && !groups_answer(row)
}

/// A message the person sent to this bot, including a delivered steer. A job
/// Kuvo opened for them and the answers to cards can also bear their mark.
pub fn job_message(row: &Value) -> bool {
    let marks = &row["metadata"]["kuvo"];
    yours(row) && marks["steerPending"] != true && marks["withNext"] != true
        && marks["jobStart"] != true && marks["goesOn"] != true
        && ["notice", "proposal", "questionAnswer", "answer", "note"].iter().all(|key| marks[*key].is_null())
        && (marks["wake"].is_null() || marks["routineOriginalBytes"].is_u64())
}

/// A message that waits its turn hasn't begun or joined anything yet.
pub fn waits(row: &Value) -> bool {
    row["delivery"] == "queue"
}

/// A turn's rows, oldest first, with its end.
pub fn said(turn: &[&Value], begun: bool) -> Says {
    judged(turn, begun).says
}

/// What of one row shows in a bot's chat.
#[derive(Clone, Debug, PartialEq)]
pub enum Shows {
    /// As it is.
    Whole,
    Nothing,
    /// Only these of its parts, each from there in its words on.
    Parts(Vec<(usize, usize)>),
}

/// A turn, as the person gets it.
#[derive(Debug, PartialEq)]
pub struct Judged {
    pub says: Says,
    /// What of each of its rows shows.
    pub shows: Vec<Shows>,
    /// The first of its rows that's in the person's part of it; none where they have none.
    pub asked: Option<usize>,
    /// What it tells them, in its words.
    pub told: String,
    /// The row that finished those words, even if the bot went on in private.
    told_row: Option<usize>,
}

/// What a turn's rows are (oldest first, with its end; without one it still runs). `begun`: they
/// begin where it did; one whose start is out of reach may answer the person, so it's theirs.
pub fn judged(turn: &[&Value], begun: bool) -> Judged {
    // (An answer they wait for that a restart cut short is as one that failed: they'd wait on.)
    let failed = turn.last().is_some_and(|row| row["type"] == "idle"
        && (row["outcome"] == "failed" || matches!(row["reason"].as_str(), Some("restart" | "agent-exit")) && turn.iter().any(|row| answers(row))));
    let mut began = turn.iter().filter(|row| came(row));
    if began.next().is_some_and(|row| groups_turn(row)) && !began.clone().any(|row| yours(row)) {
        let says = if failed { Says::Message } else { Says::Private };
        let words = words(turn);
        return Judged { says, shows: turn.iter().map(|row| if own_summary(row) { Shows::Nothing } else { Shows::Whole }).collect(), asked: None,
            told: joined(last(&words)), told_row: words.last().map(|word| word.row) };
    }
    // (What nothing came before is what it says of itself, as its first words to them.)
    let unasked = begun && turn.iter().any(|row| came(row));
    let asked = if unasked { turn.iter().position(|row| persons(row)) } else { Some(0) };
    let mut shows = own(&turn[..asked.unwrap_or(turn.len())], asked.is_none(), failed);
    let mut told = std::mem::take(&mut shows.told);
    if let Some(asked) = asked {
        // (What came to the bot meanwhile isn't theirs to read, nor that it summarized by itself.)
        shows.rows.extend(turn[asked..].iter().map(|row| match came(row) && !persons_word(row) || own_summary(row) {
            true => Shows::Nothing,
            false => Shows::Whole,
        }));
        let words = words(&turn[asked..]);
        let said = joined(last(&words));
        if !said.is_empty() {
            told = said;
            shows.told_row = words.last().map(|word| asked + word.row);
        }
    }
    let says = if asked.is_some() || failed || shows.any { Says::Message } else { Says::Quiet };
    if says == Says::Quiet
        && let Some((end, Shows::Whole)) = turn.last().zip(shows.rows.last())
        && end["type"] == "idle"
    {
        *shows.rows.last_mut().expect("its end") = Shows::Nothing;
    }
    Judged { says, shows: shows.rows, asked, told, told_row: shows.told_row }
}

#[derive(Default)]
struct Own {
    rows: Vec<Shows>,
    /// Whether any of it is for the person.
    any: bool,
    told: String,
    told_row: Option<usize>,
}

/// What shows of the rows of a turn the person didn't start (`whole`), or of those before they
/// wrote in it.
fn own(turn: &[&Value], whole: bool, failed: bool) -> Own {
    let running = whole && turn.last().is_some_and(|row| row["type"] != "idle");
    let mut words = words(turn);
    // (What it's writing now shows once it's written.)
    if running && let Some(open) = words.iter().find(|words| being_written(turn[words.row])).map(|words| words.message) {
        words.retain(|words| words.message < open);
    }
    let ended = whole && !failed && turn.last().is_some_and(|row| row["type"] == "idle" && row["outcome"] != "interrupted");
    let mut parts: Vec<Vec<(usize, usize)>> = vec![Vec::new(); turn.len()];
    let mut told: Vec<&str> = Vec::new();
    let mut told_row = None;
    // What it marked for them.
    for message in messages(&words) {
        let from = message.iter().position(|words| words.meant.is_some()).unwrap_or(message.len());
        for each in &message[from..] {
            let at = each.meant.unwrap_or(0);
            parts[each.row].push((each.part, at));
            told.push(&each.text[at..]);
            told_row = Some(each.row);
        }
    }
    let marked = !told.is_empty();
    // What a card is about, the pictures and files, and what it changed.
    let (mut any, mut cards) = (marked, Vec::new());
    for (at, row) in turn.iter().enumerate().filter(|(_, row)| row["type"] == "assistant") {
        let kuvo = &row["metadata"]["kuvo"];
        // (A question that's answered has left its step for its record, `asked`.)
        let answered = kuvo["asked"].as_array().is_some_and(|asked| !asked.is_empty());
        if answered {
            any = true;
            cards.extend(words.iter().rev().find(|words| words.row == at).map(|words| words.message));
        }
        for (n, part) in row["content"].as_array().into_iter().flatten().enumerate().filter(|(_, part)| part["type"] == "tool") {
            let did = changed(row, part);
            let card = asks(part, did);
            if card {
                cards.extend(words.iter().rev().find(|words| (words.row, words.part) < (at, n)).filter(|words| words.stepped_at == Some((at, n))).map(|words| words.message));
            }
            if card || shown_in_flow(part) || pictured(part) || did {
                any = true;
                parts[at].push((n, 0));
            }
        }
    }
    // What asks them something, and the last message of a turn that owes them one.
    let newest = words.last().map(|words| words.message);
    let owed = ended && !marked && owes(turn);
    for message in messages(&words) {
        let Some(first) = message.first() else { continue };
        let last = Some(first.message) == newest && whole;
        let noted = message.iter().any(|words| words.noted);
        let shown = cards.contains(&first.message)
            || last && ended && (owed && !noted || message.iter().any(|words| more_than_a_note(words.text)))
            || message.iter().any(|words| pictures(words.text) || !(last && !ended) && ends_asking(words.text));
        if !shown || message.iter().any(|words| words.meant.is_some()) {
            continue;
        }
        any = true;
        parts_of(message, &mut parts);
        if !marked {
            told = message.iter().map(|words| words.text).collect();
            told_row = message.last().map(|word| word.row);
        }
    }
    let rows = turn.iter().zip(parts).enumerate().map(|(at, (row, mut parts))| match row["type"].as_str() {
        Some("assistant") => {
            parts.sort_unstable();
            parts.dedup_by_key(|(part, _)| *part);
            let kept = !parts.is_empty() || !row["error"].is_null() || row["metadata"]["kuvo"]["asked"].as_array().is_some_and(|asked| !asked.is_empty());
            if kept { Shows::Parts(parts) } else { Shows::Nothing }
        }
        _ if came(row) => Shows::Nothing,
        // (It went on after it.)
        Some("idle") if at + 1 < turn.len() || !whole => Shows::Nothing,
        _ if own_summary(row) => Shows::Nothing,
        _ => Shows::Whole,
    });
    Own { rows: rows.collect(), any, told_row, told: told.join("\n\n") }
}

/// A summary nobody asked for.
fn own_summary(row: &Value) -> bool {
    row["type"] == "compaction" && row["reason"] != "manual"
}

fn being_written(row: &Value) -> bool {
    row["time"]["completed"].is_null() && row["finish"].is_null() && row["error"].is_null()
}

fn parts_of(message: &[Words], parts: &mut [Vec<(usize, usize)>]) {
    for words in message {
        parts[words.row].push((words.part, 0));
    }
}

fn messages<'a, 'b>(words: &'b [Words<'a>]) -> impl Iterator<Item = &'b [Words<'a>]> {
    words.chunk_by(|one, next| one.message == next.message)
}

/// What a turn's rows (oldest first), or those of it since the person wrote, say last.
pub fn says_last(rows: &[&Value]) -> String {
    joined(last(&words(rows)))
}

/// The words for the person and the row that finished them. Before they asked, skip group
/// chats and take only what a bot marked for them or asked them.
pub fn told_to_person<'a>(rows: &[&'a Value], asked: bool, bot: bool) -> Option<(String, &'a Value)> {
    if !asked && rows.iter().find(|row| came(row)).is_some_and(|row| groups_turn(row))
        && !(bot && rows.iter().any(|row| yours(row)))
    {
        return None;
    }
    if asked || !bot {
        let words = words(rows);
        return Some((joined(last(&words)), rows[words.last()?.row]));
    }
    // (Their answer to a group chat's card has it go on there.)
    let rows: Vec<&Value> = rows.iter().copied().filter(|row| !groups_answer(row)).collect();
    let answer = judged(&rows, true);
    Some((answer.told, rows[answer.told_row?]))
}

fn joined(words: &[Words]) -> String {
    words.iter().map(|words| words.text).collect::<Vec<_>>().join("\n\n")
}

/// What a turn began with, or came to it as it ran: a message, or the box's or its agent's own word
/// to it. (Not one that waits, nor a notice, which is only there to read.)
fn came(row: &Value) -> bool {
    let kuvo = &row["metadata"]["kuvo"];
    matches!(row["type"].as_str(), Some("user" | "synthetic")) && !waits(row) && (kuvo["notice"] != true || kuvo["nativeAttempt"] == true)
}

/// Whether what a bot says to a message with this mark (`metadata.kuvo`) is owed to the person
/// though they didn't write it: a report that answers them (`answersYou`), or a wake-up they'd
/// hear the result of (`wake.for`; one from before it said so is theirs). (What only goes with the
/// next message owes nothing.)
pub fn owed(kuvo: &Value) -> bool {
    let wake = &kuvo["wake"];
    let own = wake["occurrence"].as_str().is_some_and(|occurrence| occurrence.starts_with(BACKGROUND_COMMAND));
    kuvo["answersYou"] == true || wake.is_object() && kuvo["withNext"] != true && !own && wake["for"] != "bot"
}

/// How the news of what a session asks begins.
pub const SESSION_ASKS: &str = "[Session asks] ";

/// Whether a turn the person didn't start owes them its last message, though it isn't marked.
fn owes(turn: &[&Value]) -> bool {
    let came = || turn.iter().filter(|row| came(row));
    let trouble = |row: &&Value| row["text"].as_str().is_some_and(|text| {
        text.lines().any(|line| ["[Session failed] ", SESSION_ASKS].iter().any(|kind| line.starts_with(kind)))
    });
    came().any(|row| owed(&row["metadata"]["kuvo"])) || started(turn) || came().any(|row| trouble(&row)) && !acted(turn)
}

/// The steps of a turn that went well, by name, with their rows.
fn done<'a>(turn: &'a [&'a Value]) -> impl Iterator<Item = (&'a Value, &'a Value, String)> {
    turn.iter().filter(|row| row["type"] == "assistant").flat_map(|row| {
        let steps = row["content"].as_array().into_iter().flatten();
        steps.filter(|part| part["type"] == "tool" && part["state"]["status"] == "completed")
            .map(|part| (*row, part, bare_tool(part["name"].as_str().unwrap_or_default(), &part["state"]["input"])))
    })
}

/// Whether it started a session, or a group chat.
fn started(turn: &[&Value]) -> bool {
    turn.iter().any(|row| row["metadata"]["kuvo"]["startedSessions"].as_object().is_some_and(|started| !started.is_empty()))
        || done(turn).any(|(_, part, name)| part["startedSession"].is_object() || name == "group_chat_open")
}

/// Whether it did something about what a session needed.
fn acted(turn: &[&Value]) -> bool {
    started(turn) || done(turn).any(|(row, part, name)| match name.as_str() {
        "send_message" => {
            let kept = part["id"].as_str().map(|id| &row["metadata"]["kuvo"]["sendResults"][id]).filter(|sent| sent.is_object());
            // (Only as it was kept: a page words the rest, which the other readers don't have.)
            !kept.is_some_and(|sent| matches!(sent["outcome"].as_str(), Some("refused" | "failed")))
        }
        "answer_ask" | "resume_session" | "switch_model" => true,
        _ => false,
    })
}

/// A step that changed something of the bot's at once, with the person's Undo.
fn changed(row: &Value, part: &Value) -> bool {
    let kept = part["id"].as_str().map(|id| &row["metadata"]["kuvo"]["toolResults"][id]["changed"]);
    kept.is_some_and(|changed| !changed.is_null()) || !part["changed"].is_null()
}

/// The group chat whose turn row `at` of a turn's `rows` is in, as the message that began it names
/// it: until the person writes something of their own.
pub fn group_at(rows: &[&Value], at: usize) -> Option<Value> {
    let mut asked = rows[..=at].iter().filter(|row| row["type"] == "user" && !waits(row));
    let group = &asked.next().filter(|row| groups_word(row))?["metadata"]["kuvo"]["groupTurn"];
    (group.is_object() && !asked.any(|row| yours(row))).then(|| group.clone())
}

fn groups_turn(row: &Value) -> bool {
    groups_word(row) || row["metadata"]["kuvo"]["news"].as_array().into_iter().flatten().any(|card| card["group"].is_string())
}

/// The person's answer to what a group chat's turn asked.
pub fn groups_answer(row: &Value) -> bool {
    let kuvo = &row["metadata"]["kuvo"];
    kuvo["groupCard"].is_string() || kuvo["questionAnswer"]["turn"].is_string()
}

/// What a tool that asks only for some of what it does answers where it's the person's to decide.
pub const ON_A_CARD: &str = "on a card in this conversation";

/// A tool that puts a card before the person.
fn asks(part: &Value, did: bool) -> bool {
    let answered = |words: &str| part["state"]["content"].as_array().into_iter().flatten().any(|each| each["text"].as_str().is_some_and(|text| text.contains(words)));
    let name = bare_tool(part["name"].as_str().unwrap_or_default(), &part["state"]["input"]);
    matches!(
        name.as_str(),
        "question" | "request_user_input" | "request_user_input_async" | "ask_user_question" | "askuserquestion"
            | "vault_ask" | "browser_ask_code" | "browser_ask_user" | "make_project" | "skill_propose" | "bot_propose"
            | "bot_delete" | "group_chat_plan" | "use_limit_reset" | "settings_change" | "move_session"
            | "skill_add" | "skill_change" | "service_add" | "service_change" | "report_problem" | "mac_ask"
    ) && !(did && matches!(name.as_str(), "bot_propose" | "skill_propose"))
        && (!matches!(name.as_str(), "settings_change" | "move_session" | "skill_add" | "skill_change" | "service_add" | "service_change" | "report_problem" | "mac_ask") || answered(ON_A_CARD))
        && (name != "use_limit_reset" || part["state"]["input"]["withdraw"] != true)
        && !matches!(part["state"]["status"].as_str(), Some("error" | "failed"))
}

/// A tool that made a picture the chat shows, or took a screenshot to show.
fn pictured(part: &Value) -> bool {
    let name = part["name"].as_str().unwrap_or_default();
    part["state"]["status"] == "completed"
        && (name == "generate_image" || own_tools::own(name, "browser_screenshot") && part["state"]["input"]["show"] == true)
}

/// Words that ask something, or hold a picture.
fn more_than_a_note(text: &str) -> bool {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)```.*?(?:```|$)|`[^`\n]*`").expect("a pattern"));
    // (`？` and `؟` are in no address, and what follows them often has no space.)
    static ASKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\?["'”’»)\]*_?!.,]*(?:\s|$)|[？؟]"#).expect("a pattern"));
    let text = CODE.replace_all(text, " ");
    ASKS.is_match(&text) || pictures(&text)
}

/// Whether the words come to a question at their end. (Said along the way, one in the middle is
/// what the bot asks itself.)
fn ends_asking(text: &str) -> bool {
    text.trim_end().trim_end_matches(|c: char| "\"'”’»)]*_!.".contains(c)).ends_with(['?', '？', '؟'])
}

fn pictures(text: &str) -> bool {
    static PICTURE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"!\[[^\]]*\]\([^)]+\)").expect("a pattern"));
    PICTURE.is_match(text)
}

/// One part of a turn's words.
pub struct Words<'a> {
    pub row: usize,
    pub part: usize,
    pub text: &'a str,
    pub noted: bool,
    /// Where what's for the person begins in it, where it's marked so.
    pub meant: Option<usize>,
    /// The step right after it, by its row and where it is in it.
    pub stepped_at: Option<(usize, usize)>,
    /// Those with no step or message of the person's between them are one message.
    pub message: usize,
}

/// The words a turn's `rows` (oldest first) show in its chat, in order.
pub fn words<'a>(rows: &[&'a Value]) -> Vec<Words<'a>> {
    let mut found: Vec<Words> = Vec::new();
    let mut message = 0;
    for (at, row) in rows.iter().enumerate() {
        if persons_word(row) && !waits(row) {
            message += 1;
        }
        if row["type"] != "assistant" {
            continue;
        }
        let kuvo = &row["metadata"]["kuvo"];
        let posted = kuvo["posted"]["group"].is_string();
        let holds = |mark: &Value, part: usize| mark.as_array().into_iter().flatten().any(|each| *each == part);
        for (part, content) in row["content"].as_array().into_iter().flatten().enumerate() {
            match content["type"].as_str() {
                Some("tool") => {
                    found.iter_mut().rev().take_while(|words| words.message == message).for_each(|words| words.stepped_at = Some((at, part)));
                    message += 1;
                }
                Some("text") if !posted && !blank(&content["text"]) && !holds(&kuvo["limitWords"], part) => found.push(Words {
                    row: at,
                    part,
                    text: content["text"].as_str().unwrap_or_default(),
                    noted: holds(&kuvo["noted"], part),
                    meant: kuvo["meant"].as_array().into_iter().flatten().find(|each| each[0] == part)
                        .and_then(|each| usize::try_from(each[1].as_u64()?).ok()).filter(|from| content["text"].as_str().is_some_and(|text| text.is_char_boundary(*from))),
                    stepped_at: None,
                    message,
                }),
                _ => {}
            }
        }
        // (A question that's answered has left its step for its record.)
        if kuvo["asked"].as_array().is_some_and(|asked| !asked.is_empty()) {
            message += 1;
        }
    }
    found
}

/// The last message of a turn's `words`.
pub fn last<'a, 'b>(words: &'b [Words<'a>]) -> &'b [Words<'a>] {
    let Some(last) = words.last() else { return &[] };
    let from = words.iter().position(|each| each.message == last.message).unwrap_or_default();
    &words[from..]
}
