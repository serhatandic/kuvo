//! A conversation's queue (PROTOCOL.md, "The queue", `queue.items`): every message waiting, in the
//! order the box says clients show them, and what's done with one: taken back (to edit it, or for
//! good), steered into the run under way, or sent now; and the queue resumed after a Stop.

use serde::Deserialize;
pub use kuvo_protocol::waiting::{Reading, Waiting};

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
    /// Delivery feeds before beta 106 don't distinguish an outbox from
    /// the complete queue. Never use their omissions as receipts.
    pub complete: Option<bool>,
    #[serde(default)]
    pub unavailable: bool,
    /// Every message waiting, in order; none while where it runs can't be read.
    pub items: Option<Vec<Item>>,
    /// Why what waits on the box waits, in its words, while its engine is being updated (PROTOCOL.md,
    /// "A new engine"); none otherwise.
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default, rename = "deliveryLine")]
    pub delivery_line: Option<String>,
    /// What's said over it in each of the conversation's states, as its box words it (#5616: the
    /// paused queue's line and Resume).
    pub bar: ByState,
    /// Present while held at the agent’s usage limit.
    #[serde(default)]
    pub limit: Option<Limit>,
    /// What waited at a limit and wasn't sent by itself when it reset, and why (#5631); none
    /// otherwise.
    #[serde(default, rename = "waitsForYou")]
    pub waits_for_you: Option<WaitsForYou>,
    /// The sign-in it's held for, with the words for what waits (`sign-in.waits`).
    #[serde(default, deserialize_with = "crate::models::lenient")]
    pub needs: Option<crate::models::Needs>,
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
    /// The words supplied for this limit.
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

mod offers;
pub use offers::{Action, ByState, Offered, SendingOffer};

/// How a waiting message is to go to the agent, as the box names it on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemDelivery {
    Steer,
    Queue,
    /// A name this client doesn't know: kept as the box sent it, and shown as waiting.
    Unknown(String),
}

impl<'de> Deserialize<'de> for ItemDelivery {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let delivery = String::deserialize(deserializer)?;
        Ok(match delivery.as_str() {
            "steer" => ItemDelivery::Steer,
            "queue" => ItemDelivery::Queue,
            _ => ItemDelivery::Unknown(delivery),
        })
    }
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
    pub delivery: ItemDelivery,
    pub held: bool,
    /// How many times it was edited in its place (`queue.edit`): a save names the one it changes.
    #[serde(default)]
    pub revision: u32,
    /// Files kept by address for preview.
    #[serde(default)]
    pub attached: Vec<File>,
    /// File details may arrive after a local sending offer.
    #[serde(default)]
    pub attachments: Option<Vec<crate::attachments::Said>>,
    /// Where it is, in its box's words, while it hasn't left the computer it was written on
    /// (PROTOCOL.md, "The queue": not sent yet, or waiting for its computer to confirm it); none
    /// once it has.
    #[serde(default, rename = "deliveryLine")]
    pub delivery_line: Option<String>,
    /// Actions for each state, pending until a sending offer arrives.
    #[serde(default)]
    pub actions: Option<ByState>,
    /// Where it's drawn, as its box says (`composer`: over the composer; `conversation`: in the
    /// conversation, for the agent's next step).
    #[serde(default, rename = "shownIn")]
    pub shown_in: Option<String>,
    /// The conversation another agent's message came from, by its address (#5631); none for
    /// yours or a wake-up's.
    #[serde(default, rename = "fromSession")]
    pub from_session: Option<String>,
}

impl Item {
    /// Yours (not another agent's letter, a wake-up or a note): only yours can be edited.
    pub fn is_yours(&self) -> bool {
        self.from.is_none()
    }

    /// Its agent has it, or is being given it: its box offers nothing on it any more.
    pub fn handed_over(&self) -> bool {
        self.on == "engine" && self.actions.as_ref().is_some_and(|offered| {
            [&offered.running, &offered.idle].iter().all(|state| state.go.is_none() && state.menu.is_empty())
        })
    }

