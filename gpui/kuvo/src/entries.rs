//! A conversation's rows: which of the box's messages show, and how each is drawn. Your messages
//! by their parts (what you wrote, the keyword it went with, who it's from, files it names); one
//! another agent wrote, and its sessions' news, as a card from that agent; the agent's words
//! (Markdown); a turn that didn't finish, said at its end. What it did between its words (tool
//! steps and thinking) shows nothing there: its turn's one line, at its end, counts them and opens
//! them right above itself, under the whole reply. While it works, that line says what it's doing. What's only for the agent (the box's
//! other notes, a switch of mode) shows nothing.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClickEvent, Div, InteractiveElement, Role, Stateful, Window, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder as _, px, relative,
};
use kuvo_box::messages::{Activity, Content, Message, News, Step};
use kuvo_box::{Conversation, Parts, pictures};
use kuvo_box::group_chats::{GroupChatSummary, MarkKind};
use kuvo_box::parts::Pasted;
use kuvo_box::attachments::{Carried, How};
use kuvo_box::pictures::Picture;
use crate::composer::tiles::sent_row;

use crate::dots::Dot;
use crate::pictures::Looks;
use crate::queue::chat_references::Items;
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, CouldntLoad, Icon, IconName, IconSize, LineWords, LoadingLabel, MessageActions, MessageFace, Notice, PlaceLine, QuietLine, StepCount, StyledType, TextRole, TextRow, Tone, TypeSize, Timed, Worker, WorkingLine,
    bot::Look, bot_message_inset,
    chat_list::{Opened, Reached},
    markdown::{self, Markdown, Selectable},
    output::{self, DiffView, OutputWell, Shape, diff_units, parse_patch, well_units, well_units_shaped},
    selection::{Lead, SelectableText, SelectionState, Unit},
    small::{Chip, ChipTone, spinner},
    theme::{radius, space},
    working_line_height,
};
use serde_json::Value;

use crate::time;

/// One row of the conversation.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    /// The way back to earlier messages: they load as it comes into view.
    Earlier,
    /// One of its messages (boxed: a message is large, and most rows are one): yours, a note, a
    /// command you ran. (The agent's steps are drawn as their words and their groups.)
    Message(Box<Message>),
    /// Some of a step of the agent's: its words (`parts`, where each is in the step) and, `error`,
    /// why it stopped.
    /// `joined`: the turn goes on in words after it, so they read as one text.
    Words { key: String, step: Rc<Step>, parts: Vec<usize>, error: bool, ends_turn: bool, joined: bool },
    /// What the agent did between its words, one after another across its steps: tool steps and
    /// thinking, each by its step and where it is in it. Only what's for you shows here (files
    /// shown, pictures made); `turn`'s line opens them all.
    /// `ended_on`: the one of `items` that failed and that the turn ended on, so nothing after it
    /// says what went wrong: it stays in the chat until they're opened.
    Steps { key: String, items: Vec<(Rc<Step>, usize)>, ends_turn: bool, turn: String, joined: bool, ended_on: Option<usize> },
    /// Words this agent sent elsewhere (`send_message`, or a session it started with a task, as its
    /// box names it), standing on their own in the conversation in order with the words and steps
    /// around them.
    Sent { key: String, step: Rc<Step>, part: usize, ends_turn: bool },
    /// Where the agent asked something, once other things stand between that and your answer: a line
    /// that shows it.
    Asked { key: String, line: String, answer: String },
    /// What an agent proposed, as you answered it.
    Proposed { id: String, record: Box<kuvo_box::asks::ProposalRecord> },
    /// Something the agent changed at once, with its way back; or that it was taken back. `joined`:
    /// the next change stands right after it.
    Changed { key: String, record: Box<kuvo_box::asks::ProposalRecord>, joined: bool },
    /// How a turn ended, at its end, where its box words it (stopped, or failed): its `line`, in
    /// the box's words, and whether it's said as a failure (`danger`). A finished turn shows
    /// nothing there (the user, 11-17: no "Worked for" line).
    TurnEnd { id: String, line: String, detail: Option<String>, danger: bool, actions: Vec<kuvo_box::messages::StopAction> },
    /// A turn that ended at its agent's usage limit, as its box words it (#5631): its title, the
    /// account, how it goes on (`detail`: while its conversation is held, as its queue says it, if
    /// it's the newest, `live`; else once it went on, `past`), and the agent's own words of it,
    /// which the row opens to.
    Limit { id: String, title: String, account: Option<String>, detail: Option<String>, past: Option<String>, live: bool, words: Option<String> },
    /// A bot's turn that's no message to you, as its box decided it: the one line it is, over its
    /// `rows` (how many come after it), which it opens to.
    Quiet { key: String, turn: String, line: String, at: f64, rows: usize, listed: bool },
    /// Several of them in a row, over all of theirs: the `turns`, what the last one says, and
    /// whether they're all there (`whole`: no earlier one is still to be read).
    Updates { key: String, turns: Vec<String>, line: String, at: f64, rows: usize, whole: bool },
    /// A group chat it has a part in, where that began: the one line of all its turns there, which
    /// say nothing here. `chat`: which one, and its name then.
    Group { key: String, chat: kuvo_box::messages::GroupTurn },
    /// What a finished turn did, at its end: how many steps, which it opens, and the files it changed.
    Count(TurnCount),
    /// A run under way, after what it has said so far.
    Working(Live),
    /// Yours, sent from here and on its way (`Composer::outgoing`): drawn at once as your message,
    /// until the box's copy (by the same id) takes its place. `failed`: why it couldn't go; `waits`:
    /// its box took it while the agent works, and it's read at the agent's next step.
    /// `files`: every file it carries, in the order attached, each drawn as its tile; `pictures`: those
    /// that are pictures, read from here.
    /// `editing`: the composer holds it to change in place (`queue.edit`). `delivery_line`: where it
    /// is while it hasn't left this computer, in its box's words (its queue item's `deliveryLine`).
    /// `pasted`: what was pasted in its words.
    Outgoing { id: String, words: String, pasted: Vec<Pasted>, files: Vec<Carried>, pictures: Vec<Picture>, failed: Option<String>, waits: bool, held: bool, editing: bool, delivery_line: Option<String> },
}

/// A turn's steps, as the one row at its end says them.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnCount {
    key: String,
    /// The turn, by its first step's row: what opens them.
    pub turn: String,
    /// How many (none where its start isn't loaded yet). Zero: it only thought.
    pub steps: Option<usize>,
    /// The files its steps changed, in the order it first did, each with its lines added and removed.
    pub changed: Vec<(String, usize, usize)>,
    pub did: TurnSteps,
}

/// Everything a turn did so far, in order, as its line opens it: the steps its count counts (and
/// those under way), and its thinking.
#[derive(Clone, Debug, Default)]
pub struct TurnSteps {
    items: Vec<Done>,
    /// Whether the turn's start is loaded.
    whole: bool,
}

/// One thing a turn did: item `n` of `step`. `said`: what the agent wrote right before it, where it
/// begins a run of steps.
#[derive(Clone, Debug)]
struct Done {
    step: Rc<Step>,
    n: usize,
    said: Option<(Rc<Step>, usize)>,
}

/// (By which they are: what they say changes with their row's revision, and is long to compare.)
impl PartialEq for TurnSteps {
    fn eq(&self, other: &Self) -> bool {
        self.whole == other.whole && self.items.len() == other.items.len() && self.items.iter().zip(&other.items).all(|(a, b)| a.n == b.n && a.step.id == b.step.id && a.said.is_some() == b.said.is_some())
    }
}

impl TurnCount {
    fn words(&self) -> SharedString {
        match self.steps {
            Some(0) => if self.did.has_notes() { "Notes".into() } else { "Thought".into() },
            steps => StepCount::words(steps),
        }
    }
}

impl TurnSteps {
    /// What the turn of `rows` did.
    fn of(rows: &[Entry], whole: bool) -> TurnSteps {
        let mut items = Vec::new();
        let mut said: Option<(Rc<Step>, usize)> = None;
        for row in rows {
            match row {
                Entry::Words { step, parts, .. } if said.is_none() && posted_under(step, parts).is_none() => {
                    said = parts.first().map(|&n| (step.clone(), n));
                }
                Entry::Steps { items: all, .. } => {
                    let mut said = said.take();
                    // (What it wrote among them is one of them, whole.)
                    for (step, n) in all.iter().filter(|(step, n)| listed(&step.content[*n])) {
                        items.push(Done { step: step.clone(), n: *n, said: said.take() });
                    }
                }
                _ => {}
            }
        }
        TurnSteps { items, whole }
    }

    /// What `messages` (newest first) did, all of a turn.
    pub fn of_messages(messages: Vec<Message>) -> TurnSteps {
        let mut turn = Conversation::new("", kuvo_box::Where::Agents);
        turn.catch_up(messages, None, &[], Some(false));
        let (rows, _) = entries(turn);
        TurnSteps { items: rows.iter().filter_map(Entry::line).flat_map(|(_, did)| did.items.clone()).collect(), whole: true }
    }

    /// What it did, each step's text by where it's drawn: from `base` on.
    fn did_from(&self, base: u32) -> Vec<Did<'_>> {
        let mut did = self.did();
        for each in &mut did { each.at += base; }
        did
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn has_notes(&self) -> bool {
        self.items.iter().any(|done| matches!(done.step.content[done.n], Content::Text(_)))
    }

    /// Item `at`, by its step and where it is in it.
    pub fn get(&self, at: usize) -> Option<(&Step, usize)> {
        self.items.get(at).map(|done| (&*done.step, done.n))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&Step, usize)> {
        self.items.iter().map(|done| (&*done.step, done.n))
    }

    pub fn position(&self, step: &str, n: usize) -> Option<usize> {
        self.iter().position(|(each, at)| each.id == step && at == n)
    }

    fn did(&self) -> Vec<Did<'_>> {
        self.items.iter().enumerate().map(|(at, done)| {
            let said = done.said.as_ref().and_then(|(step, n)| match &step.content[*n] {
                Content::Text(text) => Some(text.as_str()),
                _ => None,
            });
            Did { step: &done.step, n: done.n, said, at: at as u32 }
        }).collect()
    }

    /// The first of them that shows while they're open (see [`first_shown`]).
    pub fn first_shown(&self, turn: &str, open: &HashSet<Fold>) -> usize {
        first_shown(&self.did(), turn, open)
    }

    /// Whether opening them shows where the turn's start would be, still to be read.
    pub fn wants_start(&self, turn: &str, open: &HashSet<Fold>) -> bool {
        !self.whole && open.contains(&Fold::Turn(turn.to_owned())) && self.first_shown(turn, open) == 0
    }
}

/// One line of a turn's opened steps: item `n` of `step`, after what the agent `said`, its text
/// selectable as `at` of its row.
#[derive(Clone, Copy)]
struct Did<'a> {
    step: &'a Step,
    n: usize,
    said: Option<&'a str>,
    at: u32,
}

impl Did<'_> {
    fn is_step(&self) -> bool {
        is_step(&self.step.content[self.n])
    }
}

/// How many of a turn's steps show as they're opened: about a screen of them.
const LATEST: usize = 20;

/// The first of `did` that shows: of all of them once the earlier ones were asked for, of those
/// since the one the reader's place was kept at, else of the latest.
fn first_shown(did: &[Did], turn: &str, open: &HashSet<Fold>) -> usize {
    if open.contains(&Fold::Earlier(turn.to_owned())) {
        return 0;
    }
    let kept = open.iter().filter_map(|fold| match fold {
        Fold::From(step, n) => did.iter().position(|did| did.step.id == *step && did.n == *n),
        _ => None,
    });
    kept.min().unwrap_or_else(|| latest(did))
}

fn latest(did: &[Did]) -> usize {
    let mut steps = did.iter().enumerate().rev().filter(|(_, did)| did.is_step()).map(|(at, _)| at);
    match (steps.nth(LATEST - 1), steps.next()) {
        (Some(first), Some(_)) => first,
        _ => 0,
    }
}

/// A run under way, as its one line says it.
#[derive(Clone, Debug, PartialEq)]
pub struct Live {
    pub words: LineWords,
    pub look: Look,
    /// How often its turn has nodded: once more for each step that finished.
    pub nods: u32,
    /// Its turn and how many steps it has finished, once it has any.
    pub turn: Option<String>,
    pub steps: Option<usize>,
    /// Whether its computer says what it's doing (an older one doesn't).
    pub told: bool,
    pub did: TurnSteps,
}

impl Entry {
    /// The text it names Work Queue items in, as the box is asked what it names: its words, and
    /// the item a Work Queue step's row is about ("#954").
    pub(crate) fn reference_text(&self) -> Vec<Cow<'_, str>> {
        match self {
            Entry::Message(message) => match &**message {
                Message::User(user) if user.is_letter() => letters(user).into_iter().map(|letter| Cow::Owned(letter.said)).collect(),
                message => crate::queue::chat_references::message_text(message).into_iter().map(Cow::Borrowed).collect(),
            },
            Entry::Words { step, parts, .. } => parts.iter().filter_map(|&at| match step.content.get(at) {
                Some(Content::Text(text)) => Some(Cow::Borrowed(text.as_str())),
                _ => None,
            }).collect(),
            Entry::Steps { items, .. } => items.iter().filter_map(|(step, n)| match step.content.get(*n) {
                Some(content @ Content::Tool { name, state, .. }) => crate::tool_step::queue_item(name, state, crate::tool_step::Told::of(content)).map(|number| Cow::Owned(format!("#{number}"))),
                _ => None,
            }).collect(),
            Entry::Sent { step, part, .. } => sent_letters(step, *part).into_iter().map(|letter| Cow::Owned(letter.said)).collect(),
            Entry::Outgoing { words, .. } => vec![Cow::Borrowed(words.as_str())],
            _ => Vec::new(),
        }
    }

    /// What it's known by from one read to the next.
    pub fn key(&self) -> &str {
        match self {
            Entry::Earlier => "earlier",
            Entry::Working(_) => "working",
            Entry::Count(count) => &count.key,
            Entry::Message(message) => message.id(),
            Entry::TurnEnd { id, .. } | Entry::Outgoing { id, .. } | Entry::Limit { id, .. } | Entry::Proposed { id, .. } => id,
            Entry::Group { key, .. } | Entry::Quiet { key, .. } | Entry::Updates { key, .. } | Entry::Words { key, .. } | Entry::Steps { key, .. } | Entry::Sent { key, .. } | Entry::Asked { key, .. } | Entry::Changed { key, .. } => key,
        }
    }

    /// How it stands with the rows around it, which can change while what it says doesn't.
    pub(crate) fn layout(&self) -> (bool, &str, Option<usize>) {
        match self {
            Entry::Words { joined, .. } => (*joined, "", None),
            Entry::Steps { joined, turn, ended_on, .. } => (*joined, turn, *ended_on),
            Entry::Quiet { listed, line, rows, .. } => (*listed, line, Some(*rows)),
            Entry::Updates { whole, turns, line, .. } => (*whole, line, Some(turns.len())),
            _ => (false, "", None),
        }
    }

    /// The turn this row is the line of, and what it opens: a finished turn's count, or the
    /// working line once there's something to open.
    pub fn line(&self) -> Option<(&str, &TurnSteps)> {
        match self {
            Entry::Count(count) => Some((&count.turn, &count.did)),
            Entry::Working(live) if live.steps != Some(0) || !live.did.is_empty() => live.turn.as_deref().map(|turn| (turn, &live.did)),
            _ => None,
        }
    }

    /// Whether a quiet turn's line, or that of several, is open.
    pub fn quiet_open(&self, open: &HashSet<Fold>) -> bool {
        match self {
            Entry::Quiet { turn, .. } => open.contains(&Fold::Quiet(turn.clone())),
            // (By any of them: more join it at both ends, and one may have been open before it did.)
            Entry::Updates { turns, .. } => turns.iter().any(|turn| open.contains(&Fold::Updates(turn.clone())) || open.contains(&Fold::Quiet(turn.clone()))),
            _ => false,
        }
    }

    /// What this row's line has open.
    fn opened(&self, open: &HashSet<Fold>) -> Option<(&str, &TurnSteps)> {
        self.line().filter(|(turn, _)| open.contains(&Fold::Turn((*turn).to_owned())))
    }

    /// Whether `fold` is in this row, which is drawn again as it opens or closes.
    pub fn holds(&self, fold: &Fold) -> bool {
        match (self, fold) {
            (Entry::Steps { turn, .. }, Fold::Turn(opened)) => turn == opened,
            (Entry::Count(_) | Entry::Working(_), fold) => self.line().is_some_and(|(turn, did)| match fold {
                Fold::Turn(opened) | Fold::Earlier(opened) => turn == opened,
                Fold::Thinking(step, n) | Fold::Step(step, n) | Fold::Whole(step, n, _) | Fold::From(step, n) => did.position(step, *n).is_some(),
                _ => false,
            }),
            (Entry::Message(message), Fold::Turn(opened)) => message.id() == opened.as_str(),
            (Entry::Quiet { turn, .. }, Fold::Quiet(opened)) => turn == opened,
            (Entry::Updates { turns, .. }, Fold::Quiet(opened) | Fold::Updates(opened)) => turns.contains(opened),
            (_, Fold::Quiet(_) | Fold::Updates(_)) => false,
            (_, Fold::Turn(_)) => false,
            (Entry::Steps { items, .. }, Fold::Thinking(step, n) | Fold::Step(step, n) | Fold::Whole(step, n, _)) => items.iter().any(|(each, at)| each.id == *step && at == n),
            // (A bot's answer posted to a group chat is a message line, opened by its row.)
            (Entry::Words { key, .. }, Fold::Card(row, _)) => key == row,
            (Entry::Steps { .. } | Entry::Words { .. }, _) => false,
            (entry, fold) => entry.key() == fold.step(),
        }
    }

    /// Yours on its way, as its conversation draws it, with the revision it's drawn by: above every
    /// one the box gives, so the box's copy taking its place is always drawn again.
    /// `waits`: its box holds it for the agent's next step (its queue lists it so), so it can still
    /// be taken back. `delivery_line`: its box's words for where it is, while it hasn't left this
    /// computer.
    pub fn outgoing(outgoing: &crate::composer::Outgoing, waits: bool, delivery_line: Option<String>) -> (Entry, u64) {
        let shown = pictures::of_sending(&outgoing.id, &outgoing.files);
        let files = outgoing
            .files
            .iter()
            .enumerate()
            .map(|(n, path)| {
                let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                let how = if pictures::is_picture_path(&path.to_string_lossy()) { How::Picture(format!("{}#{n}", outgoing.id)) } else { How::Here(path.to_string_lossy().into_owned()) };
                Carried::new(name, how)
            })
            .collect();
        let waits = waits && outgoing.failed.is_none();
        let revision = if outgoing.failed.is_some() { u64::MAX - 1 } else if waits { u64::MAX - 2 } else { u64::MAX };
        let pasted = outgoing.pasted();
        (Entry::Outgoing { id: outgoing.id.clone(), words: outgoing.words.clone(), pasted, files, pictures: shown, failed: outgoing.failed.clone(), waits, held: outgoing.held && outgoing.failed.is_none(), editing: false, delivery_line }, revision)
    }
}

/// The rows of `conversation`, oldest first, each with its revision (it goes up as its message
/// changes, so only what changed is drawn again). Its messages are moved into them, not copied.
pub fn entries(mut conversation: Conversation) -> (Vec<Entry>, Vec<u64>) {
    let mut rows = Vec::new();
    let mut revisions = Vec::new();
    if conversation.earlier.is_some() {
        rows.push(Entry::Earlier);
        revisions.push(0);
    }
    let mut summarizing: Option<String> = None;
    // The group the agent's steps go on in: until anything else shows.
    let mut group: Option<usize> = None;
    let mut turn = Turn { start: rows.len(), whole: conversation.earlier.is_none(), over: false };
    // (The agent's words that only said it reached its limit: the limit's row opens to them.)
    let mut limit_words: Option<String> = None;
    // The turns that are no messages, each with where its rows start and end; and where the turn
    // whose rows are being made starts, whatever was said in it.
    let mut quiet: Vec<(Range<usize>, Entry)> = Vec::new();
    let mut began = rows.len();
    // Whether what's read is in a group chat's turn, until it ends or you write here yourself.
    let mut in_group = false;
    // One opened again has a later answer: only the last is its record.
    let mut answered: HashMap<String, String> = HashMap::new();
    for message in &conversation.messages {
        if let Some(record) = message.proposal() {
            answered.insert(record.id, message.id().to_owned());
        }
    }
    for message in std::mem::take(&mut conversation.messages) {
        let revision = conversation.revision(message.id());
        // A group chat's turn: its line, once, and nothing of what the agent is told or does there.
        let groups = match &message {
            Message::User(user) => user.group_turn(),
            Message::Assistant(step) => step.group_turn(),
            _ => None,
        };
        if let Some(chat) = groups {
            group = None;
            turn.close(!turn.over, &mut rows, &mut revisions);
            in_group = true;
            let key = format!("group-{}:{}", chat.group_chat.id, chat.group_chat.host);
            if !rows.iter().any(|row| row.key() == key) {
                rows.push(Entry::Group { key, chat });
                revisions.push(0);
            }
            (began, turn.start) = (rows.len(), rows.len());
        }
        match &message {
            Message::User(user) if in_group => {
                if user.group_turn().is_some() || user.answers_group() { continue; }
                in_group = user.is_letter() || user.is_box_note() && user.your_answer().is_none();
            }
            Message::Assistant(_) if in_group => continue,
            _ => {}
        }
        // Idle ends a reply even when neither it nor the next turn's wake draws a row.
        // Keep the boundary on the last agent row so a marker adds no space to the list.
        if matches!(message, Message::Idle { .. }) {
            group = None;
            if let Some(Entry::Words { ends_turn, .. } | Entry::Steps { ends_turn, .. } | Entry::Sent { ends_turn, .. }) = rows.last_mut() {
                *ends_turn = true;
            }
            turn.close(says_why(&message), &mut rows, &mut revisions);
            if let Message::Idle { id, time, end: Some(end), .. } = &message && let Some(line) = &end.quiet {
                let of = began..rows.len();
                quiet.push((of.clone(), Entry::Quiet { key: format!("quiet-{id}"), turn: id.clone(), line: line.clone(), at: time.completed.unwrap_or(time.created), rows: of.len(), listed: false }));
            }
            began = rows.len();
            // (That it failed is said here too, and that it was stopped, there.)
            if std::mem::take(&mut in_group) && matches!(&message, Message::Idle { end, .. } if end.as_ref().is_none_or(|end| end.limit.is_none() && end.tone.as_deref() != Some("danger"))) {
                summarizing = None;
                continue;
            }
        }
        if let Message::Assistant(mut step) = message {
            for n in step.limit_words() {
                if let Some(Content::Text(text)) = step.content.get_mut(n) {
                    limit_words = Some(std::mem::take(text));
                }
            }
            turn.over = ends(&step);
            let (id, asked) = (step.id.clone(), step.asked());
            if shows(&step) {
                agent_rows(Rc::new(step), revision, &mut group, &mut rows, &mut revisions);
            }
            for asked in asked {
                group = None;
                rows.push(Entry::Asked { key: format!("{id}-asked-{}", asked.answer), line: asked.line, answer: asked.answer });
                revisions.push(revision);
            }
            continue;
        }
        // (Answered right where it was asked: the answer says both.)
        let near = rows.len().saturating_sub(2);
        if let Some(at) = rows[near..].iter().position(|row| matches!(row, Entry::Asked { answer, .. } if answer == message.id()))
            && rows[near + at + 1..].iter().all(|row| matches!(row, Entry::Count(_)))
        {
            rows.remove(near + at);
            revisions.remove(near + at);
            if turn.start > near + at { turn.start -= 1; }
            if began > near + at { began -= 1; }
        }
        // A message someone wrote ends the turn before it, the agent done or not: what it does from
        // here on answers that. (So does a note, where the agent had said it was done.)
        if let Message::User(user) = &message
            && (turn.over || message.proposal().is_none() && (!user.is_box_note() || user.is_letter() || user.your_answer().is_some()))
        {
            group = None;
            let went_on = !turn.over;
            turn.close(went_on, &mut rows, &mut revisions);
        }
        // Taken back: said where the change stands.
        if let Some(undone) = message.proposal().filter(|record| record.undone)
            && let Some(at) = rows.iter().position(|row| matches!(row, Entry::Changed { record, .. } if record.id == undone.id))
            && let Some(Entry::Changed { record, .. }) = rows.get_mut(at)
        {
            **record = undone;
            revisions[at] = revisions[at].max(revision);
            continue;
        }
        let row = match &message {
            // (Answered, or left until it ended by itself.)
            Message::User(_) | Message::Synthetic(_) if let Some(record) = message.proposal() => {
                (answered.get(&record.id).map(String::as_str) == Some(message.id())).then(|| Entry::Proposed { id: message.id().to_owned(), record: Box::new(record) })
            }
            // Your answer is a message of yours, in the words you know it by.
            Message::User(user) if let Some(answer) = user.your_answer() => {
                let said = kuvo_box::messages::UserMessage { text: answer.words, read_parts: None, can_edit: false, ..user.clone() };
                Some(Entry::Message(Box::new(Message::User(said))))
            }
            // Keep cards from other sessions and wake-ups. Notes for the agent stay hidden.
            Message::User(user) if user.is_box_note() && !user.is_letter() => None,
            Message::User(_) => Some(Entry::Message(Box::new(message))),
            Message::System(note) if !note.text.trim().is_empty() => Some(Entry::Message(Box::new(message))),
            Message::Shell(_) => Some(Entry::Message(Box::new(message))),
            Message::Other { kind, raw, .. } if kind == "compaction" => {
                // A live summary uses the working row alone. It still ends the preceding step group.
                if conversation.running && raw["status"] == "running" {
                    group = None;
                    summarizing = raw["workingTitle"].as_str().or_else(|| raw["title"].as_str()).map(str::to_owned);
                    continue;
                }
                summarizing = None;
                Some(Entry::Message(Box::new(message)))
            }
            // Its usage limit, in its box's words (a try that ended there again says nothing more).
            Message::Idle { id, end: Some(end), .. } if end.limit.as_ref().is_some_and(|limit| limit.again || limit.said.is_some()) => {
                summarizing = None;
                let words = limit_words.take();
                end.limit.as_ref().and_then(|limit| limit.said.as_ref()).filter(|_| !end.limit.as_ref().is_some_and(|limit| limit.again)).map(|said| Entry::Limit {
                    id: id.clone(), title: said.title.clone(), account: said.account.clone(), detail: said.past.clone(), past: said.past.clone(), live: said.live, words,
                })
            }
            Message::Idle { id, end, .. } => {
                summarizing = None;
                end.as_ref().and_then(|end| end.line.clone().map(|line| Entry::TurnEnd { id: id.clone(), line, detail: end.detail.clone(), actions: end.actions.clone(), danger: end.tone.as_deref() == Some("danger") }))
            }
            _ => None,
        };
        if let Some(row) = row {
            group = None;
            // (A command you ran before the agent did anything is no part of what it did.)
            let yours = matches!(&row, Entry::Message(message) if matches!(&**message, Message::Shell(_))) && began == rows.len();
            rows.push(row);
            revisions.push(revision);
            if yours { began = rows.len(); }
        }
    }
    if !conversation.running {
        turn.close(false, &mut rows, &mut revisions);
        return with_quiet(rows, revisions, quiet);
    }
    // (Its group chat's line right there says what it does.)
    if in_group && matches!(rows.last(), Some(Entry::Group { .. })) {
        return with_quiet(rows, revisions, quiet);
    }
    let (steps, id) = turn.settle(&mut rows);
    let did = TurnSteps::of(&rows[turn.start..], turn.whole);
    let revision = steps_revision(&rows[turn.start..], &revisions[turn.start..]);
    let live = match conversation.activity {
        Some(activity) => {
            // (A step counts once the line has had its turn to say it, as it nods.)
            let steps = match (steps, activity.steps) {
                (Some(done), Some(said)) if activity.line.is_some() => Some(done.min(said)),
                (steps, said) => steps.or(said),
            };
            let (words, look, nods) = said_line(activity, steps);
            Live { words, look, nods, turn: id, steps, told: true, did }
        }
        None => {
            let title = summarizing.or(conversation.working_title).unwrap_or_else(|| "Working…".into());
            Live { words: LineWords::plain(title), look: Look::Start, nods: nods_of(steps), turn: id, steps, told: false, did }
        }
    };
    rows.push(Entry::Working(live));
    revisions.push(revision);
    with_quiet(rows, revisions, quiet)
}

