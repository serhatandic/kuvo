//! COMPAT(2027-03-11): The group chats of 0.7.2 and the betas after it (`groups/grp_…`) become today's, once each,
//! before any group chat opens. Nothing starts by it and nothing is sent. The old folder is only
//! read, until the person deletes the chat: a version gone back to finds its chats as it left them. What it writes there then is
//! added the next time. Goes when no supported upgrade or recovery starts from those versions.
//!
//! `group_chats/earlier/<old id>.json` says what has come along: a message is known by its own ID,
//! and a chat that was deleted stays so until something new is written in the old one.
use super::{store::Store, *};
use crate::{
    bots::here::BotHere,
    wakes::{Places, changes, clock, listing},
};
use jiff::{Timestamp, tz::TimeZone};
use kuvo_store::{files, pins};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

/// How far back a bot reads at its first turn in a chat that came along. The rest it can read there.
const RECENT: u64 = 40;
const LEFT: &str = "A bot that left";
const OUT: &str = "It isn’t in this group chat any more.";
const UNREAD: &str = "Some earlier messages here couldn’t be read. They’re still in Kuvo’s folder on this computer.";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    kuvo: u64,
    group: Group,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    move_import: Option<String>,
    #[serde(default)]
    restore_review: bool,
    #[serde(default)]
    talking: bool,
    #[serde(default)]
    paused: bool,
    #[serde(default)]
    turning: Option<Value>,
    #[serde(default)]
    remote_turning: Option<Value>,
    #[serde(default)]
    pending_handout: Option<Value>,
    #[serde(default)]
    pending_undo: Option<Undo>,
}

impl Record {
    fn unfinished(&self) -> bool {
        self.talking || self.paused || self.turning.is_some() || self.remote_turning.is_some() || self.pending_handout.is_some()
    }
}

#[derive(Deserialize)]
struct Group {
    id: String,
    name: String,
    #[serde(default)]
    purpose: Option<String>,
    members: Vec<String>,
    created: String,
    #[serde(default)]
    viewed: Option<String>,
    #[serde(default)]
    meeting: Option<Meeting>,
}

/// An undo that was cut off: from `message` on, nothing counts any more.
#[derive(Deserialize)]
struct Undo {
    message: String,
    remaining: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Meeting {
    next: String,
    topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    every: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    weekday: Option<u8>,
}

#[derive(Deserialize)]
struct Said {
    id: String,
    #[serde(default)]
    author: Option<String>,
    text: String,
    time: String,
    kind: String,
    #[serde(default)]
    tasks: Option<Vec<Part>>,
}

#[derive(Deserialize)]
struct Part {
    bot: String,
    task: String,
    state: String,
}

struct Old {
    record: Record,
    messages: Vec<Said>,
    /// Its messages, or some of them, couldn't be read.
    unread: bool,
}

impl Old {
    /// What it's for: as it was said, or the first thing the person wrote.
    fn purpose(&self) -> String {
        let group = &self.record.group;
        let asked = || self.messages.iter().find(|m| m.author.is_none() && m.kind == "message").map(|m| m.text.clone());
        group.purpose.clone().filter(|text| !text.trim().is_empty()).or_else(asked).unwrap_or_else(|| group.name.clone())
    }
}

/// What came along of one old chat. `meeting` waits until the update can't be gone back from.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Note {
    kuvo: u64,
    /// The old files as they were read, so an unchanged chat isn't read again.
    files: String,
    name: String,
    messages: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    meeting: Option<Planned>,
    /// The pins couldn't be changed: they still name the old chat.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pin_left: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Planned {
    meeting: Meeting,
    bot: String,
    /// When it came along, in seconds. One held once that comes due until it's planned is held late.
    from: i64,
    /// It has been put in the bot's schedule, or can't be.
    done: bool,
    /// The one before it, of the same chat, which it takes the place of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instead_of: Option<Box<Planned>>,
}

impl Meeting {
    /// The same one, also after a repeating one was held and moved on.
    fn is(&self, other: &Meeting) -> bool {
        let what = |m: &Meeting| (m.topic.clone(), m.every.clone(), m.at, m.weekday, m.every.is_none().then(|| m.next.clone()));
        what(self) == what(other)
    }
}

fn millis(time: &str) -> Option<u64> {
    time.parse::<Timestamp>().ok()?.as_millisecond().try_into().ok()
}

pub(super) struct OldGroups<'a> {
    pub home: &'a Path,
    pub store: &'a Store,
    /// This computer's key and name.
    pub host: String,
    pub computer: String,
    pub now: u64,
}