    /// It waits for something its box says and goes by itself then (Chief's first model): nothing
    /// sends it sooner, it's only changed or taken back.
    pub fn goes_by_itself(&self) -> bool {
        self.actions.as_ref().is_some_and(|offered| offered.idle.go.is_none() && !offered.idle.menu.is_empty())
    }

    /// Waiting for the run to end (not for the agent's next step).
    pub fn is_queued(&self) -> bool {
        !matches!(self.delivery, ItemDelivery::Steer)
    }

    /// Waiting on the box itself (it came while the queue was paused), not in the engine.
    pub fn can_reorder(&self) -> bool {
        self.held || self.is_on_box() || self.is_queued()
    }

    pub fn is_on_box(&self) -> bool {
        self.on == "box"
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
    pub attached: Vec<File>,
    pub revision: u32,
}

impl Opened {
    /// Every file it went with, as Edit puts them back.
    pub fn every_file(&self) -> &[File] {
        &self.attached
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
    /// agent to open. Local take-back receipts carry only `files`.
    #[serde(default)]
    pub attached: Option<Vec<File>>,
    pub receipt: Option<String>,
}

pub fn route(session: &str) -> String {
    format!("kuvo/sessions/{}/queue", paths::segment(session))
}

impl BoxClient {
    /// Resumes a conversation's queue, stopped: what waits in it goes on.
    pub fn resume_queue(&self, session: &str) -> Result<()> {
        self.done(&Request::post(format!("{}/resume", route(session)), serde_json::json!({})))
    }

    /// The queue with every message waiting (`?items=1`: a client that doesn't draw them isn't
    /// slowed by the engine's being asked).
    pub fn queue(&self, session: &str) -> Result<Queue> {
        let mut queue: Queue = self.get(&format!("{}?items=1&stops=1", route(session)))?;
        // This route reads the owner directly, including on older releases.
        queue.complete = Some(queue.items.is_some());
        Ok(queue)
    }

    /// Follows `session`'s queue: now, and again as it changes.
    pub fn follow_queue(&self, session: &str) -> Follow<Followed<Queue>> {
        follow_lines(self, format!("{}/events?stops=1", route(session)))
    }

    /// Steer: `item` to the agent at its next step, the run going on (`queue.steer`; its box says
    /// where the agent can't take one partway, and sends one with nothing running now).
    pub fn steer_queued(&self, session: &str, item: &str) -> Result<()> {
        self.done(&Request::post(format!("{}/{}/steer", route(session), paths::segment(item)), serde_json::json!({})))
    }

    /// Send Now: `item` to the agent right away, the step under way stopped for it.
    pub fn send_queued_now(&self, session: &str, item: &str) -> Result<()> {
        self.send_queued_with_stop(session, item, None)
    }

    pub fn send_queued_with_stop(&self, session: &str, item: &str, stop: Option<&str>) -> Result<()> {
        let mut path = format!("{}/{}/now", route(session), paths::segment(item));
        if let Some(stop) = stop {
            path.push_str(&format!("?stop={}", paths::query_value(stop)));
        }
        self.done(&Request::post(path, serde_json::json!({})))
    }

    pub fn reorder_queue(&self, session: &str, item: &str, anchor: &str, before: bool) -> Result<Queue> {
        self.value(&Request::post(format!("{}/reorder?stops=1", route(session)), serde_json::json!({ "item": item, "anchor": anchor, "before": before })))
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
        Ok(self.value::<Answer>(&Request::delete(path))?.removed)
    }

    /// Opens `item` for Edit (`queue.edit`): its words, files and revision.
    pub fn open_queued(&self, session: &str, item: &str) -> std::result::Result<Opened, NotEdited> {
        opened(self, &format!("{}/{}/edit", route(session), paths::segment(item)))
    }