/// Puts over the rows of each `quiet` turn its line, and over several in a row the one line that
/// counts them. (Each line changes only with what it says, never with its rows.)
fn with_quiet(rows: Vec<Entry>, revisions: Vec<u64>, quiet: Vec<(Range<usize>, Entry)>) -> (Vec<Entry>, Vec<u64>) {
    if quiet.is_empty() { return (rows, revisions); }
    // (The first there is, and what's before it still to be read.)
    let cut = matches!(rows.first(), Some(Entry::Earlier));
    let mut runs: Vec<(usize, Vec<(Range<usize>, Entry)>)> = Vec::new();
    for (of, line) in quiet {
        match runs.last_mut().filter(|(_, run)| run.last().is_some_and(|(before, _)| before.end == of.start)) {
            Some((_, run)) => run.push((of, line)),
            None => runs.push((of.start, vec![(of, line)])),
        }
    }
    let mut runs = runs.into_iter().peekable();
    let mut of = rows.into_iter().zip(revisions).enumerate().peekable();
    let (mut rows, mut revisions) = (Vec::new(), Vec::new());
    let mut put = |row: Entry, revision: u64| { rows.push(row); revisions.push(revision); };
    loop {
        let at = of.peek().map(|(at, _)| *at);
        if let Some((start, mut run)) = runs.next_if(|(start, _)| at.is_none_or(|at| *start <= at)) {
            let several = run.len() > 1;
            if let Some((_, Entry::Quiet { line, at, .. })) = run.last().filter(|_| several) {
                let turns: Vec<String> = run.iter().filter_map(|(_, line)| match line { Entry::Quiet { turn, .. } => Some(turn.clone()), _ => None }).collect();
                let all = run.iter().map(|(of, _)| of.len() + 1).sum();
                put(Entry::Updates { key: format!("updates-{}", turns[0]), turns, line: line.clone(), at: *at, rows: all, whole: !(cut && start == 1) }, 0);
            }
            for (turn, line) in &mut run {
                if let Entry::Quiet { listed, .. } = line { *listed = several; }
                put(line.clone(), 0);
                for _ in turn.clone() {
                    if let Some((_, (row, revision))) = of.next() { put(row, revision); }
                }
            }
            continue;
        }
        let Some((_, (row, revision))) = of.next() else { break };
        put(row, revision);
    }
    (rows, revisions)
}

/// Which of `rows` don't show: those of a quiet turn, or of several, until their line is `open`.
pub fn folded_away(rows: &[Entry], open: &HashSet<Fold>) -> Vec<bool> {
    let mut away = vec![false; rows.len()];
    for (ix, row) in rows.iter().enumerate() {
        if let Entry::Quiet { rows, .. } | Entry::Updates { rows, .. } = row && !row.quiet_open(open) {
            let end = (ix + 1 + rows).min(away.len());
            away[ix + 1..end].fill(true);
        }
    }
    away
}

/// What opens to row `ix` of `rows`, where it's in a quiet turn.
pub fn quiet_around(rows: &[Entry], ix: usize) -> Vec<Fold> {
    rows[..=ix].iter().enumerate().filter_map(|(at, row)| match row {
        Entry::Quiet { turn, rows, .. } if at < ix && at + rows >= ix => Some(Fold::Quiet(turn.clone())),
        Entry::Updates { turns, rows, .. } if at < ix && at + rows >= ix => Some(Fold::Updates(turns[0].clone())),
        _ => None,
    }).collect()
}

/// The line as its computer says it: its words, where its worker looks, and how often it has nodded.
pub(crate) fn said_line(activity: Activity, steps: Option<usize>) -> (LineWords, Look, u32) {
    let timed = |words: String, since: Option<Instant>, from| since.map(|since| Timed { words: words.into(), since, from: Duration::from_millis(from) });
    if let Some(line) = activity.line {
        let words = LineWords {
            step: line.step.into(),
            verb: line.verb.into(),
            object: line.object.into(),
            running: line.running,
            strong: false,
            note: line.note.map(Into::into),
            timed: line.timed.and_then(|words| timed(words, line.since, line.from)),
        };
        return (words, Look::of(&line.look), line.nods);
    }
    // COMPAT(2027-06-23): A computer from before the line's parts says one sentence and a mark.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    let look = match (activity.mark.as_str(), activity.phase.as_str()) {
        ("you", _) => Look::You,
        ("none", _) => Look::Shut,
        ("think", "reasoning") => Look::Think,
        ("look" | "make" | "other", _) => Look::Work,
        _ => Look::Start,
    };
    let words = LineWords {
        step: activity.phase.into(),
        running: look == Look::Work,
        timed: timed("{}".into(), activity.since.filter(|_| look != Look::You), 10_000),
        ..LineWords::plain(activity.title)
    };
    (words, look, nods_of(steps))
}

/// Where nobody says when to nod, a step more is one that finished.
fn nods_of(steps: Option<usize>) -> u32 {
    steps.and_then(|steps| steps.try_into().ok()).unwrap_or(0)
}

/// The revision of what a turn's line opens: its steps'.
fn steps_revision(rows: &[Entry], revisions: &[u64]) -> u64 {
    rows.iter().zip(revisions).filter(|(row, _)| matches!(row, Entry::Steps { .. })).map(|(_, revision)| *revision).max().unwrap_or(0)
}

/// The turn whose rows are being made.
struct Turn {
    /// Its first row.
    start: usize,
    /// Whether its start is loaded.
    whole: bool,
    /// Whether its last step so far said it was done.
    over: bool,
}

impl Turn {
    /// Ends the turn at the rows so far: how many steps it took, after what it said last. One that
    /// ended on a step that failed keeps that step in the chat, unless its end `says_why`, or it
    /// went on after it.
    fn close(&mut self, says_why: bool, rows: &mut Vec<Entry>, revisions: &mut Vec<u64>) {
        let (steps, turn) = self.settle(rows);
        if !says_why && let Some(Entry::Steps { items, ended_on, .. }) = rows[self.start..].last_mut() {
            *ended_on = failed_last(items);
        }
        if let Some(turn) = turn {
            let revision = revisions[self.start..].iter().copied().max().unwrap_or(0);
            let changed = changed_files(&rows[self.start..]);
            let did = TurnSteps::of(&rows[self.start..], self.whole);
            let count = TurnCount { key: format!("count-{turn}"), turn, steps, changed, did };
            // (Nothing to open where all it did stands in the conversation already.)
            if count.steps != Some(0) || thought(&rows[self.start..]) {
                rows.push(Entry::Count(count));
                revisions.push(revision);
            }
        }
        *self = Turn { start: rows.len(), whole: true, over: false };
    }

    /// Marks its rows as one turn's: how many steps it finished (none where its start isn't
    /// loaded), and what the turn is known by (none before its first step).
    fn settle(&self, rows: &mut [Entry]) -> (Option<usize>, Option<String>) {
        let rows = &mut rows[self.start..];
        let id = rows.iter().find_map(|row| match row {
            Entry::Steps { key, .. } => Some(key.clone()),
            _ => None,
        });
        let mut steps = 0;
        let mut words_after = false;
        for row in rows.iter_mut().rev() {
            match row {
                Entry::Words { joined, step, parts, .. } => {
                    *joined = words_after;
                    words_after = posted_under(step, parts).is_none();
                }
                Entry::Steps { items, turn, joined, .. } => {
                    steps += items.iter().filter(|(step, n)| is_step(&step.content[*n]) && !under_way(&step.content[*n])).count();
                    if let Some(id) = &id {
                        turn.clone_from(id);
                    }
                    *joined = words_after;
                }
                _ => words_after = false,
            }
        }
        (self.whole.then_some(steps), id)
    }
}

/// Whether how a turn ended (its Idle) already says why it did: stopped by you, or at its limit.
/// (That it failed says only that.)
fn says_why(idle: &Message) -> bool {
    let Message::Idle { end: Some(end), .. } = idle else { return false };
    end.limit.is_some() || end.line.is_some() && end.tone.as_deref() != Some("danger")
}

/// The last tool step of `items`, where it didn't work: its agent said and did nothing after it.
fn failed_last(items: &[(Rc<Step>, usize)]) -> Option<usize> {
    let last = items.iter().rposition(|(step, n)| matches!(step.content[*n], Content::Tool { .. }))?;
    let (step, n) = &items[last];
    (step_failed(&step.content[*n]) || refused(&step.content[*n]).is_some()).then_some(last)
}

/// Whether `step` is the last of its turn, as it says: nothing it asked for is still to come.
fn ends(step: &Step) -> bool {
    let tools = step.content.iter().any(|content| matches!(content, Content::Tool { .. }));
    step.time.completed.is_some() && (step.error.is_some() || step.finish.as_deref().map_or(!tools, |finish| finish != "tool-calls"))
}

/// Whether `content` is a step a turn's count counts: not what stands in the conversation itself
/// (words sent, a file shown).
fn is_step(content: &Content) -> bool {
    matches!(content, Content::Tool { name, .. } if !kuvo_box::own_tools::is(name, "show_file") || step_failed(content)) && !sends(content)
}

/// Whether a turn's opened steps list `content`: a step, or thinking there's something to read of.
fn listed(content: &Content) -> bool {
    is_step(content) || thinks(content) || note(content).is_some()
}

/// What the agent wrote among its steps that goes with them. (The words of a step's group are only that.)
fn note(content: &Content) -> Option<String> {
    let Content::Text(text) = content else { return None };
    Some(markdown::plain_text(text.trim())).filter(|text| !text.trim().is_empty())
}

fn under_way(content: &Content) -> bool {
    matches!(content, Content::Tool { state, .. } if call_status(state).0)
}

/// Whether there's thinking, or words among its steps, to read in `rows`.
fn thought(rows: &[Entry]) -> bool {
    rows.iter().any(|row| matches!(row, Entry::Steps { items, .. } if items.iter().any(|(step, n)| thinks(&step.content[*n]) || note(&step.content[*n]).is_some())))
}

fn thinks(content: &Content) -> bool {
    matches!(content, Content::Reasoning { text, .. } if !text.trim().is_empty())
}

/// The files the steps of `rows` changed, as their computer says, each once.
fn changed_files(rows: &[Entry]) -> Vec<(String, usize, usize)> {
    let mut changed: Vec<(String, usize, usize)> = Vec::new();
    let steps = rows.iter().filter_map(|row| match row {
        Entry::Steps { items, .. } => Some(items),
        _ => None,
    });
    for (step, n) in steps.flatten() {
        let Content::Tool { state, .. } = &step.content[*n] else { continue };
        for file in state.pointer("/metadata/files").and_then(Value::as_array).into_iter().flatten() {
            let Some(path) = file["file"].as_str().filter(|path| !path.is_empty()) else { continue };
            let lines = |field: &str| file[field].as_u64().unwrap_or(0) as usize;
            let (added, removed) = (lines("additions"), lines("deletions"));
            match changed.iter_mut().find(|(name, ..)| name == path) {
                Some((_, a, r)) => (*a, *r) = (*a + added, *r + removed),
                None if added + removed > 0 => changed.push((path.to_owned(), added, removed)),
                None => {}
            }
        }
    }
    changed
}

/// The rows of one of the agent's steps: its words, each run of them a row, and what it did between
/// them (tool steps, thinking) going on in `group`, the one the steps before it left open, or a new
/// one. Messages sent to other agents (`send_message`) leave the step group and stand on their own
/// in order with the text and steps around them.
fn agent_rows(step: Rc<Step>, revision: u64, group: &mut Option<usize>, rows: &mut Vec<Entry>, revisions: &mut Vec<u64>) {
    let key = |n: usize| if n == 0 { step.id.clone() } else { format!("{}#{n}", step.id) };
    // (Words its box marks as posted to a group chat went there whole, all its words joined: one
    // message line, after what it did.)
    let posted = step.posted().is_some();
    let folded = step.folded();
    let mut words: Vec<usize> = Vec::new();
    let flush = |words: &mut Vec<usize>, error: bool, at: usize, rows: &mut Vec<Entry>, revisions: &mut Vec<u64>| {
        if words.is_empty() && !error {
            return;
        }
        let parts = std::mem::take(words);
        rows.push(Entry::Words { key: key(parts.first().copied().unwrap_or(at)), step: step.clone(), parts, error, ends_turn: false, joined: false });
        revisions.push(revision);
    };
    for (n, content) in step.content.iter().enumerate() {
        match content {
            Content::Text(text) if !text.trim().is_empty() && !folded.contains(&n) => {
                if !posted {
                    *group = None;
                }
                words.push(n);
            }
            Content::Tool { .. } if sends(content) => {
                flush(&mut words, false, n, rows, revisions);
                *group = None;
                rows.push(Entry::Sent { key: key(n), step: step.clone(), part: n, ends_turn: false });
                revisions.push(revision);
            }
            Content::Text(text) if text.trim().is_empty() => {}
            Content::Reasoning { .. } | Content::Tool { .. } | Content::Text(_) => {
                if !posted {
                    flush(&mut words, false, n, rows, revisions);
                }
                // (Several things changed one after another stand together: what did the next one
                // goes with the steps over them.)
                if group.is_none() && matches!(content, Content::Tool { changed, .. } if !changed.is_empty()) {
                    let first = rows.iter().rposition(|row| !matches!(row, Entry::Changed { .. })).filter(|ix| ix + 1 < rows.len());
                    *group = first.filter(|ix| matches!(rows[*ix], Entry::Steps { .. }));
                }
                match *group {
                    Some(ix) => {
                        if let Some(Entry::Steps { items, .. }) = rows.get_mut(ix) {
                            items.push((step.clone(), n));
                        }
                        revisions[ix] = revisions[ix].max(revision);
                    }
                    None => {
                        *group = Some(rows.len());
                        rows.push(Entry::Steps { key: key(n), items: vec![(step.clone(), n)], ends_turn: false, turn: String::new(), joined: false, ended_on: None });
                        revisions.push(revision);
                    }
                }
                if let Content::Tool { changed, .. } = content && !changed.is_empty() {
                    flush(&mut words, false, n, rows, revisions);
                    *group = None;
                    for record in changed {
                        if let (Some(Entry::Changed { joined, .. }), Some(before)) = (rows.last_mut(), revisions.last_mut()) {
                            (*joined, *before) = (true, revision.max(*before));
                        }
                        rows.push(Entry::Changed { key: format!("changed-{}", record.id), record: Box::new(record.clone()), joined: false });
                        revisions.push(revision);
                    }
                }
            }
            _ => {}
        }
    }
    // How it failed ends what it did, and shows outside any group.
    let error = step.error.is_some();
    if error {
        *group = None;
    }
    flush(&mut words, error, step.content.len(), rows, revisions);
}

/// Whether a tool step sends words elsewhere, drawn as a message line: a message to a session or
/// bot (`send_message`), or a session started with a task or a session's question answered, once
/// its box names the session.
fn sends(content: &Content) -> bool {
    matches!(content, Content::Tool { name, started, answered, sent, .. } if (crate::tool_step::is_send_message(name) || sent.is_some()) && refused(content).is_none() || started.is_some() || answered.is_some())
}

/// A message the agent tried to send that its box refused, nothing sent (the call was wrong), as
/// the box says it: no message line, but one of the steps it took, quiet (#5050).
fn refused(content: &Content) -> Option<&kuvo_box::messages::SendResult> {
    match content {
        Content::Tool { sent: Some(sent), .. } if sent.outcome == kuvo_box::messages::SendOutcome::Refused => Some(sent),
        _ => None,
    }
}

/// Whether a tool step failed: one whose box says how its send went, only where it wasn't
/// delivered (refused, nothing was sent; sent, its step's error is only that delivery couldn't be
/// confirmed); any other as its status says.
pub(crate) fn step_failed(content: &Content) -> bool {
    match content {
        Content::Tool { sent: Some(sent), .. } => sent.outcome == kuvo_box::messages::SendOutcome::Failed,
        // (One you didn't allow never ran.)
        Content::Tool { not_done: Some(_), .. } => false,
        Content::Tool { state, .. } => call_status(state).1,
        _ => false,
    }
}

/// Whether a step has anything to show: words, thinking, a tool step, or an error.
fn shows(step: &Step) -> bool {
    step.error.is_some()
        || step.content.iter().any(|content| match content {
            Content::Text(text) => !text.trim().is_empty(),
            Content::Reasoning { .. } | Content::Tool { .. } => true,
            Content::Other { .. } => false,
        })
}

/// The widest a conversation's column gets: it stays readable in a wide window.
pub const COLUMN: f32 = 720.;

/// How large pictures are drawn that a step brought (one alone, several), as 0.7 drew them, fitted
/// to the column. (Yours are tiles: `composer::tiles::sent_row`.)
const MADE: ((f32, f32), (f32, f32)) = ((560., 420.), (300., 200.));

/// What's opened in a conversation, each by its step's id and which of the step's blocks it is:
/// a thinking block, a tool step showing what it printed or changed, or that output (or one of its
/// files' changes) shown whole rather than folded; what a turn did, by its first step's row (its
/// latest steps; `Earlier`: all of them; `From`: those from that one on, kept while the reader is
/// among them and more come); an
/// agent's own words of its limit, by its row; a message from another agent, by its id and which of them, shown whole.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Fold {
    Thinking(String, usize),
    Step(String, usize),
    Whole(String, usize, usize),
    Turn(String),
    Earlier(String),
    From(String, usize),
    /// A bot's quiet turn, and several in a row (by one of them).
    Quiet(String),
    Updates(String),
    Group(String),
    Card(String, usize),
    /// Your message's words shown whole: what was pasted in them (its part), or long words without.
    Said(String, usize),
}

/// What a command under way has printed so far, as its box streams it (`metadata.output`): none
/// before it prints anything, or once it's done.
pub fn live_output<'a>(name: &str, state: &'a Value) -> Option<&'a str> {
    let running = matches!(state.get("status").and_then(Value::as_str), Some("running" | "pending" | "streaming"));
    (running && name == "shell").then(|| state.pointer("/metadata/output").and_then(Value::as_str)).flatten().filter(|text| !text.trim().is_empty())
}

/// How a step's output well folds: a command's to its end (where it's got to, or how it ended),
/// running or done; a search's to its first lines.
fn well_shape(content: &Content) -> Shape {
    match content {
        Content::Tool { name, .. } if name == "shell" => Shape::Tail,
        _ => Shape::Head,
    }
}

impl Fold {
    /// The step (or row, or message) it's in, whose row is drawn again as it changes.
    pub fn step(&self) -> &str {
        match self {
            Fold::Thinking(step, _) | Fold::Step(step, _) | Fold::Whole(step, _, _) | Fold::Card(step, _) | Fold::Said(step, _) | Fold::From(step, _) => step,
            Fold::Turn(row) | Fold::Earlier(row) | Fold::Group(row) | Fold::Quiet(row) | Fold::Updates(row) => row,
        }
    }
}

pub type SignIns = Rc<dyn Fn(&str, &str, &App) -> Option<AnyElement>>;

/// What a conversation's rows do beyond opening and closing what's in them: open another of your
/// conversations (one an agent's message is from), whether it waits on you now (a step under way
/// then is what it waits on, and shows in the chat), and the clock for formatting times.
#[derive(Clone)]
pub struct Around {
    pub sign_ins: Option<SignIns>,
    pub open_session: Rc<dyn Fn(&str, &mut Window, &mut App)>,
    /// Opens a group chat, by its id.
    pub open_group: Rc<dyn Fn(&str, &mut Window, &mut App)>,
    /// Whether a message line's › can open its party here (none where nothing opens).
    pub parties: bool,
    pub waiting: bool,
    /// Who works here, for its line's mark.
    pub worker: Worker,
    /// What its line says instead while its computer can't be heard, or one from before says only
    /// that it works.
    pub instead: Option<(Look, SharedString)>,
    /// The questions among its sessions' news that wait on it now ([`waiting_asks`]).
    pub asks: Rc<HashSet<Fold>>,
    /// What's known of its answered proposals; none where they only show.
    pub records: Option<crate::proposal::Records>,
    /// What goes on now in a group chat, by its id and its computer; none where it isn't known.
    pub group_chat: Rc<dyn Fn(&kuvo_box::group_chats::Reference, &App) -> Option<kuvo_box::group_chats::GroupChatSummary>>,
    /// Opens it.
    pub open_group_chat: Rc<dyn Fn(&kuvo_box::group_chats::Reference, &mut Window, &mut App)>,
    pub start: Start,
    pub now: f64,
    /// Where the row stands, in a bot's own chat (none: a session's, or a group's).
    pub bot: Option<BotRow>,
}

/// Where the start of a turn is whose first steps aren't loaded.
#[derive(Clone)]
pub enum Start {
    Loading,
    /// On a computer that can't be reached, in words: read as it's back.
    Away(SharedString),
    /// It couldn't be read: why, and to try again.
    Failed(SharedString, Rc<dyn Fn(&mut App)>),
}

impl Around {
    /// Rows drawn on their own (a group chat's): nothing to open, and nothing waits.
    pub fn none() -> Around {
        Around { sign_ins: None, open_session: Rc::new(|_, _, _| {}), open_group: Rc::new(|_, _, _| {}), parties: false, waiting: false, asks: Rc::default(), worker: Worker::Agent("".into()), instead: None, records: None, group_chat: Rc::new(|_, _| None), open_group_chat: Rc::new(|_, _, _| {}), start: Start::Loading, now: time::now_ms(), bot: None }
    }
}

/// Draws row `ix`. `open`: what's opened; `toggle` opens or closes one. Its text is selectable in
/// `selection`, as [`units`] says. `own`: what its view draws of it (the way back to earlier
/// messages; Retry and Edit under one of yours that couldn't go).
#[allow(clippy::too_many_arguments)]
pub fn render(
    ix: usize,
    entry: &Entry,
    open: &HashSet<Fold>,
    toggle: impl Fn(Fold, &mut App) + Clone + 'static,
    own: AnyElement,
    around: &Around,
    selection: &SelectionState,
    looks: &Looks,
    actions: Option<Actions>,
    cx: &App,
) -> AnyElement {
    let bot = around.bot;
    let actions = actions.map(|actions| {
        // (In a bot's chat what a turn did opens from here: it has no line of its own.)
        let (steps, opened) = match entry {
            Entry::Count(count) if bot.is_some() => {
                let opened = open.contains(&Fold::Turn(count.turn.clone()));
                (vec![steps_button(count, opened, toggle.clone()).small().into_any_element()].into_iter().chain(changed_line(count, TypeSize::Caption, looks, cx)).collect(), opened)
            }
            _ => (Vec::new(), false),
        };
        let shown = actions.shown || opened || bot.is_some_and(|row| row.alone);
        (actions_row(&actions.of, matches!(entry, Entry::Message(_)), &actions, steps, cx), shown)
    });
    let body: AnyElement = match entry {
        Entry::Earlier => own,
        Entry::Outgoing { words, pasted, files, failed, waits, held, editing, delivery_line, .. } => {
            let sel = Selectable::new(selection.clone(), SharedString::from(entry.key().to_owned()), &[]);
            // (Its words with the names written for its files, as the composer drew them; its files
            // as tiles, over them.)
            let sent = kuvo_box::attachments::named(Parts { pasted: pasted.clone(), ..Parts::words(words.clone()) }, files.clone());
            let shown = sent_row(ix, &sent.carried, looks, cx);
            let state = Waiting { failed: failed.as_deref(), waits: *waits, held: *held, editing: *editing, delivery_line: delivery_line.as_deref() };
            outgoing(ix, entry.key(), &shown_words(&sent), shown, state, (open, toggle), sel, own, cx)
        }
        Entry::Message(message) => match &**message {
            Message::User(user) if user.is_letter() => {
                let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(entry.key().to_owned()), base);
                from_agents_with(&user.id, &letters(user), None, bot.is_some(), user.time.created, open, toggle, around, &sel, looks, cx)
            }
            Message::User(user) if let Some(answer) = user.your_answer() => {
                your_answer(&user.id, &answer, message_body(ix, entry.key(), message, open, toggle, selection, looks, cx), around, cx)
            }
            // (What its view draws under it: the files sent with yours, while its copy has none.)
            message => div().child(message_body(ix, entry.key(), message, open, toggle, selection, looks, cx)).child(own).into_any_element(),
        },
        Entry::Words { key, step, parts, error, .. } => {
            let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(key.clone()), base);
            match posted_letter(step, parts) {
                // (Opened, its own words as the conversation draws them, pictures and all; how it
                // failed shows under its line, opened or not.)
                Some(letter) => {
                    let body = letter.opens(open, key, 0).then(|| words(step, parts, false, &sel, looks));
                    let line = from_agents_with(key, &[letter], body, false, step.time.created, open, toggle, around, &sel, looks, cx);
                    match step.error.as_ref().filter(|_| *error) {
                        Some(_) => div().w_full().min_w_0().flex().flex_col().gap(GAP).child(line).child(callout(step, sel(&[NOTICE]))).into_any_element(),
                        None => line,
                    }
                }
                None => words(step, parts, *error, &sel, looks),
            }
        }
        Entry::Steps { key, items, turn, ended_on, .. } => {
            let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(key.clone()), base);
            match steps(items, open.contains(&Fold::Turn(turn.clone())), *ended_on, open, toggle, around, &sel, looks, cx) {
                Some(steps) => steps,
                // (Its place, for what's above and under it, and nothing to see.)
                None => {
                    let selector = format!("entry-{key}");
                    return div().debug_selector(move || selector).w_full().when(ix == 0, |d| d.pt(space::S6)).into_any_element();
                }
            }
        }
        Entry::Sent { key, step, part, .. } => {
            let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(key.clone()), base);
            from_agents(key, &sent_letters(step, *part), step.time.created, open, toggle, around, &sel, looks, cx)
        }
        Entry::TurnEnd { actions, .. } if !actions.is_empty() => own,
        Entry::TurnEnd { .. } if bot.is_some_and(|row| row.said) => div().into_any_element(),
        Entry::TurnEnd { id, line, danger: true, .. } if bot.is_some() => Notice::inline(SharedString::from(format!("ended-{id}")), Tone::Error, line.clone()).into_any_element(),
        Entry::TurnEnd { line, danger, .. } => turn_end(line, *danger, bot.is_none(), cx),
        Entry::Limit { id, title, account, detail, words, .. } => limit_row(id, title, account.as_deref(), detail.as_deref(), words.as_deref(), open, toggle, cx),
        Entry::Quiet { key, turn, line, at, listed, .. } => {
            let fold = Fold::Quiet(turn.clone());
            let row = QuietLine::new(SharedString::from(key.clone()), line.clone(), time::when(*at, around.now), entry.quiet_open(open), move |_, cx| toggle(fold.clone(), cx)).count("1 update");
            if *listed { row.listed() } else { row.uncounted() }.into_any_element()
        }
        Entry::Updates { key, turns, line, at, whole, .. } => {
            let fold = Fold::Updates(turns[0].clone());
            let count = if *whole { format!("{} updates", turns.len()) } else { "Updates".to_owned() };
            QuietLine::new(SharedString::from(key.clone()), line.clone(), time::when(*at, around.now), entry.quiet_open(open), move |_, cx| toggle(fold.clone(), cx)).count(count).into_any_element()
        }
        Entry::Group { key, chat } => {
            let now = (around.group_chat)(&chat.group_chat, cx);
            let asks = now.as_ref().and_then(GroupChatSummary::mark).is_some_and(|mark| mark.kind == MarkKind::NeedsYou);
            let mark = if asks { Dot::NeedsYou.row(cx) } else { Icon::new(IconName::Bots).size(IconSize::XSmall).color(cx.theme().colors.text_faint).into_any_element() };
            let name = now.as_ref().map_or(&chat.name, |now| &now.name).clone();
            let says = now.map(|now| now.goes_on().to_owned().into());
            let (open, chat) = (around.open_group_chat.clone(), chat.group_chat.clone());
            PlaceLine::new(SharedString::from(key.clone()), mark, name, says, move |window, cx| open(&chat, window, cx)).into_any_element()
        }
        Entry::Asked { key, line, answer } => asked_line(key, line, answer, around),
        // (Open again, it's the card over the composer: its place here is empty.)
        Entry::Proposed { record, .. } if around.records.as_ref().is_some_and(|records| records.open.contains(&record.id)) => {
            let selector = format!("entry-{}", entry.key());
            return div().debug_selector(move || selector).w_full().when(ix == 0, |d| d.pt(space::S6)).into_any_element();
        }
        Entry::Proposed { id, record } => {
            let fold = Fold::Card(id.clone(), 0);
            let whole = open.contains(&fold);
            crate::proposal::record(record, around.records.as_ref(), whole, Rc::new(move |_, cx| toggle(fold.clone(), cx)), cx)
        }
        Entry::Changed { key, record, .. } => {
            let fold = Fold::Card(key.clone(), 0);
            let whole = open.contains(&fold);
            crate::proposal::changed(record, around.records.as_ref(), whole, Rc::new(move |_, cx| toggle(fold.clone(), cx)), cx)
        }
        Entry::Count(count) => {
            let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(entry.key().to_owned()), base);
            let did = entry.opened(open).map(|(turn, did)| opened_steps(turn, &did.did(), did.whole, open, toggle.clone(), around, &sel, looks, cx));
            match bot {
                Some(row) => div().when(row.alone, |d| d.pb(ACTIONS)).children(did).into_any_element(),
                None => over_line(&count.turn, did, turn_count(count, open, toggle, looks, cx), looks),
            }
        }
        Entry::Working(live) if bot.is_some() => working(live, open, toggle, around),
        Entry::Working(live) => {
            let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(entry.key().to_owned()), base);
            let did = entry.opened(open).map(|(turn, did)| opened_steps(turn, &did.did(), did.whole, open, toggle.clone(), around, &sel, looks, cx));
            over_line(live.turn.as_deref().unwrap_or_default(), did, working(live, open, toggle, around), looks)
        }
    };
    // (Under a bot's message, closed, what a turn did takes no room: its actions are in the gap over it.)
    let nothing = matches!(entry, Entry::Count(count) if !open.contains(&Fold::Turn(count.turn.clone()))) && bot.is_some_and(|row| !row.alone)
        || bot.is_some_and(|row| row.said || wordless(entry));
    let gap = match entry {
        _ if nothing => px(0.),
        Entry::Quiet { .. } | Entry::Updates { .. } if entry.quiet_open(open) => space::S1,
        Entry::Quiet { listed: true, .. } | Entry::Group { .. } if around.bot.is_some_and(|row| row.listed) => px(0.),
        Entry::Words { joined: true, .. } | Entry::Steps { joined: true, .. } => PARAGRAPHS,
        Entry::Changed { joined: true, .. } => space::S2,
        // (What started it stands right over what it said; opened, a little apart.)
        Entry::Message(message) if bot.is_some_and(|row| row.leads) => match open.iter().any(|fold| matches!(fold, Fold::Card(card, _) if card == message.id())) {
            true => space::S3,
            false => space::S1,
        },
        _ => space::S5,
    };
    match bot {
        Some(row) => {
            // (How tall its first line is, which the face stands beside.)
            let first = match entry {
                Entry::Count(_) => ACTIONS,
                Entry::TurnEnd { danger: true, .. } => Notice::line_height(),
                Entry::Words { parts, .. } if parts.is_empty() => Notice::line_height(),
                _ => TextRole::Reading.line_height(),
            };
            framed_for_bot(ix, entry.key(), body, gap, actions, (row, &around.worker, first), looks)
        }
        None => framed(ix, entry.key(), body, gap, actions),
    }
}

