//! A conversation's queue (PROTOCOL.md, "The queue", `queue.items`): every message waiting, in the
//! order the box says clients show them, and what's done with one: taken back (to edit it, or for
//! good), steered into the run under way, or sent now; and the queue resumed after a Stop.

use serde::Deserialize;

use crate::client::{BoxClient, Draft, Sent, draft_body};
use crate::error::{Error, Refusal, Result};
use crate::follow::{Follow, Followed, follow_lines};
use crate::parts::File;
use crate::paths;
use crate::transport::Request;

/// A session's queue as clients show it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
pub struct Queue {
    pub paused: bool,
    /// Every message waiting, in order; none while where it runs can't be read.
    pub items: Option<Vec<Item>>,
    /// Why what waits on the box waits, in its words, while its engine is being updated (PROTOCOL.md,
    /// "A new engine"); none otherwise.
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default, rename = "deliveryLine")]
    pub delivery_line: Option<String>,
    /// What's said over it in each of the conversation's states, as its box words it (#5616: the
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// paused queue's line and Resume); none from a box before.
    #[serde(default)]
    pub bar: Option<ByState>,
    /// Held at its agent's usage limit, as its box says it (#5631); none where it isn't, or from a
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// box before, which says it only in `line`.
    #[serde(default)]
    pub limit: Option<Limit>,
    /// What waited at a limit and wasn't sent by itself when it reset, and why (#5631); none
    /// otherwise.
    #[serde(default, rename = "waitsForYou")]
    pub waits_for_you: Option<WaitsForYou>,
}

/// A usage limit a conversation's queue is held at: since when, its reset (or, where none is
/// known, when its box looks again), how it goes on (`reset`, `check`: by itself; `you`: once
/// you send), whose limit (`plan`, or one `model`'s) and the account its box names.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limit {
    #[serde(default)]
    pub since: Option<f64>,
    #[serde(default)]
    pub resets_at: Option<f64>,
    #[serde(default)]
    pub check_at: Option<f64>,
    pub goes_on: String,
    pub scope: String,
    #[serde(default)]
    pub account: Option<String>,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// Its words, as its box says them; none from a box before them.
    #[serde(default)]
    pub said: Option<LimitSaid>,
}

/// A held conversation's words, as its box says them (#5631), for a client to put in place: over
/// what waits, its `title`, the `account`, its `status` and `countdown` (by the minute), and a
/// `note` where it waits for you; in the conversation, what its newest limit end says meanwhile
/// (`row`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LimitSaid {
    pub title: String,
    #[serde(default)]
    pub account: Option<String>,
    pub row: String,
    pub status: String,
    #[serde(default)]
    pub countdown: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

impl Queue {
    /// The words of the limit it's held at, or of what waits for you since; none otherwise.
    pub fn limit_said(&self) -> Option<&LimitSaid> {
        self.limit.as_ref().and_then(|limit| limit.said.as_ref()).or_else(|| self.waits_for_you.as_ref().and_then(|wait| wait.said.as_ref()))
    }
}

/// Why what waited isn't sent by itself: its conversation's `folder` is gone, or it's `old`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct WaitsForYou {
    pub reason: String,
    pub since: f64,
    #[serde(default)]
    pub said: Option<LimitSaid>,
}

/// One action, as its box words it (#5616): which it is (`steer`, `now`, `edit`, `remove`,
/// `resume`), its title, and its tooltip where it has one.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Action {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub tooltip: Option<String>,
}

/// What's offered in one of a conversation's states: a line of words, the main action (`go`) and
/// the rest (`menu`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Offered {
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub go: Option<Action>,
    #[serde(default)]
    pub menu: Vec<Action>,
}

/// What's offered in each of a conversation's states: a client draws the one it's in, as its box
/// says whether it runs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ByState {
    #[serde(default)]
    pub running: Offered,
    #[serde(default)]
    pub idle: Offered,
}

impl ByState {
    pub fn now(&self, running: bool) -> &Offered {
        if running { &self.running } else { &self.idle }
    }
}

/// What's offered on a message of yours on its way, before a list has it, as its box says it
/// beforehand (`kuvo/info`'s `sendingOffer`): what its row will offer, and where it'll be drawn.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SendingOffer {
    pub actions: ByState,
    #[serde(rename = "shownIn")]
    pub shown_in: String,
}