    /// Saves `item`'s words and files in its place, if it's still at `revision`: its new revision.
    pub fn save_queued(&self, session: &str, item: &str, words: &str, files: &[File], revision: u32) -> std::result::Result<u32, NotEdited> {
        saved(self, &format!("{}/{}/edit", route(session), paths::segment(item)), edit_body(words, files, revision))
    }

    /// Lets go of an open Edit (`queue.edit`): the original goes on as it waited.
    pub fn cancel_queued(&self, session: &str, item: &str) -> std::result::Result<(), NotEdited> {
        let path = format!("{}/{}/edit/cancel", route(session), paths::segment(item));
        let response = self
            .send(&Request::post(path, serde_json::json!({})))
            .map_err(NotEdited::Failed)?;
        if !response.is_success() {
            return Err(NotEdited::read(response.status, &response.body));
        }
        Ok(())
    }

    /// Renews the lease of an open Edit (`queue.edit`): whether the message is still held.
    pub fn renew_queued(&self, session: &str, item: &str) -> std::result::Result<bool, NotEdited> {
        let path = format!("{}/{}/edit/renew", route(session), paths::segment(item));
        let answer: serde_json::Value = edit_answer(self, &Request::post(path, serde_json::json!({})))?;
        answer["held"]
            .as_bool()
            .ok_or(NotEdited::Failed(Error::Unreadable))
    }