/// The agent's words of row `entry`, without its frame, for a view that draws more around them
/// (Chief's greeting, with its checklist under them); none for any other row.
pub fn agent_words(entry: &Entry, selection: &SelectionState, looks: &Looks) -> Option<AnyElement> {
    let Entry::Words { key, step, parts, error, .. } = entry else { return None };
    let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(key.clone()), base);
    Some(words(step, parts, *error, &sel, looks))
}

/// A message as a conversation draws it, its text selectable in `selection` under row `key` (as
/// [`units`] says): what you wrote in your bubble, the agent's steps and words, a note's line.
pub fn message_body(
    ix: usize,
    key: &str,
    message: &Message,
    open: &HashSet<Fold>,
    toggle: impl Fn(Fold, &mut App) + Clone + 'static,
    selection: &SelectionState,
    looks: &Looks,
    cx: &App,
) -> AnyElement {
    let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(key.to_owned()), base);
    match message {
        // The files it carried, as the tiles the composer showed them as, over its words.
        Message::User(user) => {
            // (Its copy came without its files: what you sent from here, meanwhile, its pictures
            // among the conversation's.)
            let mut more: Vec<Carried> = looks
                .shown
                .iter()
                .filter(|picture| picture.id.starts_with(&format!("{}#", user.id)) || picture.id.starts_with(&format!("{}@", user.id)))
                .map(|picture| Carried::new(picture.name.clone().unwrap_or_else(|| "Picture".into()), How::Picture(picture.id.clone())))
                .collect();
            more.extend(looks.kept.iter().cloned());
            let sent = kuvo_box::attachments::of_message_with(user, more);
            let words = user_message(ix, key, &shown_words(&sent), open, toggle, sel(&[]), looks, cx);
            match sent_row(ix, &sent.carried, looks, cx) {
                Some(files) => div().w_full().flex().flex_col().items_end().gap(space::S1_5).child(files).child(words).into_any_element(),
                None => words,
            }
        }
        Message::Assistant(step) => agent_step(step, open, toggle, &sel, looks, cx),
        Message::System(note) => quiet_line(note.text.lines().next().unwrap_or("").to_owned(), cx),
        Message::Shell(run) => shell_run(run, open, toggle, &sel, cx),
        Message::Other { kind, raw, .. } if kind == "compaction" => quiet_line(raw["title"].as_str().unwrap_or_default().to_owned(), cx),
        _ => div().into_any_element(),
    }
}

/// Words `n` of `step`, of row `key`, as [`message_body`] draws them, for a view that sets a step's
/// words out itself (a group chat's result); none where there are none. [`message_units`] has them.
pub fn step_words(key: &str, step: &Step, n: usize, quiet: bool, selection: &SelectionState, looks: &Looks) -> Option<AnyElement> {
    let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(key.to_owned()), base);
    match step.content.get(n)? {
        Content::Text(text) if !text.trim().is_empty() => {
            let words = markdown_block(step, n, text, &sel, looks);
            Some(if quiet { words.quiet() } else { words }.into_any_element())
        }
        _ => None,
    }
}

/// Row `ix` of a conversation, `key`: centred in a readable column and spaced from the next
/// (`last`: the run under way, at the end, with more room under it).
pub fn frame(ix: usize, key: &str, body: AnyElement, last: bool) -> AnyElement {
    frame_with(ix, key, body, last, None)
}

/// [`frame`], with `actions` (a message's time, Copy and Quote) under it, in the gap to the next
/// row: shown while the pointer is over the row (or, `true`, over another row of its reply), and
/// taking no room, so nothing moves.
pub fn frame_with(ix: usize, key: &str, body: AnyElement, last: bool, actions: Option<(AnyElement, bool)>) -> AnyElement {
    framed(ix, key, body, if last { space::S8 } else { space::S5 }, actions)
}

/// [`frame_with`], for a row of a bot's own chat: its face where a message starts, and the row beside it.
pub fn frame_for_bot(ix: usize, key: &str, body: AnyElement, actions: Option<(AnyElement, bool)>, row: BotRow, worker: &Worker, looks: &Looks) -> AnyElement {
    framed_for_bot(ix, key, body, space::S5, actions, (row, worker, TextRole::Reading.line_height()), looks)
}

fn framed_for_bot(ix: usize, key: &str, body: AnyElement, gap: gpui::Pixels, actions: Option<(AnyElement, bool)>, (row, worker, first): (BotRow, &Worker, gpui::Pixels), looks: &Looks) -> AnyElement {
    if !row.inset {
        return framed(ix, key, body, gap, actions);
    }
    let face = row.face.then(|| {
        let selector = format!("face-{key}");
        div().debug_selector(move || selector).absolute().top_0().left_0().h(first).flex().items_center().child(MessageFace::new(worker.clone()))
    });
    let actions = actions.map(|(actions, shown)| {
        // (In the gap under the row, or, where it takes no room, in the one over it.)
        let under = if row.alone || gap == px(0.) { px(0.) } else { -ACTIONS };
        let shows = MessageActions::new(SharedString::from(format!("actions-{key}")), format!("row-{key}"), shown, actions).on_reach(looks.reach.clone());
        // (The time has a little room around it: its digits are what lines up with the words.)
        let left = if row.words.is_some() { bot_message_inset() - space::S1 } else { bot_message_inset() };
        div().absolute().left(left).right_0().bottom(under).h(ACTIONS).child(shows)
    });
    let body = div().relative().w_full().min_w_0().pl(bot_message_inset()).child(body).children(face).children(actions);
    framed(ix, key, body.into_any_element(), gap, None)
}

fn framed(ix: usize, key: &str, body: AnyElement, gap: gpui::Pixels, actions: Option<(AnyElement, bool)>) -> AnyElement {
    let selector = format!("entry-{key}");
    let group = SharedString::from(format!("row-{key}"));
    div()
        .debug_selector(move || selector)
        .group(group.clone())
        .w_full()
        .flex()
        .justify_center()
        .px(space::S6)
        .pb(gap)
        .when(ix == 0, |d| d.pt(space::S6))
        .child(
            div()
                .relative()
                .w_full()
                .max_w(px(COLUMN))
                .min_w_0()
                .child(body)
                .children(actions.map(|(actions, shown)| {
                    let row = div().absolute().left_0().right_0().bottom(-ACTIONS).h(ACTIONS);
                    if shown { row.child(actions) } else { row.invisible().group_hover(group, |s| s.visible()).child(actions) }
                })),
        )
        .into_any_element()
}

/// The height of a message's actions row: the gap under a row, which it fills without growing.
pub(crate) const ACTIONS: gpui::Pixels = space::S5;

/// What a message's row can do under the pointer: its time, Copy and Quote, and Edit on one of
/// yours its box can take again.
#[derive(Clone)]
pub struct Actions {
    /// The row whose words they're of.
    pub of: String,
    /// When the message was written (ms since 1970); none where a turn wrote nothing.
    pub time: Option<f64>,
    /// Shown now, the pointer being on another row of its reply.
    pub shown: bool,
    /// Now, for saying its day.
    pub now: f64,
    /// Copy was just used on it.
    pub copied: bool,
    /// Copies its text, as Markdown (none on one of yours with only files: nothing to copy).
    pub copy: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    /// Quotes it into the composer, as the menu's Reply does (none where Copy is none).
    pub quote: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    /// Opens one of yours to edit and send again, where its box says it can be (`canEdit`).
    pub edit: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
}

/// The replies among `rows`: for each of the agent's rows (its words, what it did, its messages to
/// other agents), the last words of that reply, which carry its one time, Copy and Quote. None
/// for other rows, and for a reply still under way.
pub fn reply_ends(rows: &[Entry]) -> Vec<Option<usize>> {
    let mut ends = vec![None; rows.len()];
    let mut start: Option<usize> = None;
    let mut last_words: Option<usize> = None;
    let close = |ends: &mut Vec<Option<usize>>, start: Option<usize>, last_words: Option<usize>, upto: usize| {
        if let (Some(start), Some(end)) = (start, last_words) {
            ends[start..upto].iter_mut().for_each(|at| *at = Some(end));
        }
    };
    for (ix, row) in rows.iter().enumerate() {
        match row {
            Entry::Words { ends_turn, .. } | Entry::Steps { ends_turn, .. } | Entry::Sent { ends_turn, .. } => {
                start.get_or_insert(ix);
                // (An answer posted to a group chat is a message line, not words to you.)
                if matches!(row, Entry::Words { step, parts, .. } if posted_under(step, parts).is_none()) {
                    last_words = Some(ix);
                }
                if *ends_turn {
                    close(&mut ends, start.take(), last_words.take(), ix + 1);
                }
            }
            // (What it changed stands among its words: its turn goes on.)
            Entry::Changed { .. } => {}
            // (Under way: it has no end yet.)
            Entry::Working(_) => (start, last_words) = (None, None),
            _ => {
                close(&mut ends, start.take(), last_words.take(), ix);
            }
        }
    }
    close(&mut ends, start, last_words, rows.len());
    ends
}

/// Where a row stands in a bot's own chat. What a turn says there is one message: its face where it
/// starts, over it what started it (none: it answers the message right above), and under it one row
/// with its time, Copy, Quote and its steps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BotRow {
    /// It's in the bot's column, beside its face; not what you wrote.
    pub inset: bool,
    pub face: bool,
    /// It says what started the message, right over the rest of it.
    pub leads: bool,
    /// What its turn did, where nothing it wrote is right above: a line of its own, always there.
    pub alone: bool,
    /// A quiet turn's line, or a group chat's, with another right under it.
    pub listed: bool,
    /// Its turn's end, which the message has said more of already (why its agent stopped).
    pub said: bool,
    /// The row with the message's actions; none while its turn goes on.
    pub end: Option<usize>,
    /// The last words of the message, which Copy and Quote and the time are of.
    pub words: Option<usize>,
}

/// How far a bot's message has come, row by row.
#[derive(Clone, Copy, PartialEq)]
enum Told {
    Nothing,
    /// What started it, only.
    Started,
    Some,
    /// Its turn is over.
    All,
}

/// How the `rows` of a bot's own chat stand. `there`: whether there's anything to see of a row that
/// can be empty (what it did between its words, an offer). `unread`: whether a line to the bot still
/// waits for its next step.
pub fn bot_rows(rows: &[Entry], open: &HashSet<Fold>, there: impl Fn(usize) -> bool, unread: impl Fn(&str) -> bool) -> Vec<BotRow> {
    let mut stands = vec![BotRow::default(); rows.len()];
    let opened: HashSet<&str> = open.iter().filter_map(|fold| match fold { Fold::Turn(turn) => Some(turn.as_str()), _ => None }).collect();
    // (The step its turn ended on is in the chat until all of them are open.)
    let could_show = |ix: usize| match &rows[ix] {
        Entry::Words { .. } => !wordless(&rows[ix]),
        Entry::Steps { ended_on, .. } => ended_on.is_some() || there(ix),
        Entry::Proposed { .. } => there(ix),
        Entry::Count(_) => false,
        _ => true,
    };
    let shows = |ix: usize| match &rows[ix] {
        Entry::Steps { turn, .. } if opened.contains(turn.as_str()) => there(ix),
        _ => could_show(ix),
    };
    let close = |stands: &mut Vec<BotRow>, message: &mut Vec<usize>, running: bool| {
        let message = std::mem::take(message);
        let count = message.iter().position(|&ix| matches!(rows[ix], Entry::Count(_)));
        // (Nothing the turn wrote is right over its steps: they have a line of their own.)
        let alone = count.is_some_and(|n| {
            let before = &message[..n];
            let last = before.iter().copied().rfind(|&ix| could_show(ix));
            last.is_none_or(|ix| matches!(rows[ix], Entry::Message(_)) || rows[ix..message[n]].iter().any(|row| matches!(row, Entry::Message(_))))
        });
        for (n, &ix) in message.iter().enumerate() {
            stands[ix].inset = true;
            stands[ix].leads = matches!(rows[ix], Entry::Message(_)) && (running || message[n + 1..].iter().any(|&next| could_show(next) || alone && matches!(rows[next], Entry::Count(_))));
            stands[ix].said = matches!(&rows[ix], Entry::TurnEnd { danger: true, actions, .. } if actions.is_empty())
                && message[..n].iter().any(|&before| matches!(&rows[before], Entry::Words { error: true, step, .. } if step.stopped().is_some()));
        }
        // (While it works its face is on the line that says what it's doing.)
        if running { return; }
        let count = count.map(|n| message[n]);
        let words = message.iter().copied().rfind(|&ix| copies(&rows[ix]));
        for &ix in &message {
            (stands[ix].end, stands[ix].words) = (count.or(words), words);
        }
        if let Some(count) = count {
            stands[count].alone = alone;
        }
        if let Some(first) = message.iter().copied().find(|&ix| shows(ix) || alone && Some(ix) == count).or(count) {
            stands[first].face = true;
        }
    };
    let mut message: Vec<usize> = Vec::new();
    let mut told = Told::Nothing;
    for (ix, row) in rows.iter().enumerate() {
        match row {
            // (Not read yet: what it's at goes on.)
            Entry::Outgoing { .. } => {}
            Entry::Message(note) if unread(note.id()) => stands[ix].inset = true,
            Entry::Working(_) => {
                close(&mut stands, &mut message, told != Told::All);
                told = Told::Nothing;
            }
            Entry::Message(note) => match &**note {
                Message::User(user) if user.is_letter() => {
                    if told != Told::Started {
                        close(&mut stands, &mut message, false);
                    }
                    message.push(ix);
                    told = Told::Started;
                }
                // (A summary, or a command you ran, while its turn goes on.)
                note if !matches!(note, Message::User(_)) && matches!(told, Told::Started | Told::Some) => {}
                _ => {
                    close(&mut stands, &mut message, false);
                    told = Told::Nothing;
                }
            },
            Entry::Earlier => {}
            Entry::Quiet { rows: of, .. } | Entry::Updates { rows: of, .. } => {
                close(&mut stands, &mut message, false);
                told = Told::Nothing;
                stands[ix].inset = true;
                stands[ix].listed = matches!(rows.get(ix + of + 1), Some(Entry::Quiet { listed: true, .. }));
            }
            Entry::Group { .. } => {
                close(&mut stands, &mut message, false);
                told = Told::Nothing;
                stands[ix].inset = true;
                stands[ix].listed = matches!(rows.get(ix + 1), Some(Entry::Group { .. }));
            }
            Entry::Words { ends_turn, .. } | Entry::Steps { ends_turn, .. } | Entry::Sent { ends_turn, .. } => {
                if told == Told::All {
                    close(&mut stands, &mut message, false);
                }
                message.push(ix);
                told = if *ends_turn { Told::All } else { Told::Some };
            }
            Entry::Count(_) | Entry::TurnEnd { .. } | Entry::Limit { .. } => {
                message.push(ix);
                told = Told::All;
            }
            Entry::Asked { .. } | Entry::Proposed { .. } | Entry::Changed { .. } => {
                message.push(ix);
                if told != Told::All { told = Told::Some; }
            }
        }
    }
    close(&mut stands, &mut message, false);
    stands
}

/// A step that only failed, where its box says why at the turn's end: nothing to see of it.
fn wordless(entry: &Entry) -> bool {
    matches!(entry, Entry::Words { step, parts, error, .. } if parts.is_empty() && !(*error && step.stopped().is_some()))
}

/// Whether there are words of the agent's to copy in `entry` ([`copyable`], without copying them).
fn copies(entry: &Entry) -> bool {
    matches!(entry, Entry::Words { step, parts, .. } if posted_under(step, parts).is_none()
        && parts.iter().any(|n| matches!(&step.content[*n], Content::Text(text) if !text.trim().is_empty())))
}

/// What Copy takes of `entry`, as Markdown, and when it was written: yours, and the agent's words.
pub fn copyable(entry: &Entry) -> Option<(String, f64)> {
    match entry {
        Entry::Message(message) => match &**message {
            Message::User(user) if !user.is_letter() => {
                // (As its bubble says it: its files' names where they were written.)
                let words = shown_words(&kuvo_box::attachments::of_message(user)).0.words.trim().to_owned();
                (!words.is_empty()).then_some((words, user.time.created))
            }
            _ => None,
        },
        Entry::Words { step, parts, .. } if posted_under(step, parts).is_none() => {
            let text = parts.iter().filter_map(|n| match &step.content[*n] {
                Content::Text(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
                _ => None,
            });
            let text = text.collect::<Vec<_>>().join("\n\n");
            (!text.is_empty()).then_some((text, step.time.created))
        }
        _ => None,
    }
}

/// When one of yours with only files (no words) was written: it has the actions row too, with its
/// time and Edit, and nothing to copy or quote.
pub fn files_only(entry: &Entry) -> Option<f64> {
    match entry {
        Entry::Message(message) => match &**message {
            Message::User(user) if !user.is_letter() => {
                kuvo_box::attachments::of_message(user).only_files().then_some(user.time.created)
            }
            _ => None,
        },
        _ => None,
    }
}

/// A message's actions: its time (the day too, in its tooltip, when it isn't today), then Copy and
/// Quote (and Edit, on one of yours it's offered on), then `more`, at the row's end under yours and
/// at its start under the agent's.
pub(crate) fn actions_row(key: &str, yours: bool, actions: &Actions, more: Vec<AnyElement>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let id = |what: &str| SharedString::from(format!("{what}-{key}"));
    let (copy, quote, edit) = (actions.copy.clone(), actions.quote.clone(), actions.edit.clone());
    let time = actions.time.map(|time| {
        let clock = crate::time::clock(time);
        let when = crate::time::when(time, actions.now);
        div().id(id("message-time")).debug_selector({ let selector = format!("message-time-{key}"); move || selector }).px(space::S1).text_ui(TypeSize::Caption).text_color(c.text_faint).child(clock.clone()).when(when != clock, |d| {
        let when = SharedString::from(when.clone());
        d.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(when.clone()).build(cx))
        })
    });
    div()
        .debug_selector({ let selector = format!("message-actions-{key}"); move || selector })
        .size_full()
        .flex()
        .items_center()
        .gap(space::S0_5)
        .when(yours, |d| d.justify_end())
        .children(time)
        .children(copy.map(|copy| {
            Button::icon_only(id("message-copy"), if actions.copied { IconName::Check } else { IconName::Copy }, if actions.copied { "Copied" } else { "Copy" })
                .ghost()
                .size(ButtonSize::Small)
                .icon_size(IconSize::Nav)
                .on_click(move |_, window, cx| copy(window, cx))
        }))
        .children(quote.map(|quote| Button::icon_only(id("message-quote"), IconName::Quote, "Quote").ghost().size(ButtonSize::Small).icon_size(IconSize::Nav).on_click(move |_, window, cx| quote(window, cx))))
        .children(edit.map(|edit| {
            Button::icon_only(id("message-edit"), IconName::Pencil, "Edit").ghost().size(ButtonSize::Small).icon_size(IconSize::Nav).on_click(move |_, window, cx| edit(window, cx))
        }))
        .children(more.into_iter().enumerate().map(|(n, more)| div().min_w_0().when(n > 0 || actions.time.is_some(), |d| d.pl(space::S1_5)).child(more)))
        .into_any_element()
}

/// The selectable text of a row, as [`render`] draws it, in reading order: what you wrote; the
/// agent's words (`[part, block…]`), its thinking (`[part, 0]`) and what an opened step printed
/// or changed (`[part, 0 and 1]`, `[part, file, line]`). For copying, without laying anything out.
///
/// `items`: the Work Queue items the conversation names, drawn (and so selected) as their chips'
/// labels.
pub fn units(entry: &Entry, open: &HashSet<Fold>, items: Option<&Items>) -> Vec<Unit> {
    let mut result = match entry {
        Entry::Message(message) => match &**message {
            Message::User(user) if user.is_letter() => letters(user)
                .iter()
                .enumerate()
                .flat_map(|(n, letter)| letter_units(letter, &[n as u32], letter.opens(open, &user.id, n), items))
                .collect(),
            message => message_units(message, open, items),
        },
        Entry::Words { key, step, parts, .. } => match posted_letter(step, parts) {
            Some(letter) if !letter.opens(open, key, 0) => Vec::new(),
            _ => parts
                .iter()
                .filter_map(|n| match &step.content[*n] {
                    Content::Text(text) => Some(markdown::block_units(&parsed(items, text), &[*n as u32])),
                    _ => None,
                })
                .flatten()
                .collect(),
        },
        Entry::Count(_) | Entry::Working(_) => entry.opened(open).map(|(turn, did)| did_units(turn, &did.did(), did.whole, open)).unwrap_or_default(),
        Entry::Steps { items, turn, ended_on: Some(at), .. } if !open.contains(&Fold::Turn(turn.clone())) => {
            let (step, n) = &items[*at];
            content_units(step, *n, *at as u32, open)
        }
        Entry::Sent { key, step, part, .. } => sent_letters(step, *part)
            .iter()
            .enumerate()
            .flat_map(|(n, letter)| letter_units(letter, &[n as u32], letter.opens(open, key, n), items))
            .collect(),
        // (As the box's copy will be: what you wrote, its files' names where they were written.)
        Entry::Outgoing { words, pasted, files, .. } => {
            let (parts, _) = shown_words(&kuvo_box::attachments::named(Parts { pasted: pasted.clone(), ..Parts::words(words.clone()) }, files.clone()));
            said_units(&parts.words, &parts.pasted, None)
        }
        _ => Vec::new(),
    };
    match entry {
        Entry::Outgoing { failed: Some(why), .. } => result.extend(Notice::units(&[NOTICE], "Not sent", why)),
        Entry::Words { step, error: true, .. } => stopped_units(step, &mut result),
        _ => {}
    }
    result
}

// After every block of words, before the row-end sentinel.
const NOTICE: u32 = u32::MAX / 2;

// The steps of a message drawn as one, under all it says: after its words and why it stopped.
const STEPS: u32 = NOTICE + 1;

fn stopped_units(step: &Step, units: &mut Vec<Unit>) {
    if step.error.is_some() && let Some(stopped) = step.stopped() {
        units.extend(Notice::units(&[NOTICE], &stopped.title, &stopped.line));
    }
}

fn letter_units(letter: &Letter, base: &[u32], opened: bool, items: Option<&Items>) -> Vec<Unit> {
    let mut units = if opened { markdown::block_units(&parsed(items, &letter.said), base) } else { Vec::new() };
    if let Some(error) = &letter.error {
        units.extend(Notice::units(&[base, &[NOTICE]].concat(), error, ""));
    }
    units
}

/// Read the full text without expanding the transcript. When visiting a hit, open only
/// the part that contains its unit, leaving unrelated steps collapsed.
pub fn search_folds(entry: &Entry, path: Option<&[u32]>) -> HashSet<Fold> {
    let mut folds = HashSet::new();
    let row = entry.key();
    let includes = |part: usize| path.is_none_or(|path| path.first().copied() == Some(part as u32));
    let mut step_part = |step: &Step, n: usize, at: usize| {
        if !includes(at) { return }
        match &step.content[n] {
            Content::Reasoning { .. } => { folds.insert(Fold::Thinking(step.id.clone(), n)); }
            content @ Content::Tool { .. } if sends(content) => {
                for i in 0..sent_letters(step, n).len() {
                    folds.insert(Fold::Card(format!("{}:{n}", step.id), i));
                }
            }
            Content::Tool { name, state, .. } => {
                folds.insert(Fold::Step(step.id.clone(), n));
                let parts = match details(name, state) {
                    Some(Details::Changes(files)) => files.len(),
                    _ => 1,
                };
                for i in 0..parts {
                    folds.insert(Fold::Whole(step.id.clone(), n, i));
                }
            }
            _ => {}
        }
    };
    match entry {
        // (Found in what their turn's line opens.)
        Entry::Steps { turn, .. } => { folds.insert(Fold::Turn(turn.clone())); }
        Entry::Count(_) | Entry::Working(_) => if let Some((turn, did)) = entry.line() {
            let did = did.did();
            for (at, did) in did.iter().enumerate() { step_part(did.step, did.n, at); }
            folds.insert(Fold::Turn(turn.to_owned()));
            if path.and_then(|path| path.first()).is_none_or(|&at| (at as usize) < latest(&did)) {
                folds.insert(Fold::Earlier(turn.to_owned()));
            }
        }
        Entry::Words { step, parts, .. } if posted_letter(step, parts).is_some() => {
            folds.insert(Fold::Card(row.to_owned(), 0));
        }
        Entry::Sent { step, part, .. } => {
            for i in (0..sent_letters(step, *part).len()).filter(|i| includes(*i)) {
                folds.insert(Fold::Card(row.to_owned(), i));
            }
        }
        Entry::Message(message) => match &**message {
            Message::User(user) if user.is_letter() => {
                for i in (0..letters(user).len()).filter(|i| includes(*i)) {
                    folds.insert(Fold::Card(row.to_owned(), i));
                }
            }
            Message::User(user) if path.is_some() => {
                let parts = user.parts();
                if words_fold(&parts.words) { folds.insert(Fold::Said(row.to_owned(), WHOLE_WORDS)); }
                for i in 0..parts.pasted.len() { folds.insert(Fold::Said(row.to_owned(), i)); }
            }
            Message::Assistant(step) => {
                for n in 0..step.content.len() { step_part(step, n, if listed(&step.content[n]) { STEPS as usize + n } else { n }); }
                folds.insert(Fold::Turn(step.id.clone()));
                folds.insert(Fold::Earlier(step.id.clone()));
            }
            Message::Shell(run) => { folds.insert(Fold::Whole(run.id.clone(), 0, 0)); }
            _ => {}
        },
        _ => {}
    }
    folds
}

/// The selectable text of a message, as [`message_body`] draws it.
pub fn message_units(message: &Message, open: &HashSet<Fold>, items: Option<&Items>) -> Vec<Unit> {
    match message {
        Message::User(user) => {
            let (parts, _) = shown_words(&kuvo_box::attachments::of_message(user));
            said_units(&parts.words, &parts.pasted, items)
        }
        Message::Shell(run) => run.output.as_ref().map(|output| well_units(&output.output, Some(&run.command), open.contains(&Fold::Whole(run.id.clone(), 0, 0)), &[0])).unwrap_or_default(),
        Message::Assistant(step) => {
            let mut units = Vec::new();
            for (n, content) in step.content.iter().enumerate() {
                match content {
                    Content::Text(text) if !text.trim().is_empty() => units.extend(markdown::block_units(&parsed(items, text), &[n as u32])),
                    Content::Tool { .. } if sends(content) => {
                        let card_key = format!("{}:{n}", step.id);
                        for (c_ix, letter) in sent_letters(step, n).iter().enumerate() {
                            units.extend(letter_units(letter, &[n as u32, c_ix as u32], letter.opens(open, &card_key, c_ix), items));
                        }
                    }
                    _ => {}
                }
            }
            stopped_units(step, &mut units);
            if open.contains(&Fold::Turn(step.id.clone())) {
                units.extend(did_units(&step.id, &did_in(step), true, open));
            }
            units
        }
        _ => Vec::new(),
    }
}

/// The selectable text of a turn's opened steps, as [`opened_steps`] draws them.
fn did_units(turn: &str, did: &[Did], whole: bool, open: &HashSet<Fold>) -> Vec<Unit> {
    if only_thought(did, whole) {
        return did.iter().filter_map(|did| match &did.step.content[did.n] {
            Content::Reasoning { text, .. } => Some(Unit::new(&[did.at, 0], text.trim(), Lead::Paragraph)),
            content => note(content).map(|note| Unit::new(&[did.at, 0], note, Lead::Paragraph)),
        }).collect();
    }
    did[first_shown(did, turn, open)..].iter().flat_map(|did| content_units(did.step, did.n, did.at, open)).collect()
}