/// One message waiting: your words (without what the box adds for the agent), its files' names, who
/// it's from (none for yours), where it waits, and whether Stop held it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Item {
    pub id: String,
    pub words: String,
    #[serde(default)]
    pub files: Vec<String>,
    pub from: Option<String>,
    pub on: String,
    pub delivery: String,
    pub held: bool,
    /// How many times it was edited in its place (`queue.edit`): a save names the one it changes.
    #[serde(default)]
    pub revision: u32,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// The files it went with that its box keeps, by address (a box from before says only their
    /// names, in `files`): its pictures show as pictures.
    #[serde(default)]
    pub attached: Vec<File>,
    /// Every file it carries, as its box says them (#5557: their kinds and sizes); none from a box
    /// before, which says only their names.
    #[serde(default)]
    pub attachments: Option<Vec<crate::attachments::Said>>,
    /// Where it is, in its box's words, while it hasn't left the computer it was written on
    /// (PROTOCOL.md, "The queue": not sent yet, or waiting for its computer to confirm it); none
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// once it has, or from a box from before.
    #[serde(default, rename = "deliveryLine")]
    pub delivery_line: Option<String>,
    /// What's offered on it in each of the conversation's states, as its box words it (#5616);
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// none from a box before.
    #[serde(default)]
    pub actions: Option<ByState>,
    /// Where it's drawn, as its box says (`composer`: over the composer; `conversation`: in the
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// conversation, for the agent's next step); none from a box before.
    #[serde(default, rename = "shownIn")]
    pub shown_in: Option<String>,
    /// The conversation another agent's message came from, by its address (#5631); none for
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// yours, a wake-up's, or from a box before.
    #[serde(default, rename = "fromSession")]
    pub from_session: Option<String>,
}

impl Item {
    /// Yours (not another agent's letter, a wake-up or a note): only yours can be edited.
    pub fn is_yours(&self) -> bool {
        self.from.is_none()
    }

    /// Waiting for the run to end (not for the agent's next step).
    pub fn is_queued(&self) -> bool {
        self.delivery != "steer"
    }

    /// Waiting on the box itself (it came while the queue was paused), not in the engine.
    pub fn can_reorder(&self) -> bool {
        self.held || self.is_on_box() || self.is_queued()
    }

    pub fn is_on_box(&self) -> bool {
        self.on == "box"
    }

    /// Handed to the agent for its next step (steered, in its engine or its coding agent's
    /// bridge): clients draw it in the conversation, not in the queue over the composer.
    pub fn is_for_next_step(&self) -> bool {
        !self.is_queued() && !self.is_on_box() && !self.held
    }
}

/// A box that edits a waiting message in its place (`queue.edit`): a message sent while the agent
/// works is drawn in the conversation until the agent has it, and Edit changes one where it waits.
pub const EDIT_FEATURE: &str = "queue.edit";

/// A waiting message as Edit opens it: what goes back in the composer (`draft`), every file it went
/// with, and the revision a save names.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Opened {
    pub id: String,
    #[serde(default)]
    pub draft: String,
    #[serde(default)]
    pub files: Vec<File>,
    #[serde(default)]
    pub attached: Option<Vec<File>>,
    pub revision: u32,
}

impl Opened {
    /// Every file it went with, as Edit puts them back.
    pub fn every_file(&self) -> &[File] {
        self.attached.as_deref().unwrap_or(&self.files)
    }
}

/// Why an edit wasn't made, as its box says.
#[derive(Debug, Clone, PartialEq)]
pub enum NotEdited {
    /// It went to the agent first: the change can go as a new message. Its box's words for it,
    /// and for a save what to say beside the change (`note`; none from a box before).
    Delivered(String, Option<String>),
    /// It isn't waiting any more (taken back elsewhere). Its box's words for it, and a save's note.
    Gone(String, Option<String>),
    /// Being handed on (to the agent, or to its conversation's computer, which hasn't answered
    /// yet): asked again later, it's settled. The box's words for why.
    Busy(String),
    /// Changed meanwhile, now at this revision; and a save's note.
    Stale(u32, Option<String>),
    /// Its box couldn't be asked, or said no for another reason.
    Failed(Error),
}

