//! The durable group record and its separate transcript, shared with earlier releases.
use jiff::Timestamp;
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};
use unicode_segmentation::UnicodeSegmentation;

const VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Group {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    pub members: Vec<String>,
    /// Seats from before bots spoke in their own conversations, retired on each bot's next
    /// turn. Kept, with `seatBoxes` and `agentSeats`, as earlier releases read them; they go once
    /// no computer of a setup runs a release with seats.
    pub seats: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat_boxes: Option<BTreeMap<String, String>>,
    pub heard: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_seats: Option<Vec<String>>,
    pub created: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted: Option<BTreeMap<String, String>>,
    /// The removed draft, keyed by its original message ID, travels with
    /// the group so a retry after a move cannot cut a second time.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub undo_receipts: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub meeting: Option<Meeting>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct Meeting {
    pub next: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<String>,
    pub topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekday: Option<u8>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Message,
    WrapUp,
    Note,
    Meeting,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Message {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    pub text: String,
    pub time: String,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps: Option<Vec<Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<Vec<Task>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub named: Option<String>,
    /// What was pasted in `text` (a log, some code), drawn apart from what was typed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pasted: Vec<Pasted>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

/// A part of a message's words that was pasted, by where it is in them: UTF-8 byte offsets,
/// `start` to `end` (as a session's message keeps them, `parts.pasted`).
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Pasted {
    pub start: usize,
    pub end: usize,
}

/// The most pasted parts one message keeps.
const PASTED_MOST: usize = 100;

impl Pasted {
    /// The parts a client gave (`pasted`) of `given`, the words as it sent them, as they are in
    /// `kept`, those words trimmed: moved past what trimming took off the start, each one inside
    /// them, on character bounds, after the one before it; one that isn't, or doesn't read, is left
    /// out. (As a session's message keeps them, `kuvo_engine`'s `parts.rs` `pasted_parts`; the two change together.)
    pub fn kept(given: Option<&Value>, words: &str, kept: &str) -> Vec<Pasted> {
        let lead = words.len() - words.trim_start().len();
        let at = |value: &Value| value.as_u64().and_then(|at| usize::try_from(at).ok()).map(|at| at.saturating_sub(lead).min(kept.len()));
        let mut after = 0;
        let mut pasted = Vec::new();
        for each in given.and_then(Value::as_array).into_iter().flatten() {
            let (Some(start), Some(end)) = (at(&each["start"]), at(&each["end"])) else { continue };
            if start < after || start >= end || !kept.is_char_boundary(start) || !kept.is_char_boundary(end) {
                continue;
            }
            pasted.push(Pasted { start, end });
            after = end;
            if pasted.len() == PASTED_MOST {
                break;
            }
        }
        pasted
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TaskState {
    Proposed,
    Waiting,
    Working,
    Done,
    Failed,
}

/// Where permission for this individual part came from. A lead's grant
/// can be revoked while the part waits for its dependencies.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum WorkSource {
    User,
    Lead(String),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Task {
    pub id: String,
    pub bot: String,
    pub task: String,
    pub state: TaskState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<WorkSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lost: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Status {
    Held,
    #[default]
    Active,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Turning {
    pub bot: String,
    /// The conversation the answer is followed in: the bot's own (a seat's, before). Saved as
    /// `seat`, as earlier releases read it, until those go.
    #[serde(rename = "seat")]
    pub session: String,
    pub agents: bool,
    pub prompt: String,
    pub sent: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wrap_up: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_message: Option<String>,
}

/// The exact peer request, published before any mail is sent. A restarted
/// host asks for this same turn, never reconstructs it from today's chat.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteTurning {
    pub peer: String,
    pub turn: super::peer::Turn,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    // COMPAT(2027-03-11): Recognize a reserved hand-out turn from an older owner to retire it.
    pub split: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_message: Option<String>,
    pub sent: i64,
    #[serde(default, skip_serializing_if = "false_value")]
    pub stopping: bool,
    /// Set before publishing the settlement letter. PASS has no transcript
    /// row, so this marker is its durable terminal disposition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlement: Option<RemoteSettlement>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "kind", content = "posted", rename_all = "camelCase")]
pub enum RemoteSettlement {
    Finished,
    Posted(super::voice::Posted),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ReviewDecision {
    Resume,
    Discard,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum ReviewStatus {
    Pending,
    Committed,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReviewReceipt {
    pub operation: String,
    pub decision: ReviewDecision,
    pub status: ReviewStatus,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingUndo {
    message: String,
    remaining: usize,
    before: String,
    after: String,
}

fn transcript_digest(messages: &[Message]) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(messages)?)))
}

fn false_value(value: &bool) -> bool {
    !*value
}

/// The lead's last explicit hand-out this round, with stable work IDs. It becomes visible and
/// starts only once the round ends; a restart never asks the lead for it again.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingHandout {
    pub prompt: String,
    pub round_message: Option<String>,
    pub lead: String,
    pub tasks: Vec<Task>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub kuvo: u32,
    pub group: Group,
    #[serde(default)]
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_import: Option<String>,
    #[serde(default, skip_serializing_if = "false_value")]
    pub restore_review: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_receipt: Option<ReviewReceipt>,
    #[serde(default, skip_serializing_if = "false_value")]
    pub talking: bool,
    #[serde(default, skip_serializing_if = "false_value")]
    pub paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turning: Option<Turning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_turning: Option<RemoteTurning>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_undo: Option<PendingUndo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_handout: Option<PendingHandout>,
    #[serde(flatten)]
    pub other: BTreeMap<String, Value>,
}

impl Record {
    pub fn new(group: Group) -> Self {
        Self {
            kuvo: VERSION,
            group,
            status: Status::Active,
            move_import: None,
            restore_review: false,
            review_receipt: None,
            talking: false,
            paused: false,
            turning: None,
            remote_turning: None,
            pending_undo: None,
            pending_handout: None,
            other: BTreeMap::new(),
        }
    }
    pub fn visible(&self) -> bool {
        self.status == Status::Active || self.restore_review
    }
}

#[derive(Clone, Debug)]
pub struct Kept {
    pub record: Record,
    pub messages: Vec<Message>,
}

pub fn group_id(id: &str) -> bool {
    id.strip_prefix("grp_").is_some_and(|tail| {
        !tail.is_empty()
            && tail
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn new(home: &Path) -> Self {
        Self {
            root: home.join("groups"),
        }
    }

    fn folder(&self, id: &str) -> io::Result<PathBuf> {
        if !group_id(id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Not a group id",
            ));
        }
        Ok(self.root.join(id))
    }

    pub fn ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = files::list_of(&self.root)
            .into_iter()
            .filter_map(|id| id.into_string().ok())
            .filter(|id| group_id(id))
            .collect();
        ids.sort();
        ids
    }

    /// A missing or unrecognizable group is left alone. A recognized record with an
    /// unreadable transcript must not be mistaken for a new, empty conversation.
    pub fn read(&self, id: &str) -> io::Result<Option<Kept>> {
        let folder = self.folder(id)?;
        let Some(bytes) = files::read(&folder.join("group.json"))? else {
            return Ok(None);
        };
        let Ok(mut record) = serde_json::from_slice::<Record>(&bytes) else {
            return Ok(None);
        };
        if record.kuvo > VERSION || record.group.id != id || !valid_group(&record.group) {
            return Ok(None);
        }
        if record.restore_review {
            record.status = Status::Held;
        }
        let mut messages: Vec<Message> =
            serde_json::from_slice(&fs::read(folder.join("messages.json"))?)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if messages
            .iter()
            .any(|message| message.time.parse::<Timestamp>().is_err())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "The group transcript could not be read",
            ));
        }
        // Other readers (peer recap etc.) also see the committed logical
        // cut, but only the owner recovers the physical transcript.
        if let Some(undo) = &record.pending_undo {
            let digest = transcript_digest(&messages)?;
            let before = digest == undo.before
                && messages.get(undo.remaining).is_some_and(|message| message.id == undo.message)
                && transcript_digest(&messages[..undo.remaining])? == undo.after;
            let after = digest == undo.after && messages.len() == undo.remaining;
            if !record.group.undo_receipts.contains_key(&undo.message) || !(before || after) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "The group's pending undo doesn't match its transcript."));
            }
            messages.truncate(undo.remaining);
        }
        Ok(Some(Kept { record, messages }))
    }

    /// Opening or reloading an owning actor is the only read allowed to
    /// finish the pending transcript publication.
    pub fn read_owner(&self, id: &str) -> io::Result<Option<Kept>> {
        let Some(mut kept) = self.read(id)? else { return Ok(None) };
        let folder = self.folder(id)?;
        files::seal_file(&folder.join("group.json"))?;
        // A previous failed barrier may have left the answer visibly present.
        // The actor can retire its pending turn only after both files are sealed.
        files::seal_file(&folder.join("messages.json"))?;
        self.recover_undo(&mut kept)?;
        Ok(Some(kept))
    }

    fn recover_undo(&self, kept: &mut Kept) -> io::Result<()> {
        if kept.record.pending_undo.is_none() {
            return Ok(());
        }
        files::seal_file(&self.folder(&kept.record.group.id)?.join("group.json"))?;
        self.save_messages(&kept.record.group.id, &kept.messages)?;
        let mut committed = kept.record.clone();
        committed.pending_undo = None;
        self.save_record(&committed)?;
        kept.record = committed;
        Ok(())
    }

    pub fn save_record(&self, record: &Record) -> io::Result<()> {
        let folder = self.folder(&record.group.id)?;
        files::write_secret(
            &folder.join("group.json"),
            &serde_json::to_vec_pretty(record)?,
        )
    }

    pub fn save_messages(&self, id: &str, messages: &[Message]) -> io::Result<()> {
        files::write_secret(
            &self.folder(id)?.join("messages.json"),
            &serde_json::to_vec_pretty(messages)?,
        )
    }

    /// Publish the transcript before the new record so a reader never sees an empty new chat.
    pub fn create(&self, kept: &Kept) -> io::Result<()> {
        let folder = self.folder(&kept.record.group.id)?;
        files::create_private_dirs(&self.root)?;
        fs::create_dir(&folder)?;
        self.save_messages(&kept.record.group.id, &kept.messages)?;
        self.save_record(&kept.record)
    }

    /// An import may retry a folder reserved before its record was published.
    /// A valid existing record is handled by its actor instead.
    pub fn import(&self, kept: &Kept) -> io::Result<()> {
        let folder = self.folder(&kept.record.group.id)?;
        files::create_private_dirs(&self.root)?;
        match fs::create_dir(&folder) {
            Ok(()) => (),
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && !folder.join("group.json").exists() =>
            {
                ()
            }
            Err(error) => return Err(error),
        }
        self.save_messages(&kept.record.group.id, &kept.messages)?;
        self.save_record(&kept.record)
    }

    pub fn replace(&self, previous: &Kept, next: &Kept) -> io::Result<()> {
        if previous.record.group.id != next.record.group.id {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.save_messages(&next.record.group.id, &next.messages)?;
        if let Err(error) = self.save_record(&next.record) {
            // If publishing the new record failed, keep the earlier transcript
            // paired with its record rather than losing it on a retry.
            self.save_messages(&previous.record.group.id, &previous.messages)?;
            self.save_record(&previous.record)?;
            return Err(error);
        }
        Ok(())
    }

    pub fn validate(kept: &Kept) -> bool {
        group_id(&kept.record.group.id)
            && valid_group(&kept.record.group)
            && kept
                .messages
                .iter()
                .all(|message| message.time.parse::<Timestamp>().is_ok())
    }

    /// A deleted or released chat retains its old files in Kuvo's trash.
    pub fn trash(&self, id: &str, now: Timestamp) -> io::Result<Option<PathBuf>> {
        let folder = self.folder(id)?;
        if !folder.exists() {
            return Ok(None);
        }
        let trash = self.root.with_file_name("trash");
        let into = trash.join(format!("{}-group-{id}", now.strftime("%Y%m%dT%H%M%S")));
        files::create_private_dirs(&into)?;
        let target = into.join(id);
        fs::rename(&folder, &target)?;
        files::sync_folder_through(&into, &trash)?;
        files::sync_folder_through(
            &self.root,
            self.root
                .parent()
                .ok_or_else(|| io::Error::other("No group home"))?,
        )?;
        Ok(Some(into))
    }

    /// A review is committed only after its pending decision and changed transcript
    /// are durable. A repeat of the same operation is answered with the original receipt.
    pub fn finish_review(
        &self,
        kept: &mut Kept,
        operation: &str,
        decision: ReviewDecision,
        now: &str,
    ) -> io::Result<Option<ReviewReceipt>> {
        if let Some(receipt) = &kept.record.review_receipt {
            if receipt.operation != operation || receipt.decision != decision {
                return Ok(None);
            }
            if receipt.status == ReviewStatus::Committed {
                return Ok(Some(receipt.clone()));
            }
        }
        if !kept.record.restore_review {
            return Ok(None);
        }
        if kept.record.review_receipt.is_none() {
            let mut record = kept.record.clone();
            record.review_receipt = Some(ReviewReceipt {
                operation: operation.to_owned(),
                decision,
                status: ReviewStatus::Pending,
            });
            self.save_record(&record)?;
            kept.record = record;
        }
        let mut reviewed = kept.clone();
        for task in reviewed
            .messages
            .iter_mut()
            .flat_map(|message| message.tasks.iter_mut().flatten())
        {
            if task.state == TaskState::Working
                || (decision == ReviewDecision::Discard
                    && matches!(task.state, TaskState::Waiting | TaskState::Proposed))
            {
                task.state = TaskState::Failed;
                task.finished.get_or_insert_with(|| now.to_owned());
                task.prompt = None;
                task.lost = None;
            }
        }
        if decision == ReviewDecision::Discard {
            reviewed.record.group.meeting = None;
            reviewed.record.pending_handout = None;
        }
        reviewed.record.turning = None;
        reviewed.record.remote_turning = None;
        reviewed.record.talking = false;
        reviewed.record.paused = false;
        reviewed.record.restore_review = false;
        reviewed.record.status = Status::Active;
        let receipt = ReviewReceipt {
            operation: operation.to_owned(),
            decision,
            status: ReviewStatus::Committed,
        };
        reviewed.record.review_receipt = Some(receipt.clone());
        self.save_messages(&reviewed.record.group.id, &reviewed.messages)?;
        self.save_record(&reviewed.record)?;
        *kept = reviewed;
        Ok(Some(receipt))
    }

    /// Retract a message and everything said after it. The runner first stops its
    /// ongoing turn; only participants who heard a removed message need a reminder.
    pub fn undo(&self, kept: &mut Kept, id: &str) -> io::Result<Option<String>> {
        self.recover_undo(kept)?;
        if let Some(text) = kept.record.group.undo_receipts.get(id) {
            if kept.messages.iter().any(|message| message.id == id) {
                return Err(io::Error::other("The group still contains the retracted message; no newer messages were removed."));
            }
            return Ok(Some(text.clone()));
        }
        let Some(cut) = kept.messages.iter().position(|message| message.id == id) else {
            return Ok(None);
        };
        let mut record = kept.record.clone();
        let text = kept.messages[cut].text.clone();
        let taken = &kept.messages[cut..];
        let last = kept.messages[..cut]
            .last()
            .map(|message| message.id.clone());
        let group = &mut record.group;
        let mut retracted = group.retracted.take().unwrap_or_default();
        for bot in &group.members {
            if !group
                .heard
                .get(bot)
                .is_some_and(|id| taken.iter().any(|message| message.id == *id))
            {
                continue;
            }
            if let Some(last) = &last {
                group.heard.insert(bot.clone(), last.clone());
            } else {
                group.heard.remove(bot);
            }
            retracted
                .entry(bot.clone())
                .or_insert_with(|| text.graphemes(true).take(120).collect());
        }
        group.retracted = (!retracted.is_empty()).then_some(retracted);
        group.undo_receipts.insert(id.to_owned(), text.clone());
        record.pending_undo = Some(PendingUndo {
            message: id.to_owned(),
            remaining: cut,
            before: transcript_digest(&kept.messages)?,
            after: transcript_digest(&kept.messages[..cut])?,
        });
        // Commit the recovery data before removing the transcript. A retry
        // can finish this exact cut even when the removed message is gone.
        self.save_record(&record)?;
        kept.messages.truncate(cut);
        kept.record = record;
        self.recover_undo(kept)?;
        Ok(Some(text))
    }

    pub fn set_awake(&self, id: &str, awake: bool) -> io::Result<()> {
        let folder = self.folder(id)?;
        let file = folder.join("awake");
        if awake {
            if folder.is_dir() && !file.exists() {
                files::write_secret(&file, b"")?;
            }
        } else {
            match fs::remove_file(file) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

fn valid_group(group: &Group) -> bool {
    let valid = |date: &str| date.parse::<Timestamp>().is_ok();
    valid(&group.created)
        && group.viewed.as_deref().is_none_or(valid)
        && group
            .meeting
            .as_ref()
            .is_none_or(|meeting| valid(&meeting.next))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn pasted_parts_move_past_trimming_and_leave_out_what_doesnt_fit() {
        let words = "  Here's the log:\n\nline 1\nline 2\n";
        let kept = words.trim();
        let given = json!([{"start":19,"end":33},{"start":25,"end":30},{"start":0,"end":1},{"start":"x","end":3}]);
        // (The second starts inside the first, the third before it ends, the last isn't a number.)
        assert_eq!(Pasted::kept(Some(&given), words, kept), [Pasted { start: 17, end: kept.len() }]);
        // Not on a character's bounds, or past the words: left out or cut to them.
        assert!(Pasted::kept(Some(&json!([{"start":1,"end":2}])), "é and more", "é and more").is_empty());
        assert_eq!(Pasted::kept(Some(&json!([{"start":0,"end":u64::MAX}])), "abc", "abc"), [Pasted { start: 0, end: 3 }]);
        assert!(Pasted::kept(None, words, kept).is_empty());
        assert!(Pasted::kept(Some(&json!("nope")), words, kept).is_empty());
        let many: Vec<_> = (0..150).map(|n| json!({"start":n * 2,"end":n * 2 + 1})).collect();
        assert_eq!(Pasted::kept(Some(&json!(many)), &"ab".repeat(150), &"ab".repeat(150)).len(), 100);
    }

    #[test]
    fn review_and_undo_are_kept() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let group = serde_json::from_value(
            json!({"id":"grp_review","name":"Review","members":["bot_a","bot_b"],
            "seats":{},"heard":{"bot_a":"gm_b","bot_b":"gm_a"},"created":"2026-10-22T08:00:00Z",
            "meeting":{"next":"2030-10-23T06:00:00Z","topic":"Plan"}}),
        )
        .unwrap();
        let messages = serde_json::from_value(json!([
            {"id":"gm_a","text":"First","time":"2026-10-22T08:00:00Z","kind":"message"},
            {"id":"gm_b","text":"Next","time":"2026-10-22T08:01:00Z","kind":"message","tasks":[
                {"id":"gt_a","bot":"bot_a","task":"First part","state":"working","prompt":"msg_a"},
                {"id":"gt_b","bot":"bot_b","task":"Next part","state":"waiting"}]}
        ]))
        .unwrap();
        let mut kept = Kept {
            record: Record::new(group),
            messages,
        };
        kept.record.restore_review = true;
        kept.record.status = Status::Held;
        store.create(&kept).unwrap();
        let now = "2026-10-22T08:03:00Z";
        let receipt = store
            .finish_review(&mut kept, "review", ReviewDecision::Resume, now)
            .unwrap()
            .unwrap();
        assert_eq!(receipt.status, ReviewStatus::Committed);
        let mut kept = store.read("grp_review").unwrap().unwrap();
        assert!(!kept.record.restore_review);
        assert_eq!(kept.record.status, Status::Active);
        let tasks = kept.messages[1].tasks.as_ref().unwrap();
        assert_eq!(tasks[0].state, TaskState::Failed);
        assert!(tasks[0].prompt.is_none());
        assert_eq!(tasks[1].state, TaskState::Waiting);
        assert!(
            store
                .finish_review(&mut kept, "review", ReviewDecision::Resume, now)
                .unwrap()
                .is_some()
        );
        assert!(
            store
                .finish_review(&mut kept, "other", ReviewDecision::Discard, now)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            store.undo(&mut kept, "gm_b").unwrap().as_deref(),
            Some("Next")
        );
        let kept = store.read("grp_review").unwrap().unwrap();
        assert_eq!(kept.messages.len(), 1);
        assert_eq!(kept.record.group.heard["bot_a"], "gm_a");
        assert_eq!(kept.record.group.retracted.unwrap()["bot_a"], "Next");
        let path = store
            .trash("grp_review", now.parse().unwrap())
            .unwrap()
            .unwrap();
        assert!(path.join("grp_review/messages.json").is_file());
        assert!(store.read("grp_review").unwrap().is_none());
    }

    #[test]
    fn interrupted_undo_keeps_the_retracted_words_and_heard_pointer() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        let group = serde_json::from_value(json!({
            "id":"grp_undo","name":"Chat","members":["bot_a"],
            "seats":{},"heard":{"bot_a":"gm_b"},"created":"2026-10-22T08:00:00Z"
        })).unwrap();
        let messages = serde_json::from_value(json!([
            {"id":"gm_a","text":"Keep","time":"2026-10-22T08:00:00Z","kind":"message"},
            {"id":"gm_b","text":"Undo me","time":"2026-10-22T08:01:00Z","kind":"message"}
        ])).unwrap();
        let mut kept = Kept { record: Record::new(group), messages };
        store.create(&kept).unwrap();
        let transcript = home.path().join("groups/grp_undo/messages.json");
        let original = fs::read(&transcript).unwrap();
        // Interrupt publication after the intent was written but before the
        // transcript could be replaced. The prior transcript survives a cut.
        fs::remove_file(&transcript).unwrap();
        fs::create_dir(&transcript).unwrap();
        assert!(store.undo(&mut kept, "gm_b").is_err());
        fs::remove_dir(&transcript).unwrap();
        fs::write(&transcript, &original).unwrap();

        let mut changed: Vec<Message> = serde_json::from_slice(&original).unwrap();
        changed.push(serde_json::from_value(json!({
            "id":"gm_new","text":"Newer","time":"2026-10-22T08:02:00Z","kind":"message"
        })).unwrap());
        store.save_messages("grp_undo", &changed).unwrap();
        assert!(store.read_owner("grp_undo").is_err());
        assert_eq!(serde_json::from_slice::<Vec<Message>>(&fs::read(&transcript).unwrap()).unwrap().len(), 3);
        fs::write(&transcript, original).unwrap();

        let store = Store::new(home.path());
        let kept = store.read("grp_undo").unwrap().unwrap();
        assert_eq!(kept.messages.len(), 1);
        assert_eq!(kept.messages[0].text, "Keep");
        assert_eq!(kept.record.group.heard["bot_a"], "gm_a");
        assert_eq!(kept.record.group.retracted.as_ref().unwrap()["bot_a"], "Undo me");
        // Next cut: transcript was published, but the pending marker wasn't
        // retired yet. Its retry still returns the original draft.
        store.save_messages("grp_undo", &kept.messages).unwrap();
        let mut kept = Store::new(home.path()).read("grp_undo").unwrap().unwrap();
        assert_eq!(store.undo(&mut kept, "gm_b").unwrap().as_deref(), Some("Undo me"));
        // No retry cuts newer messages; the returned draft is the same.
        kept.messages.push(serde_json::from_value(json!({
            "id":"gm_c","text":"New","time":"2026-10-22T08:03:00Z","kind":"message"
        })).unwrap());
        store.save_messages("grp_undo", &kept.messages).unwrap();
        let mut kept = store.read("grp_undo").unwrap().unwrap();
        assert_eq!(store.undo(&mut kept, "gm_b").unwrap().as_deref(), Some("Undo me"));
        assert_eq!(kept.messages.len(), 2);
        assert_eq!(kept.messages[1].text, "New");
        // COMPAT(2027-03-11): An older release can have written a transcript that still contains
        // the target but omitted the pending marker. Never acknowledge that cut.
        // Goes when supported upgrades, restores and rollbacks no longer need the old records.
        store.save_messages("grp_undo", &changed).unwrap();
        let mut kept = store.read("grp_undo").unwrap().unwrap();
        assert!(store.undo(&mut kept, "gm_b").is_err());
        assert_eq!(kept.messages.len(), 3);
    }

    #[test]
    fn durable_group_round_trip_and_unreadable_transcript() {
        let home = tempfile::tempdir().unwrap();
        let store = Store::new(home.path());
        assert!(!home.path().join("groups").exists());
        let group = serde_json::from_value(json!({
            "id":"grp_test","name":"Regular","members":["bot_a","bot_b"],
            "seats":{},"heard":{},"created":"2026-10-22T08:00:00Z",
            "purpose":null,"meeting":{"next":"2030-10-23T06:00:00Z","topic":"Plan","every":null,"at":null,"weekday":null}
        })).unwrap();
        let message = serde_json::from_value(json!({"id":"gm_n","author":null,"text":"Hello","time":"2026-10-22T08:00:00Z","kind":"note"})).unwrap();
        let mut kept = Kept {
            record: Record::new(group),
            messages: vec![message],
        };
        store.create(&kept).unwrap();
        assert!(store.create(&kept).is_err());
        kept.record.restore_review = true;
        store.save_record(&kept.record).unwrap();
        let read = store.read("grp_test").unwrap().unwrap();
        assert_eq!(read.record.status, Status::Held);
        assert!(read.record.visible());
        let wire = serde_json::to_value(read.record).unwrap();
        assert!(wire["group"].get("purpose").is_none());
        assert!(wire["group"]["meeting"].get("every").is_none());
        assert!(
            serde_json::to_value(&read.messages[0])
                .unwrap()
                .get("author")
                .is_none()
        );
        fs::write(home.path().join("groups/grp_test/messages.json"), b"broken").unwrap();
        assert!(store.read("grp_test").is_err());
        assert!(store.create(&kept).is_err());
        assert!(store.read("../grp_test").is_err());
    }
}