impl OldGroups<'_> {
    fn note(&self, old: &str) -> Reply<Option<Note>> {
        saved_note(self.home, old)
    }

    fn save_note(&self, old: &str, note: &Note) -> Reply<()> {
        Ok(files::write_atomic(&note_path(self.home, old), &serde_json::to_vec(note)?)?)
    }

    fn ids(&self) -> Reply<Vec<(String, GroupChatId)>> {
        let mut ids: Vec<_> = files::list_checked(&self.home.join("groups"))?.into_iter()
            .filter_map(|name| {
                let name = name.into_string().ok()?;
                GroupChatId::of_earlier(&name).map(|id| (name, id))
            })
            .collect();
        ids.sort();
        Ok(ids)
    }

    /// Brings along what hasn't come yet. One that can't be read or written is tried again at the
    /// next start, and holds up no other.
    pub fn bring(&self) {
        let ids = self.ids().unwrap_or_else(|error| {
            eprintln!("Kuvo could not list the earlier group chats: {error}");
            vec![]
        });
        for (old, id) in ids {
            if let Err(error) = self.bring_one(&old, id) {
                eprintln!("Kuvo could not bring the group chat {old} along: {error}");
            }
        }
    }

    fn bring_one(&self, old: &str, id: GroupChatId) -> Reply<()> {
        let folder = self.home.join("groups").join(old);
        let files = stamp(&folder)?;
        let note = self.note(old)?;
        if let Some(note) = note.as_ref().filter(|note| note.files == files) {
            if note.pin_left && !self.pin_left(old, &id) {
                self.save_note(old, &Note { pin_left: false, ..note.clone() })?;
            }
            return Ok(());
        }
        let Some(read) = read(&folder, old)? else { return Ok(()) };
        // Another computer was moving it here and hasn't let go of it.
        if read.record.status.as_deref() == Some("held") && read.record.move_import.is_some() && !read.record.restore_review {
            return Ok(());
        }
        let saved = match self.store.load(&id) {
            Ok(chat) => Some(chat),
            Err(GroupChatError::Missing) => None,
            Err(error) => return Err(error),
        };
        // (The chat itself knows what came last: its note may not have been written.)
        let mut known = note.as_ref().map(|note| note.messages.clone()).unwrap_or_default();
        known.extend(saved.iter().flat_map(|chat| chat.brought.iter().cloned()));
        let new: Vec<_> = read.messages.iter().filter(|m| !known.contains(&m.id)).collect();
        let group = &read.record.group;
        let before = note.as_ref().and_then(|note| note.meeting.clone());
        let meeting = match (before, group.meeting.clone()) {
            (Some(planned), Some(meeting)) if planned.meeting.is(&meeting) => Some(planned),
            (Some(planned), None) if planned.done => Some(planned),
            (before, meeting) => meeting.map(|meeting| Planned { instead_of: before.map(Box::new), ..self.planned(meeting, &read.record) }),
        };
        let was = saved.as_ref().map(|chat| chat.revision);
        let gone = saved.as_ref().is_some_and(|chat| chat.deleted);
        match saved.filter(|chat| !chat.deleted) {
            // Deleted, and nothing was written there since.
            None if (note.is_some() || gone) && new.is_empty() => (),
            None => {
                let all: Vec<_> = read.messages.iter().collect();
                let mut chat = self.fresh(id.clone(), &read, &all, meeting.as_ref());
                chat.revision = chat.revision.max(was.map_or(0, |was| was + 1));
                self.store.save(&chat, was)?;
            }
            Some(was) => {
                let mut chat = was.clone();
                if note.as_ref().is_some_and(|note| note.name != group.name) {
                    chat.name.clone_from(&group.name);
                }
                self.join(&mut chat, group, &new);
                self.add(&mut chat, &read, &new);
                // (Until its note is written, the chat alone knows what came.)
                let noted = |id: &String| note.as_ref().is_some_and(|note| note.messages.contains(id));
                let left: Vec<_> = was.brought.iter().filter(|id| !new.is_empty() && !noted(id)).cloned().collect();
                chat.brought.splice(0..0, left);
                let mut notices = vec![];
                if read.unread {
                    notices.push(UNREAD.to_owned());
                }
                let planned = note.as_ref().and_then(|note| note.meeting.as_ref());
                if let Some(meeting) = meeting.as_ref().filter(|m| planned.is_none_or(|planned| !planned.meeting.is(&m.meeting))) {
                    notices.push(self.meeting_words(meeting));
                }
                notices.retain(|text| chat.messages.iter().all(|m| m.kind != MessageKind::Notice || m.text != *text));
                self.notices(&mut chat, notices, self.now);
                if chat != was {
                    chat.revision += 1;
                    chat.updated_at = chat.updated_at.max(self.now);
                    self.store.save(&chat, Some(was.revision))?;
                }
            }
        }
        known.extend(new.iter().map(|m| m.id.clone()));
        let pin_left = self.pin_left(old, &id);
        self.save_note(old, &Note { kuvo: 1, files, name: group.name.clone(), messages: known, meeting, pin_left })
    }

    /// Pins the chat where the old one was. True: the pins can't be read or written now.
    fn pin_left(&self, old: &str, id: &GroupChatId) -> bool {
        pins::change(self.home, |pins| pins.renamed(old, id.as_str()))
            .inspect_err(|error| eprintln!("Kuvo could not pin the group chat {id} where {old} was: {error}"))
            .is_err()
    }

    fn bot(&self, id: &str) -> Option<BotHere> {
        BotHere::read(&self.home.join("bots"), id)
    }

    /// Whoever has the meeting from now on: the leader, or the first of the others that's here. One from a
    /// backup is for nobody: the computer it was made on may still hold it.
    fn planned(&self, meeting: Meeting, record: &Record) -> Planned {
        let here = |id: &&String| !record.restore_review && self.bot(id).is_some();
        let bot = record.group.members.iter().find(here).cloned().unwrap_or_default();
        Planned { meeting, done: bot.is_empty(), bot, from: self.now as i64 / 1000, instead_of: None }
    }

    fn fresh(&self, id: GroupChatId, old: &Old, messages: &[&Said], planned: Option<&Planned>) -> GroupChat {
        let group = &old.record.group;
        let created = millis(&group.created).unwrap_or(self.now);
        let purpose = group.purpose.clone().filter(|text| !text.trim().is_empty());
        // (A chat nobody wrote in waits for the first message, which says what it's for.)
        let empty = messages.is_empty() && !old.unread;
        let mut chat = GroupChat {
            kuvo: 2,
            group_chat: GroupChatRef { host: self.host.clone(), id },
            creator: Creator::User,
            leader: String::new(),
            name: group.name.clone(),
            named: false,
            deleted: false,
            item: None,
            purpose: (!empty).then(|| old.purpose()),
            asked_of: None,
            created_at: created,
            updated_at: self.now,
            // Never one it had before, also when it comes back after it was deleted here: its
            // turns and mail are named by it.
            revision: self.now,
            state: if empty { GroupChatState::AwaitingPurpose } else { GroupChatState::Resting },
            rest: (!empty).then_some(Rest { reason: RestReason::Answered, at: self.now, member: None, stopped: false }),
            members: vec![],
            agenda: vec![],
            messages: vec![],
            brought: vec![],
            viewed_through: 0,
            asked: vec![],
            unheard: None,
            wishes: vec![],
            scopes: vec![],
            reserved: vec![],
            unposted: vec![],
            leader_due: false,
            alone: 0,
            again: None,
            grant: None,
            limited: None,
            requests: vec![],
            checks: vec![],
            results: vec![],
            outbox: vec![],
            partings: vec![],
            starting_titles: Default::default(),
            receipts: vec![],
        };
        self.join(&mut chat, group, messages);
        let there = |m: &&Member| m.admission.status != Admission::Failed;
        if let Some(MemberSpec::Bot(bot)) = chat.members.iter().find(there).or(chat.members.first()).map(|m| &m.spec) {
            chat.leader = bot.clone();
        }
        self.add(&mut chat, old, messages);
        let mut notices = vec![];
        if let Some(purpose) = purpose.filter(|_| empty) {
            notices.push(format!("What this group chat is for: {purpose}"));
        }
        if old.unread {
            notices.push(UNREAD.into());
        }
        if let Some(planned) = planned {
            notices.push(self.meeting_words(planned));
        }
        let at = chat.messages.last().map_or(created, |m| m.at);
        self.notices(&mut chat, notices, at);
        chat
    }

    /// Those in the old chat that aren't in this one. A bot of another computer joins with the next
    /// message; one that left keeps its name on what it said.
    fn join(&self, chat: &mut GroupChat, group: &Group, messages: &[&Said]) {
        let mut seen: HashSet<_> = chat.members.iter()
            .filter_map(|m| match &m.spec { MemberSpec::Bot(id) => Some(id.clone()), _ => None })
            .collect();
        let named = |m: &&Said| m.tasks.iter().flatten().map(|part| part.bot.clone()).chain(m.author.clone()).collect::<Vec<_>>();
        let gone = messages.iter().flat_map(named).map(|id| (id, false));
        for member in &mut chat.members {
            let MemberSpec::Bot(id) = &member.spec else { continue };
            if member.admission.status == Admission::Failed && member.admission.reason.as_deref() == Some(OUT) && group.members.contains(id) {
                // Added again.
                let here = self.bot(id);
                member.admission.status = if here.is_some() { Admission::Joined } else { Admission::Pending };
                member.admission.reason = None;
                if let Some(bot) = here {
                    member.name = bot.name().to_owned();
                    member.computer_name = Some(self.computer.clone());
                    member.admission.computer = Some(self.host.clone());
                    member.admission.conversation = Some(bot.session);
                } else if member.name == LEFT {
                    member.name.clear();
                }
            }
        }
        let all: Vec<_> = group.members.iter().map(|id| (id.clone(), true)).chain(gone).collect();
        let last = messages.last().map_or(0, |_| chat.messages.len() + messages.len()) as u64;
        for (id, stays) in all {
            if id.is_empty() || !seen.insert(id.clone()) {
                continue;
            }
            let here = self.bot(&id);
            let status = match &here {
                _ if !stays => Admission::Failed,
                Some(_) => Admission::Joined,
                None => Admission::Pending,
            };
            let joined = here.as_ref().filter(|_| status == Admission::Joined);
            chat.members.push(Member {
                name: match &here {
                    Some(bot) => bot.name().to_owned(),
                    None if status == Admission::Failed => LEFT.into(),
                    // Its computer says it.
                    None => String::new(),
                },
                spec: MemberSpec::Bot(id.clone()),
                computer_name: joined.map(|_| self.computer.clone()),
                model: None,
                admission: AdmissionReceipt {
                    operation: format!("{}_admit_{}_{}", chat.group_chat.id, chat.revision, chat.members.len()),
                    member: Some(MemberId::Bot(id)),
                    status,
                    computer: joined.map(|_| self.host.clone()),
                    conversation: joined.map(|bot| bot.session.clone()),
                    reason: (status == Admission::Failed).then(|| OUT.into()),
                },
                invited_at: None,
                unavailable: None,
                read_through: last.saturating_sub(RECENT),
            });
        }
    }

    fn add(&self, chat: &mut GroupChat, old: &Old, messages: &[&Said]) {
        if messages.is_empty() {
            return;
        }
        // (It waited for its first message, and here it is.)
        if chat.state == GroupChatState::AwaitingPurpose {
            chat.purpose = Some(old.purpose());
            chat.state = GroupChatState::Resting;
            chat.rest = Some(Rest { reason: RestReason::Answered, at: self.now, member: None, stopped: false });
        }
        let viewed = old.record.group.viewed.as_deref().and_then(millis).unwrap_or(0);
        let mut seen = chat.messages.last().map_or(0, |m| m.sequence) == chat.viewed_through;
        let mut unfinished = old.record.unfinished();
        let mut at = chat.messages.last().map_or(chat.created_at, |m| m.at);
        for said in messages {
            at = millis(&said.time).unwrap_or(at);
            let author = said.author.clone().map(MemberId::Bot);
            seen &= author.is_none() || said.kind == "note" || at <= viewed;
            let (kind, text) = match said.kind.as_str() {
                "meeting" => (MessageKind::Notice, format!("Meeting: {}", said.text)),
                "note" => (MessageKind::Notice, said.text.clone()),
                _ if author.is_none() => (MessageKind::User, said.text.clone()),
                _ => (MessageKind::Speech, said.text.clone()),
            };
            let author = author.filter(|_| kind == MessageKind::Speech);
            let sequence = { let row = chat.post(kind, author, text); row.at = at; row.sequence };
            if seen {
                chat.viewed_through = sequence;
            }
            let parts = said.tasks.as_deref().unwrap_or_default();
            if !parts.is_empty() {
                unfinished |= parts.iter().any(|part| part.state == "waiting");
                let words = parts.iter().map(|part| part_words(chat, part)).collect::<Vec<_>>().join("\n");
                self.notices(chat, vec![words], at);
            }
        }
        if unfinished {
            self.notices(chat, vec!["This group chat was still going on when Kuvo was updated. Write a message to take it up again.".into()], at);
        }
        chat.brought = messages.iter().map(|m| m.id.clone()).collect();
    }

    /// Kuvo's own lines. They make nothing unread that was read.
    fn notices(&self, chat: &mut GroupChat, words: Vec<String>, at: u64) {
        for text in words {
            let seen = chat.messages.last().map_or(0, |m| m.sequence) == chat.viewed_through;
            let row = chat.post(MessageKind::Notice, None, text);
            row.at = at;
            let sequence = row.sequence;
            if seen {
                chat.viewed_through = sequence;
            }
        }
    }

    fn meeting_words(&self, planned: &Planned) -> String {
        let topic = &planned.meeting.topic;
        let Some(bot) = self.bot(&planned.bot) else {
            return format!("The meeting “{topic}” isn’t planned any more. Ask a bot here to plan it.");
        };
        match planned.when(&clock::zone_of(&bot.folder), planned.from) {
            Some(_) => format!("The meeting “{topic}” goes into {}’s schedule once this update has settled.", bot.name()),
            None => format!("The meeting “{topic}” was planned for a time that has passed."),
        }
    }

    /// Puts each meeting in its bot's schedule, once. Only after the update can't be gone back from:
    /// the version before would hold the meeting itself as well. What couldn't be planned yet, and why.
    fn plan_meetings(&self) -> Vec<String> {
        let mut left = Vec::new();
        for (old, id) in self.ids().unwrap_or_default() {
            let done = (|| {
                let Some(mut note) = self.note(&old)? else { return Ok(()) };
                let Some(planned) = note.meeting.as_mut().filter(|planned| !planned.done) else { return Ok(()) };
                match self.store.load(&id) {
                    // Deleted, and its meeting with it.
                    Ok(chat) if chat.deleted => (),
                    Err(GroupChatError::Missing) => (),
                    Ok(chat) => self.plan(&chat, planned)?,
                    Err(error) => return Err(error),
                }
                planned.done = true;
                self.save_note(&old, &note)
            })();
            if let Err(error) = done {
                left.push(format!("Kuvo could not plan the meeting of the group chat {old} yet: {error}"));
            }
        }
        left
    }

    fn plan(&self, chat: &GroupChat, planned: &Planned) -> Reply<()> {
        let places = Places::of(self.home);
        if let Some(before) = &planned.instead_of
            && let Some(bot) = self.bot(&before.bot)
        {
            changes::call_off(&places, &bot.id, &before.letters(&chat.group_chat.id)?).map_err(io::Error::from)?;
        }
        // (Whoever had it may have gone since.)
        let others = chat.members.iter().filter(|m| m.admission.status == Admission::Joined)
            .filter_map(|m| match &m.spec { MemberSpec::Bot(id) => self.bot(id), _ => None });
        let Some(bot) = self.bot(&planned.bot).into_iter().chain(others).next() else { return Ok(()) };
        let Some(due) = planned.when(&clock::zone_of(&bot.folder), planned.from) else { return Ok(()) };
        let every = planned.meeting.every.as_deref();
        let leads = chat.leader == bot.id;
        let link = serde_json::json!({ "group_chat": chat.group_chat });
        let topic = &planned.meeting.topic;
        let how = if leads {
            "You lead it. Take the topic up there with group_chat_plan"
        } else {
            "Take the topic up there with group_chat_say, so its leader goes on with it"
        };
        let note = format!("It’s time for the meeting of the group chat “{}”. Its topic: {topic}\n\n{how}, and give {link}.", chat.name);
        let summary = format!("Meeting in {}: {}", chat.name, listing::one_line(topic, 80));
        let letters = planned.letters(&chat.group_chat.id)?;
        Ok(changes::plan_for(&places, &bot.id, &letters, due, every, summary, &note).map_err(io::Error::from)?)
    }
}