/// The selectable text of a step's thinking or tool step `n`, opened, drawn at `at`: its thinking
/// (`[at, 0]`), or what it printed or changed (`[at, 0 and 1]`, `[at, file, line]`).
fn content_units(step: &Step, n: usize, at: u32, open: &HashSet<Fold>) -> Vec<Unit> {
    let mut units = Vec::new();
    match &step.content[n] {
        Content::Reasoning { text, .. } if open.contains(&Fold::Thinking(step.id.clone(), n)) && !text.trim().is_empty() => {
            units.push(Unit::new(&[at, 0], text.trim(), Lead::Paragraph));
        }
        content @ Content::Text(_) => units.extend(note(content).map(|note| Unit::new(&[at, 0], note, Lead::Paragraph))),
        Content::Tool { name, state, .. } if open.contains(&Fold::Step(step.id.clone(), n)) => match details(name, state) {
            Some(Details::Output { command, text }) => {
                let shape = well_shape(&step.content[n]);
                units.extend(well_units_shaped(&text, command.as_deref(), open.contains(&Fold::Whole(step.id.clone(), n, 0)), shape, &[at]))
            }
            Some(Details::Changes(files)) => {
                for (p, file) in files.iter().enumerate() {
                    units.extend(diff_units(&parse_patch(&file.patch), open.contains(&Fold::Whole(step.id.clone(), n, p)), &[at, p as u32]));
                }
            }
            Some(Details::Note { primary, secondary }) => {
                units.push(Unit::new(&[at, 0], primary, Lead::Paragraph));
                if let Some(secondary) = secondary {
                    units.push(Unit::new(&[at, 1], secondary, Lead::Paragraph));
                }
            }
            None => {}
        },
        _ => {}
    }
    units
}

/// Where yours on its way stands: why its box won't take it, or it waits for the agent's next
/// step, or here for its computer, or in the composer to change in place.
struct Waiting<'a> {
    failed: Option<&'a str>,
    waits: bool,
    held: bool,
    editing: bool,
    /// Where it is while it hasn't left this computer, in its box's words.
    delivery_line: Option<&'a str>,
}

/// Yours on its way: your message as it will show, its files as tiles over it, and under it
/// nothing more while it's on its way, "Reaches it after this step" until the agent has it,
/// "Editing…" while the composer changes it, or why its box won't take it with `actions` (Edit,
/// Remove) beside it; and, while it hasn't left this computer, its box's line for where it is
/// (said once: then not "Reaches it after this step").
#[allow(clippy::too_many_arguments)]
fn outgoing(ix: usize, key: &str, (parts, names): &(Parts, Vec<String>), shown: Option<AnyElement>, state: Waiting, (open, toggle): (&HashSet<Fold>, impl Fn(Fold, &mut App) + Clone + 'static), sel: Selectable, actions: AnyElement, cx: &App) -> AnyElement {
    let Waiting { failed, waits, held, editing, delivery_line } = state;
    let c = &cx.theme().colors;
    let sending = failed.is_none() && !waits && !editing;
    let status = match failed {
        // In the composer to change in place: nothing else is done with it meanwhile.
        None if editing => Some(div()
            .debug_selector(|| "editing-waiting".into())
            .flex()
            .justify_end()
            .text_ui(TypeSize::Caption)
            .text_color(c.text_faint)
            .child("Editing…")
            .into_any_element()),
        // Its box has it; the agent reads it after the step under way (one quiet line, gone once it
        // has it), and it can be changed or taken back meanwhile.
        None if waits => Some(div()
            .debug_selector(|| "at-next-step".into())
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(space::S2)
            // (Not while it hasn't left this computer: its box's line above says where it is.)
            .when(delivery_line.is_none(), |d| d.child(div().debug_selector(|| "reaches-after-step".into()).text_ui(TypeSize::Caption).text_color(c.text_faint).child("Reaches it after this step")))
            .child(actions)
            .into_any_element()),
        // Still here, its computer not answering: it goes by itself once it does (the composer's
        // one line says so); Edit and Remove meanwhile, nothing else.
        None if held => Some(div().debug_selector(|| "held-here".into()).flex().justify_end().child(actions).into_any_element()),
        // On its way: drawn as yours at once with nothing under it, as Claude Code and Codex draw
        // one (it's the box's to deliver; a failure says so here), so it doesn't move as its copy
        // takes its place.
        None => None,
        // Its box won't take it: the one notice under it, the box's why as its line, Edit at its end.
        Some(why) => Some(Notice::inline("not-sent", Tone::Error, "Not sent").detail(SharedString::from(why.to_owned())).selectable(Selectable::new(sel.state.clone(), sel.row.clone(), &[NOTICE])).trailing(actions).into_any_element()),
    };
    div()
        .when(sending, |d| d.debug_selector(|| "sending".into()))
        .w_full()
        .flex()
        .flex_col()
        .items_end()
        .gap(space::S1_5)
        .children(shown)
        // The bubble across the row's width, as a sent one's is: its width (and where its words
        // wrap) the same Sending as Sent, its state on its own line under it.
        .child(div().w_full().child(user_message(ix, key, &(parts.clone(), names.clone()), open, toggle, sel, &Looks::none(), cx)))
        // (Not sent yet, or waiting for its computer to confirm it: the box's words, quietly, as a
        // state and not a failure; gone once it's left.)
        .children(delivery_line.map(|line| div()
            .debug_selector(|| "delivery-line".into())
            .text_ui(TypeSize::Caption)
            .text_color(c.text_muted)
            .child(SharedString::from(line.to_owned()))))
        .children(status)
        .into_any_element()
}

/// A part of a message's words as it shows them, in the order written.
enum Said {
    /// What it replies to (not selectable).
    Quote(String),
    /// Words written, its unit's place among the message's selectable text.
    Words { text: String, unit: u32 },
    /// What was pasted (`parts.pasted`, its `part`th): its lines as laid out (the first
    /// [`output::MOST`], each to [`PASTED_LINE_MOST`] characters: they scroll sideways), and how
    /// many it has.
    Pasted { text: String, lines: usize, unit: u32, part: usize },
}

/// A message's words as it shows them: what was written, each quote it replies to with the words
/// that answer it under it (KuvoClient's `Quoting.segments`, as the phone drew them), and each part
/// that was pasted apart, in order. `label` writes the Work Queue items it names as their labels.
fn said(words: &str, pasted: &[Pasted], label: &dyn Fn(&str) -> String) -> Vec<Said> {
    let mut units = 0u32;
    let mut unit = || {
        units += 1;
        units - 1
    };
    let mut shown = Vec::new();
    let written = |text: &str, shown: &mut Vec<Said>, unit: &mut dyn FnMut() -> u32| {
        let text = label(text.trim());
        for (quote, text) in kuvo_box::quoting::segments(text.trim()) {
            if let Some(quote) = quote {
                shown.push(Said::Quote(quote));
            }
            if !text.is_empty() {
                shown.push(Said::Words { text, unit: unit() });
            }
        }
    };
    let mut after = 0;
    for (part, each) in kuvo_box::parts::pasted_in(words, pasted.iter().copied()).into_iter().enumerate() {
        written(&words[after..each.start], &mut shown, &mut unit);
        let pasted = words[each.range()].trim_matches(['\n', '\r']);
        let lines: Vec<&str> = pasted.split('\n').collect();
        let text = lines.iter().take(output::MOST).map(|line| cut(line, PASTED_LINE_MOST)).collect::<Vec<_>>().join("\n");
        if !text.trim().is_empty() {
            shown.push(Said::Pasted { text, lines: lines.len(), unit: unit(), part });
        }
        after = each.end;
    }
    written(&words[after..], &mut shown, &mut unit);
    shown
}

/// The selectable text of a message's words, as [`user_message`] draws them: each part of its own
/// words and each part pasted, in order, a paragraph apart, folded or not (what it quotes isn't
/// selectable). Folded, what's hidden is still there to select and copy.
fn said_units(words: &str, pasted: &[Pasted], items: Option<&Items>) -> Vec<Unit> {
    said(words, pasted, &|text| labeled(items, text).into_owned())
        .into_iter()
        .filter_map(|said| match said {
            Said::Words { text, unit } | Said::Pasted { text, unit, .. } => Some(Unit::new(&[unit], text, Lead::Paragraph)),
            Said::Quote(_) => None,
        })
        .collect()
}

/// Whether a message's words, with nothing pasted in them, are long enough to fold: as long as a
/// paste that's marked as one (over 14 lines, or 1,500 characters).
fn words_fold(words: &str) -> bool {
    kuvo_box::parts::is_long_paste(words.trim())
}

/// The most characters of a pasted line drawn: a minified file's one line, laid out whole, would
/// hold up the conversation (Copy still takes all of it).
const PASTED_LINE_MOST: usize = 4_000;

/// `line`, cut to `most` characters, ending in "…" where it was.
fn cut(line: &str, most: usize) -> Cow<'_, str> {
    match line.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &line[..at]).into(),
        None => line.into(),
    }
}

/// The fold of a message `key` that has nothing pasted (its words folded whole).
const WHOLE_WORDS: usize = usize::MAX;

/// Plain text `text` with the Work Queue items it names as their chips' labels, where they're
/// known ([`Items::labeled`]).
fn labeled<'a>(items: Option<&Items>, text: &'a str) -> Cow<'a, str> {
    items.map_or(Cow::Borrowed(text), |items| items.labeled(text))
}

/// Markdown `text` as blocks, with the Work Queue items it names as their chips' labels, where
/// they're known ([`Items::parsed`]).
fn parsed(items: Option<&Items>, text: &str) -> Vec<markdown::Block> {
    items.map_or_else(|| markdown::parse(text), |items| items.parsed(text))
}

/// Markdown that draws the items it names as their chips.
fn with_items(words: Markdown, looks: &Looks) -> Markdown {
    match &looks.items {
        Some(items) => words.inline_items(items.inline()),
        None => words,
    }
}

/// Muted words in your bubble, kept readable on its fill in every theme.
fn muted_on_bubble(c: &kuvo_ui::theme::Colors) -> gpui::Hsla {
    kuvo_ui::theme::ensure_minimum_contrast(c.text_muted, c.bubble, kuvo_ui::theme::APCA_MUTED)
}

/// Plain text `plain` (yours) drawn with the items it names as their chips, their numbers muted,
/// and its files' names (`names`, in row `ix`: each " name " standing for "[name]") as the composer
/// drew them ([`kuvo_ui::selection::name_chip`]).
fn item_text(text: SelectableText, plain: &str, inline: Option<&markdown::InlineItems>, (ix, names): (usize, &[Range<usize>]), cx: &App) -> SelectableText {
    let c = &cx.theme().colors;
    let mut runs = inline.and_then(|_| markdown::item_runs(plain, c.text, muted_on_bubble(c)));
    let mut items: Vec<(Range<usize>, kuvo_ui::selection::ItemOverlay)> = match (inline, &runs) {
        (Some(draw), Some(_)) => markdown::item_labels(plain).into_iter().filter_map(|label| draw(&label, cx).map(|overlay| (label.range, overlay))).collect(),
        _ => Vec::new(),
    };
    for name in names {
        let words = name.start + 1..name.end - 1;
        runs = Some(markdown::recolor(runs.unwrap_or_else(|| markdown::plain_runs(plain, c.text)), words.clone(), c.accent));
        items.push((words.clone(), kuvo_ui::selection::name_chip(format!("sent-name-{ix}-{}", &plain[words]))));
    }
    match runs {
        Some(runs) => text.runs(runs).items(items),
        None => text,
    }
}

/// What a message of yours says in its bubble, with the names its files are written as there:
/// its words as written, each file's name where it stands; one with nothing but its files says
/// nothing there (its tiles say them).
fn shown_words(sent: &kuvo_box::attachments::Sent) -> (Parts, Vec<String>) {
    if sent.only_files() { (sent.words_alone(), Vec::new()) } else { (sent.parts.clone(), sent.written()) }
}

/// `text` as drawn with its files' names (`names`, each "[name]") as chips: " name ", the same
/// bytes, the gaps either side the pill's.
fn names_drawn(text: &str, names: &[Range<usize>]) -> String {
    let mut drawn = text.to_owned();
    for name in names {
        drawn.replace_range(name.start..name.start + 1, " ");
        drawn.replace_range(name.end - 1..name.end, " ");
    }
    drawn
}

/// Your message `key`, in your bubble: what went with it above it (who wrote it, the keyword it was
/// sent with), its words (what was pasted in them in a folded, monospaced box each; long ones
/// without folded to their first lines, with Show more), and what it names under it.
#[allow(clippy::too_many_arguments)]
fn user_message(ix: usize, key: &str, (parts, names): &(Parts, Vec<String>), open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, sel: Selectable, looks: &Looks, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    // What went with it, above it: the keyword it was sent with as typed, who wrote it.
    let mut above: Vec<AnyElement> = Vec::new();
    if let Some(mail) = &parts.mail {
        let name = crate::tool_step::clean_person(&mail.name).unwrap_or_else(|| "Another agent".to_owned());
        above.push(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(format!("From {name}")).into_any_element());
    }
    if parts.phone {
        above.push(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("From iPhone").into_any_element());
    }
    if let Some(widget) = &parts.widget {
        let said = if widget.is_empty() { "Answers a widget".to_owned() } else { format!("Answers “{widget}”") };
        above.push(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(said).into_any_element());
    }
    let keyword = parts.keyword.clone().map(|keyword| Chip::new(("keyword", ix), keyword).icon(IconName::Sparkle).tone(ChipTone::Accent));
    let mut below: Vec<AnyElement> = Vec::new();
    if !parts.comments.is_empty() {
        let count = parts.comments.len();
        below.push(Chip::new(("comments", ix), if count == 1 { "1 comment on the changes".to_owned() } else { format!("{count} comments on the changes") }).icon(IconName::Message).into_any_element());
    }
    for agent in &parts.agents {
        below.push(Chip::new(SharedString::from(format!("named-{key}-{}", agent.session)), format!("@{}", agent.name)).icon(IconName::Bot).into_any_element());
    }
    // Its words, in the order they were written.
    let inline = looks.items.as_ref().map(|items| items.inline());
    let shown = said(&parts.words, &parts.pasted, &|text| labeled(looks.items.as_deref(), text).into_owned());
    let has_pasted = shown.iter().any(|said| matches!(said, Said::Pasted { .. }));
    let ends_in_box = matches!(shown.last(), Some(Said::Pasted { .. }));
    let blocks: Vec<AnyElement> = shown
        .into_iter()
        .enumerate()
        .map(|(n, said)| match said {
            Said::Quote(quote) => div()
                .debug_selector(move || format!("quoted-{ix}-{n}"))
                // (A little apart from the answer before it, so each quote reads with its own, as the phone draws it.)
                .when(n > 0, |d| d.mt(space::S1))
                .pl(space::S2)
                .border_l_2()
                .border_color(c.border_strong)
                .text_ui(TypeSize::Small)
                .text_color(muted_on_bubble(c))
                .child(quote)
                .into_any_element(),
            Said::Words { text, unit } => {
                // (Its files' names where they were written, drawn as the composer drew them: the
                // same bytes, so what's selected and copied is what was written.)
                let named = kuvo_box::attachments::names_in(&text, names);
                let drawn = names_drawn(&text, &named);
                div()
                    .debug_selector(move || format!("said-{ix}-{n}"))
                    .child(item_text(SelectableText::new(("words", ix * 1000 + unit as usize), drawn.clone()), &drawn, inline.as_ref(), (ix, &named), cx).selectable(Some(sel.unit(&[unit]))))
                    .into_any_element()
            }
            Said::Pasted { text, lines, unit, part } => {
                let fold = Fold::Said(key.to_owned(), part);
                let whole = open.contains(&fold);
                let toggle = toggle.clone();
                pasted_box(ix, part, text, lines, whole, sel.unit(&[unit]), move |cx| toggle(fold.clone(), cx), cx)
            }
        })
        .collect();
    // Long, with nothing pasted: folded to its first lines, fading out, with Show more under it.
    let long = (!has_pasted && words_fold(&parts.words)).then(|| {
        let fold = Fold::Said(key.to_owned(), WHOLE_WORDS);
        (open.contains(&fold), fold)
    });
    let words = match long {
        Some((whole, fold)) => {
            let line = TextRole::Reading.line_height();
            let toggle = toggle.clone();
            vec![
                div()
                    .debug_selector(move || format!("long-{ix}"))
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(space::S2)
                    .when(!whole, |d| d.max_h(line * output::FOLDED as f32).overflow_hidden())
                    .children(blocks)
                    .when(!whole, |d| {
                        d.child(kuvo_ui::ScrollFade::bottom(c.bubble).size(line * 2.))
                    })
                    .into_any_element(),
                div()
                    .id(("long-toggle", ix))
                    .debug_selector(move || format!("long-{ix}-toggle"))
                    .text_ui(TypeSize::Small)
                    .text_color(muted_on_bubble(c))
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .on_click(move |_, _, cx| toggle(fold.clone(), cx))
                    .child(if whole { "Show less" } else { "Show more" })
                    .into_any_element(),
            ]
        }
        None => blocks,
    };
    // (The whole column's width, so its bubble is as wide as words need, with pictures over it or not.)
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_end()
        .gap(space::S1_5)
        .children(above)
        .child(
            div()
                .max_w(relative(0.78))
                // (What was pasted takes the bubble's widest: its lines don't wrap.)
                .when(has_pasted, |d| d.w(relative(0.78)))
                .flex()
                .flex_col()
                .items_end()
                .gap(space::S1_5)
                .children(keyword)
                .when(!words.is_empty(), |d| {
                    d.child(
                        div()
                            .debug_selector(move || format!("bubble-{ix}"))
                            .when(has_pasted, |d| d.w_full())
                            .px(space::S4)
                            .py(px(10.))
                            // (A box at its end sits as far from its edge as from its sides.)
                            .when(ends_in_box, |d| d.pb(space::S4))
                            .rounded(radius::CARD)
                            .bg(c.bubble)
                            .flex()
                            .flex_col()
                            .gap(space::S2)
                            .text_role(TextRole::Reading)
                            .text_color(c.text)
                            .children(words),
                    )
                }),
        )
        .when(!below.is_empty(), |d| d.child(div().flex().flex_wrap().justify_end().gap(space::S1).children(below)))
        .into_any_element()
}

/// What was pasted in a message (its `part`th), in a well of its own in the bubble: monospaced, its
/// lines unwrapped (they scroll sideways, fading at the edge), folded to its first lines with the
/// fold's button along its foot, as a command's output is ([`output::fold`]). Folded, the rest is
/// there, hidden, so selecting all of it and copying takes it.
#[allow(clippy::too_many_arguments)]
fn pasted_box(ix: usize, part: usize, text: String, lines: usize, whole: bool, unit: (SelectionState, kuvo_ui::selection::UnitId), toggle: impl Fn(&mut App) + 'static, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let (_, label) = output::fold(lines, whole);
    let folded = label.is_some() && !whole;
    let line = TypeSize::Small.line_height();
    let unshown = lines.saturating_sub(output::MOST);
    let hover = c.hover;
    let foot = label.map(|label| {
        div()
            .id(("pasted-fold", ix * 1000 + part))
            .debug_selector(move || format!("pasted-{ix}-{part}-fold"))
            .flex()
            .items_center()
            .h(px(26.))
            .px(space::S3)
            .relative()
            .child(kuvo_ui::Divider::row_edge(space::S3).top_0())
            .text_ui(TypeSize::Caption)
            .text_color(c.text_muted)
            .cursor_pointer()
            .hover(move |s| s.bg(hover))
            .on_click(move |_, _, cx| toggle(cx))
            .child(label)
    });
    div()
        .debug_selector(move || format!("pasted-{ix}-{part}"))
        .w_full()
        .flex()
        .flex_col()
        .rounded(radius::NAV)
        .border_1()
        .border_color(c.border)
        .bg(c.card)
        .overflow_hidden()
        .child(
            div()
                .relative()
                .w_full()
                // (Folded: its first lines, as many as a command's output shows, then the room under them.)
                .when(folded, |d| d.max_h(space::S2 + line * output::FOLDED as f32).overflow_hidden())
                .child(
                    div()
                        .id(("pasted-lines", ix * 1000 + part))
                        .flex()
                        .w_full()
                        .overflow_x_scroll()
                        .restrict_scroll_to_axis()
                        .text_mono(TypeSize::Small)
                        .whitespace_nowrap()
                        .text_color(c.text)
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_col()
                                .px(space::S3)
                                .py(space::S2)
                                .when(folded, |d| d.pb_0())
                                .child(SelectableText::new(("pasted", ix * 1000 + part), text).selectable(Some(unit)))
                                .when(whole && unshown > 0, |d| d.child(div().text_color(c.text_faint).child(format!("… and {unshown} more lines")))),
                        ),
                )
                // (Lines that go on past its edge fade into it.)
                .child(kuvo_ui::ScrollFade::right(c.card)),
        )
        .when(folded, |d| d.child(div().h(space::S2)))
        .children(foot)
        .into_any_element()
}

/// What a step drawn as one message did, as its line opens it.
fn did_in(step: &Step) -> Vec<Did<'_>> {
    let mut said = None;
    let mut did = Vec::new();
    for (n, content) in step.content.iter().enumerate() {
        match content {
            Content::Text(text) if !text.trim().is_empty() => said = said.or(Some(text.as_str())),
            content if listed(content) => did.push(Did { step, n, said: said.take(), at: STEPS + n as u32 }),
            Content::Tool { .. } => said = None,
            _ => {}
        }
    }
    did
}

/// A whole step drawn as one message (a group chat's): its words as one text, what it sent and
/// showed among them, and one line at the end that counts its steps and opens them above itself.
fn agent_step(step: &Step, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, sel: &dyn Fn(&[u32]) -> Selectable, looks: &Looks, cx: &App) -> AnyElement {
    let fold = Fold::Turn(step.id.clone());
    let opened = open.contains(&fold);
    let mut blocks: Vec<AnyElement> = Vec::new();
    let mut files: Vec<crate::shown_files::ViewModel> = Vec::new();
    let flush = |files: &mut Vec<crate::shown_files::ViewModel>, blocks: &mut Vec<AnyElement>| {
        if !files.is_empty() {
            blocks.push(crate::shown_files::render_group(&std::mem::take(files), &looks.file_actions, cx));
        }
    };
    for (n, content) in step.content.iter().enumerate() {
        match content {
            Content::Text(text) if !text.trim().is_empty() => {
                flush(&mut files, &mut blocks);
                blocks.push(words_block(step, n, text, sel, looks));
            }
            Content::Tool { .. } if sends(content) => {
                flush(&mut files, &mut blocks);
                let card_key = format!("{}:{n}", step.id);
                let nested_sel = |base: &[u32]| sel(&[&[n as u32][..], base].concat());
                blocks.push(from_agents(&card_key, &sent_letters(step, n), step.time.created, open, toggle.clone(), &Around::none(), &nested_sel, looks, cx));
            }
            _ => match rendered_shown_file(step, n, looks) {
                Some(file) => files.push(file.clone()),
                None => {
                    if let Some(made) = made_pictures(step, n, looks, cx) {
                        flush(&mut files, &mut blocks);
                        blocks.push(made);
                    }
                }
            },
        }
    }
    flush(&mut files, &mut blocks);
    if step.error.is_some() {
        blocks.push(callout(step, sel(&[NOTICE])));
    }
    let did = did_in(step);
    if !did.is_empty() {
        let steps = did.iter().filter(|did| did.is_step()).count();
        let list = opened.then(|| opened_steps(&step.id, &did, true, open, toggle.clone(), &Around::none(), sel, looks, cx));
        let mut count = StepCount::new(SharedString::from(format!("steps-{}", step.id)), Some(steps), opened).on_click(move |_, _, cx| toggle(fold.clone(), cx));
        if steps == 0 {
            count = count.saying("Thought");
        }
        blocks.push(over_line(&step.id, list, div().flex().child(count).into_any_element(), looks));
    }
    div().w_full().min_w_0().flex().flex_col().gap(PARAGRAPHS).children(blocks).into_any_element()
}

/// The one gap between the lines of what the agent did (a tool step, thinking, what one opened to,
/// why one failed), and between its words' blocks: lines that belong together sit this close, and
/// rows (a message, its words, a group) [`frame`]'s gap apart.
const GAP: gpui::Pixels = space::S2;

/// Between two runs of a turn's words: they read as one text, spaced as its own paragraphs are.
const PARAGRAPHS: gpui::Pixels = space::S3;

/// Where a step's line puts what goes under it (why it failed, what it opened to): under its words,
/// past its icon.
const UNDER: gpui::Pixels = px(22.);

/// Some of the agent's step: its words, and why it stopped.
fn words(step: &Step, parts: &[usize], error: bool, sel: &dyn Fn(&[u32]) -> Selectable, looks: &Looks) -> AnyElement {
    let blocks = parts.iter().filter_map(|n| match &step.content[*n] {
        Content::Text(text) => Some(words_block(step, *n, text, sel, looks)),
        _ => None,
    });
    let selector = format!("words-{}", step.id);
    div()
        .debug_selector(move || selector)
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(GAP)
        .children(blocks)
        .when_some(step.error.as_ref().filter(|_| error), |d, _| d.child(callout(step, sel(&[NOTICE]))))
        .into_any_element()
}

/// The group chat a bot's answer went to, under the last of its words: where its box marked the
/// step as posted and these `parts` end its words.
fn posted_under(step: &Step, parts: &[usize]) -> Option<kuvo_box::messages::Posted> {
    let last = step.content.iter().rposition(|content| matches!(content, Content::Text(text) if !text.trim().is_empty()))?;
    parts.contains(&last).then(|| step.posted()).flatten()
}