    /// Release a durable removal receipt once the client has used its draft or discarded it.
    pub fn acknowledge_queued_removal(&self, session: &str, item: &str, receipt: &str) -> Result<()> {
        self.done(&Request::post(format!("{}/{}/ack", route(session), paths::segment(item)), serde_json::json!({ "receipt": receipt })))
    }
}

fn opened(client: &BoxClient, path: &str) -> std::result::Result<Opened, NotEdited> {
    edit_answer(client, &Request::get(path.to_owned()))
}

fn edit_answer<T: serde::de::DeserializeOwned>(client: &BoxClient, request: &Request) -> std::result::Result<T, NotEdited> {
    let response = client.send(request).map_err(NotEdited::Failed)?;
    if !response.is_success() {
        return Err(NotEdited::read(response.status, &response.body));
    }
    crate::client::decode(request, &response).map_err(NotEdited::Failed)
}

fn saved(client: &BoxClient, path: &str, body: serde_json::Value) -> std::result::Result<u32, NotEdited> {
    let answer: serde_json::Value = edit_answer(client, &Request::post(path.to_owned(), body))?;
    answer["edited"]["revision"].as_u64().map(|revision| revision as u32).ok_or(NotEdited::Failed(Error::Unreadable))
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

/// This box keeps the files of a message to another computer until that computer has brought them.
pub const FILES_FEATURE: &str = "delivery.files";

/// The client's own box takes responsibility for delivery to this conversation's computer.
#[derive(Clone)]
pub struct DeliveryBox {
    pub client: BoxClient,
    computer: Option<String>,
}

impl DeliveryBox {
    pub fn new(client: BoxClient, computer: Option<String>) -> Self {
        Self { client, computer }
    }

    /// The files at `paths` as this box takes them for the conversation at `conversation`'s
    /// computer (`parts::carried`, `parts::handed_over`).
    pub fn files(&self, paths: &[std::path::PathBuf], conversation: &BoxClient, passing: &dyn Fn(&std::path::Path) -> bool) -> std::result::Result<Vec<File>, String> {
        if !conversation.here() && self.client.here() && self.client.has_feature(FILES_FEATURE).unwrap_or(false) {
            return crate::parts::handed_over(paths);
        }
        crate::parts::carried(paths, conversation.here(), passing)
    }

    fn path(&self, session: &str, suffix: &str) -> String {
        let computer = self.computer.as_deref().unwrap_or("here");
        format!("kuvo/sessions/{}/delivery{suffix}?computer={}", paths::segment(session), paths::query_value(computer))
    }

    pub fn send(&self, session: &str, draft: &Draft, quote: Option<&dyn Fn(&str) -> String>) -> Result<Sent> {
        let request = Request::post(self.path(session, ""), draft_body(draft, quote));
        let response = self.client.send(&request)?;
        match response.status {
            202 => Ok(Sent::Pending { id: draft.id.clone(), receipt: crate::client::decode(&request, &response)? }),
            200 => Ok(Sent::Message { id: draft.id.clone() }),
            status => Err(Error::Refused(Refusal::from_answer(status, &response.body))),
        }
    }

    pub fn follow_receipt(&self, operation: &str) -> Follow<Followed<crate::client::DraftReceipt>> {
        follow_lines(&self.client, format!("kuvo/data/messages/{}/events", paths::segment(operation)))
    }

    pub fn follow_queue(&self, session: &str) -> Follow<Followed<Queue>> {
        crate::follow::follow_lines_saying_unready(&self.client, self.path(session, "/events") + "&stops=1")
    }

    /// Follows the next prompt `session`'s own computer suggests.
    pub fn follow_suggestion(&self, session: &str) -> Follow<Followed<crate::suggestion::Now>> {
        match &self.computer {
            Some(computer) => self.client.follow_peer_suggestion(session, computer),
            None => self.client.follow_suggestion(session),
        }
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
    use super::{Item, ItemDelivery, NotEdited};

    #[cfg(feature = "stand-in")]
    #[test]
    fn a_provider_limit_marks_the_stand_in_turn_and_its_notice() {
        use serde_json::json;
        let mut page = json!({"data": [
            {"id":"a", "type":"assistant", "content":[{"type":"text", "text":"Weekly quota exceeded."}]},
            {"id":"b", "type":"idle", "outcome":"failed",
             "error":{"type":"provider.go-limit", "limit":{"resetsAt":9000}}}
        ]});
        super::word_turns(&mut page);
        let end = &page["data"][1]["metadata"]["kuvo"]["limit"];
        assert_eq!(end["scope"], "plan");
        assert_eq!(end["resetsAt"], 9000);
        assert_eq!(page["data"][0]["metadata"]["kuvo"]["limitWords"], json!([0]));
    }

    // Delivery names are read as kinds: "steer" isn't queued, "queue" is, and an unknown one waits
    // as queued (as the old string check did).
    #[test]
    fn a_waiting_message_reads_its_delivery_kind() {
        let item = |delivery: &str| {
            serde_json::from_value::<Item>(serde_json::json!({
                "id": "msg_1", "words": "Hello", "files": [], "from": null,
                "on": "engine", "delivery": delivery, "held": false,
            }))
            .expect("a waiting message")
        };
        let steer = item("steer");
        assert_eq!(steer.delivery, ItemDelivery::Steer);
        assert!(!steer.is_queued());
        let queue = item("queue");
        assert_eq!(queue.delivery, ItemDelivery::Queue);
        assert!(queue.is_queued());
        let unknown = item("later");
        assert_eq!(unknown.delivery, ItemDelivery::Unknown("later".into()));
        assert!(unknown.is_queued());
    }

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

// Reuse the engine's page wording in the stand-in without linking the resident and its runtime.
#[cfg(feature = "stand-in")]
mod own_tools {
    pub use crate::own_tools::is as own;
}
#[cfg(feature = "stand-in")]
#[path = "../../../box/crates/kuvo_store/src/shown.rs"]
mod shown;
#[cfg(feature = "stand-in")]
mod tool_words {
    pub use super::{own_tools::own, shown::{blank, shown_in_flow}};
}
#[cfg(feature = "stand-in")]
#[allow(dead_code)]
#[path = "../../../box/crates/kuvo_engine/src/conversation/turn_words.rs"]
mod turn_words;

#[cfg(feature = "stand-in")]
pub fn word_turns(page: &mut serde_json::Value) {
    // The stand-in has the whole conversation before it takes the requested page.
    turn_words::fill_within(page, turn_words::Around { before: turn_words::Before::Nothing, ..Default::default() });
}