impl NotEdited {
    /// The box's answer read: `404 {delivered}`, `409 {busy}` or `409 {revision}`.
    fn read(status: u16, body: &[u8]) -> NotEdited {
        let said: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
        let note = said["note"].as_str().map(str::to_owned);
        match status {
            404 if said["delivered"] == true => NotEdited::Delivered(said["message"].as_str().unwrap_or("It already went to the agent.").to_owned(), note),
            404 if said["message"].is_string() => NotEdited::Gone(said["message"].as_str().unwrap_or_default().to_owned(), note),
            409 if said["busy"] == true => NotEdited::Busy(said["message"].as_str().unwrap_or("It’s being handed to the agent.").to_owned()),
            409 if said["revision"].is_u64() => NotEdited::Stale(said["revision"].as_u64().unwrap_or_default() as u32, note),
            _ => NotEdited::Failed(Error::Refused(Refusal::from_answer(status, body))),
        }
    }

    /// Not this one's to decide: the client asks the conversation's own queue (the outbox here
    /// doesn't have it, or it reached its conversation).
    pub fn elsewhere(&self) -> bool {
        matches!(self, NotEdited::Gone(..))
    }
}

/// The words and files an edit saves, for the revision it was opened at.
fn edit_body(words: &str, files: &[File], revision: u32) -> serde_json::Value {
    serde_json::json!({ "words": words, "files": files, "revision": revision })
}

/// A removed message with the draft and attachments the box returns for editing.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Removed {
    pub id: String,
    #[serde(default)]
    pub words: String,
    #[serde(default)]
    pub draft: String,
    #[serde(default)]
    pub files: Vec<File>,
    /// Everything it went with, for Edit to put back: `files`, then those its box kept for the
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// agent to open (a box from before has none: `files` is all there is).
    #[serde(default)]
    pub attached: Option<Vec<File>>,
    pub receipt: Option<String>,
}

pub fn route(session: &str) -> String {
    format!("kuvo/sessions/{}/queue", paths::segment(session))
}

impl BoxClient {
    /// The queue with every message waiting (`?items=1`: a client that doesn't draw them isn't
    /// slowed by the engine's being asked).
    pub fn queue(&self, session: &str) -> Result<Queue> {
        self.get(&format!("{}?items=1", route(session)))
    }

    /// Follows `session`'s queue: now, and again as it changes.
    pub fn follow_queue(&self, session: &str) -> Follow<Followed<Queue>> {
        follow_lines(self, format!("{}/events", route(session)))
    }

    /// Steer: `item` to the agent at its next step, the run going on (`queue.steer`; its box says
    /// where the agent can't take one partway, and sends one with nothing running now).
    pub fn steer_queued(&self, session: &str, item: &str) -> Result<()> {
        self.done(&Request::post(format!("{}/{}/steer", route(session), paths::segment(item)), serde_json::json!({})))
    }

    /// Send Now: `item` to the agent right away, the step under way stopped for it.
    pub fn send_queued_now(&self, session: &str, item: &str) -> Result<()> {
        self.done(&Request::post(format!("{}/{}/now", route(session), paths::segment(item)), serde_json::json!({})))
    }

    pub fn reorder_queue(&self, session: &str, item: &str, anchor: &str, before: bool) -> Result<Queue> {
        self.value(&Request::post(format!("{}/reorder", route(session)), serde_json::json!({ "item": item, "anchor": anchor, "before": before })))
    }