/// A bot's answer its box marks as posted to a group chat, as words sent there: "To <chat>" with
/// what it said, opening the chat: all its step's words, as its box posts them joined.
fn posted_letter(step: &Step, parts: &[usize]) -> Option<Letter> {
    let posted = posted_under(step, parts)?;
    let said = parts
        .iter()
        .filter_map(|n| match &step.content[*n] {
            Content::Text(text) if !text.trim().is_empty() => Some(text.trim()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    Some(Letter { kind: Kind::Sent, from: posted.title, status: None, said, preview: None, target: Some(Opens::Group(posted.group)), busy: false, error: None, note: None })
}

/// Block `n` of a step's words, as Markdown, with the pictures written in it.
fn words_block(step: &Step, n: usize, text: &str, sel: &dyn Fn(&[u32]) -> Selectable, looks: &Looks) -> AnyElement {
    div().child(markdown_block(step, n, text, sel, looks)).into_any_element()
}

fn markdown_block(step: &Step, n: usize, text: &str, sel: &dyn Fn(&[u32]) -> Selectable, looks: &Looks) -> Markdown {
    let mut words = with_items(Markdown::from_blocks(SharedString::from(format!("{}:{n}", step.id)), parsed(looks.items.as_deref(), text)).selectable(sel(&[n as u32])), looks);
    // (Pictures written in its words, drawn as the conversation reads them.)
    if text.contains("![") {
        words = words.pictures(crate::pictures::words_pictures(&step.id, n, text, MADE.0, looks));
    }
    words
}

/// The adapted shown file for tool item `(step, n)`, when it is a completed
/// `kuvo_show_file` call that renders directly in the conversation flow.
fn rendered_shown_file<'a>(step: &Step, n: usize, looks: &'a Looks<'a>) -> Option<&'a crate::shown_files::ViewModel> {
    let Content::Tool { name, .. } = &step.content[n] else { return None };
    if !kuvo_box::own_tools::is(name, "show_file") {
        return None;
    }
    let id = format!("{}:{n}-shown", step.id);
    looks.files.iter().find(|file| file.id == id)
}

/// What tool step `n` of a step made or took of a page to show you: large, in the flow,
/// shown whether or not its group is opened. (`kuvo_show_file` renders via `shown_files`.)
fn made_pictures(step: &Step, n: usize, looks: &Looks, cx: &App) -> Option<AnyElement> {
    let Content::Tool { name, state, .. } = &step.content[n] else { return None };
    if kuvo_box::own_tools::is(name, "show_file") || !pictures::is_made(name, state) {
        return None;
    }
    let prefix = format!("{}:{n}-", step.id);
    let made: Vec<Picture> = looks.shown.iter().filter(|picture| picture.id.starts_with(&prefix)).cloned().collect();
    (!made.is_empty()).then(|| crate::pictures::pictures(&made, MADE.0, MADE.1, looks, cx))
}

/// A step's thinking or tool step `n`, drawn as item `at` of its row: its line, why it failed and
/// what it's opened to. `waits`: it's what the conversation waits on you for. (A service to sign in
/// to again and pictures it made aren't here: they stand in the chat.)
#[allow(clippy::too_many_arguments)]
fn content_blocks(step: &Step, n: usize, at: u32, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, waits: bool, around: &Around, sel: &dyn Fn(&[u32]) -> Selectable, looks: &Looks, cx: &App) -> Vec<AnyElement> {
    let c = &cx.theme().colors;
    let chevron = |opened: bool| kuvo_ui::Disclosure::new(opened).nav();
    let key = format!("{}:{n}", step.id);
    let mut blocks: Vec<AnyElement> = Vec::new();
    match &step.content[n] {
        Content::Reasoning { text, done } => {
            let fold = Fold::Thinking(step.id.clone(), n);
            let opened = open.contains(&fold);
            let label = if *done { "Thought" } else { "Thinking" };
            let row = step_row(SharedString::from(format!("think-{key}")), IconName::Sparkle, label.into(), None, false, !*done, false, cx)
                .trailing(chevron(opened))
                .into_div(cx);
            let row = presses(row, label.into(), Some(opened), move |_, _, cx| toggle(fold.clone(), cx), cx).into_any_element();
            blocks.push(Reached::new(SharedString::from(format!("reach-{key}")), row, looks.reach.clone()).into_any_element());
            if opened && !text.trim().is_empty() {
                let thought = div().ml(px(7.)).pl(space::S3).border_l_1().border_color(c.border_strong).child(thought_text(&key, text, at, sel, cx)).into_any_element();
                blocks.push(Opened::new(key, thought, looks.list.clone()).into_any_element());
            }
        }
        Content::Tool { name, state, title, doing, failure, not_done, .. } => {
            let refused = refused(&step.content[n]);
            let (busy, failed) = call_status(state);
            // (One you didn't allow is over at once, before its agent says so.)
            let busy = busy && not_done.is_none();
            // (A message refused before anything was sent is no failure: one quiet line, who it
            // was for and the box's words, and nothing to open, never the tool's own reply.)
            let failed = failed && step_failed(&step.content[n]);
            let mut pres = call_presentation(name, title.as_deref(), doing.as_deref(), state, busy, crate::tool_step::Told::of(&step.content[n]), around.now);
            if let Some(refused) = refused {
                pres.label = format!("To {} · {}", refused.target, refused.words).into();
                pres.target = None;
            }
            // What you didn't allow never ran: its box's words for that, and nothing to open.
            if let Some(not_done) = not_done {
                pres.label = not_done.clone().into();
                pres.target = pres.target.filter(|_| crate::tool_step::is_engine_tool(name));
            }
            let failure = failure.as_ref().filter(|_| failed);
            // A failed step's row is its box's one short line; all it said shows once it's opened
            // (a command's in its output, under the command).
            if let Some(failure) = failure {
                pres.label = failure.line.clone().into();
                pres.target = None;
            }
            let shown = match failure {
                Some(failure) if name == "shell" => Some(Details::Output {
                    command: state.pointer("/input/command").and_then(Value::as_str).map(|command| command.trim().to_owned()),
                    text: failure.error.clone(),
                }),
                _ if refused.is_some() || not_done.is_some() => None,
                _ => details(name, state),
            };
            let error = match failure {
                Some(_) if name == "shell" => None,
                Some(failure) => Some(failure.error.clone()).filter(|error| !error.trim().is_empty()),
                None => failed.then(|| tool_error(state)).flatten(),
            };
            let fold = Fold::Step(step.id.clone(), n);
            // (What it brought back for itself shows once it's opened, and so does why it failed.)
            let opens = shown.is_some() || error.is_some() || not_done.is_none() && pictures::has_own(name, state);
            let opened = opens && open.contains(&fold);
            // A file it read or changed opens in its own tab in the side panel, by its name.
            let file = looks.file_actions.preview_file.clone().and_then(|preview| step_file(name, state).map(|path| (path, preview)));
            let target = if file.is_some() { None } else { pres.target.clone() };
            // A Work Queue step's item, as its chip in its row ("Updated [○ #954 Remove slash…]").
            let item = (failure.is_none() && not_done.is_none()).then(|| crate::tool_step::queue_item(name, state, crate::tool_step::Told::of(&step.content[n]))).flatten()
                .and_then(|number| looks.items.as_ref().and_then(|items| Some((items.row_chip(number, &key, cx)?, number))));
            let mut said = [Some(&pres.label), pres.target.as_ref()].into_iter().flatten().map(|words| words.as_ref()).collect::<Vec<_>>().join(" ");
            // What you answered when it asked, in the box's words.
            let you_answered = match &step.content[n] {
                Content::Tool { you_answered, .. } => you_answered.clone(),
                _ => None,
            };
            if let Some(answer) = &you_answered {
                said.push_str(&format!(". {answer}"));
            }
            if failed && failure.is_none() {
                said.push_str(", failed");
            }
            let mut row = match item {
                Some((chip, number)) => {
                    let named = format!("#{number}");
                    let (before, after) = pres.label.split_once(named.as_str()).map(|(before, after)| (before.trim().to_owned(), after.trim().to_owned())).unwrap_or_else(|| (pres.label.to_string(), String::new()));
                    // The chip is the item's one rendering, its title included: the step's own
                    // copy of the title isn't said again beside it. The chip takes its own width
                    // (shrinking only when the row can't hold it) and what follows starts where
                    // it ends.
                    let after_selector = format!("tool-after-{key}");
                    let body = div()
                        .flex()
                        .items_center()
                        .gap(space::S1)
                        .min_w_0()
                        .when(!before.is_empty(), |d| d.child(div().flex_none().child(before)))
                        .child(chip)
                        .when(!after.is_empty(), |d| d.child(div().flex_none().debug_selector(move || after_selector).child(after)));
                    step_row(SharedString::from(format!("tool-{key}")), pres.icon, pres.label.clone(), None, false, busy, failed, cx).body(body)
                }
                None => step_row(SharedString::from(format!("tool-{key}")), pres.icon, pres.label, target, pres.target_mono, busy, failed, cx),
            };
            if let (Some((path, preview)), Some(named)) = (file, pres.target.clone()) {
                row = row.trailing(file_link(SharedString::from(format!("tool-file-{key}")), named, path, preview, cx));
            }
            if let Some(answer) = you_answered {
                let selector = format!("tool-answered-{key}");
                row = row.trailing(div().flex_none().debug_selector(move || selector).text_ui(TypeSize::Caption).text_color(c.text_faint).child(answer).into_any_element());
            }
            // One with something to show opens to it.
            if opens {
                if let Some((added, removed)) = shown.as_ref().and_then(Details::counts) {
                    // What it changed, opening the folder's changes in the side panel.
                    row = row.trailing(match looks.file_actions.show_changes.clone() {
                        Some(show) => {
                            let selector = format!("tool-changes-{key}");
                            let hover = c.hover;
                            let changes = div()
                                .id(SharedString::from(format!("tool-changes-{key}")))
                                .debug_selector(move || selector)
                                .px(space::S1)
                                .hover(move |s| s.bg(hover))
                                .child(counts(added, removed, cx));
                            let show = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                                cx.stop_propagation();
                                show(window, cx);
                            };
                            presses(changes, "Show changes".into(), None, show, cx).into_any_element()
                        }
                        None => counts(added, removed, cx),
                    });
                }
                row = row.trailing(chevron(opened));
            }
            let mut row = row.into_div(cx);
            if opens {
                let toggle = toggle.clone();
                let fold = fold.clone();
                row = presses(row, said.into(), Some(opened), move |_, _, cx| toggle(fold.clone(), cx), cx).hover(|s| s.opacity(0.8));
            } else {
                row = row.role(Role::ListItem).aria_label(said);
            }
            blocks.push(Reached::new(SharedString::from(format!("reach-{key}")), row.into_any_element(), looks.reach.clone()).into_any_element());
            if busy && waits {
                blocks.push(
                    div()
                        .debug_selector(|| "waits-for-you".into())
                        .ml(UNDER)
                        .text_ui(TypeSize::Caption)
                        .text_color(c.warning_text)
                        .child(Dot::NeedsYou.words())
                        .into_any_element(),
                );
            }
            // Why it failed shows only once it's opened: closed, its row says it in a word.
            if opened && (shown.is_some() || error.is_some()) {
                let guide = div()
                    .ml(px(7.))
                    .pl(space::S3)
                    .border_l_1()
                    .border_color(c.border)
                    .flex()
                    .flex_col()
                    .gap(space::S1_5)
                    .children(shown.map(|shown| details_view(&key, step, n, at, shown, open, toggle, sel, cx)))
                    .children(error.map(|error| {
                        div()
                            .debug_selector(|| "step-error".into())
                            .text_ui(TypeSize::Small)
                            .text_color(c.text_muted)
                            .child(SelectableText::new(SharedString::from(format!("error-{key}")), error).selectable(Some(sel(&[at]).unit(&[1]))))
                            .into_any_element()
                    }));
                blocks.push(Opened::new(key, guide.into_any_element(), looks.list.clone()).into_any_element());
            }
            if opened && !pictures::is_made(name, state) {
                let prefix = format!("{}:{n}-", step.id);
                let own: Vec<Picture> = looks.shown.iter().filter(|picture| picture.id.starts_with(&prefix)).cloned().collect();
                if !own.is_empty() {
                    blocks.push(div().ml(UNDER).child(crate::pictures::pictures(&own, MADE.1, MADE.1, looks, cx)).into_any_element());
                }
            }
        }
        _ => {}
    }
    blocks
}

/// Something in a row that's pressed, by the pointer (which leaves the keyboard where it was) or
/// the keyboard. `opened`: whether what it opens is.
fn presses(row: Stateful<Div>, said: SharedString, opened: Option<bool>, press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, cx: &App) -> Stateful<Div> {
    let (accent, wash) = (cx.theme().colors.accent, cx.theme().colors.hover);
    row.role(Role::Button)
        .aria_label(said)
        .when_some(opened, |d, opened| d.aria_expanded(opened))
        .rounded(radius::SMALL)
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |s| kuvo_ui::button::line_focus(s, accent, wash))
        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(press)
}

/// What the agent thought, as it's opened.
fn thought_text(key: &str, text: &str, at: u32, sel: &dyn Fn(&[u32]) -> Selectable, cx: &App) -> AnyElement {
    div()
        .text_ui(TypeSize::Small)
        .text_color(cx.theme().colors.text_muted)
        .child(SelectableText::new(SharedString::from(format!("thought-{key}")), text.trim().to_owned()).selectable(Some(sel(&[at]).unit(&[0]))))
        .into_any_element()
}

/// Whether all of a turn is thinking: its line says "Thought" and opens to it at once.
fn only_thought(did: &[Did], whole: bool) -> bool {
    whole && !did.iter().any(Did::is_step)
}

/// What a turn did, opened right above its line: its latest steps, one a row, with the way to the
/// earlier ones on top and, before each run of them, one quiet line of what the agent wrote there.
#[allow(clippy::too_many_arguments)]
fn opened_steps(turn: &str, did: &[Did], whole: bool, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, around: &Around, sel: &dyn Fn(&[u32]) -> Selectable, looks: &Looks, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let thought = only_thought(did, whole);
    let first = if thought { 0 } else { first_shown(did, turn, open) };
    let waits_at = around.waiting.then(|| did.iter().rposition(|did| under_way(&did.step.content[did.n]))).flatten();
    let mut rows: Vec<AnyElement> = Vec::new();
    if first > 0 {
        let words = match did[..first].iter().filter(|did| did.is_step()).count() {
            1 if whole => "Show 1 earlier step".to_owned(),
            hidden if whole && hidden > 0 => format!("Show {hidden} earlier steps"),
            _ => "Show earlier steps".to_owned(),
        };
        let (toggle, fold) = (toggle.clone(), Fold::Earlier(turn.to_owned()));
        let show = Button::new(SharedString::from(format!("earlier-steps-{turn}")), words).ghost().quiet().hanging().keeps_focus().size(ButtonSize::Small).on_click(move |event, window, cx| {
            // (It goes as they show: the keyboard goes on to the step after it.)
            if event.is_keyboard() {
                window.focus_next(cx);
            }
            toggle(fold.clone(), cx);
        });
        rows.push(Reached::new(SharedString::from(format!("reach-earlier-{turn}")), div().flex().child(show).into_any_element(), looks.reach.clone()).into_any_element());
    } else if !whole {
        rows.push(match &around.start {
            Start::Loading => LoadingLabel::new(SharedString::from(format!("loading-steps-{turn}")), "Loading earlier steps…").flush().into_any_element(),
            Start::Away(words) => TextRow::wrapping(SharedString::from(format!("away-steps-{turn}")), words.clone())
                .debug_selector(format!("away-steps-{turn}"))
                .text_color(c.text_muted)
                .into_any_element(),
            Start::Failed(why, again) => {
                let again = again.clone();
                let failed = CouldntLoad::new(SharedString::from(format!("failed-steps-{turn}")), "Earlier steps couldn’t be read.").then(why.clone()).on_retry(move |_, _, cx| again(cx)).dense();
                // (Its words where the steps' are.)
                div().mx(-space::S2).child(failed).into_any_element()
            }
        });
    }
    for (at, did) in did.iter().enumerate().skip(first) {
        let key = format!("{}:{}", did.step.id, did.n);
        if thought {
            if let Content::Reasoning { text, .. } = &did.step.content[did.n] {
                rows.push(thought_text(&key, text, did.at, sel, cx));
            }
        }
        if let Some(note) = note(&did.step.content[did.n]) {
            let words = SelectableText::new(SharedString::from(format!("note-{key}")), note).selectable(Some(sel(&[did.at]).unit(&[0])));
            let selector = format!("note-{key}");
            rows.push(div().id(SharedString::from(selector.clone())).debug_selector(move || selector).role(Role::ListItem).when(!rows.is_empty(), |d| d.pt(space::S1)).text_ui(TypeSize::Small).text_color(c.text_muted).child(words).into_any_element());
            continue;
        }
        if thought { continue; }
        if let Some(said) = did.said.map(|said| markdown::plain_text(&cut(said, SAID))).filter(|said| !said.is_empty()) {
            let line = TextRow::truncated(SharedString::from(format!("said-{key}")), said.clone()).debug_selector(format!("said-{key}")).text_color(c.text_faint).into_div(cx);
            rows.push(line.when(!rows.is_empty(), |d| d.pt(space::S1)).role(Role::ListItem).aria_label(said).into_any_element());
        }
        rows.extend(content_blocks(did.step, did.n, did.at, open, toggle.clone(), waits_at == Some(at), around, sel, looks, cx));
    }
    let selector = format!("did-{turn}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector)
        .role(Role::List)
        .aria_label(if thought { "Thought" } else { "Steps" })
        .min_w_0()
        .ml(px(7.))
        .pl(space::S3)
        .border_l_1()
        .border_color(c.border)
        .flex()
        .flex_col()
        .gap(GAP)
        .children(rows)
        .into_any_element()
}

/// The steps behind a message drawn on its own (a group chat's), as a turn's open: under its words.
pub fn message_steps(key: &str, steps: &TurnSteps, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, selection: &SelectionState, cx: &App) -> AnyElement {
    let sel = |base: &[u32]| Selectable::new(selection.clone(), SharedString::from(key.to_owned()), base);
    opened_steps(key, &steps.did_from(STEPS), true, open, toggle, &Around::none(), &sel, &Looks::none(), cx)
}

/// Their selectable text, after the message's own.
pub fn message_step_units(key: &str, steps: &TurnSteps, open: &HashSet<Fold>) -> Vec<Unit> {
    did_units(key, &steps.did_from(STEPS), true, open)
}

/// How much of what the agent wrote its one quiet line is made from: more than the widest shows.
const SAID: usize = 400;

/// A turn's `line`, with what it opened right above it.
fn over_line(turn: &str, opened: Option<AnyElement>, line: AnyElement, looks: &Looks) -> AnyElement {
    let line = Reached::new(SharedString::from(format!("reach-line-{turn}")), line, looks.reach.clone()).into_any_element();
    match opened {
        Some(opened) => div().w_full().min_w_0().flex().flex_col().gap(GAP).child(opened).child(line).into_any_element(),
        None => line,
    }
}

/// Whether a tool step is under way, and whether it failed, as the engine says.
fn call_status(state: &Value) -> (bool, bool) {
    let status = state.get("status").and_then(Value::as_str).unwrap_or("");
    (matches!(status, "running" | "streaming" | "pending"), status == "failed" || status == "error")
}

/// The step of a group the conversation waits on you for, while it does: its last one under way.
fn last_running_tool(items: &[(Rc<Step>, usize)]) -> Option<usize> {
    items.iter().rposition(|(step, n)| matches!(&step.content[*n], Content::Tool { state, .. } if call_status(state).0))
}

/// What the agent did between its words, in the chat: only what's for you. What it showed or made, a
/// service to sign in to again and, until the turn's steps are `opened` above its line, the step it
/// waits on you for and the failed one its turn ended on (`ended_on`). None where there's none of it.
#[allow(clippy::too_many_arguments)]
fn steps(items: &[(Rc<Step>, usize)], opened: bool, ended_on: Option<usize>, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, around: &Around, sel: &dyn Fn(&[u32]) -> Selectable, looks: &Looks, cx: &App) -> Option<AnyElement> {
    let waits_at = around.waiting.then(|| last_running_tool(items)).flatten();
    let mut files: Vec<crate::shown_files::ViewModel> = Vec::new();
    let mut did: Vec<AnyElement> = Vec::new();
    // (Each service once: under the step shown, where it's that one's.)
    let mut signed: HashSet<&String> = ended_on
        .and_then(|at| match &items[at].0.content[items[at].1] {
            Content::Tool { integration, .. } => integration.as_ref(),
            _ => None,
        })
        .into_iter()
        .collect();
    for (at, (step, n)) in items.iter().enumerate() {
        if let Some(file) = rendered_shown_file(step, *n, looks) {
            files.push(file.clone());
            continue;
        }
        if !opened && (waits_at == Some(at) || ended_on == Some(at)) {
            did.extend(content_blocks(step, *n, at as u32, open, toggle.clone(), waits_at == Some(at), around, sel, looks, cx));
        }
        let content = &step.content[*n];
        if step_failed(content) && matches!(content, Content::Tool { integration: Some(id), .. } if ended_on == Some(at) || signed.insert(id)) {
            did.extend(sign_in_line(content, &format!("{}:{n}", step.id), around, cx));
        }
        did.extend(made_pictures(step, *n, looks, cx));
    }
    if did.is_empty() && files.is_empty() {
        return None;
    }
    let did = (!did.is_empty()).then(|| div().w_full().min_w_0().flex().flex_col().gap(GAP).children(did));
    let files = (!files.is_empty()).then(|| crate::shown_files::render_group(&files, &looks.file_actions, cx));
    Some(div().w_full().min_w_0().flex().flex_col().gap(GAP).children(did).children(files).into_any_element())
}

/// The one line under a finished turn: how many steps it took, which it opens above itself, and
/// the files it changed, opening its changes.
fn turn_count(count: &TurnCount, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + 'static, looks: &Looks, cx: &App) -> AnyElement {
    let steps = steps_button(count, open.contains(&Fold::Turn(count.turn.clone())), toggle).saying(count.words());
    div().h(working_line_height()).w_full().min_w_0().flex().items_center().gap(space::S3).child(steps).children(changed_line(count, TypeSize::Small, looks, cx)).into_any_element()
}

/// Opens what a turn did, or closes it.
fn steps_button(count: &TurnCount, opened: bool, toggle: impl Fn(Fold, &mut App) + 'static) -> StepCount {
    let fold = Fold::Turn(count.turn.clone());
    let steps = StepCount::new(SharedString::from(format!("steps-{}", count.turn)), None, opened).on_click(move |_, _, cx| toggle(fold.clone(), cx));
    if count.steps == Some(0) { steps.saying(count.words()) } else { steps }
}

/// The files a turn changed, opening its changes; none where it changed none.
fn changed_line(count: &TurnCount, size: TypeSize, looks: &Looks, cx: &App) -> Option<AnyElement> {
    let c = &cx.theme().colors;
    (!count.changed.is_empty()).then(|| {
        let what = match count.changed.as_slice() {
            [(file, ..)] => file.rsplit(['/', '\\']).next().unwrap_or(file).to_owned(),
            files => format!("{} files", files.len()),
        };
        let (added, removed) = count.changed.iter().fold((0, 0), |(a, r), (_, added, removed)| (a + added, r + removed));
        let selector = format!("changed-{}", count.turn);
        let said = format!("Changed {what}, {added} added, {removed} removed");
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .min_w_0()
            .mx(-space::S1)
            .px(space::S1)
            .flex()
            .items_center()
            .gap(space::S1)
            .text_ui(size)
            .text_color(c.text_faint)
            .child(div().flex_none().child("Changed"))
            .child(div().min_w_0().truncate().text_color(c.text_muted).child(what))
            .child(counts(added, removed, cx))
            .when_some(looks.file_actions.show_changes.clone(), |d, show| presses(d, said.into(), None, move |_, window, cx| show(window, cx), cx).hover(|s| s.opacity(0.8)))
            .into_any_element()
    })
}

fn sign_in_line(content: &Content, key: &str, around: &Around, cx: &App) -> Option<AnyElement> {
    let Content::Tool { integration: Some(id), .. } = content else { return None };
    let line = around.sign_ins.as_ref()?(id, key, cx)?;
    Some(div().ml(UNDER).min_w_0().child(line).into_any_element())
}

/// What a message line in a conversation is: a message from or to another session, bot or group
/// chat, one of its sessions' news (or a group chat's new lines), or a wake-up (or watch) of its
/// own. Each has its own mark and words on its line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mail,
    Sent,
    Started,
    Answered,
    News,
    Wake,
}

/// A message between conversations (or a wake-up, or a session's news): what it is, who it's from
/// or to (a wake-up: "Woke up", as the phone says it), what happened ("finished", "asks"), what it
/// said, the line it shows collapsed where it isn't its first (a wake-up's summary), what its ›
/// opens (none where nothing can be), whether a send is still running, and any failure reason.
#[derive(Clone, Debug, PartialEq)]
pub struct Letter {
    pub kind: Kind,
    pub from: String,
    pub status: Option<String>,
    pub said: String,
    pub preview: Option<String>,
    pub target: Option<Opens>,
    pub busy: bool,
    pub error: Option<String>,
    /// A message sent whose delivery its box couldn't confirm, in its box's words ("Its delivery
    /// couldn't be confirmed."): a quiet line under it, once it's shown whole.
    pub note: Option<String>,
}

/// What a message line's › opens: the conversation it came from or went to, or a group chat.
#[derive(Clone, Debug, PartialEq)]
pub enum Opens {
    Session(String),
    Group(String),
    GroupChat(kuvo_box::group_chats::Reference),
}

impl Letter {
    /// Whether it's shown whole: each is collapsed to its line and a preview until it's opened (a
    /// question still waiting on it is opened for it, `ConversationView::keep_asks_open`).
    fn opens(&self, open: &HashSet<Fold>, message: &str, n: usize) -> bool {
        self.folds() && open.contains(&Fold::Card(message.to_owned(), n))
    }

    /// Whether it has text to open to.
    fn folds(&self) -> bool {
        !self.said.trim().is_empty()
    }

    /// The line it shows collapsed: its own (a wake-up's summary), or its first as it reads, without
    /// the marks that shape it whole.
    fn folded_line(&self) -> String {
        if let Some(preview) = &self.preview {
            return preview.trim().to_owned();
        }
        self.said.trim().lines().find(|line| !line.trim().is_empty()).unwrap_or("").trim().trim_start_matches(['#', '>', '-', '*', ' ']).replace("**", "").replace('`', "")
    }

    /// The words on its line, apart where the other party's name stands out: what it did, for its
    /// own ("Sent to", "Release helper"); the direction, for what came in ("From Release helper"); a
    /// session's news as what happened to it (“Profile form fix” finished), its question as waiting
    /// only while it does (`waits`); "Woke up".
    fn line(&self, waits: bool) -> (String, Option<String>) {
        if waits {
            return (format!("{} · {}", Dot::NeedsYou.words(), self.from), None);
        }
        // (Not that it did, while it's on its way, or where that isn't certain.)
        let unsure = self.error.is_some() || self.note.is_some();
        let did = match self.kind {
            Kind::Sent if unsure => "To",
            Kind::Sent if self.busy => "Sending to",
            Kind::Sent => "Sent to",
            Kind::Started if unsure => "To",
            Kind::Started if self.busy => "Starting",
            Kind::Started => "Started",
            Kind::Answered if unsure => "To",
            Kind::Answered if self.busy => "Answering",
            Kind::Answered => "Answered",
            Kind::Wake => return (self.from.clone(), None),
            Kind::Mail | Kind::News => {
                return (match self.status.as_deref().filter(|_| self.kind == Kind::News) {
                    Some("asks") => format!("“{}” asked", self.from),
                    Some("Answered") => format!("Answered · {}", self.from),
                    Some(status) => format!("“{}” {status}", self.from),
                    None => format!("From {}", self.from),
                }, None);
            }
        };
        (did.to_owned(), Some(self.from.clone()))
    }

    /// The words that say it started a bot's turn: a wake-up's own, else its line's.
    fn started(&self, waits: bool) -> (String, Option<String>) {
        match (self.kind, self.folded_line()) {
            (Kind::Wake, summary) if !waits && !summary.is_empty() => (summary, None),
            _ => self.line(waits),
        }
    }

    /// Its mark, and the colour it's drawn in: a quiet speech mark for what came in, a send mark
    /// for what went out, an alarm clock for a wake-up, and for a session's news what happened
    /// (finished, asked, stopped). A question that still waits has the amber dot instead.
    fn mark(&self, c: &kuvo_ui::theme::Colors) -> (IconName, gpui::Hsla) {
        match (self.kind, self.status.as_deref()) {
            (Kind::Sent | Kind::Answered, _) => (IconName::Send, c.text_faint),
            (Kind::Started, _) => (IconName::Plus, c.text_faint),
            (Kind::Mail, _) | (Kind::News, None) => (IconName::Message, c.text_faint),
            (Kind::Wake, _) => (IconName::Alarm, c.text_faint),
            (Kind::News, Some("finished" | "has its result")) => (IconName::Check, c.success),
            (Kind::News, Some("asks")) => (IconName::Question, c.text_faint),
            (Kind::News, Some("stopped" | "not summarized")) => (IconName::Warning, c.warning),
            (Kind::News, Some("stopped by you")) => (IconName::Close, c.text_faint),
            (Kind::News, Some(_)) => (IconName::Message, c.text_faint),
        }
    }
}

/// The letters a message of another agent's, or the box's note of its sessions' news (or a group
/// chat's new lines), is: one for each session it tells of, or the one from the agent that wrote it.
pub fn letters(user: &kuvo_box::messages::UserMessage) -> Vec<Letter> {
    // Its sessions' news its box couldn't read: whole, from them, rather than lost.
    if let Some(text) = user.unread_news() {
        return vec![Letter { kind: Kind::News, from: "Its sessions".into(), status: None, said: text, preview: None, target: None, busy: false, error: None, note: None }];
    }
    // The result of a group chat it's told to tell you.
    if let Some(chat) = user.group_result() {
        return vec![Letter { kind: Kind::News, from: chat.name, status: Some("has its result".into()), said: String::new(), preview: None, target: Some(Opens::GroupChat(chat.group_chat)), busy: false, error: None, note: None }];
    }
    // A wake-up of its own: its summary, opening to its note.
    if let Some(wake) = user.wake() {
        return vec![Letter { kind: Kind::Wake, from: "Woke up".into(), status: None, said: wake.note, preview: Some(wake.summary), target: None, busy: false, error: None, note: None }];
    }
    let news: Vec<News> = user.news();
    if !news.is_empty() {
        return news
            .into_iter()
            .map(|news| {
                // (A group chat's lines open the chat, by the id its box names; a session's news, it.)
                let target = news.group.filter(|group| !group.is_empty()).map(Opens::Group).or_else(|| Some(news.session).filter(|session| session.starts_with("ses")).map(Opens::Session));
                Letter { kind: Kind::News, from: news.title, status: news.status, said: news.said, preview: None, target, busy: false, error: None, note: None }
            })
            .collect();
    }
    let parts = user.parts();
    let Some(mail) = parts.mail else {
        // Of a kind this app doesn't know: a line like the others, never a message of yours.
        if !user.is_passed_on() { return Vec::new() }
        return vec![Letter { kind: Kind::Mail, from: "Kuvo".into(), status: None, said: parts.words.trim().to_owned(), preview: None, target: None, busy: false, error: None, note: None }];
    };
    let from = crate::tool_step::clean_person(&mail.name).unwrap_or_else(|| "Another agent".to_owned());
    let target = Some(mail.session).filter(|session| session != "unknown" && !session.is_empty()).map(Opens::Session);
    vec![Letter { kind: Kind::Mail, from, status: None, said: parts.words.trim().to_owned(), preview: None, target, busy: false, error: None, note: None }]
}

/// The letters for words this agent sent elsewhere: "Sent to <name>" with the sent text (and any
/// error if it failed), followed by "From <name>" if a `send_message` waited and got a reply back;
/// or a session it started, "Started <its title>" with its task; or a session whose question it
/// answered, "Answered <its title>" with its answer.
pub fn sent_letters(step: &Step, part: usize) -> Vec<Letter> {
    let Some(content @ Content::Tool { state, started, answered, .. }) = step.content.get(part) else {
        return Vec::new();
    };
    let sent = match (started, answered) {
        (Some(started), _) => crate::tool_step::started_session(started, state),
        (None, Some(answered)) => crate::tool_step::answered_session(answered, state),
        (None, None) => crate::tool_step::sent_message(state, crate::tool_step::Told::of(content)),
    };
    let kind = if started.is_some() { Kind::Started } else if answered.is_some() { Kind::Answered } else { Kind::Sent };
    let mut cards = vec![Letter {
        kind,
        from: sent.to,
        status: None,
        said: sent.text,
        preview: None,
        target: sent.session.clone().map(Opens::Session),
        busy: sent.busy,
        error: sent.error,
        note: sent.note,
    }];
    if let Some((reply_from, reply_text)) = sent.reply {
        cards.push(Letter {
            kind: Kind::Mail,
            from: reply_from,
            status: None,
            said: reply_text,
            preview: None,
            target: sent.session.map(Opens::Session),
            busy: false,
            error: None,
            note: None,
        });
    }
    cards
}

/// The questions that wait on this conversation now, among `rows`: for each session in `asking`,
/// the news of it in the message its box names (session → message id). Only what the box names:
/// none is guessed.
pub fn waiting_asks(rows: &[Entry], asking: &HashMap<String, String>) -> HashSet<Fold> {
    let mut waiting = HashSet::new();
    if asking.is_empty() {
        return waiting;
    }
    for row in rows {
        let Entry::Message(message) = row else { continue };
        let Message::User(user) = &**message else { continue };
        for (session, id) in asking {
            if *id != user.id {
                continue;
            }
            let news = user.news();
            // (Its last question of that session in the message, which can hold several of its
            // lines; else its last news of it; a message of one piece of news is that one.)
            let of_it = |news: &&News| news.session == *session;
            let n = news.iter().rposition(|news| of_it(&news) && news.status.as_deref() == Some("asks"))
                .or_else(|| news.iter().rposition(|news| of_it(&news)))
                .or_else(|| (news.len() == 1).then_some(0));
            if let Some(n) = n {
                waiting.insert(Fold::Card(user.id.clone(), n));
            }
        }
    }
    waiting
}

/// How far a message's text (and its preview) is set in: to where its line's words start, past its
/// mark (12) and the gap after it (6). Opened, the quiet rule stands in that room.
const SET_IN: gpui::Pixels = px(18.);

/// Messages to or from another session, bot or group chat, a lead's sessions' news, and wake-ups,
/// each without a box: one faint line naming the direction and the party, its time and › (opening
/// that conversation or chat), then, collapsed, one muted line of its text, or, opened, all of it
/// set in by a quiet rule. A click on its line (or its preview) opens or collapses it.
#[allow(clippy::too_many_arguments)]
fn from_agents(message: &str, letters: &[Letter], at: f64, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, around: &Around, sel: &dyn Fn(&[u32]) -> Selectable, looks: &Looks, cx: &App) -> AnyElement {
    from_agents_with(message, letters, None, false, at, open, toggle, around, sel, looks, cx)
}

/// [`from_agents`], the first opened one's text drawn as `body` rather than from what it said.
/// `starts`: they're over a bot's message, saying what started it, each in one line.
#[allow(clippy::too_many_arguments)]
fn from_agents_with(message: &str, letters: &[Letter], body: Option<AnyElement>, starts: bool, at: f64, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, around: &Around, sel: &dyn Fn(&[u32]) -> Selectable, looks: &Looks, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let mut body = body;
    let rows = letters.iter().enumerate().map(|(n, letter)| {
        let id = format!("letter-{message}-{n}");
        let whole = letter.opens(open, message, n);
        let waits = around.asks.contains(&Fold::Card(message.to_owned(), n));
        let (mark, tint) = letter.mark(c);
        let leading: AnyElement = if letter.busy {
            spinner(SharedString::from(format!("{id}-spin")), IconSize::XSmall, c.text_faint).into_any_element()
        } else if waits {
            div().flex().justify_center().w(IconSize::XSmall.pixels()).child(Dot::NeedsYou.row(cx)).into_any_element()
        } else {
            // (Not delivered too: what its box says of that, under it, has the one red icon.)
            Icon::new(mark).size(IconSize::XSmall).color(tint).into_any_element()
        };
        // ›: the session, the bot or the group chat, on its own (the rest of the line opens the text).
        let opens_party = letter.target.clone().filter(|_| around.parties).map(|target| {
            let (open_session, open_group, open_group_chat) = (around.open_session.clone(), around.open_group.clone(), around.open_group_chat.clone());
            let selector = format!("open-{message}-{n}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex()
                .flex_none()
                .items_center()
                .px(space::S0_5)
                .py(space::S0_5)
                .rounded(radius::NAV)
                .cursor_pointer()
                .hover(|s| s.bg(c.hover))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    match &target {
                        Opens::Session(session) => open_session(session, window, cx),
                        Opens::Group(group) => open_group(group, window, cx),
                        Opens::GroupChat(chat) => open_group_chat(chat, window, cx),
                    }
                })
                .tooltip(|_, cx| kuvo_ui::menu::Tooltip::new("Open").build(cx))
                .child(kuvo_ui::OpensMark::new().small())
        });
        let group = SharedString::from(format!("{id}-head"));
        let said = match if starts { letter.started(waits) } else { letter.line(waits) } {
            (did, None) => gpui::StyledText::new(did),
            (did, Some(party)) => {
                let start = did.len() + 1;
                let names = start..start + party.len();
                gpui::StyledText::new(format!("{did} {party}")).with_highlights([(names, gpui::HighlightStyle { font_weight: Some(gpui::FontWeight::MEDIUM), color: Some(c.text_muted), ..Default::default() })])
            }
        };
        let line = div()
            .flex()
            .items_center()
            .gap(space::S1_5)
            .min_w_0()
            .text_ui(TypeSize::Caption)
            .text_color(c.text_faint)
            .when(letter.folds(), |d| d.group_hover(group.clone(), |s| s.text_color(c.text_muted)))
            .child(div().flex().flex_none().items_center().child(leading))
            .child(div().min_w_0()
                .when(!(whole && letter.status.as_deref() == Some("Answered")), |line| line.truncate())
                .child(said))
            .child(div().flex_none().child("·"))
            .child(div().flex_none().child(time::when(at, around.now)))
            .children(opens_party);
        let preview = (letter.folds() && !whole && !starts).then(|| {
            let selector = format!("{id}-preview");
            div().debug_selector(move || selector).min_w_0().pl(SET_IN).truncate().text_color(c.text_muted).child(letter.folded_line())
        });
        let head = {
            let selector = format!("{id}-line");
            let (toggle, fold) = (toggle.clone(), Fold::Card(message.to_owned(), n));
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .group(group)
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(space::S1)
                .child(div().flex().min_w_0().when(starts, |d| d.h(TextRole::Reading.line_height()).items_center()).child(line))
                .children(preview)
                .when(letter.folds(), |d| match starts {
                    true => presses(d, letter.started(waits).0.into(), Some(whole), move |_, _, cx| toggle(fold.clone(), cx), cx),
                    false => d.cursor_pointer().on_click(move |_, _, cx| toggle(fold.clone(), cx)),
                })
        };
        let said = whole.then(|| {
            let selector = format!("{id}-said");
            let words = body.take().filter(|_| n == 0).unwrap_or_else(|| with_items(Markdown::from_blocks(SharedString::from(format!("{id}-said")), parsed(looks.items.as_deref(), &letter.said)).selectable(sel(&[n as u32])), looks).into_any_element());
            div().debug_selector(move || selector).min_w_0().border_l_2().border_color(c.border).pl(SET_IN - px(2.)).child(words)
        });
        // (Its box's words alone say it: "It wasn't delivered.")
        let error = letter.error.clone().map(|error| div().min_w_0().pl(SET_IN).child(Notice::inline(SharedString::from(format!("{id}-error")), Tone::Error, error).selectable(sel(&[n as u32, NOTICE]))));
        // (Where it was sent, how it went as its box says it: one quiet line, only shown whole.)
        let note = letter.note.clone().filter(|_| whole).map(|note| {
            let selector = format!("{id}-note");
            div().debug_selector(move || selector).min_w_0().pl(SET_IN).text_ui(TypeSize::Caption).text_color(c.text_faint).child(note)
        });
        let selector = id.clone();
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector)
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(space::S1_5)
            .child(head)
            .children(said)
            .children(note)
            .children(error)
    });
    div().w_full().min_w_0().flex().flex_col().gap(space::S3).children(rows).into_any_element()
}