impl Planned {
    /// Its name in a schedule: always the same, so one that was added and not noted is found again.
    fn letters(&self, chat: &GroupChatId) -> Reply<String> {
        let Meeting { next, topic, every, at, weekday } = &self.meeting;
        let once = every.is_none().then_some(next);
        Ok(service::digest(&("meeting", chat, topic, every, at, weekday, once))?[..12].to_owned())
    }

    /// When it's next held, in seconds. None: only once, and that has passed.
    fn when(&self, zone: &TimeZone, now: i64) -> Option<i64> {
        let due = self.meeting.next.parse::<Timestamp>().ok()?.as_second();
        let Some(every) = self.meeting.every.as_deref().filter(|every| clock::repeats(every)) else {
            return (due > now).then_some(due);
        };
        if due > now {
            return Some(due);
        }
        let days = every == "weekdays" || every.ends_with(['d', 'w']);
        let repeat = match self.meeting.at.filter(|at| days && *at < 1440) {
            Some(at) => {
                const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
                let day = self.meeting.weekday.filter(|_| every.ends_with('w'))
                    .and_then(|day| DAYS.get(usize::from(day).checked_sub(1)?)).unwrap_or(&"");
                clock::kept(zone, due, &format!("{every}@{day}{:02}{:02}", at / 60, at % 60))
            }
            None => clock::kept(zone, due, every),
        };
        Some(clock::next(zone, due, &repeat, now))
    }
}