    /// Takes `item` out of the queue (wherever it waits), with what it was. Asked once: a removal
    /// receipt lets the client offer it again, should its box not take it now (`not_now`), and get
    /// the same answer. `arriving`: this client still shows it on its way (sent, not listed yet).
    /// The box waits for it to arrive and takes it out then, or says it went to the agent already.
    pub fn remove_queued_with_receipt(&self, session: &str, item: &str, receipt: Option<&str>, arriving: bool) -> Result<Option<Removed>> {
        #[derive(Deserialize)]
        struct Answer {
            removed: Option<Removed>,
        }
        let mut path = format!("{}/{}", route(session), paths::segment(item));
        let mut query = Vec::new();
        if let Some(receipt) = receipt {
            query.push(format!("receipt={}", paths::query_value(receipt)));
        }
        if arriving {
            query.push("arriving=1".to_owned());
        }
        if !query.is_empty() {
            path.push_str(&format!("?{}", query.join("&")));
        }
        let request = Request::delete(path);
        let read = || {
            let response = self.send(&request)?;
            if !response.is_success() {
                return Err(Error::Refused(Refusal::from_answer(response.status, &response.body)));
            }
            serde_json::from_slice::<Answer>(&response.body).map_err(|error| Error::BadAnswer(error.to_string()))
        };
        Ok(read()?.removed)
    }

    /// Opens `item` for Edit (`queue.edit`): its words, files and revision.
    pub fn open_queued(&self, session: &str, item: &str) -> std::result::Result<Opened, NotEdited> {
        opened(self, &format!("{}/{}/edit", route(session), paths::segment(item)))
    }

    /// Saves `item`'s words and files in its place, if it's still at `revision`: its new revision.
    pub fn save_queued(&self, session: &str, item: &str, words: &str, files: &[File], revision: u32) -> std::result::Result<u32, NotEdited> {
        saved(self, &format!("{}/{}/edit", route(session), paths::segment(item)), edit_body(words, files, revision))
    }

    /// Release a durable removal receipt once the client has used its draft or discarded it.
    pub fn acknowledge_queued_removal(&self, session: &str, item: &str, receipt: &str) -> Result<()> {
        self.done(&Request::post(format!("{}/{}/ack", route(session), paths::segment(item)), serde_json::json!({ "receipt": receipt })))
    }
}

fn opened(client: &BoxClient, path: &str) -> std::result::Result<Opened, NotEdited> {
    let response = client.send(&Request::get(path.to_owned())).map_err(NotEdited::Failed)?;
    if !response.is_success() {
        return Err(NotEdited::read(response.status, &response.body));
    }
    serde_json::from_slice(&response.body).map_err(|error| NotEdited::Failed(Error::BadAnswer(error.to_string())))
}

fn saved(client: &BoxClient, path: &str, body: serde_json::Value) -> std::result::Result<u32, NotEdited> {
    let response = client.send(&Request::post(path.to_owned(), body)).map_err(NotEdited::Failed)?;
    if !response.is_success() {
        return Err(NotEdited::read(response.status, &response.body));
    }
    let answer: serde_json::Value = serde_json::from_slice(&response.body).map_err(|error| NotEdited::Failed(Error::BadAnswer(error.to_string())))?;
    answer["edited"]["revision"].as_u64().map(|revision| revision as u32).ok_or_else(|| NotEdited::Failed(Error::BadAnswer("The edit's revision wasn't said.".into())))
}

/// Whether a removal (or its acknowledgement) wasn't taken now: its box never answered (it's
/// restarting, or the way to it is down), or said it can't yet (`409` busy or still arriving,
/// `502`–`504`: a send to the agent still out). Offered again under its receipt once that box is
/// next heard from ([`crate::line::Line::next_heard`]), never on a timer of the client's own: the
/// box sets the pace, and a box that waits for those itself (this one) seldom says so.
pub fn not_now(error: &Error) -> bool {
    matches!(error, Error::Unreachable(_) | Error::NotRunning(_)) || matches!(error.status(), Some(409 | 502..=504))
}

pub const DELIVERY_FEATURE: &str = "typed.delivery";

/// The client's own box takes responsibility for delivery to this conversation's computer.
#[derive(Clone)]
pub struct DeliveryBox {
    pub client: BoxClient,
    computer: Option<String>,
}

impl DeliveryBox {
    pub fn new(client: BoxClient, computer: Option<String>) -> Option<Self> {
        client.advertises(DELIVERY_FEATURE).then_some(Self { client, computer })
    }

    fn path(&self, session: &str, suffix: &str) -> String {
        let computer = self.computer.as_deref().unwrap_or("here");
        format!("kuvo/sessions/{}/delivery{suffix}?computer={}", paths::segment(session), paths::query_value(computer))
    }