/// "+12 −3", beside a step that changed files.
fn counts(added: usize, removed: usize, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div()
        .flex()
        .flex_none()
        .gap(space::S1)
        .text_ui(TypeSize::Caption)
        .child(div().text_color(c.diff_added).child(format!("+{added}")))
        .child(div().text_color(c.diff_removed).child(format!("−{removed}")))
        .into_any_element()
}

/// What a tool step shows when it's opened.
#[derive(Clone, Debug, PartialEq)]
pub enum Details {
    /// What it printed or found: a command's output (with the command), a search's results.
    Output { command: Option<String>, text: String },
    /// The files it changed, each as a diff.
    Changes(Vec<Changed>),
    /// Human-only content for a Kuvo or MCP tool call (message text, Work Queue note,
    /// wake-up note, or an unknown tool's main text argument and main text result).
    Note { primary: String, secondary: Option<String> },
}

/// One file a step changed, as the engine says it (`metadata.files`).
#[derive(Clone, Debug, PartialEq)]
pub struct Changed {
    pub file: String,
    /// Added or deleted (a modified file says nothing).
    pub status: Option<String>,
    pub added: usize,
    pub removed: usize,
    /// Its unified patch, read into lines only once it's shown.
    pub patch: Rc<str>,
}

impl Details {
    /// Lines added and removed, for a step that changed files.
    pub fn counts(&self) -> Option<(usize, usize)> {
        match self {
            Details::Changes(files) => Some(files.iter().fold((0, 0), |(a, r), file| (a + file.added, r + file.removed))),
            Details::Output { .. } | Details::Note { .. } => None,
        }
    }
}

/// What a step printed, as the engine keeps it: its text blocks (`state.content`), one after another.
fn printed(state: &Value) -> String {
    crate::tool_step::printed(state)
}

/// Why a step failed, in plain words without a repeated "Error:" prefix.
fn tool_error(state: &Value) -> Option<String> {
    crate::tool_step::tool_error(state)
}

/// What a tool step shows when it's opened (none: it has nothing to show, and doesn't open): the
/// files it changed, as diffs; a command's output; a search's results; or a Kuvo/MCP tool's human
/// note. A file read, or a step that's still running, shows nothing more.
pub fn details(name: &str, state: &Value) -> Option<Details> {
    let status = state.get("status").and_then(Value::as_str).unwrap_or("");
    if matches!(status, "running" | "streaming" | "pending") {
        // (A command shows what it's printed so far.)
        return live_output(name, state).map(|text| Details::Output {
            command: state.pointer("/input/command").and_then(Value::as_str).map(|command| command.trim().to_owned()),
            text: text.to_owned(),
        });
    }
    let files = state.pointer("/metadata/files").and_then(Value::as_array).cloned().unwrap_or_default();
    let changed: Vec<Changed> = files
        .iter()
        .filter_map(|file| {
            let patch = file.get("patch").and_then(Value::as_str)?;
            Some(Changed {
                file: file.get("file").and_then(Value::as_str).unwrap_or("").to_owned(),
                status: file.get("status").and_then(Value::as_str).filter(|status| *status != "modified").map(str::to_owned),
                added: file.get("additions").and_then(Value::as_u64).unwrap_or(0) as usize,
                removed: file.get("deletions").and_then(Value::as_u64).unwrap_or(0) as usize,
                patch: patch.into(),
            })
        })
        .filter(|file| file.patch.lines().any(|line| line.starts_with("@@")))
        .collect();
    if !changed.is_empty() {
        return Some(Details::Changes(changed));
    }
    let text = printed(state);
    let command = state.pointer("/input/command").and_then(Value::as_str).map(|command| command.trim().to_owned());
    match name {
        // A command shows what it printed, or that it printed nothing.
        "shell" if status == "completed" || !text.trim().is_empty() => Some(Details::Output { command, text }),
        "grep" | "glob" | "list" | "ls" | "websearch" if !text.trim().is_empty() => Some(Details::Output { command: None, text }),
        _ => crate::tool_step::note(name, state).map(|note| Details::Note {
            primary: note.primary,
            secondary: note.secondary,
        }),
    }
}

/// An opened step's output, changes, or human note.
#[allow(clippy::too_many_arguments)]
fn details_view(key: &str, step: &Step, n: usize, at: u32, shown: Details, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, sel: &dyn Fn(&[u32]) -> Selectable, cx: &App) -> AnyElement {
    let whole = |part: usize| Fold::Whole(step.id.clone(), n, part);
    match shown {
        Details::Output { command, text } => {
            let fold = whole(0);
            let mut well = OutputWell::new(SharedString::from(format!("output-{key}")), text).shape(well_shape(&step.content[n])).whole(open.contains(&fold)).on_toggle(move |_, cx| toggle(fold.clone(), cx)).selectable(sel(&[at]));
            if let Some(command) = command {
                well = well.command(command);
            }
            well.into_any_element()
        }
        Details::Changes(files) => {
            // The step names one file already; several get a title each, and so does one that was
            // added or deleted, which only its title says.
            let titled = files.len() > 1 || files.iter().any(|file| file.status.is_some());
            let views = files.into_iter().enumerate().map(|(part, file)| {
                let fold = whole(part);
                let toggle = toggle.clone();
                let mut view = DiffView::new(SharedString::from(format!("diff-{key}-{part}")), Rc::new(parse_patch(&file.patch)))
                    .whole(open.contains(&fold))
                    .on_toggle(move |_, cx| toggle(fold.clone(), cx))
                    .selectable(sel(&[at, part as u32]));
                if titled {
                    let title = match file.status.as_deref() {
                        Some("added") => format!("{} (new)", short_path(&file.file)),
                        Some("deleted") => format!("{} (deleted)", short_path(&file.file)),
                        _ => short_path(&file.file),
                    };
                    view = view.title(title).counts(file.added, file.removed);
                }
                view.into_any_element()
            });
            div().flex().flex_col().gap(space::S2).children(views).into_any_element()
        }
        Details::Note { primary, secondary } => {
            let c = &cx.theme().colors;
            div()
                .flex()
                .flex_col()
                .gap(space::S1_5)
                .child(
                    div()
                        .text_ui(TypeSize::Small)
                        .text_color(c.text)
                        .child(SelectableText::new(SharedString::from(format!("note-{key}-0")), primary).selectable(Some(sel(&[at]).unit(&[0])))),
                )
                .children(secondary.map(|secondary| {
                    div()
                        .text_ui(TypeSize::Small)
                        .text_color(c.text_muted)
                        .child(SelectableText::new(SharedString::from(format!("note-{key}-1")), secondary).selectable(Some(sel(&[at]).unit(&[1]))))
                }))
                .into_any_element()
        }
    }
}

/// The file a step read or changed, by its full path, as the engine's call names it.
fn step_file(name: &str, state: &Value) -> Option<String> {
    if !matches!(name, "read" | "edit" | "multiedit" | "patch" | "apply_patch" | "write") {
        return None;
    }
    let input = state.get("input")?;
    input.get("filePath").or_else(|| input.get("path")).and_then(Value::as_str).filter(|path| path.starts_with('/')).map(str::to_owned)
}

/// A file's name in a step, opening it in its own tab in the side panel.
fn file_link(id: SharedString, name: SharedString, path: String, open: std::rc::Rc<dyn Fn(&str, &mut Window, &mut App)>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let (faint, text, accent, wash) = (c.text_faint, c.text, c.accent, c.hover);
    let selector = id.to_string();
    div()
        .id(id)
        .debug_selector(move || selector)
        .min_w_0()
        .mx(-space::S1)
        .px(space::S1)
        .truncate()
        .text_ui(TypeSize::Small)
        .text_color(faint)
        .rounded(radius::SMALL)
        .cursor_pointer()
        .role(Role::Link)
        .aria_label(name.clone())
        .tab_index(0)
        .hover(move |s| s.text_color(text).underline())
        .focus_visible(move |s| kuvo_ui::button::line_focus(s, accent, wash))
        .on_mouse_down(gpui::MouseButton::Left, |_, window, _| window.prevent_default())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            open(&path, window, cx);
        })
        .child(name)
        .into_any_element()
}

/// A tool step or thinking, as one quiet line: its icon (or a spinner while it runs), what it did,
/// and what it did it to.
#[allow(clippy::too_many_arguments)]
fn step_row(id: SharedString, icon: IconName, label: SharedString, target: Option<SharedString>, target_mono: bool, busy: bool, failed: bool, cx: &App) -> TextRow {
    let c = &cx.theme().colors;
    let leading: AnyElement = if busy {
        spinner(SharedString::from(format!("{id}-spin")), IconSize::Nav, c.text_muted).into_any_element()
    } else if failed {
        Icon::new(IconName::Warning).size(IconSize::XSmall).color(c.warning).into_any_element()
    } else {
        Icon::new(icon).size(IconSize::Nav).color(c.text_faint).into_any_element()
    };
    let selector = id.to_string();
    let mut row = TextRow::truncated(id, label)
        .hug()
        .debug_selector(selector)
        .gap(space::S1_5)
        .text_size(TypeSize::Small)
        .text_color(c.text_muted)
        .leading_slot(px(16.), leading);
    if let Some(target) = target {
        row = row.secondary(target, target_mono, Some(c.text_faint));
    }
    row
}

/// What a tool step did, in words: its icon, what it did (or does, while it runs), and to what.
pub fn tool_label(name: &str, state: &Value, busy: bool) -> (IconName, SharedString, Option<SharedString>) {
    let input = state.get("input").cloned().unwrap_or(Value::Null);
    // (An empty one is none: a step names nothing rather than “”.)
    let text = |field: &str| input.get(field).and_then(Value::as_str).filter(|text| !text.trim().is_empty()).map(str::to_owned);
    let file = || text("filePath").or_else(|| text("path")).map(|path| short_path(&path));
    let (icon, done, doing, target) = match name {
        "shell" => (IconName::Terminal, "Ran", "Running", text("command").map(|command| first_line(&command))),
        "read" => (IconName::File, "Read", "Reading", file()),
        "edit" | "multiedit" | "patch" | "apply_patch" => (IconName::Compose, "Edited", "Editing", file()),
        "write" => (IconName::Compose, "Wrote", "Writing", file()),
        "grep" => (IconName::Search, "Searched for", "Searching for", text("pattern")),
        "glob" | "list" | "ls" => (IconName::Folder, "Listed", "Listing", text("pattern").or_else(|| text("path"))),
        "webfetch" => (IconName::Globe, "Read", "Reading", text("url")),
        // (Its query can come only as it ends, as Codex's does: until then, just "Searching the web".)
        "websearch" => match text("query") {
            Some(query) => (IconName::Globe, "Searched the web for", "Searching the web for", Some(query)),
            None => (IconName::Globe, "Searched the web", "Searching the web", None),
        },
        "task" | "subagent" => (IconName::Bot, "Asked a subagent", "Asking a subagent", text("description")),
        "execute" => (IconName::Terminal, "Ran code", "Running code", None),
        "skill" => (IconName::Sparkle, "Used the skill", "Using the skill", text("name")),
        "question" => (IconName::Question, "Asked you", "Asking you", None),
        "codesearch" => (IconName::Search, "Searched code for", "Searching code for", text("query")),
        "lsp" => (IconName::Search, "Looked up code", "Looking up code", file()),
        "batch" => (IconName::Sliders, "Ran steps together", "Running steps together", None),
        "plan_enter" => (IconName::List, "Started planning", "Starting to plan", None),
        "plan_exit" => (IconName::List, "Finished planning", "Finishing planning", None),
        "context" => (IconName::File, "Read its context", "Reading its context", None),
        "invalid" => (IconName::Warning, "Tried a tool it doesn’t have", "Trying a tool it doesn’t have", None),
        "todowrite" | "todoread" => (IconName::List, "Updated its plan", "Updating its plan", None),
        // (Named by its box, as `call_label` says; never by its id, which reads as code.)
        _ => (IconName::Sliders, "Used a tool", "Using a tool", None),
    };
    (icon, if busy { doing } else { done }.into(), target.map(SharedString::from))
}

/// Full closed-row presentation for any tool step, with what its box says of it (`told`), and
/// wake-up times as they read at `now_ms`.
fn call_presentation(name: &str, title: Option<&str>, doing: Option<&str>, state: &Value, busy: bool, told: crate::tool_step::Told, now_ms: f64) -> crate::tool_step::Presentation {
    if kuvo_box::own_tools::is(name, "show_file") {
        let path = state.pointer("/input/path").and_then(Value::as_str);
        let icon = match path.map(kuvo_box::shown_files::guess_type) {
            Some((kuvo_box::shown_files::FileKind::Picture, _)) => IconName::Image,
            _ => IconName::File,
        };
        let target = path
            .and_then(|path| path.rsplit('/').next())
            .filter(|name| !name.is_empty())
            .map(|name| SharedString::from(name.to_owned()));
        let (_, failed) = call_status(state);
        let label = if busy {
            doing.unwrap_or("Showing a file")
        } else if failed {
            "Couldn’t show file"
        } else {
            title.unwrap_or("Showed a file")
        };
        return crate::tool_step::Presentation {
            icon,
            label: SharedString::from(label.to_owned()),
            target,
            target_mono: true,
        };
    }
    if let Some(pres) = crate::tool_step::present(name, title, doing, state, busy, told, now_ms) {
        return pres;
    }
    let (icon, label, target) = tool_label(name, state, busy);
    crate::tool_step::Presentation { icon, label, target, target_mono: true }
}

/// What a tool step did, in words, with what its box says of it: the engine's own tools by what
/// they did and to what ([`tool_label`]); Kuvo tools and MCP servers in plain human words
/// ([`crate::tool_step::present`]).
pub fn call_label(name: &str, title: Option<&str>, doing: Option<&str>, state: &Value, busy: bool) -> (IconName, SharedString, Option<SharedString>) {
    let pres = call_presentation(name, title, doing, state, busy, crate::tool_step::Told::default(), time::now_ms());
    (pres.icon, pres.label, pres.target)
}

/// A path as a row shows it: its last two parts.
fn short_path(path: &str) -> String {
    let parts: Vec<&str> = path.trim_end_matches('/').rsplit('/').take(2).collect();
    parts.into_iter().rev().collect::<Vec<_>>().join("/")
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    if text.trim().lines().count() > 1 { format!("{line} …") } else { line.to_owned() }
}

/// Why the agent stopped, in its computer's words.
fn callout(step: &Step, sel: Selectable) -> AnyElement {
    let Some(kuvo_box::messages::Stopped { title, line }) = step.stopped() else { return div().into_any_element() };
    Notice::inline(SharedString::from(format!("stopped-{}", step.id)), Tone::Error, title).detail(line).selectable(sel).into_any_element()
}

fn shell_run(run: &kuvo_box::messages::ShellRun, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, sel: &dyn Fn(&[u32]) -> Selectable, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let busy = run.status == "running";
    let failed = run.status == "failed" || run.exit.is_some_and(|exit| exit != 0);
    let exit = run.exit.filter(|exit| *exit != 0).map(|exit| format!("exit {exit}"));
    let fold = Fold::Whole(run.id.clone(), 0, 0);
    let output = run.output.as_ref().map(|output| OutputWell::new(SharedString::from(format!("shell-output-{}", run.id)), output.output.clone()).command(run.command.clone()).whole(open.contains(&fold)).on_toggle(move |_, cx| toggle(fold.clone(), cx)).selectable(sel(&[0])));
    let mut head = step_row(SharedString::from(format!("shell-{}", run.id)), IconName::Terminal, if busy { "Running".into() } else { "You ran".into() }, Some(first_line(&run.command).into()), true, busy, failed, cx);
    if let Some(exit) = exit {
        head = head.trailing(div().text_ui(TypeSize::Caption).text_color(c.danger).child(exit));
    }
    div().w_full().min_w_0().flex().flex_col().gap(space::S2).child(head.into_div(cx))
        .children(output)
        .when(run.output.as_ref().is_some_and(|output| output.truncated), |d| d.child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("Output cut short")))
        .into_any_element()
}

/// A turn that ended at its agent's usage limit. Keep the account with the title and
/// let the reset time or continuation wrap below. Open to the agent's own words.
#[allow(clippy::too_many_arguments)]
fn limit_row(id: &str, title: &str, account: Option<&str>, detail: Option<&str>, words: Option<&str>, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + Clone + 'static, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let fold = Fold::Group(format!("limit-{id}"));
    let opened = open.contains(&fold);
    let selector = format!("limit-{id}");
    let label = div()
        .flex()
        .items_center()
        .gap(space::S1)
        .min_w_0()
        .child(div().debug_selector(|| "limit-title".into()).flex_none().max_w_full().truncate().text_color(c.text_muted).child(title.to_owned()))
        .children(account.map(|account| {
            div().debug_selector(|| "limit-account".into()).min_w_0().truncate().child(format!("· {account}"))
        }));
    // Let the actual space between clock and disclosure decide where to break.
    // The separator sits in the gap, clipped off the left edge on a new line.
    let body = div()
        .flex()
        .flex_wrap()
        .gap_x(space::S3)
        .overflow_hidden()
        .child(label)
        .children(detail.map(|detail| {
            div()
                .debug_selector(|| "limit-detail".into())
                .relative()
                .min_w_0()
                .child(div().absolute().left(-space::S3).w(space::S3).flex().justify_center().child("·"))
                .child(detail.to_owned())
        }));
    let icon_slot = || div().flex().items_center().h(TypeSize::Small.line_height());
    let line = TextRow::wrapping(SharedString::from(selector.clone()), "")
        .debug_selector(selector)
        .text_size(TypeSize::Small)
        .text_color(c.text_faint)
        .gap(space::S1_5)
        .leading_slot(space::S4, icon_slot().child(Icon::new(IconName::Clock).size(IconSize::Nav).color(c.text_faint)))
        .body(body)
        .when(words.is_some(), |row| {
            row.trailing(icon_slot().debug_selector(|| "limit-arrow".into()).child(kuvo_ui::Disclosure::new(opened).nav()))
        })
        .into_div(cx)
        .w_auto()
        .max_w_full()
        .self_start()
        .when(words.is_some(), |line| {
            line.cursor_pointer().hover(|s| s.opacity(0.8)).on_click(move |_, _, cx| toggle(fold.clone(), cx))
        });
    div().w_full().min_w_0().flex().flex_col().gap(GAP).child(line)
        .children(opened.then(|| words.map(|words| div().ml(px(7.)).pl(space::S3).border_l_1().border_color(c.border).text_ui(TypeSize::Small).text_color(c.text_muted).child(words.to_owned()))).flatten())
        .into_any_element()
}

fn turn_end(line: &str, danger: bool, centred: bool, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let color = if danger { c.danger } else { c.text_faint };
    div().flex().when(centred, |d| d.justify_center()).when(!centred, |d| d.h(TextRole::Reading.line_height()).items_center()).text_ui(TypeSize::Caption).text_color(color).child(line.to_owned()).into_any_element()
}

/// What you answered, under what you were asked, with the way to change it.
fn your_answer(id: &str, answer: &kuvo_box::messages::YourAnswer, words: AnyElement, around: &Around, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let change = around.records.as_ref().filter(|_| answer.change.is_some()).map(|records| {
        let (change, which, selector) = (records.change.clone(), id.to_owned(), format!("answer-change-{id}"));
        div().debug_selector({ let selector = selector.clone(); move || selector }).child(
            Button::new(SharedString::from(selector), "Change")
                .ghost()
                .size(ButtonSize::Small)
                .accessible_name(format!("Change your answer to {}", answer.title))
                .on_click(move |_, window, cx| change(&which, window, cx)),
        )
    });
    let selector = format!("answer-asked-{id}");
    div().w_full().min_w_0().flex().flex_col().items_end().gap(space::S1)
        .child(div().debug_selector(move || selector).max_w(gpui::relative(0.8)).text_ui(TypeSize::Caption).text_color(c.text_faint).text_right().child(answer.title.clone()))
        .child(words)
        .children(change)
        .into_any_element()
}

/// Where something was asked that's answered further down: it shows the answer.
fn asked_line(key: &str, line: &str, answer: &str, around: &Around) -> AnyElement {
    let selector = SharedString::from(format!("asked-{key}"));
    let button = Button::new(selector.clone(), line.to_owned()).ghost().size(ButtonSize::Small).icon(IconName::Question).accessible_name(format!("{line}. Show your answer"));
    let button = match around.records.as_ref().map(|records| records.reveal.clone()) {
        Some(reveal) => { let answer = answer.to_owned(); button.on_click(move |_, _, cx| reveal(&answer, cx)) }
        None => button,
    };
    div().debug_selector(move || selector.to_string()).w_full().min_w_0().flex().child(button).into_any_element()
}

fn quiet_line(words: String, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    div().flex().justify_center().text_ui(TypeSize::Caption).text_color(c.text_faint).child(words).into_any_element()
}

/// The room the working line takes, with the gap under it.
pub(crate) fn working_room() -> gpui::Pixels {
    working_line_height() + space::S5
}