fn note_path(home: &Path, old: &str) -> PathBuf {
    home.join("group_chats/earlier").join(format!("{old}.json"))
}

fn saved_note(home: &Path, old: &str) -> Reply<Option<Note>> {
    let Some(bytes) = files::read(&note_path(home, old))? else { return Ok(None) };
    let note: Note = serde_json::from_slice(&bytes)?;
    if note.kuvo != 1 {
        return Err(GroupChatError::Version(note.kuvo));
    }
    Ok(Some(note))
}

fn old_id(id: &GroupChatId) -> Option<String> {
    let old = format!("grp_{}", id.as_str().strip_prefix("group_chat_grp")?);
    (GroupChatId::of_earlier(&old).as_ref() == Some(id)).then_some(old)
}

/// Whether anything there was of the deleted chat beside its record is still here.
pub(super) fn remains(home: &Path, id: &GroupChatId) -> bool {
    let pinned = kuvo_store::pins::read(home).is_ok_and(|pins| pins.said().any(|(pin, said)| pin == id.as_str() && kuvo_store::pins::place_of(&said).flatten().is_some()));
    pinned || old_id(id).is_some_and(|old| {
        [home.join("groups").join(&old), note_path(home, &old)].iter().any(|path| path.symlink_metadata().is_ok())
    })
}

/// The conversations 0.7.2 made here for the bots of the chat, which no list shows: each with its bot, and
/// the chat's old ID.
pub(super) fn seats(home: &Path, id: &GroupChatId) -> Option<(String, Vec<(String, String)>)> {
    let old = old_id(id)?;
    let bytes = files::read(&home.join("groups").join(&old).join("group.json")).ok()??;
    let record: Value = serde_json::from_slice(&bytes).ok()?;
    let seats = record["group"]["seats"].as_object()?.iter()
        .filter_map(|(bot, seat)| Some((bot.clone(), seat.as_str()?.to_owned())));
    Some((old, seats.collect()))
}

/// The chat was deleted: nothing of the old one stays either. Its note goes last, so what couldn't be
/// removed is tried again.
pub(super) fn erase(home: &Path, id: &GroupChatId) -> Reply<()> {
    let Some(old) = old_id(id) else { return Ok(()) };
    files::remove_tree_synced(&home.join("groups").join(&old))?;
    // What each bot kept of it.
    for bot in files::list_checked(&home.join("bots"))? {
        files::remove_file_synced(&home.join("bots").join(bot).join("groups").join(format!("{old}.md")))?;
    }
    Ok(files::remove_file_synced(&note_path(home, &old))?)
}

/// The chat was deleted: the meeting that came along with it goes, whoever here has it.
pub(super) fn call_off_meeting(home: &Path, id: &GroupChatId) -> Reply<()> {
    let Some(old) = old_id(id) else { return Ok(()) };
    let Some(planned) = saved_note(home, &old)?.and_then(|note| note.meeting) else { return Ok(()) };
    // (One that can't be asked now keeps none of the others waiting: all of it is tried again.)
    let mut asked = Ok(());
    // (Also those it was planned for before.)
    for planned in std::iter::successors(Some(&planned), |planned| planned.instead_of.as_deref()) {
        let letters = planned.letters(id)?;
        for name in kuvo_store::files::list_checked(&home.join("bots"))? {
            if let Some(bot) = name.to_str().and_then(|name| BotHere::read(&home.join("bots"), name)) {
                asked = asked.and(changes::call_off(&Places::of(home), &bot.id, &letters).map_err(io::Error::from));
            }
        }
    }
    Ok(asked?)
}