    pub fn send(&self, session: &str, draft: &Draft, quote: Option<&dyn Fn(&str) -> String>) -> Result<Sent> {
        let response = self.client.send(&Request::post(self.path(session, ""), draft_body(draft, quote)))?;
        match response.status {
            202 => Ok(Sent::Pending { id: draft.id.clone(), receipt: crate::client::decode(&response)? }),
            200 => Ok(Sent::Message { id: draft.id.clone() }),
            status => Err(Error::Refused(Refusal::from_answer(status, &response.body))),
        }
    }

    pub fn follow_receipt(&self, operation: &str) -> Follow<Followed<crate::client::DraftReceipt>> {
        follow_lines(&self.client, format!("kuvo/data/messages/{}/events", paths::segment(operation)))
    }

    pub fn follow_queue(&self, session: &str) -> Follow<Followed<Queue>> {
        follow_lines(&self.client, self.path(session, "/events"))
    }

    pub fn queue(&self, session: &str) -> Result<Queue> {
        self.client.get(&self.path(session, ""))
    }

    pub fn remove(&self, session: &str, item: &str, receipt: Option<&str>) -> Result<Option<Removed>> {
        #[derive(Deserialize)]
        struct Answer { removed: Option<Removed> }
        let mut path = self.path(session, &format!("/{}", paths::segment(item)));
        if let Some(receipt) = receipt {
            path.push_str(&format!("&receipt={}", paths::query_value(receipt)));
        }
        self.client.value::<Answer>(&Request::delete(path)).map(|answer| answer.removed)
    }

    pub fn acknowledge_removal(&self, session: &str, item: &str, token: &str) -> Result<()> {
        let path = self.path(session, &format!("/{}/ack", paths::segment(item)));
        self.client.done(&Request::post(format!("{path}&receipt={}", paths::query_value(token)), serde_json::json!({})))
    }

    /// Opens a draft still waiting here for Edit; `Gone` when its conversation's queue has it.
    pub fn open(&self, session: &str, item: &str) -> std::result::Result<Opened, NotEdited> {
        opened(&self.client, &self.path(session, &format!("/{}/edit", paths::segment(item))))
    }

    /// Saves a draft still waiting here in its place; `Gone` when its conversation's queue has it.
    pub fn save_edit(&self, session: &str, item: &str, words: &str, files: &[File], revision: u32) -> std::result::Result<u32, NotEdited> {
        saved(&self.client, &self.path(session, &format!("/{}/edit", paths::segment(item))), edit_body(words, files, revision))
    }

    pub fn change(&self, session: &str, item: &str, now: bool) -> Result<()> {
        let action = if now { "now" } else { "steer" };
        let path = self.path(session, &format!("/{}/{action}", paths::segment(item)));
        self.client.done(&Request::post(path, serde_json::json!({})))
    }
}

#[cfg(test)]
mod tests {
    use super::NotEdited;

    // Busy, the box says why in its own words (waiting for the computer the message went to), and
    // those are what's shown; a box that gives none is shown as before.
    #[test]
    fn a_busy_answer_carries_the_boxs_words() {
        let said = br#"{"message":"Waiting for mini-local to answer before this can change.","busy":true}"#;
        assert_eq!(NotEdited::read(409, said), NotEdited::Busy("Waiting for mini-local to answer before this can change.".into()));
        assert_eq!(NotEdited::read(409, br#"{"busy":true}"#), NotEdited::Busy("It’s being handed to the agent.".into()));
    }

    // A save refused carries the box's note for the change still held; a box before has none.
    #[test]
    fn a_refused_save_carries_the_boxs_note() {
        let went = r#"{"message":"It already went to the agent.","delivered":true,"note":"It went · Send it as new"}"#;
        assert_eq!(NotEdited::read(404, went.as_bytes()), NotEdited::Delivered("It already went to the agent.".into(), Some("It went · Send it as new".into())));
        assert_eq!(NotEdited::read(404, br#"{"message":"Gone."}"#), NotEdited::Gone("Gone.".into(), None));
        assert_eq!(NotEdited::read(409, br#"{"message":"Changed.","revision":2,"note":"Save again."}"#), NotEdited::Stale(2, Some("Save again.".into())));
    }
}