/// The one line of a run under way: what it's doing and for how long; and in a session its steps so
/// far, opening them above it. (A bot's chat isn't about its steps.)
fn working(live: &Live, open: &HashSet<Fold>, toggle: impl Fn(Fold, &mut App) + 'static, around: &Around) -> AnyElement {
    let steps = live.turn.clone().filter(|_| live.steps != Some(0) && matches!(around.worker, Worker::Agent(_))).map(|turn| {
        let fold = Fold::Turn(turn);
        StepCount::new("steps-now", live.steps, open.contains(&fold)).on_click(move |_, _, cx| toggle(fold.clone(), cx))
    });
    let (look, words) = match &around.instead {
        Some((look, title)) => (*look, LineWords::plain(title.clone())),
        None => (live.look, live.words.clone()),
    };
    WorkingLine::new("working-row", around.worker.clone(), look, words).nods(live.nods).steps(steps).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_box::Where;
    use serde_json::json;

    fn conversation(messages: Value, running: bool, earlier: Option<&str>) -> Conversation {
        let mut conversation = Conversation::new("ses_1", Where::Engine);
        let mut rows = messages.as_array().unwrap().clone();
        crate::stand_in::word_messages(&mut rows);
        conversation.working_title = Some("Working…".into());
        let mut newest_first: Vec<Message> = serde_json::from_value(Value::Array(rows)).unwrap();
        newest_first.reverse();
        conversation.catch_up(newest_first, earlier.map(str::to_owned), &[], Some(running));
        conversation
    }

    /// The line of a run under way, its last row.
    fn live(rows: &[Entry]) -> &Live {
        let Some(Entry::Working(live)) = rows.last() else { panic!("a run under way ends with its line") };
        live
    }

    fn says(rows: &[Entry]) -> &str {
        &live(rows).words.object
    }

    /// Each turn's count: its row, and how many steps it says.
    fn counted(rows: &[Entry]) -> Vec<(&str, Option<usize>)> {
        rows.iter().filter_map(|row| match row {
            Entry::Count(count) => Some((count.key.as_str(), count.steps)),
            _ => None,
        }).collect()
    }

    /// In a bot's chat, the rows with its face, those that say what started a message, and where each
    /// message's actions are.
    fn faces(rows: &[Entry], stands: &[BotRow]) -> (Vec<String>, Vec<String>, Vec<String>) {
        let keys = |of: &dyn Fn(&BotRow) -> bool| rows.iter().zip(stands).filter(|(_, row)| of(row)).map(|(entry, _)| entry.key().to_owned()).collect();
        let mut ends: Vec<usize> = stands.iter().filter_map(|row| row.end).collect();
        ends.dedup();
        (keys(&|row| row.face), keys(&|row| row.leads), ends.into_iter().map(|ix| rows[ix].key().to_owned()).collect())
    }

    // A bot's turn is one message: its face is where the first of it is to be seen, what started it
    // is over it (several at once share the face), and a turn that says nothing still has its steps.
    #[test]
    fn a_bots_turn_is_one_message() {
        let says = |id: &str, at: f64| step(id, at, json!([tool_part(&format!("t-{id}"), "shell", "completed", json!({ "command": "ls" })), { "type": "text", "text": "Done." }]));
        let idle = |id: &str, at: f64| json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "succeeded" });
        let mail = |id: &str, at: f64| json!({ "type": "user", "id": id, "time": { "created": at }, "text": "It has room.", "metadata": { "kuvo": { "person": false, "parts": { "words": "It has room.", "mail": { "name": "Mira", "session": "ses_mira" } } } } });
        let messages = json!([
            { "type": "user", "id": "m1", "time": { "created": 100 }, "text": "Build it" }, says("a", 200.), idle("i1", 250.),
            mail("l1", 300.), mail("l2", 310.), says("b", 400.), idle("i2", 450.),
            { "type": "user", "id": "m2", "time": { "created": 500 }, "text": "Tidy up" },
            step("c", 600., json!([tool_part("t-c", "shell", "completed", json!({ "command": "ls" }))])), idle("i3", 650.),
        ]);
        let (rows, _) = entries(conversation(messages.clone(), false, None));
        let stands = bot_rows(&rows, &HashSet::new(), |_| false, |_| false);
        let (faces_at, leads, ends) = faces(&rows, &stands);
        assert_eq!(faces_at, ["a#1", "l1", "count-c"]);
        assert_eq!(leads, ["l1", "l2"]);
        assert_eq!(ends, ["count-a", "count-b", "count-c"]);
        assert!(stands.iter().zip(&rows).all(|(row, entry)| row.alone == (entry.key() == "count-c")));
        assert!(rows.iter().zip(&stands).all(|(entry, row)| row.inset != matches!(entry.key(), "m1" | "m2")));

        // While the last one runs, its face is on the line that says so.
        let (rows, _) = entries(conversation(json!(messages.as_array().unwrap()[..9]), true, None));
        let (faces_at, ..) = faces(&rows, &bot_rows(&rows, &HashSet::new(), |_| false, |_| false));
        assert_eq!(faces_at, ["a#1", "l1"]);
    }

    // Lines for a bot that works don't end what it's at until it reads them, nor does a summary.
    // A turn that ends before it wrote anything has its steps in a line of their own, never over
    // the line that says what started it; and its end is hidden only where the reason is said.
    #[test]
    fn a_bots_turn_goes_on_past_what_it_has_not_read_and_ends_with_its_reason() {
        let ran = |id: &str| tool_part(&format!("t-{id}"), "shell", "completed", json!({ "command": "ls" }));
        let mail = |id: &str, at: f64| json!({ "type": "user", "id": id, "time": { "created": at }, "text": "It has room.", "metadata": { "kuvo": { "person": false, "parts": { "words": "It has room.", "mail": { "name": "Mira", "session": "ses_mira" } } } } });
        let summary = json!({ "type": "compaction", "id": "sum", "status": "completed", "time": { "created": 300 }, "summary": "So far." });
        let messages = json!([{ "type": "user", "id": "m1", "time": { "created": 100 }, "text": "Build it" },
            step("a", 200., json!([ran("a"), { "type": "text", "text": "Halfway." }])), summary, step("b", 400., json!([ran("b")]))]);
        let (mut rows, _) = entries(conversation(messages.clone(), true, None));
        let Entry::Message(letter) = &entries(conversation(json!([mail("later", 500.)]), false, None)).0[0] else { panic!("a line") };
        rows.insert(rows.len() - 1, Entry::Message(letter.clone()));
        let (faces_at, leads, ends) = faces(&rows, &bot_rows(&rows, &HashSet::new(), |_| false, |id| id == "later"));
        assert!(faces_at.is_empty() && leads.is_empty() && ends.is_empty(), "it's still at it: {faces_at:?} {leads:?} {ends:?}");
        // Over, the steps after the summary are in a line of their own, still the reply's.
        let (rows, _) = entries(conversation(messages, false, None));
        let stands = bot_rows(&rows, &HashSet::new(), |_| false, |_| false);
        let count = rows.iter().position(|row| matches!(row, Entry::Count(_))).unwrap();
        assert_eq!((faces(&rows, &stands).0, stands[count].alone, stands[count].words), (vec!["a#1".to_owned()], true, rows.iter().position(|row| row.key() == "a#1")));

        for (error, stopped, said) in [("provider.billing", None, false), ("provider", Some(json!({ "title": "Stopped", "line": "Overloaded." })), true)] {
            let mut failed = step("c", 200., json!([ran("c")]));
            failed["error"] = json!({ "type": error, "message": "No." });
            failed["finish"] = json!("error");
            failed["metadata"] = json!({ "kuvo": { "stopped": stopped } });
            let end = json!({ "type": "idle", "id": "end", "time": { "created": 300 }, "outcome": "failed", "line": "It didn’t go through.", "tone": "danger" });
            let mut conversation = Conversation::new("ses_1", Where::Engine);
            let newest_first = serde_json::from_value(json!([end, failed, mail("l1", 100.)])).unwrap();
            conversation.catch_up(newest_first, None, &[], Some(false));
            let (rows, _) = entries(conversation);
            let stands = bot_rows(&rows, &HashSet::new(), |_| false, |_| false);
            let of = |key: &str| stands[rows.iter().position(|row| row.key() == key).unwrap_or_else(|| panic!("{key} in {:?}", keys(&rows)))];
            assert_eq!((of("end").said, of("count-c").alone), (said, !said), "{error}");
            assert_eq!(faces(&rows, &stands).0, ["l1"]);
        }
    }

    // What an agent did before a message it read meanwhile is one turn, and what it does after it
    // the next: whoever wrote it, and whether or not the agent said it was done. A note nobody
    // sees splits nothing.
    #[test]
    fn a_message_read_while_the_agent_works_begins_the_next_turn() {
        let done = |id: &str, at: f64| step(id, at, json!([tool_part(&format!("t-{id}"), "shell", "completed", json!({ "command": "ls" }))]));
        let said = |metadata: Value| json!({ "type": "user", "id": "m2", "time": { "created": 400 }, "text": "And the tests?", "metadata": metadata });
        let letter = json!({ "kuvo": { "parts": { "words": "And the tests?", "mail": { "name": "Mira", "session": "ses_mira" } } } });
        for (metadata, splits) in [(json!({}), true), (letter, true), (json!({ "kuvo": { "note": true } }), false)] {
            for running in [true, false] {
                let (rows, _) = entries(conversation(json!([
                    { "type": "user", "id": "m1", "time": { "created": 100 }, "text": "Build it" },
                    done("a", 200.0), done("b", 300.0), said(metadata.clone()), done("c", 500.0),
                ]), running, None));
                let wanted: Vec<(&str, Option<usize>)> = match (splits, running) {
                    (true, true) => vec![("count-a", Some(2))],
                    (true, false) => vec![("count-a", Some(2)), ("count-c", Some(1))],
                    (false, true) => vec![],
                    (false, false) => vec![("count-a", Some(3))],
                };
                assert_eq!(counted(&rows), wanted, "{metadata} {running}");
            }
        }
    }

    #[test]
    fn compactions_stay_in_the_conversation_for_every_status() {
        for status in ["running", "completed", "failed"] {
            let (rows, _) = entries(conversation(json!([
                { "type": "compaction", "id": "summary", "time": { "created": 1000 }, "status": status, "reason": "manual" }
            ]), false, None));
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].key(), "summary");
        }
    }

    #[test]
    fn active_compaction_since_last_idle_marks_working_as_summarizing() {
        let (rows, _) = entries(conversation(json!([
            { "type": "user", "id": "u1", "time": { "created": 100 }, "text": "Hi" },
            { "type": "idle", "id": "i1", "time": { "created": 200 }, "outcome": "succeeded" },
            step("a", 250.0, json!([tool_part("t1", "shell", "running", json!({ "command": "ls" }))])),
            { "type": "compaction", "id": "c1", "time": { "created": 300 }, "status": "running", "workingTitle": "Summarizing the conversation…", "reason": "manual" }
        ]), true, None));
        assert_eq!(keys(&rows), ["u1", "a", "working"]);
        assert_eq!(says(&rows), "Summarizing the conversation…");

        // Once compaction finishes or idle arrives, Working returns to normal.
        let (rows, _) = entries(conversation(json!([
            { "type": "compaction", "id": "c1", "time": { "created": 300 }, "status": "completed", "reason": "manual" }
        ]), true, None));
        assert_eq!(keys(&rows), ["c1", "working"]);
        assert_eq!(says(&rows), "Working…");

        let (rows, _) = entries(conversation(json!([
            { "type": "compaction", "id": "c1", "time": { "created": 300 }, "status": "running", "workingTitle": "Summarizing the conversation…", "reason": "auto" },
            { "type": "idle", "id": "i1", "time": { "created": 400 }, "outcome": "interrupted" },
            { "type": "user", "id": "u2", "time": { "created": 500 }, "text": "Next" }
        ]), true, None));
        assert_eq!(says(&rows), "Working…");

    }

    #[test]
    fn a_finished_turn_shows_your_message_and_the_agents_words_and_nothing_after_them() {
        let (rows, _) = entries(conversation(
            json!([
                { "type": "user", "id": "m1", "time": { "created": 1000 }, "text": "Fix it" },
                { "type": "user", "id": "m0", "time": { "created": 1500 }, "text": "for the agent", "metadata": { "kuvo": { "note": true } } },
                { "type": "user", "id": "m1b", "time": { "created": 1800 }, "text": "and the tests" },
                { "type": "assistant", "id": "m2", "time": { "created": 2000 }, "content": [] },
                { "type": "assistant", "id": "m3", "time": { "created": 3000 }, "content": [{ "type": "text", "text": "Done." }] },
                { "type": "agent-switched", "id": "m4", "time": { "created": 3500 } },
                { "type": "idle", "id": "m5", "time": { "created": 26000 }, "outcome": "succeeded" }
            ]),
            false,
            None,
        ));
        let keys: Vec<&str> = rows.iter().map(Entry::key).collect();
        // The box's note to the agent, an empty step, a switch of mode and the finished turn's end
        // show nothing (no "Worked for" line).
        assert_eq!(keys, ["m1", "m1b", "m3"]);
    }

    #[test]
    fn a_run_under_way_ends_with_working_and_earlier_ones_start_with_the_way_back() {
        let (rows, _) = entries(conversation(json!([{ "type": "user", "id": "m1", "time": { "created": 1 }, "text": "Go" }]), true, Some("100")));
        let keys: Vec<&str> = rows.iter().map(Entry::key).collect();
        assert_eq!(keys, ["earlier", "m1", "working"]);
    }

    #[test]
    fn tool_steps_say_what_they_did_and_to_what() {
        let (_, label, target) = tool_label("read", &json!({ "status": "completed", "input": { "filePath": "/Users/sam/web/src/signup/Form.tsx" } }), false);
        assert_eq!((label.as_ref(), target.as_deref()), ("Read", Some("signup/Form.tsx")));
        let (_, label, target) = tool_label("shell", &json!({ "status": "running", "input": { "command": "npm test\nnpm run lint" } }), true);
        assert_eq!((label.as_ref(), target.as_deref()), ("Running", Some("npm test …")));
        // #695: a web search whose query isn't told yet (an empty one, or none) never reads “”.
        for input in [json!({ "query": "" }), json!({})] {
            let (_, label, target) = tool_label("websearch", &json!({ "status": "running", "input": input }), true);
            assert_eq!((label.as_ref(), target.as_deref()), ("Searching the web", None));
        }
        let (_, label, target) = tool_label("websearch", &json!({ "status": "completed", "input": { "query": "rust 2026 edition" } }), false);
        assert_eq!((label.as_ref(), target.as_deref()), ("Searched the web for", Some("rust 2026 edition")));
    }

    /// Every client's sample steps (`protocol/vectors/tool-steps.json`, PROTOCOL.md's "Tool
    /// steps"): each one's target, and what it opens to.
    #[test]
    fn every_sample_step_shows_its_target_and_opens_to_what_the_vectors_say() {
        let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocol/vectors/tool-steps.json");
        let vectors: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for case in vectors["cases"].as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let Content::Tool { name: tool, state, .. } = serde_json::from_value(case["step"].clone()).unwrap() else { panic!("{name}: not a tool step") };
            let busy = matches!(state["status"].as_str(), Some("running" | "streaming" | "pending"));
            let (_, _, target) = tool_label(&tool, &state, busy);
            assert_eq!(target.as_deref(), case["target"].as_str(), "{name}: its target");
            let opened = details(&tool, &state);
            match &case["opens"] {
                Value::String(nothing) if nothing == "nothing" => assert_eq!(opened, None, "{name}"),
                opens if opens.get("output").is_some() => {
                    let output = &opens["output"];
                    assert_eq!(opened, Some(Details::Output { command: output["command"].as_str().map(str::to_owned), text: output["text"].as_str().unwrap().to_owned() }), "{name}");
                }
                opens => {
                    let Some(Details::Changes(files)) = opened else { panic!("{name}: no changes") };
                    let shown: Vec<Value> = files.iter().map(|file| json!({ "file": file.file, "added": file.added, "removed": file.removed })).collect();
                    assert_eq!(Value::Array(shown), opens["changes"], "{name}");
                }
            }
        }
    }

    fn tool_part(id: &str, name: &str, status: &str, input: Value) -> Value {
        json!({ "type": "tool", "id": id, "name": name, "state": { "status": status, "input": input } })
    }

    fn step(id: &str, at: f64, content: Value) -> Value {
        json!({ "type": "assistant", "id": id, "time": { "created": at }, "content": content })
    }

    fn keys(rows: &[Entry]) -> Vec<&str> {
        rows.iter().map(Entry::key).collect()
    }

    /// The tool steps (and thinking) between the agent's words are one row, however many steps they
    /// came in; its words, an error and your messages end it.
    #[test]
    fn what_the_agent_did_between_its_words_is_one_group_across_its_steps() {
        let read = |id: &str, file: &str| tool_part(id, "read", "completed", json!({ "filePath": file }));
        let (rows, _) = entries(conversation(
            json!([
                { "type": "user", "id": "u1", "time": { "created": 1 }, "text": "Go" },
                step("a", 2.0, json!([{ "type": "text", "text": "Looking." }, read("c1", "/p/a.ts")])),
                step("b", 3.0, json!([{ "type": "reasoning", "text": "hm", "time": { "completed": 4 } }, read("c2", "/p/b.ts"), tool_part("c3", "shell", "completed", json!({ "command": "ls" }))])),
                step("c", 5.0, json!([{ "type": "text", "text": "Done." }, read("c4", "/p/c.ts")])),
                { "type": "assistant", "id": "d", "time": { "created": 6 }, "content": [read("c5", "/p/d.ts")], "error": { "message": "Overloaded" } },
                step("e", 7.0, json!([read("c6", "/p/e.ts")])),
            ]),
            false,
            None,
        ));
        assert_eq!(keys(&rows), ["u1", "a", "a#1", "c", "c#1", "d#1", "e", "count-a#1"]);
        assert_eq!(counted(&rows), [("count-a#1", Some(6))], "one count, at the turn's end");
        let Entry::Steps { items, .. } = &rows[2] else { panic!("a group") };
        let held: Vec<(&str, usize)> = items.iter().map(|(step, n)| (step.id.as_str(), *n)).collect();
        assert_eq!(held, [("a", 1), ("b", 0), ("b", 1), ("b", 2)], "across steps, thinking too");
        assert!(matches!(&rows[5], Entry::Words { error: true, parts, .. } if parts.is_empty()), "an error shows on its own");
    }

    /// As a run goes on, its group stays the same row (so the list keeps its place) and is drawn
    /// again as each step comes.
    #[test]
    fn a_group_stays_one_row_as_its_steps_come_and_changes_with_each() {
        let first = json!([
            { "type": "user", "id": "u1", "time": { "created": 1 }, "text": "Go" },
            step("a", 2.0, json!([tool_part("c1", "read", "completed", json!({ "filePath": "/p/a.ts" }))])),
        ]);
        let mut more = first.clone();
        more.as_array_mut().unwrap().push(step("b", 3.0, json!([tool_part("c2", "shell", "running", json!({ "command": "npm test" }))])));
        let mut conversation = conversation(first, true, None);
        let (rows, revisions) = entries(conversation.clone());
        crate::stand_in::word_messages(more.as_array_mut().unwrap());
        let mut newest_first: Vec<Message> = serde_json::from_value(more).unwrap();
        newest_first.reverse();
        conversation.catch_up(newest_first, None, &[], Some(true));
        let (later, later_revisions) = entries(conversation);
        assert_eq!(keys(&rows), ["u1", "a", "working"]);
        assert_eq!(keys(&later), ["u1", "a", "working"], "no row comes or goes with a command");
        assert_eq!((live(&later).turn.as_deref(), live(&later).steps), (Some("a"), Some(1)), "counted once it's done");
        assert!(later_revisions[1] > revisions[1], "drawn again");
        assert!(matches!(&later[1], Entry::Steps { items, .. } if items.len() == 2));
    }

    #[test]
    fn a_turns_end_and_a_running_turn_are_the_boxs_words() {
        let (rows, _) = entries(conversation(json!([
            { "type": "user", "id": "u1", "time": { "created": 1 }, "text": "Go" },
            { "type": "idle", "id": "i1", "time": { "created": 2 }, "outcome": "interrupted", "line": "Halted by you", "tone": "quiet" },
            { "type": "user", "id": "u2", "time": { "created": 3 }, "text": "Again" },
            { "type": "idle", "id": "i2", "time": { "created": 4 }, "outcome": "failed", "line": "It broke", "tone": "danger" },
            { "type": "user", "id": "u3", "time": { "created": 5 }, "text": "Once more" },
            { "type": "idle", "id": "i3", "time": { "created": 6 }, "outcome": "interrupted", "line": null, "tone": null },
            { "type": "idle", "id": "i4", "time": { "created": 7 }, "outcome": "failed" },
        ]), false, None));
        let ends: Vec<&Entry> = rows.iter().filter(|row| matches!(row, Entry::TurnEnd { .. })).collect();
        assert_eq!(ends, [
            &Entry::TurnEnd { actions: vec![], detail: None, id: "i1".into(), line: "Halted by you".into(), danger: false },
            &Entry::TurnEnd { actions: vec![], detail: None, id: "i2".into(), line: "It broke".into(), danger: true },
            &Entry::TurnEnd { actions: vec![], detail: None, id: "i4".into(), line: "The turn didn’t finish".into(), danger: true },
        ]);
        let mut running = conversation(json!([{ "type": "user", "id": "u1", "time": { "created": 1 }, "text": "Go" }]), true, None);
        running.working_title = Some("Busy".into());
        assert_eq!(says(&entries(running).0), "Busy");
    }

    /// However its box groups them, a turn's steps between two of its words are one row, and its
    /// one count is at its end: an older conversation is drawn the same.
    #[test]
    fn a_turn_has_one_count_of_its_steps_at_its_end_and_none_between_its_words() {
        let shell = |id: &str| tool_part(id, "shell", "completed", json!({ "command": "ls" }));
        let failed = json!({ "type": "tool", "id": "c5", "name": "shell", "state": { "status": "failed", "input": { "command": "tsc" }, "error": "1 error" } });
        let marked = |id: &str, at: f64, content: Value, groups: Value| {
            let mut row = step(id, at, content);
            row["metadata"] = json!({ "kuvo": { "stepGroups": groups } });
            row
        };
        let turn = |running: bool| entries(conversation(json!([
            { "type": "user", "id": "u1", "time": { "created": 1 }, "text": "Go" },
            step("w1", 1.5, json!([{ "type": "text", "text": "Looking." }])),
            marked("a", 2.0, json!([shell("c1"), shell("c2")]), json!([{ "key": "a", "parts": [0, 1], "line": "Ran two things" }])),
            marked("b", 3.0, json!([shell("c3"), shell("c4")]), json!([{ "key": "b", "parts": [0] }])),
            step("w2", 4.0, json!([{ "type": "text", "text": "One more." }, failed.clone()])),
            step("w3", 5.0, json!([{ "type": "text", "text": "Done." }])),
        ]), running, None)).0;
        let rows = turn(false);
        assert_eq!(keys(&rows), ["u1", "w1", "a", "w2", "w2#1", "w3", "count-a"]);
        assert_eq!(counted(&rows), [("count-a", Some(5))], "the one that failed is counted with the rest");
        // Its words read as one text, up to the last.
        let joined: Vec<(&str, bool)> = rows.iter().filter_map(|row| match row {
            Entry::Words { key, joined, .. } | Entry::Steps { key, joined, .. } => Some((key.as_str(), *joined)),
            _ => None,
        }).collect();
        assert_eq!(joined, [("w1", true), ("a", true), ("w2", true), ("w2#1", true), ("w3", false)]);
        // Under way it's the same rows, the live line in the count's place, opening the same steps.
        let rows = turn(true);
        assert_eq!(keys(&rows), ["u1", "w1", "a", "w2", "w2#1", "w3", "working"]);
        assert_eq!((live(&rows).turn.as_deref(), live(&rows).steps), (Some("a"), Some(5)));
        let opened = Fold::Turn("a".into());
        assert_eq!(rows.iter().filter(|row| row.holds(&opened)).map(Entry::key).collect::<Vec<_>>(), ["a", "w2#1", "working"], "one press opens each in its place");
    }

    /// A step that failed stays in the chat where its turn ended on it, with nothing after it to say
    /// so: not while the agent may go on, nor where it did, nor where the turn's end says why.
    #[test]
    fn only_a_failed_step_its_turn_ended_on_stays_in_the_chat() {
        let failed = |id: &str| json!({ "type": "tool", "id": id, "name": "shell", "state": { "status": "error", "input": { "command": "tsc" }, "error": "1 error" } });
        let idle = |outcome: &str, line: Value, tone: Value| json!({ "type": "idle", "id": "i1", "time": { "created": 9 }, "outcome": outcome, "line": line, "tone": tone });
        let stays = |after: Vec<Value>, running: bool| {
            let mut messages = vec![
                json!({ "type": "user", "id": "u1", "time": { "created": 1 }, "text": "Go" }),
                step("a", 2.0, json!([failed("c1"), failed("c2"), { "type": "reasoning", "text": "hm", "time": { "completed": 3 } }])),
            ];
            messages.extend(after);
            let (rows, _) = entries(conversation(Value::Array(messages), running, None));
            rows.iter().find_map(|row| match row {
                Entry::Steps { ended_on, .. } => Some(*ended_on),
                _ => None,
            }).expect("its steps")
        };
        assert_eq!(stays(vec![], false), Some(1), "the last one, whatever it thought after");
        assert_eq!(stays(vec![idle("failed", json!("The turn didn’t finish"), json!("danger"))], false), Some(1));
        assert_eq!(stays(vec![idle("succeeded", Value::Null, Value::Null)], false), Some(1));
        assert_eq!(stays(vec![], true), None, "it may still go on");
        assert_eq!(stays(vec![step("b", 4.0, json!([{ "type": "text", "text": "Fixed another way." }]))], false), None);
        assert_eq!(stays(vec![step("b", 4.0, json!([tool_part("c3", "shell", "completed", json!({ "command": "ls" }))]))], false), None);
        assert_eq!(stays(vec![idle("interrupted", json!("Stopped"), json!("quiet"))], false), None, "you stopped it");
    }

    /// A turn that ended says how many files it changed once, whatever its steps did to each.
    #[test]
    fn a_turns_count_names_the_files_it_changed() {
        let edit = |id: &str, file: &str, added: u64, removed: u64| json!({ "type": "tool", "id": id, "name": "edit", "state": { "status": "completed", "input": { "filePath": file }, "metadata": { "files": [{ "file": file, "patch": "", "additions": added, "deletions": removed, "status": "modified" }] } } });
        let (rows, _) = entries(conversation(json!([
            step("a", 1.0, json!([edit("c1", "/p/a.ts", 3, 1), edit("c2", "/p/b.ts", 2, 0), edit("c3", "/p/a.ts", 1, 1)])),
            { "type": "idle", "id": "i1", "time": { "created": 2 }, "outcome": "succeeded" },
        ]), false, None));
        let Some(Entry::Count(count)) = rows.last() else { panic!("a count") };
        assert_eq!(count.steps, Some(3));
        assert_eq!(count.changed, [("/p/a.ts".to_owned(), 4, 2), ("/p/b.ts".to_owned(), 2, 0)]);
    }

    /// A turn that only thought has nothing to count, and its thinking still opens; one that only
    /// spoke, or only sent a message, ends with its words.
    #[test]
    fn a_turn_without_steps_has_a_count_only_for_its_thinking() {
        let idle = |id: &str, at: f64| json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "succeeded" });
        let (rows, _) = entries(conversation(json!([
            { "type": "user", "id": "u1", "time": { "created": 1 }, "text": "Why?" },
            step("a", 2.0, json!([{ "type": "reasoning", "text": "hm", "time": { "completed": 3 } }, { "type": "text", "text": "Because." }])),
            idle("i1", 3.0),
            { "type": "user", "id": "u2", "time": { "created": 4 }, "text": "Sure?" },
            step("b", 5.0, json!([{ "type": "text", "text": "Yes." }])),
            idle("i2", 6.0),
        ]), false, None));
        assert_eq!(keys(&rows), ["u1", "a", "a#1", "count-a", "u2", "b"]);
        assert_eq!(counted(&rows), [("count-a", Some(0))]);
    }

    /// Where a turn's start isn't loaded, its count isn't known: none is said until its earlier
    /// pages are read. A step heard since stays in the same row.
    #[test]
    fn a_turn_cut_by_its_page_says_no_count_until_its_start_is_read() {
        let shell = |id: &str, status: &str| tool_part(id, "shell", status, json!({ "command": "ls" }));
        let one = |id: &str, at: f64| step(id, at, json!([shell("c", "completed")]));
        let shown = |conversation: &Conversation| -> (Vec<(String, usize)>, Option<usize>) {
            let rows = entries(conversation.clone()).0;
            let steps = rows.iter().filter_map(|row| match row {
                Entry::Steps { key, items, .. } => Some((key.clone(), items.len())),
                _ => None,
            }).collect();
            (steps, live(&rows).steps)
        };
        let mut chat = conversation(json!([one("c", 3.0), one("d", 4.0)]), true, Some("100"));
        assert_eq!(shown(&chat), (vec![("c".to_owned(), 2)], None));
        let session = chat.session.clone();
        let heard = |kind: &str, more: Value| {
            let mut data = json!({ "sessionID": session, "assistantMessageID": "d", "id": "c9" });
            data.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            json!({ "type": kind, "data": data })
        };
        chat.apply(&heard("session.tool.input.started", json!({ "name": "shell" })));
        chat.apply(&heard("session.tool.called", json!({ "input": { "command": "ls" } })));
        assert_eq!(shown(&chat), (vec![("c".to_owned(), 3)], None));
        let earlier: Vec<Message> = serde_json::from_value(json!([one("b", 2.0), one("a", 1.0), { "type": "user", "id": "u1", "time": { "created": 0 }, "text": "Go" }])).unwrap();
        chat.take_earlier(earlier, None);
        assert_eq!(shown(&chat), (vec![("a".to_owned(), 5)], Some(4)), "the one under way isn't counted yet");
    }

    #[test]
    fn tool_lookup_shows_the_query_once_and_opens_only_to_the_boxs_details() {
        for (name, input) in [
            ("kuvo_find_tools", json!({"query":"labels"})),
            ("mcp__kuvo__call_tool", json!({"name":"find_tools","arguments":{"query":"labels"}})),
        ] {
            let mut state = json!({"status":"running","input":input,"toolLookup":{}});
            let title = "Looked up Kuvo's tools · labels";
            let doing = "Looking up Kuvo's tools · labels";
            for busy in [true, false] {
                if !busy {
                    state["status"] = json!("completed");
                    state["content"] = json!([{"type":"text","text":r#"[{"name":"queue_labels"}]"#}]);
                }
                let (icon, label, target) = call_label(name, Some(title), Some(doing), &state, busy);
                assert_eq!(icon, IconName::Search);
                assert_eq!(label.as_ref(), if busy { doing } else { title });
                assert_eq!(target, None);
                assert_eq!(details(name, &state), None);
            }
            let query = "a".repeat(41);
            let short = format!("Looked up Kuvo's tools · {}…", "a".repeat(39));
            state["toolLookup"] = json!({"query":query});
            let (icon, label, target) = call_label(name, Some(&short), None, &state, false);
            assert_eq!((icon, label.as_ref(), target), (IconName::Search, short.as_str(), None));
            assert_eq!(details(name, &state), Some(Details::Note { primary: query, secondary: None }));
            let miss = "None of Kuvo's tools matches \"xyz\". They are: queue_labels.";
            state["toolLookup"] = json!({"answer":miss});
            assert_eq!(details(name, &state), Some(Details::Note { primary: miss.into(), secondary: None }));
        }
    }

    #[test]
    fn tool_lookup_keeps_the_query_beside_an_older_title() {
        let state = json!({"status":"completed","input":{"query":"labels"}});
        let (icon, label, target) = call_label("kuvo_find_tools", Some("Looked up Kuvo's tools"), None, &state, false);
        assert_eq!(icon, IconName::Search);
        assert_eq!(label.as_ref(), "Looked up Kuvo's tools");
        assert_eq!(target.as_deref(), Some("· labels"));
    }

    #[test]
    fn a_tool_that_isnt_the_engines_own_shows_its_boxs_title_and_never_its_id() {
        let state = json!({ "status": "running", "input": { "session": "ses_1" } });
        let (_, label, target) = call_label("kuvo-browser_start_session", Some("Started a session"), Some("Starting a session"), &state, true);
        assert_eq!((label.as_ref(), target), ("Starting a session", None));
        let (_, label, _) = call_label("kuvo-browser_start_session", Some("Started a session"), Some("Starting a session"), &state, false);
        assert_eq!(label.as_ref(), "Started a session");
        // The engine's own keep their verbs.
        let (_, label, _) = call_label("read", None, None, &json!({ "input": { "filePath": "/a/b.ts" } }), false);
        assert_eq!(label.as_ref(), "Read");
        let (_, label, _) = call_label("subagent", None, None, &json!({ "input": { "description": "Check the forms" } }), false);
        assert_eq!(label.as_ref(), "Asked a subagent");
    }

    // The existing message decoder and card consume the same note and news shape.
    // Older readers ignore the optional marks on the underlying transcript.
    #[test]
    fn an_answer_folds_to_its_author_and_choice_and_an_unverified_one_has_no_reply() {
        let page = json!([
            {"type":"assistant","id":"m0","time":{"created":1},"content":[
                {"type":"text","text":"Pending?","questionID":"one","questionStart":0}
            ]},
            {"type":"user","id":"m1","time":{"created":2},"text":"delivery","metadata":{"kuvo":{
                "note":"askAnswer","questionAnswer":{"turn":"t","id":"two","by":"Mira","fields":[]},
                "news":[{"title":"Size?","status":"Answered","said":"Mira · Large"},
                        {"title":"Colour?","status":"Answered","said":""}]
            }}}
        ]);
        let (rows, _) = entries(conversation(page, false, None));
        assert_eq!(rows.len(), 2);
        let Entry::Message(message) = &rows[1] else { panic!() };
        let Message::User(user) = &**message else { panic!() };
        let cards = letters(user);
        assert_eq!(cards.len(), 2);
        assert!(cards[0].line(false).0.contains("Size?"));
        assert!(cards[0].folded_line().contains("Mira"));
        assert!(cards[0].folded_line().contains("Large"));
        assert!(cards[0].folds());
        assert!(cards[1].line(false).0.contains("Colour?"));
        assert!(!cards[1].folds());
        assert!(cards.iter().all(|card| card.target.is_none()));
    }

    /// Another agent's message, and a lead's sessions' news as its box reads it, show as messages
    /// from them; the box's other notes don't.
    #[test]
    fn messages_from_other_agents_and_their_news_are_letters_from_them() {
        let (rows, _) = entries(conversation(
            json!([
                { "type": "user", "id": "m1", "time": { "created": 1 }, "text": "[From &Mira] Done", "metadata": { "kuvo": { "parts": { "words": "Done.\n\nAll green.", "mail": { "name": "Mira", "session": "ses_m" } } } } },
                { "type": "user", "id": "m2", "time": { "created": 2 }, "text": "[Session asks] …", "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "x" }, "news": [{ "session": "ses_a", "title": "Sign-in", "status": "asks", "said": "May I run npm i?" }] } } },
                { "type": "user", "id": "m3", "time": { "created": 3 }, "text": "[Goal started]", "metadata": { "kuvo": { "note": { "from": "Goal", "line": "Goal started" } } } },
                // Only one still working: no card.
                { "type": "user", "id": "m4", "time": { "created": 4 }, "text": "[Session still working] …", "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "“Sign-in” still working" }, "news": [] } } },
                // Worded in a way its box couldn't read: whole, rather than lost.
                { "type": "user", "id": "m5", "time": { "created": 5 }, "text": "[Session dreamed] \"Sign-in\" saw sheep.", "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "x" } } } },
            ]),
            false,
            None,
        ));
        assert_eq!(keys(&rows), ["m1", "m2", "m5"]);
        let Entry::Message(message) = &rows[2] else { panic!() };
        let Message::User(user) = &**message else { panic!() };
        assert_eq!(letters(user)[0].said, "[Session dreamed] \"Sign-in\" saw sheep.");
        let Entry::Message(message) = &rows[0] else { panic!() };
        let Message::User(user) = &**message else { panic!() };
        let mail = letters(user);
        assert_eq!(mail, [Letter { kind: Kind::Mail, from: "Mira".into(), status: None, said: "Done.\n\nAll green.".into(), preview: None, target: Some(Opens::Session("ses_m".into())), busy: false, error: None, note: None }]);
        assert!(mail[0].folds(), "it has text to open to");
        let Entry::Message(message) = &rows[1] else { panic!() };
        let Message::User(user) = &**message else { panic!() };
        assert_eq!(letters(user), [Letter { kind: Kind::News, from: "Sign-in".into(), status: Some("asks".into()), said: "May I run npm i?".into(), preview: None, target: Some(Opens::Session("ses_a".into())), busy: false, error: None, note: None }]);
        // Its words are selectable once it's shown whole.
        assert!(units(&rows[0], &HashSet::new(), None).is_empty());
        assert!(!units(&rows[0], &HashSet::from([Fold::Card("m1".into(), 0)]), None).is_empty());
    }

    /// The notes wake the bot without adding lines to the conversation.
    #[test]
    fn each_turn_a_note_woke_has_its_own_steps_and_reply() {
        let still = |id: &str, at: f64| json!({ "type": "user", "id": id, "time": { "created": at }, "text": "[Session still working] \"New Skill\" in kuvo-ai (address ses_s): its turn ended…", "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "“New Skill” still working" }, "news": [] } } });
        let idle = |id: &str, at: f64| json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "succeeded" });
        let (rows, _) = entries(conversation(
            json!([
                { "type": "user", "id": "u1", "time": { "created": 1 }, "text": "Delete the old branches." },
                step("a1", 2.0, json!([{ "type": "text", "text": "I'll delete the old branches." }, tool_part("t1", "bash", "completed", json!({ "command": "git branch -D old" }))])),
                idle("i1", 3.0),
                still("w1", 4.0),
                step("a2", 5.0, json!([tool_part("t2", "kuvo-browser_watch_for_change", "completed", json!({})), { "type": "text", "text": "It's still waiting its turn." }])),
                idle("i2", 6.0),
                still("w2", 7.0),
                step("a3", 8.0, json!([{ "type": "text", "text": "It fixed the four compile errors." }])),
                idle("i3", 9.0),
            ]),
            false,
            None,
        ));
        assert_eq!(keys(&rows), ["u1", "a1", "a1#1", "count-a1#1", "a2", "a2#1", "count-a2", "a3"]);
        // Adjacent commands on opposite sides of a wake stay in their own replies.
        let Entry::Steps { items, .. } = &rows[4] else { panic!("a2's steps") };
        assert_eq!(items.iter().map(|(step, _)| step.id.as_str()).collect::<Vec<_>>(), ["a2"]);
        assert_eq!(reply_ends(&rows), [None, Some(1), Some(1), None, Some(5), Some(5), None, Some(7)]);
    }

    /// A background command finishing mid-turn leaves progress together. After idle the
    /// next reply stands alone, even if an older agent supplied text on the marker.
    #[test]
    fn a_turn_begun_by_what_it_left_running_is_a_reply_of_its_own() {
        let idle = |id: &str, at: f64| json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "succeeded" });
        let ended = |id: &str, at: f64| json!({ "type": "synthetic", "id": id, "time": { "created": at }, "text": "A command left running in the background stopped.", "metadata": { "source": "agent" } });
        let notice = |id: &str, at: f64| json!({ "type": "synthetic", "id": id, "time": { "created": at }, "text": "You've used 60% of your weekly Claude limit.", "metadata": { "kuvo": { "notice": true } } });
        let says = |id: &str, at: f64, words: &str| step(id, at, json!([{ "type": "text", "text": words }]));
        let (rows, _) = entries(conversation(
            json!([
                { "type": "user", "id": "u1", "time": { "created": 1 }, "text": "How do they do it?" },
                says("a1", 2.0, "I'm reading it."),
                ended("s0", 3.0),
                says("a2", 4.0, "Here's how."),
                idle("i1", 5.0),
                ended("s1", 6.0),
                says("a3", 7.0, "I stopped that one myself."),
                idle("i2", 8.0),
                notice("n1", 9.0),
            ]),
            false,
            None,
        ));
        assert_eq!(keys(&rows), ["u1", "a1", "a2", "a3"]);
        assert_eq!(reply_ends(&rows), [None, Some(2), Some(2), Some(3)]);
    }

    /// An offer that ended by itself leaves its line where it ended, until it's answered after all.
    #[test]
    fn an_offer_nobody_answered_leaves_a_line_until_its_answered() {
        let record = |words: &str| json!({ "kuvo": { "notice": true, "proposal": { "id": "prp_1", "kind": "skill", "title": "Release checklist", "words": words, "again": "Show Again" } } });
        let mut messages = json!([
            { "type": "user", "id": "u1", "time": { "created": 1 }, "text": "Ship it" },
            step("a1", 2.0, json!([{ "type": "text", "text": "Done." }])),
            { "type": "synthetic", "id": "s1", "time": { "created": 3 }, "text": "Release checklist: not added, no answer in 3 days.", "metadata": record("Not added: no answer in 3 days") },
        ]);
        let (rows, _) = entries(conversation(messages.clone(), false, None));
        assert_eq!(keys(&rows), ["u1", "a1", "s1"]);
        assert!(matches!(&rows[2], Entry::Proposed { record, .. } if record.words == "Not added: no answer in 3 days" && record.again.is_some()));
        messages.as_array_mut().unwrap().push(json!({ "type": "user", "id": "u2", "time": { "created": 4 }, "text": "Added.", "metadata": record("Added.") }));
        assert_eq!(keys(&entries(conversation(messages, false, None)).0), ["u1", "a1", "u2"]);
    }

    #[test]
    fn sent_messages_leave_step_groups_and_show_waited_replies_and_errors() {
        let (rows, _) = entries(conversation(
            json!([
                { "type": "user", "id": "u_in", "time": { "created": 1 }, "text": "[From &Check the other forms] Same bug here.", "metadata": { "kuvo": { "parts": { "words": "Same bug here.", "mail": { "name": "&Check the other forms", "session": "ses_sub" } } } } },
                step("a1", 2.0, json!([
                    tool_part("t0", "read", "completed", json!({ "filePath": "/p/a.ts" })),
                    { "type": "tool", "id": "t1", "name": "kuvo-browser_send_message", "title": "Sent a message",
                      "sendResult": { "outcome": "sent", "target": "Mira", "words": "Sent." }, "state": {
                        "status": "completed",
                        "input": { "to": "ses_mira", "wait": false, "text": "Taking a look now." },
                        "content": [{ "type": "text", "text": "Sent to Mira. Its answer, if it writes one, comes to you as a message." }]
                    }},
                    tool_part("t2", "shell", "completed", json!({ "command": "cargo test" })),
                    { "type": "tool", "id": "t3", "name": "kuvo-browser_send_message", "title": "Sent a message",
                      "sendResult": { "outcome": "sent", "target": "&Release helper (ses_rel)", "words": "Sent." },
                      "sendReply": { "from": "Release helper", "text": "Green on macOS and Linux." }, "state": {
                        "status": "completed",
                        "input": { "to": "&Release helper (ses_rel)", "wait": true, "text": "Is beta.35 green?" },
                        "content": [{ "type": "text", "text": "Release helper answered:\n\nGreen on macOS and Linux." }]
                    }},
                    { "type": "tool", "id": "t4", "name": "kuvo-browser_send_message", "title": "Sent a message",
                      "sendResult": { "outcome": "failed", "target": "Build runner", "words": "It wasn't delivered." }, "state": {
                        "status": "failed",
                        "input": { "to": "ses_build", "wait": false, "text": "Run notarized build." },
                        "error": "Error: Build runner can't be reached now. Try again later."
                    }},
                    { "type": "text", "text": "Done checking." }
                ])),
            ]),
            false,
            None,
        ));
        // Received card strips leading &.
        let Entry::Message(msg) = &rows[0] else { panic!("received") };
        let Message::User(user) = &**msg else { panic!("user") };
        assert_eq!(letters(user)[0].from, "Check the other forms");

        // Order: received, steps[read], sent(Mira), steps[shell], sent(Release helper + reply), sent(Build runner failed), words, the count of its two steps.
        assert_eq!(rows.len(), 8);
        assert_eq!(counted(&rows), [("count-a1", Some(2))], "what stands in the chat isn't counted again");
        let Entry::Steps { items: before, .. } = &rows[1] else { panic!("steps before") };
        assert_eq!(before.len(), 1);
        let Entry::Sent { step, part, .. } = &rows[2] else { panic!("sent 1") };
        let cards1 = sent_letters(step, *part);
        assert_eq!(cards1.len(), 1);
        assert_eq!(cards1[0].kind, Kind::Sent);
        assert_eq!(cards1[0].line(false), ("Sent to".into(), Some("Mira".into())));
        assert_eq!(cards1[0].said, "Taking a look now.");
        assert_eq!(cards1[0].error, None);
        // Collapsed, even short: its words are selectable once it's opened.
        assert!(units(&rows[2], &HashSet::new(), None).is_empty());
        let Entry::Sent { key, .. } = &rows[2] else { panic!() };
        assert!(!units(&rows[2], &HashSet::from([Fold::Card(key.clone(), 0)]), None).is_empty());

        let Entry::Steps { items: mid, .. } = &rows[3] else { panic!("steps mid") };
        assert_eq!(mid.len(), 1);

        let Entry::Sent { step, part, .. } = &rows[4] else { panic!("sent 2") };
        let cards2 = sent_letters(step, *part);
        assert_eq!(cards2.len(), 2);
        assert_eq!((cards2[0].kind, cards2[0].from.as_str(), cards2[0].said.as_str()), (Kind::Sent, "Release helper", "Is beta.35 green?"));
        assert_eq!((cards2[1].kind, cards2[1].from.as_str(), cards2[1].said.as_str()), (Kind::Mail, "Release helper", "Green on macOS and Linux."));

        let Entry::Sent { step, part, .. } = &rows[5] else { panic!("sent 3") };
        let cards3 = sent_letters(step, *part);
        assert_eq!(cards3.len(), 1);
        assert_eq!(cards3[0].line(false), ("To".into(), Some("Build runner".into())), "it wasn't sent");
        assert_eq!(cards3[0].error.as_deref(), Some("It wasn't delivered."));

        assert!(matches!(&rows[6], Entry::Words { .. }));
    }

    /// A send its box says how it went (`sendResult`, #5050): one refused before anything was sent
    /// stays among the steps (no message line, no "It wasn't delivered."); one sent and not delivered says
    /// so in the box's words and to whom, never the tool's raw reply; one sent whose step erred
    /// (its delivery unconfirmed) is no failure.
    #[test]
    fn a_send_is_drawn_as_its_box_says_it_went() {
        let raw = "Say what to write (text).\n\nInput schema: {\"type\":\"object\",\"properties\":{\"to\":{},\"text\":{}}}";
        let (rows, _) = entries(conversation(
            json!([
                step("a1", 2.0, json!([
                    { "type": "tool", "id": "t1", "name": "kuvo-browser_send_message", "title": "Sent a message",
                      "sendResult": { "outcome": "refused", "target": "Rust box 4.8", "words": "It had no text." },
                      "state": { "status": "error", "input": { "to": "Rust box 4.8", "message": "Ship it." }, "error": raw } },
                    { "type": "tool", "id": "t2", "name": "kuvo-browser_send_message", "title": "Sent a message",
                      "sendResult": { "outcome": "failed", "target": "Build runner", "words": "It wasn't delivered." },
                      "state": { "status": "error", "input": { "to": "ses_build", "text": "Run the notarized build." }, "error": "It wasn't delivered." } },
                    { "type": "tool", "id": "t3", "name": "kuvo-browser_send_message", "title": "Sent a message",
                      "sendResult": { "outcome": "sent", "target": "Mira", "words": "Its delivery couldn't be confirmed.", "unconfirmed": true },
                      "state": { "status": "error", "input": { "to": "ses_mira", "text": "Taking a look now." }, "error": raw } },
                    { "type": "text", "text": "Done." }
                ])),
            ]),
            false,
            None,
        ));
        // The refused one: a step, not a message line.
        let Entry::Steps { items, .. } = &rows[0] else { panic!("the refused send is a step: {:?}", rows[0].key()) };
        assert_eq!(items.len(), 1);
        let Entry::Sent { step, part, .. } = &rows[1] else { panic!("the failed send") };
        let failed = sent_letters(step, *part);
        assert_eq!((failed[0].from.as_str(), failed[0].error.as_deref()), ("Build runner", Some("It wasn't delivered.")));
        let Entry::Sent { step, part, .. } = &rows[2] else { panic!("the unconfirmed send") };
        let sent = sent_letters(step, *part);
        assert_eq!((sent[0].from.as_str(), sent[0].error.as_deref()), ("Mira", None));
        // Its box's words for its delivery unconfirmed, never the tool's reply: the quiet line under
        // it (#5347).
        assert_eq!(sent[0].note.as_deref(), Some("Its delivery couldn't be confirmed."));
        assert_eq!(failed[0].note, None, "not delivered: said as that, once");
        // What a copy of it says is what's drawn: that it wasn't delivered, once.
        let said: Vec<_> = letter_units(&failed[0], &[0], false, None).into_iter().map(|unit| unit.text).collect();
        assert_eq!(said, ["It wasn't delivered."]);
        assert!(matches!(&rows[3], Entry::Words { .. }));
        // (The refused one opens with the rest of its steps.)
        assert_eq!(counted(&rows), [("count-a1", Some(1))]);
        assert_eq!(rows.len(), 5);
    }

    /// A wake-up its box marked shows as a card of its own (#768): its summary folded, its note
    /// whole once opened. Text alone never identifies a wake-up.
    #[test]
    fn a_wake_up_is_a_card_with_its_summary_opening_to_its_note() {
        let note = "Pacing check: read plan_limits.\n\nReply only with the readings.";
        let (rows, _) = entries(conversation(
            json!([
                { "type": "user", "id": "m1", "time": { "created": 1 }, "text": format!("[Wake-up] {note}"), "metadata": { "kuvo": { "wake": { "summary": "Pacing check", "note": note } } } },
                { "type": "user", "id": "m2", "time": { "created": 2 }, "text": "[Wake-up] Unmarked." },
            ]),
            false,
            None,
        ));
        assert_eq!(keys(&rows), ["m1", "m2"]);
        let Entry::Message(message) = &rows[0] else { panic!() };
        let Message::User(user) = &**message else { panic!() };
        assert!(user.is_letter());
        let wake = letters(user);
        assert_eq!(wake, [Letter { kind: Kind::Wake, from: "Woke up".into(), status: None, said: note.into(), preview: Some("Pacing check".into()), target: None, busy: false, error: None, note: None }]);
        assert_eq!(wake[0].folded_line(), "Pacing check");
        assert!(wake[0].folds(), "it opens to the whole note");
        assert!(units(&rows[0], &HashSet::new(), None).is_empty(), "folded, only its summary shows");
        assert!(!units(&rows[0], &HashSet::from([Fold::Card("m1".into(), 0)]), None).is_empty());
        let Entry::Message(message) = &rows[1] else { panic!() };
        let Message::User(user) = &**message else { panic!() };
        assert!(!user.is_letter(), "nothing marks it: the app reads no text to tell");
    }

    /// A group chat's lines open the chat by the id its box names; a session started with a task is
    /// words sent to it, named by its box on the step (never read from its words), and one its box
    /// doesn't name stays a step.
    #[test]
    fn group_lines_open_their_chat_and_a_named_start_is_words_sent_to_the_session() {
        let (rows, _) = entries(conversation(
            json!([
                { "type": "user", "id": "g1", "time": { "created": 1 }, "text": "[Group chat] …", "metadata": { "kuvo": { "news": [{ "title": "Launch crew", "said": "User: Friday?", "group": "grp_launch" }] } } },
                { "type": "user", "id": "g2", "time": { "created": 2 }, "text": "[Group chat] …", "metadata": { "kuvo": { "news": [{ "title": "Old crew", "said": "User: Hi" }] } } },
                step("a1", 3.0, json!([
                    { "type": "tool", "id": "t1", "name": "kuvo-browser_start_session", "title": "Started a session", "startedSession": { "session": "ses_fix", "title": "Profile form fix", "computer": { "id": "here", "name": "Studio" } }, "state": {
                        "status": "completed", "input": { "task": "Fix the profile form." },
                        "content": [{ "type": "text", "text": "Started \"Something else\" (address ses_other). It's on it now." }] } },
                    { "type": "tool", "id": "t2", "name": "kuvo-browser_start_session", "title": "Started a session", "state": {
                        "status": "completed", "input": { "task": "Unnamed." },
                        "content": [{ "type": "text", "text": "Started \"Unnamed\" (address ses_unnamed). It's on it now." }] } },
                ])),
            ]),
            false,
            None,
        ));
        let Entry::Message(message) = &rows[0] else { panic!() };
        let Message::User(user) = &**message else { panic!() };
        assert_eq!(letters(user)[0].target, Some(Opens::Group("grp_launch".into())));
        let Entry::Message(message) = &rows[1] else { panic!() };
        let Message::User(user) = &**message else { panic!() };
        assert_eq!(letters(user)[0].target, None, "an older card names no chat: nothing to open");
        let Entry::Sent { step, part, .. } = &rows[2] else { panic!("the start, as words sent") };
        let started = sent_letters(step, *part);
        assert_eq!(started[0].line(false), ("Started".into(), Some("Profile form fix".into())));
        assert_eq!(started, [Letter { kind: Kind::Started, from: "Profile form fix".into(), status: None, said: "Fix the profile form.".into(), preview: None, target: Some(Opens::Session("ses_fix".into())), busy: false, error: None, note: None }]);
        assert!(matches!(&rows[3], Entry::Steps { .. }), "unnamed by its box: a step");
    }

    /// A question answered is words sent to that session, named by its box on the step (never read
    /// from the tool's `session` argument, which may be a name); one its box doesn't name stays a step.
    #[test]
    fn a_named_answer_is_words_sent_to_the_session() {
        let answer = |id: &str, named: Option<Value>| {
            let mut tool = json!({ "type": "tool", "id": id, "name": "kuvo-browser_answer_ask", "title": "Answered a session", "state": {
                "status": "completed", "input": { "session": "Pricing", "ask": "ask_1", "decision": "deny", "reason": "Not on production." },
                "content": [{ "type": "text", "text": "Answered." }] } });
            if let Some(named) = named {
                tool["answeredSession"] = named;
            }
            tool
        };
        let (rows, _) = entries(conversation(
            json!([step("a1", 1.0, json!([answer("t1", Some(json!({ "session": "ses_copy", "title": "Pricing copy", "computer": { "id": "here", "name": "Studio" } }))), answer("t2", None)]))]),
            false,
            None,
        ));
        let Entry::Sent { step, part, .. } = &rows[0] else { panic!("the answer, as words sent") };
        let sent = sent_letters(step, *part);
        assert_eq!(sent, [Letter { kind: Kind::Answered, from: "Pricing copy".into(), status: None, said: "Not on production.".into(), preview: None, target: Some(Opens::Session("ses_copy".into())), busy: false, error: None, note: None }]);
        assert_eq!(sent[0].line(false), ("Answered".into(), Some("Pricing copy".into())));
        assert!(matches!(&rows[1], Entry::Steps { .. }), "unnamed by its box: a step");
    }

    /// The question kept open is the one its box names, and only that: never a guess.
    #[test]
    fn only_the_question_its_box_names_waits() {
        let news = |id: &str, at: u64, session: &str, status: &str| json!({ "type": "user", "id": id, "time": { "created": at }, "text": "[Session] …", "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "x" }, "news": [{ "session": session, "title": session, "status": status, "said": "May I?" }] } } });
        let (rows, _) = entries(conversation(
            json!([news("n1", 1, "ses_a", "asks"), news("n2", 2, "ses_a", "asks"), news("n3", 3, "ses_b", "asks"), news("n4", 4, "ses_b", "finished"), news("n5", 5, "ses_c", "asks")]),
            false,
            None,
        ));
        let asking = HashMap::from([("ses_a".to_owned(), "n1".to_owned()), ("ses_b".to_owned(), "n3".to_owned())]);
        assert_eq!(waiting_asks(&rows, &asking), HashSet::from([Fold::Card("n1".into(), 0), Fold::Card("n3".into(), 0)]));
        assert_eq!(waiting_asks(&rows, &HashMap::from([("ses_a".to_owned(), "n9".to_owned())])), HashSet::new(), "a message not here yet: none");
        assert!(waiting_asks(&rows, &HashMap::new()).is_empty(), "none named, none guessed");
        // A message holding several lines of that session: its question, not its first line.
        let (rows, _) = entries(conversation(
            json!([{ "type": "user", "id": "m1", "time": { "created": 1 }, "text": "[Session] …", "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "x" }, "news": [
                { "session": "ses_a", "title": "A", "status": "finished", "said": "Done." },
                { "session": "ses_b", "title": "B", "status": "asks", "said": "May I?" },
                { "session": "ses_a", "title": "A", "status": "asks", "said": "And now?" }] } } }]),
            false,
            None,
        ));
        assert_eq!(waiting_asks(&rows, &HashMap::from([("ses_a".to_owned(), "m1".to_owned())])), HashSet::from([Fold::Card("m1".into(), 2)]));
    }

    #[test]
    fn a_step_opens_to_its_changes_its_output_or_its_results_and_a_read_to_nothing() {
        let patch = "--- a\n+++ b\n@@ -1,2 +1,2 @@\n-old\n+new\n same\n";
        let edit = json!({ "status": "completed", "metadata": { "files": [{ "file": "/p/a.ts", "patch": patch, "additions": 1, "deletions": 1, "status": "modified" }] } });
        let shown = details("edit", &edit).expect("its changes");
        assert_eq!(shown.counts(), Some((1, 1)));
        let shell = json!({ "status": "completed", "input": { "command": "npm test" }, "content": [{ "type": "text", "text": "ok" }, { "type": "text", "text": "done" }] });
        assert_eq!(details("shell", &shell), Some(Details::Output { command: Some("npm test".into()), text: "ok\ndone".into() }));
        // A command that printed nothing still says so; a search that found nothing doesn't open.
        assert!(details("shell", &json!({ "status": "completed", "input": { "command": "true" } })).is_some());
        assert!(details("grep", &json!({ "status": "completed", "content": [] })).is_none());
        assert!(details("read", &json!({ "status": "completed", "content": [{ "type": "text", "text": "file" }] })).is_none());
        assert!(details("shell", &json!({ "status": "running", "input": { "command": "npm test" } })).is_none());
    }

    #[test]
    fn files_shown_arent_counted_and_running_and_failed_ones_keep_their_line() {
        let (rows, _) = entries(conversation(
            json!([step("a", 1.0, json!([
                tool_part("s1", "kuvo-browser_show_file", "completed", json!({ "path": "/p/one.png" })),
                tool_part("s2", "kuvo-browser_show_file", "completed", json!({ "path": "/p/two.png" })),
                tool_part("s3", "kuvo-browser_show_file", "completed", json!({ "path": "/p/three.png" })),
            ]))]),
            false,
            None,
        ));
        assert_eq!(keys(&rows), ["a"], "three files shown stand in the conversation: nothing to count");

        let running = json!({ "status": "running", "input": { "path": "/docs/pricing-hero.png" } });
        let (icon, label, target) = call_label("kuvo-browser_show_file", Some("Showed a file"), Some("Showing a file"), &running, true);
        assert_eq!(icon, IconName::Image);
        assert_eq!((label.as_ref(), target.as_deref()), ("Showing a file", Some("pricing-hero.png")));

        let failed = json!({ "status": "failed", "input": { "path": "/docs/report.pdf" }, "error": "Permission denied" });
        let (icon, label, target) = call_label("kuvo-browser_show_file", Some("Showed a file"), Some("Showing a file"), &failed, false);
        assert_eq!(icon, IconName::File);
        assert_eq!((label.as_ref(), target.as_deref()), ("Couldn’t show file", Some("report.pdf")));
    }
}