/// After the update can't be gone back from.
pub(super) fn follow_trial(home: PathBuf, store: Arc<Store>, host: String, computer: String) {
    if !home.join("group_chats/earlier").is_dir() {
        return;
    }
    tokio::spawn(async move {
        // (Nor before the wake-ups are kept for good: until then each start takes in the older files afresh.)
        while kuvo_store::kuvo_updates::on_trial(&home) || kuvo_store::wakes::from_files::tried(&home).unwrap_or(true) {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
        let mut said = Vec::new();
        loop {
            let (home, store, host, computer) = (home.clone(), store.clone(), host.clone(), computer.clone());
            let left = tokio::task::spawn_blocking(move || {
                OldGroups { home: &home, store: &store, host, computer, now: kuvo_store::now_ms() as u64 }.plan_meetings()
            }).await.unwrap_or_default();
            if left.is_empty() {
                return;
            }
            if left != said {
                left.iter().for_each(|why| eprintln!("{why}"));
                said = left;
            }
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    });
}

fn part_words(chat: &GroupChat, part: &Part) -> String {
    let name = chat.member(&MemberId::Bot(part.bot.clone())).map(|m| m.name.as_str())
        .filter(|name| !name.is_empty()).unwrap_or("A bot");
    let state = match part.state.as_str() {
        "done" => "Done".into(),
        "failed" => "Didn’t finish".into(),
        "working" => format!("Goes on in {name}’s own conversation"),
        _ => "Not started".into(),
    };
    format!("{name}: {} ({state})", part.task)
}

fn stamp(folder: &Path) -> io::Result<String> {
    let of = |name: &str| match fs::metadata(folder.join(name)) {
        Ok(meta) => {
            let at = meta.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            Ok(format!("{}:{}", meta.len(), at.as_nanos()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok("none".into()),
        Err(error) => Err(error),
    };
    Ok(format!("{} {}", of("group.json")?, of("messages.json")?))
}

/// None: there's no chat here that this version could read.
fn read(folder: &Path, id: &str) -> Reply<Option<Old>> {
    let Some(bytes) = files::read(&folder.join("group.json"))? else { return Ok(None) };
    let record: Record = serde_json::from_slice(&bytes)?;
    if record.kuvo > 1 {
        return Err(GroupChatError::Version(record.kuvo));
    }
    if record.group.id != id {
        return Err(GroupChatError::Conflict);
    }
    let rows: Option<Vec<Value>> = match files::read(&folder.join("messages.json"))? {
        Some(bytes) => serde_json::from_slice(&bytes).ok(),
        // (0.7.2 writes it before the chat's own file, also for a chat without messages.)
        None => None,
    };
    let mut unread = rows.is_none();
    let mut messages: Vec<Said> = rows.unwrap_or_default().into_iter()
        .filter_map(|row| serde_json::from_value(row).inspect_err(|_| unread = true).ok())
        .collect();
    if let Some(undo) = &record.pending_undo
        && messages.get(undo.remaining).is_some_and(|m| m.id == undo.message)
    {
        messages.truncate(undo.remaining);
    }
    let mut ids = HashSet::new();
    messages.retain(|m| ids.insert(m.id.clone()));
    Ok(Some(Old { record, messages, unread }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_store::wakes::{Database, Place, Wake, from_files};
    use serde_json::json;

    const OLD: &str = "grp_7k2m9x";
    // (As 0.7.2's own store wrote them.)
    const GROUP: &str = include_str!("../../tests/group_chats/old/grp_7k2m9x/group.json");
    const MESSAGES: &str = include_str!("../../tests/group_chats/old/grp_7k2m9x/messages.json");
    const NOW: u64 = 1_798_200_000_000;

    struct Computer {
        home: tempfile::TempDir,
        store: Store,
        starts: std::cell::Cell<u64>,
    }

    impl Computer {
        /// With Mira. Scout is on another computer.
        fn new() -> Self {
            let home = tempfile::tempdir().unwrap();
            let store = Store::new(home.path());
            let computer = Self { home, store, starts: Default::default() };
            let taken = from_files::take_in(computer.home.path(), 0).unwrap();
            from_files::settle(computer.home.path(), 0, &taken).unwrap();
            computer.bot("bot_mira", "Mira");
            computer.write("group.json", &serde_json::from_str(GROUP).unwrap());
            computer.write("messages.json", &serde_json::from_str(MESSAGES).unwrap());
            computer
        }
        fn bot(&self, id: &str, name: &str) {
            let folder = self.home.path().join("bots").join(id);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("bot.json"), json!({"kuvo":1,"id":id,"name":name}).to_string()).unwrap();
            fs::write(folder.join("session"), format!("ses_{name}")).unwrap();
        }
        fn path(&self, name: &str) -> PathBuf {
            self.home.path().join("groups").join(OLD).join(name)
        }
        fn write(&self, name: &str, value: &Value) {
            files::write_atomic(&self.path(name), &serde_json::to_vec_pretty(value).unwrap()).unwrap();
        }
        fn old(&self) -> (Vec<u8>, Vec<u8>) {
            (fs::read(self.path("group.json")).unwrap(), fs::read(self.path("messages.json")).unwrap())
        }
        /// What 0.7.2 writes after it was gone back to.
        fn say(&self, id: &str, text: &str) {
            let mut messages: Vec<Value> = serde_json::from_slice(&self.old().1).unwrap();
            messages.push(json!({"id":id,"text":text,"time":"2026-12-24T10:00:00Z","kind":"message"}));
            self.write("messages.json", &messages.into());
        }
        fn old_groups(&self) -> OldGroups<'_> {
            self.starts.set(self.starts.get() + 1);
            OldGroups { home: self.home.path(), store: &self.store, host: "keyA".into(), computer: "Atlas".into(), now: NOW + self.starts.get() }
        }
        fn start(&self) {
            self.old_groups().bring();
        }
        fn id(&self) -> GroupChatId {
            GroupChatId::of_earlier(OLD).unwrap()
        }
        fn chat(&self) -> GroupChat {
            self.store.load(&self.id()).unwrap()
        }
        fn delete(&self) {
            struct Nobody;
            impl runner::Host for Nobody {
                fn member(&self, _: &GroupChatRef, _: &MemberSpec, _: &str) -> Reply<Member> {
                    Err(GroupChatError::Missing)
                }
            }
            let mut chat = self.chat();
            let was = chat.revision;
            chat.revision += 1;
            let command = serde_json::from_value(json!({"action":"delete","body":{"operation":"delete","groupChat":chat.group_chat}})).unwrap();
            chat.apply(&Nobody, Command::Client { origin: "keyA".into(), command, files: vec![] }).unwrap();
            self.store.save(&chat, Some(was)).unwrap();
            call_off_meeting(self.home.path(), &self.id()).unwrap();
        }
        fn gone(&self) -> bool {
            let chat = self.chat();
            chat.deleted && chat.messages.is_empty() && chat.name.is_empty()
        }
        fn change(&self, change: impl FnOnce(&mut Value)) {
            let mut group: Value = serde_json::from_slice(&self.old().0).unwrap();
            change(&mut group);
            self.write("group.json", &group);
        }
        fn wakes(&self) -> Vec<String> {
            self.wakes_of("bot_mira").into_iter().map(|wake| wake.name).collect()
        }
        fn wakes_of(&self, bot: &str) -> Vec<Wake> {
            Database::of(self.home.path()).read(|tables| tables.wakes(bot)).unwrap()
        }
    }

    fn texts(chat: &GroupChat) -> Vec<&str> {
        chat.messages.iter().map(|m| m.text.as_str()).collect()
    }

    #[test]
    fn a_group_chat_of_0_7_2_opens_as_one_of_todays_with_all_it_had() {
        let computer = Computer::new();
        let before = computer.old();
        pins::change(computer.home.path(), |pins| {
            pins.pin(OLD, None, &pins::Now { chief: None, there: &|_| true }).unwrap();
        }).unwrap();
        computer.start();

        let chat = computer.chat();
        assert_eq!((chat.name.as_str(), chat.purpose.as_deref(), chat.leader.as_str()), ("Release", Some("Ship it"), "bot_mira"));
        assert_eq!(chat.group_chat.host, "keyA");
        let members: Vec<_> = chat.members.iter().map(|m| (m.name.as_str(), m.admission.status, m.admission.conversation.as_deref())).collect();
        assert_eq!(members, [
            ("Mira", Admission::Joined, Some("ses_Mira")),
            ("", Admission::Pending, None),
            (LEFT, Admission::Failed, None),
        ]);
        let mira = Some(MemberId::Bot("bot_mira".into()));
        let said: Vec<_> = chat.messages.iter().map(|m| (m.kind, m.author.clone(), m.text.as_str())).collect();
        assert_eq!(said, [
            (MessageKind::User, None, "Can we ship on Friday?"),
            (MessageKind::Speech, mira.clone(), "The build passes."),
            (MessageKind::Notice, None, "Scout couldn’t answer: the coding agents aren’t running."),
            (MessageKind::Speech, Some(MemberId::Bot("bot_gone".into())), "The notes are missing."),
            (MessageKind::Speech, mira, "Friday, once the notes are written."),
            (MessageKind::Notice, None, "A bot: Write the notes (Not started)\nMira: Tag the release (Done)"),
            (MessageKind::Notice, None, "Meeting: Where things stand"),
            (MessageKind::Speech, Some(MemberId::Bot("bot_scout".into())), "Notes are half done."),
            (MessageKind::Notice, None, "This group chat was still going on when Kuvo was updated. Write a message to take it up again."),
            (MessageKind::Notice, None, "The meeting “Where things stand” goes into Mira’s schedule once this update has settled."),
        ]);
        assert!(chat.messages.iter().zip(1..).all(|(m, n)| m.sequence == n));
        assert_eq!(chat.messages[0].at, millis("2026-12-14T09:00:00Z").unwrap());
        // Scout's report came after the person last looked.
        assert_eq!(chat.viewed_through, 7);
        // It rests, and nobody is asked or told anything.
        assert_eq!(chat.state, GroupChatState::Resting);
        assert!(chat.outbox.is_empty() && chat.grant.is_none() && chat.asked.is_empty() && !chat.leader_due);
        assert_eq!(pins::read(computer.home.path()).unwrap().order(&pins::Now { chief: None, there: &|id| id != OLD }), [chat.group_chat.id.as_str()]);

        assert_eq!(computer.old(), before, "0.7.2 finds its chat as it left it");
        computer.start();
        assert_eq!(computer.chat(), chat, "a second start changes nothing");
    }

    #[test]
    fn one_cut_off_between_its_two_files_comes_along_once() {
        let computer = Computer::new();
        // Cut off before the chat was there: only its folder and a draft are.
        let folder = computer.home.path().join("group_chats").join(computer.id().as_str());
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(".tmpDraft"), "{").unwrap();
        assert_eq!(computer.store.list().unwrap(), []);
        computer.start();
        let chat = computer.chat();
        // Cut off after the chat, before its note.
        let note = note_path(computer.home.path(), OLD);
        fs::remove_file(&note).unwrap();
        computer.start();
        assert_eq!(computer.chat(), chat);
        // The same with messages that were added.
        let before = fs::read(&note).unwrap();
        computer.say("gm_8", "Still on for Friday?");
        computer.start();
        let chat = computer.chat();
        fs::write(&note, before).unwrap();
        computer.start();
        assert_eq!(computer.chat(), chat);
        assert_eq!(texts(&chat).iter().filter(|text| **text == "Still on for Friday?").count(), 1);
    }

    #[test]
    fn nothing_comes_twice_while_its_note_cant_be_written() {
        let computer = Computer::new();
        let pins = computer.home.path().join(kuvo_store::settings_store::FILE);
        fs::create_dir_all(pins.parent().unwrap()).unwrap();
        fs::write(&pins, "No database. ".repeat(100)).unwrap();
        computer.start();
        // Unreadable pins hold up nothing, and are changed once they can be.
        let note = note_path(computer.home.path(), OLD);
        assert!(fs::read_to_string(&note).unwrap().contains("pin_left"));
        fs::remove_file(&pins).unwrap();
        computer.start();
        assert!(!fs::read_to_string(&note).unwrap().contains("pin_left"));
        // Cut off before the note time after time, with something new each time.
        for (id, text) in [("gm_8", "Once"), ("gm_9", "Twice"), ("gm_10", "Three times")] {
            fs::remove_file(&note).unwrap();
            computer.say(id, text);
            computer.start();
        }
        fs::remove_file(&note).unwrap();
        computer.start();
        let chat = computer.chat();
        for text in ["Can we ship on Friday?", "Once", "Twice", "Three times"] {
            assert_eq!(texts(&chat).iter().filter(|said| **said == text).count(), 1, "{text}");
        }
    }

    #[test]
    fn an_empty_one_written_in_later_rests_and_a_bot_added_again_is_a_member() {
        let computer = Computer::new();
        let messages: Value = serde_json::from_slice(&computer.old().1).unwrap();
        computer.write("messages.json", &json!([]));
        computer.change(|group| { group["talking"] = false.into(); group["group"]["purpose"] = Value::Null; });
        computer.start();
        assert_eq!(computer.chat().state, GroupChatState::AwaitingPurpose);
        computer.write("messages.json", &messages);
        computer.start();
        let chat = computer.chat();
        assert_eq!((chat.state, chat.purpose.as_deref()), (GroupChatState::Resting, Some("Can we ship on Friday?")));

        let gone = |chat: &GroupChat| chat.members.iter().find(|m| m.spec == MemberSpec::Bot("bot_gone".into())).unwrap().clone();
        assert_eq!(gone(&chat).admission.status, Admission::Failed);
        computer.bot("bot_gone", "Neon");
        computer.change(|group| group["group"]["members"] = json!(["bot_mira", "bot_gone"]));
        computer.start();
        let back = gone(&computer.chat());
        assert_eq!((back.name.as_str(), back.admission.status, back.admission.reason), ("Neon", Admission::Joined, None));
    }

    #[test]
    fn another_meeting_takes_the_place_of_the_first() {
        let computer = Computer::new();
        computer.start();
        computer.old_groups().plan_meetings();
        let first = computer.wakes();
        // The same one, held once by 0.7.2 meanwhile.
        computer.change(|group| group["group"]["meeting"]["next"] = "2030-01-14T09:00:00Z".into());
        computer.start();
        computer.old_groups().plan_meetings();
        assert_eq!(computer.wakes(), first);
        computer.change(|group| group["group"]["meeting"] = json!({"next":"2030-03-01T09:00:00Z","topic":"Launch"}));
        for _ in 0..2 {
            computer.start();
            computer.old_groups().plan_meetings();
        }
        let now = computer.wakes();
        assert!(now.len() == 1 && now != first, "{now:?}");
        assert_eq!(texts(&computer.chat()).last(), Some(&"The meeting “Launch” goes into Mira’s schedule once this update has settled."));
    }

    #[test]
    fn a_meeting_goes_to_another_bot_when_its_own_has_gone_and_one_from_a_backup_to_nobody() {
        let computer = Computer::new();
        computer.bot("bot_scout", "Scout");
        computer.start();
        fs::remove_dir_all(computer.home.path().join("bots/bot_mira")).unwrap();
        computer.old_groups().plan_meetings();
        assert_eq!(computer.wakes_of("bot_scout").len(), 1);

        let computer = Computer::new();
        computer.change(|group| group["restoreReview"] = true.into());
        computer.start();
        computer.old_groups().plan_meetings();
        assert_eq!(computer.wakes(), Vec::<String>::new());
        assert_eq!(texts(&computer.chat()).last(), Some(&"The meeting “Where things stand” isn’t planned any more. Ask a bot here to plan it."));
    }

    #[test]
    fn a_deleted_chats_meeting_goes_though_another_bots_wake_ups_cant_be_read() {
        let computer = Computer::new();
        computer.bot("bot_a", "Ada");
        computer.bot("bot_z", "Zoe");
        computer.start();
        computer.old_groups().plan_meetings();
        assert_eq!(computer.wakes().len(), 1);
        let unread = |ids: &str| Database::of(computer.home.path()).write(|tables| tables.put_state("unread", ids)).unwrap();
        unread(r#"["bot_a","bot_z"]"#);
        assert!(call_off_meeting(computer.home.path(), &computer.id()).is_err(), "it's tried again");
        assert_eq!(computer.wakes(), Vec::<String>::new());
        unread("[]");
        call_off_meeting(computer.home.path(), &computer.id()).unwrap();
    }

    #[test]
    fn what_0_7_2_writes_after_a_failed_update_is_added_at_the_end_once() {
        let computer = Computer::new();
        computer.start();
        // Written here before the update failed.
        let mut chat = computer.chat();
        let was = chat.revision;
        chat.revision += 1;
        chat.post(MessageKind::User, None, "From today’s Kuvo".into());
        chat.viewed_through = chat.messages.last().unwrap().sequence;
        computer.store.save(&chat, Some(was)).unwrap();
        let had = texts(&chat).len();

        // The same words as one it has, under an ID of its own.
        computer.say("gm_8", "Can we ship on Friday?");
        computer.say("gm_9", "Then on Monday.");
        let mut group: Value = serde_json::from_slice(&computer.old().0).unwrap();
        group["talking"] = false.into();
        group["group"]["name"] = "Release 2".into();
        group["group"]["members"] = json!(["bot_mira", "bot_scout", "bot_new"]);
        computer.write("group.json", &group);
        computer.start();
        computer.start();
        let chat = computer.chat();
        assert_eq!(texts(&chat)[had - 1..], ["From today’s Kuvo", "Can we ship on Friday?", "Then on Monday."]);
        assert_eq!(chat.viewed_through, chat.messages.last().unwrap().sequence);
        assert_eq!(chat.name, "Release 2");
        assert_eq!(chat.members.len(), 4);
        assert!(chat.outbox.is_empty() && !chat.leader_due);
    }

    /// Its old folder couldn't be removed.
    #[test]
    fn a_deleted_one_stays_deleted_until_something_new_is_written_in_it() {
        let computer = Computer::new();
        computer.start();
        let first = computer.chat();
        computer.delete();
        // Its note was never written.
        let note = note_path(computer.home.path(), OLD);
        let noted = fs::read(&note).unwrap();
        fs::remove_file(&note).unwrap();
        computer.start();
        assert!(computer.gone());
        fs::write(&note, noted).unwrap();
        computer.start();
        assert!(computer.gone());
        // Written again without a change, as 0.7.2 does when it's looked at.
        computer.write("group.json", &serde_json::from_slice(&computer.old().0).unwrap());
        computer.start();
        assert!(computer.gone());

        computer.say("gm_8", "Are you there?");
        computer.start();
        let chat = computer.chat();
        // With what was said before, and never under a revision it had.
        assert_eq!(texts(&chat)[..8], texts(&first)[..8]);
        assert!(texts(&chat).contains(&"Are you there?"));
        assert!(chat.revision > first.revision);
        computer.delete();
        computer.start();
        assert!(computer.gone());
    }

    #[test]
    fn nothing_of_a_deleted_one_stays() {
        let computer = Computer::new();
        let home = computer.home.path();
        let recap = |group: &str| home.join(format!("bots/bot_mira/groups/{group}.md"));
        fs::create_dir_all(recap(OLD).parent().unwrap()).unwrap();
        for group in [OLD, "grp_other"] {
            fs::write(recap(group), "What was said").unwrap();
        }
        fs::create_dir_all(home.join("groups/grp_other")).unwrap();
        computer.start();
        computer.delete();
        assert!(remains(home, &computer.id()));
        erase(home, &computer.id()).unwrap();
        assert!(!remains(home, &computer.id()) && !recap(OLD).exists());
        assert!(home.join("groups/grp_other").exists() && recap("grp_other").exists());
        computer.start();
        assert!(computer.gone());
        // One made today has nothing of this kind.
        let today: GroupChatId = "group_chat_0123".parse().unwrap();
        assert!(!remains(home, &today));
        erase(home, &today).unwrap();
        assert!(recap("grp_other").exists());
    }

    #[test]
    fn a_meeting_is_planned_once_and_never_again_once_it_was_taken_away() {
        let computer = Computer::new();
        computer.start();
        assert_eq!(computer.wakes(), Vec::<String>::new(), "not while the update can fail");
        computer.old_groups().plan_meetings();
        let planned = computer.wakes();
        assert_eq!(planned.len(), 1);
        assert!(planned[0].starts_with("1893996000-") && planned[0].contains("-1w@Mon"), "{planned:?}");
        let wake = computer.wakes_of("bot_mira").remove(0);
        let note = wake.note;
        assert!(note.contains("“Release”") && note.contains("Where things stand") && note.contains("group_chat_plan") && note.contains(computer.id().as_str()), "{note}");
        // Cut off after it was planned, before that was noted.
        let mut cut: Value = serde_json::from_slice(&fs::read(note_path(computer.home.path(), OLD)).unwrap()).unwrap();
        cut["meeting"]["done"] = false.into();
        fs::write(note_path(computer.home.path(), OLD), cut.to_string()).unwrap();
        computer.old_groups().plan_meetings();
        assert_eq!(computer.wakes(), planned);

        Database::of(computer.home.path()).write(|tables| tables.remove_wake("bot_mira", &wake.letters)).unwrap();
        computer.say("gm_8", "Still meeting?");
        computer.start();
        computer.old_groups().plan_meetings();
        assert_eq!(computer.wakes(), Vec::<String>::new());
    }

    #[test]
    fn a_meeting_due_as_kuvo_updates_is_held_late_and_then_at_its_own_time() {
        let computer = Computer::new();
        let now = kuvo_store::now_ms() / 1000;
        let (due, minute) = (now - 120, (now - 120).rem_euclid(86_400) / 60);
        computer.change(|group| group["group"]["meeting"] = json!({
            "next": Timestamp::from_second(due).unwrap().to_string(), "topic": "Launch", "every": "1w"}));
        OldGroups { now: (due as u64 - 60) * 1000, ..computer.old_groups() }.bring();
        fs::write(computer.home.path().join("bots/bot_mira/timezone"), "UTC").unwrap();
        // While the bot moves it waits, and is looked at again.
        let hold = |hold: Option<&str>| Database::of(computer.home.path())
            .write(|tables| tables.put_place(&Place { id: "bot_mira".into(), hold: hold.map(Into::into), ..Place::default() })).unwrap();
        hold(Some("moving:mov_a"));
        assert_eq!(computer.old_groups().plan_meetings().len(), 1);
        assert_eq!(computer.wakes(), Vec::<String>::new());
        hold(None);
        assert_eq!(computer.old_groups().plan_meetings(), Vec::<String>::new());
        let wake = computer.wakes_of("bot_mira").remove(0);
        assert!((now + 55..now + 90).contains(&wake.due.unwrap()), "{wake:?}");
        assert!(wake.repeat.as_deref().unwrap().ends_with(&format!("{:02}{:02}", minute / 60, minute % 60)), "{wake:?}");
        assert_eq!(wake.name, kuvo_store::wakes::name(wake.due, &wake.letters, wake.repeat.as_deref()));
    }

    #[test]
    fn a_deleted_ones_meeting_isnt_held() {
        let computer = Computer::new();
        computer.start();
        computer.delete();
        computer.old_groups().plan_meetings();
        assert_eq!(computer.wakes(), Vec::<String>::new());

        let computer = Computer::new();
        computer.start();
        computer.old_groups().plan_meetings();
        assert_eq!(computer.wakes().len(), 1);
        computer.delete();
        assert_eq!(computer.wakes(), Vec::<String>::new());
    }

    #[test]
    fn a_single_meeting_whose_time_has_passed_only_leaves_its_line() {
        let computer = Computer::new();
        let mut group: Value = serde_json::from_str(GROUP).unwrap();
        group["group"]["meeting"] = json!({"next":"2026-12-20T09:00:00Z","topic":"Launch"});
        computer.write("group.json", &group);
        computer.start();
        computer.old_groups().plan_meetings();
        assert_eq!(computer.wakes(), Vec::<String>::new());
        assert_eq!(texts(&computer.chat()).last(), Some(&"The meeting “Launch” was planned for a time that has passed."));
    }

    #[test]
    fn one_without_messages_waits_for_the_first_and_one_unreadable_says_so() {
        let computer = Computer::new();
        let mut group: Value = serde_json::from_str(GROUP).unwrap();
        group["talking"] = false.into();
        group["group"].as_object_mut().unwrap().remove("meeting");
        computer.write("group.json", &group);
        computer.write("messages.json", &json!([]));
        computer.start();
        let chat = computer.chat();
        assert_eq!((chat.state, chat.purpose.as_deref()), (GroupChatState::AwaitingPurpose, None));
        assert_eq!(texts(&chat), ["What this group chat is for: Ship it"]);

        let computer = Computer::new();
        let good = computer.old().1;
        fs::write(computer.path("messages.json"), "[{").unwrap();
        computer.start();
        assert!(texts(&computer.chat())[0].starts_with("Some earlier messages here couldn’t be read."));
        // Readable again: they come along then.
        fs::write(computer.path("messages.json"), good).unwrap();
        computer.start();
        assert!(texts(&computer.chat()).contains(&"Can we ship on Friday?"));

        // They can't be read later on, or are gone: that's said once, and what came along stays.
        let had = texts(&computer.chat()).len();
        for bytes in [Some("[{"), None] {
            match bytes {
                Some(bytes) => fs::write(computer.path("messages.json"), bytes).unwrap(),
                None => fs::remove_file(computer.path("messages.json")).unwrap(),
            }
            computer.start();
            assert_eq!(texts(&computer.chat()).len(), had);
        }
        let computer = Computer::new();
        fs::remove_file(computer.path("messages.json")).unwrap();
        computer.start();
        assert_eq!((computer.chat().state, texts(&computer.chat())[0]), (GroupChatState::Resting, UNREAD));

        // One a newer Kuvo wrote is left alone.
        let computer = Computer::new();
        computer.write("group.json", &json!({"kuvo":2,"group":{}}));
        computer.start();
        assert_eq!(computer.store.list().unwrap(), []);
    }

    /// No conversation here but one, `ses_here`. What's to happen as it's read does once.
    #[derive(Default)]
    struct Conversations(std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>);

    impl kuvo_engine::AttachmentSource for Conversations {
        fn conversations(&self) -> kuvo_engine::AttachmentRead<'_, std::collections::BTreeMap<String, Option<String>>> {
            Box::pin(async { Ok([("ses_here".to_owned(), None)].into()) })
        }
        fn transcript<'a>(&'a self, _: &'a str, _: kuvo_engine::AttachmentVisitor) -> kuvo_engine::AttachmentRead<'a, ()> {
            if let Some(meanwhile) = self.0.lock().unwrap().take() {
                meanwhile();
            }
            Box::pin(async { Ok(()) })
        }
        fn protected(&self, _: &str) -> bool {
            false
        }
    }

    impl Computer {
        /// A file of a conversation that was deleted.
        fn left_behind(&self, session: &str) -> PathBuf {
            let file = self.home.path().join("attachments").join(session).join("copy/plan.png");
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, session).unwrap();
            file
        }
        fn post(store: &Store, id: &GroupChatId, text: String) {
            let was = store.load(id).unwrap();
            let mut chat = GroupChat { revision: was.revision + 1, ..was.clone() };
            chat.post(MessageKind::User, None, text);
            store.save_since(&chat, &was).unwrap();
        }
        async fn clean_up(&self, meanwhile: Option<Box<dyn FnOnce() + Send>>) -> io::Result<()> {
            kuvo_engine::Engine::new(self.home.path().to_owned(), Default::default()).unwrap()
                .with_attachment_source(Arc::new(Conversations(meanwhile.into())), None)
                .reconcile_attachments().await
        }
    }

    #[tokio::test]
    async fn a_conversations_file_named_in_a_group_chat_stays_as_long_as_the_chat_does() {
        let computer = Computer::new();
        let (old, today, nobodys) = (computer.left_behind("ses_old"), computer.left_behind("ses_today"), computer.left_behind("ses_nobodys"));
        computer.say("gm_8", &format!("Look at {}", old.display()));
        computer.start();
        // (What 0.7.2 finds if it's gone back to isn't needed for it.)
        fs::remove_dir_all(computer.home.path().join("groups")).unwrap();
        Computer::post(&computer.store, &computer.id(), format!("And at {}", today.display()));
        computer.clean_up(None).await.unwrap();
        assert_eq!([&old, &today, &nobodys].map(|file| file.exists()), [true, true, false]);

        // One said while it's looked for.
        let (now, nobodys) = (computer.left_behind("ses_now"), computer.left_behind("ses_nobodys"));
        let (home, id, text) = (computer.home.path().to_owned(), computer.id(), format!("This too: {}", now.display()));
        computer.clean_up(Some(Box::new(move || Computer::post(&Store::new(&home), &id, text)))).await.unwrap();
        assert_eq!([&old, &today, &now, &nobodys].map(|file| file.exists()), [true, true, true, false]);

        computer.delete();
        computer.clean_up(None).await.unwrap();
        assert_eq!([&old, &today, &now].map(|file| file.exists()), [false; 3]);
    }

    #[tokio::test]
    async fn no_file_goes_while_the_group_chats_cant_be_read() {
        let computer = Computer::new();
        let left = computer.left_behind("ses_old");
        computer.start();
        rusqlite::Connection::open(computer.home.path().join("group_chats/group_chats-1.sqlite")).unwrap()
            .pragma_update(None, "user_version", 9).unwrap();
        assert!(computer.clean_up(None).await.is_err());
        assert!(left.exists());
    }

    /// How long much of it takes: `cargo test … --release -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn two_hundred_chats_with_a_hundred_thousand_messages() {
        let computer = Computer::new();
        fs::remove_dir_all(computer.home.path().join("groups")).unwrap();
        for chat in 0..200 {
            let folder = computer.home.path().join(format!("groups/grp_big{chat}"));
            fs::create_dir_all(&folder).unwrap();
            let group = json!({"kuvo":1,"status":"active","group":{"id":format!("grp_big{chat}"),"name":format!("Chat {chat}"),
                "members":["bot_mira","bot_scout"],"seats":{},"heard":{},"created":"2026-12-14T08:59:00Z"}});
            let messages: Vec<_> = (0..500).map(|n| json!({"id":format!("gm_{chat}_{n}"),"author":(n % 3 != 0).then_some("bot_mira"),
                "text":"The build passes, and the notes are written. ".repeat(12),"time":"2026-12-14T09:01:00Z","kind":"message"})).collect();
            fs::write(folder.join("group.json"), group.to_string()).unwrap();
            fs::write(folder.join("messages.json"), serde_json::to_vec_pretty(&messages).unwrap()).unwrap();
        }
        for what in ["the first start", "the next start"] {
            let began = std::time::Instant::now();
            computer.start();
            println!("{what}: {:?}", began.elapsed());
        }
        assert_eq!(computer.store.list().unwrap().len(), 200);
    }
}
