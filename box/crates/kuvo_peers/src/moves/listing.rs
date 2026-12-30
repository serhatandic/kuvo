use std::{collections::BTreeSet, io, path::Path};

use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_moves, get_kuvo_moves_events, get_kuvo_moves_places, get_kuvo_moves_receipt,
    post_kuvo_moves,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::format::{self, ObjectFormat};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Journal, ROUTING_FOR, Role, Shown, Stage, batch::Plan, departures, journals, move_id};
use crate::{
    directory::Roster,
    reach::Millis,
    routes::{follow, query},
    setup_lists::{Reader, View},
};

const OUTCOME: ObjectFormat = ObjectFormat::additive("Move outcome");
pub(super) const CLEANUP: &str =
    "The original is retired. Kuvo will try again to clean up its files on the source computer.";

#[derive(Serialize)]
pub(super) struct WithWords {
    #[serde(flatten)]
    movement: Shown,
    place: String,
    progress: String,
}

impl Shown {
    pub(super) fn with_words(mut self, peer: Option<&str>, destination: Option<&str>) -> WithWords {
        let place = place_name(peer);
        let to = match self.role {
            Role::From => &place,
            Role::To => destination.unwrap_or("this computer"),
        };
        let progress = if let Some(current) = self.progress.take() {
            current
        } else if let Some(t) = &self.trip {
            match t.phase.as_str() {
                "checking" => format!("Checking {to}…"),
                "copying" => format!("Copying the project to {to}…"),
                "step" => "Finishing the current step…".into(),
                "sending" => format!("Sending the last changes and conversation to {to}…"),
                "starting" => format!("Starting the session on {to}…"),
                _ => format!("The session is on {to}."),
            }
        } else if self.waiting == Some(true) {
            format!("Waiting for {place}…")
        } else {
            match self.stage {
                Stage::Holding => format!("Getting ready to move to {to}…"),
                Stage::Copying => format!("Moving to {to}…"),
                Stage::Switching | Stage::Finishing => format!("Finishing the move to {to}…"),
            }
        };
        WithWords {
            movement: self,
            place,
            progress,
        }
    }
}

pub(crate) fn plain_name(value: &str) -> String {
    value
        .replace(
            |c: char| {
                matches!(c, '\u{0000}'..='\u{001f}' | '\u{007f}' | '\u{200e}' | '\u{200f}' |
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            },
            " ",
        )
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn place_name(name: Option<&str>) -> String {
    let name = plain_name(name.unwrap_or_default());
    if name.is_empty() {
        "the other computer".into()
    } else {
        name
    }
}

pub(super) fn name_of<'a>(roster: &'a Roster, key: &str) -> Option<&'a str> {
    let key = kuvo_wire::keys::decode_exact(key)?;
    roster.member(&key).map(|member| member.name.as_str())
}

pub(crate) fn is_mac(run: &Path) -> bool {
    match run.parent() {
        Some(home) => kuvo_os::mac_box::is_mac(home),
        None => kuvo_os::mac_box::started_by_mac_app(),
    }
}

pub(super) fn checkpointed(run: &Path) -> bool {
    match kuvo_store::link::read::<kuvo_store::link::Link>(&run.join(kuvo_store::link::NAME)) {
        Ok(link) => link.and_then(|link| link.setup)
            .is_some_and(|setup| setup.checkpointed && !setup.aside),
        Err(error) => {
            // Do not fall back to the less strict legacy move protocol.
            eprintln!("{error}");
            true
        }
    }
}

pub(super) fn supports_moves(view: &View, key: &str, checkpointed: bool) -> bool {
    let features = view
        .announced
        .get(key)
        .and_then(|entry| entry.features.as_ref());
    view.work_admitted(key)
        && features.is_none_or(|features| features.iter().any(|feature| feature == "moves"))
        && (!checkpointed
            || features.is_some_and(|features| {
                features
                    .iter()
                    .any(|feature| feature == "moves.two-computers")
            }))
}

pub(super) fn supports_agent_moves(view: &View, key: &str) -> bool {
    view.announced
        .get(key)
        .and_then(|entry| entry.features.as_ref())
        .is_none_or(|features| features.iter().any(|feature| feature == "moves.agents"))
}

/// Unknown capabilities (in a checkpointed setup) and an explicitly starting worker
/// are temporary, not a negative compatibility verdict.
pub(super) fn starting_moves(view: &View, key: &str, checkpointed: bool, lane: bool) -> bool {
    let entry = view.announced.get(key);
    let features = entry.and_then(|entry| entry.features.as_ref());
    (checkpointed && entry.is_none())
        || features.is_some_and(|features| {
            features.iter().any(|feature| feature == super::STARTING
                || lane && feature == super::AGENTS_STARTING)
        })
}

pub(super) fn still_starting(name: &str) -> String {
    format!("{name} is still getting ready to move conversations. Try again shortly.")
}

pub(super) fn needs_update(name: &str) -> String {
    crate::needs_newer_kuvo(name, "move things to or from this computer")
}

fn show(record: &Journal, view: &View) -> Option<WithWords> {
    Some(
        record
            .shown_waiting(&view.move_waiting)?
            .with_words(name_of(&view.roster, &record.peer), None),
    )
}

fn list(view: &View, run: &Path, now: Millis) -> Result<Value, Refusal> {
    let records = journals(run).map_err(format_refusal)?;
    let mut seen = BTreeSet::new();
    let away: Vec<_> = records
        .iter()
        .filter(|record| record.away())
        .flat_map(|record| &record.sessions)
        .filter(|id| seen.insert(*id))
        .collect();
    let moves: Vec<_> = records
        .iter()
        .filter(|record| record.listed())
        .filter_map(|record| show(record, view))
        .collect();
    let moved: Vec<_> = departures(run)
        .map_err(format_refusal)?
        .into_iter()
        .filter(|record| {
            record.arrived != Some(true)
                && record.queue.is_none()
                && record.session.starts_with("ses_")
                && now.saturating_sub(record.at) < ROUTING_FOR
        })
        .collect();
    let pending = view.pending("line.pending-computers", |key| view.move_notices.has(key));
    let elsewhere = view.move_notices.visible(&view.roster, now);
    let mut result = json!({ "pendingComputers": pending, "away": away, "moves": moves });
    if !moved.is_empty() {
        result["moved"] = json!(moved);
    }
    if !elsewhere.is_empty() {
        result["elsewhere"] = json!(elsewhere);
    }
    Ok(result)
}

#[derive(Deserialize)]
struct Outcome {
    ok: bool,
    #[serde(rename = "move")]
    movement: Option<Shown>,
    note: Option<String>,
    message: Option<String>,
    status: Option<u16>,
    field: Option<String>,
    stays: Option<Value>,
    #[serde(default)]
    project: bool,
}

enum Report {
    Moving(WithWords),
    Done(WithWords, Option<String>, Option<Value>),
    Failed(StatusCode, Value),
}

impl Report {
    fn failed(message: String, status: Option<u16>, project: bool, field: Option<&str>) -> Self {
        let status = status
            .and_then(|status| StatusCode::from_u16(status).ok())
            .unwrap_or(StatusCode::CONFLICT);
        let mut answer = json!({"message":message});
        if project {
            let computer = if cfg!(target_os = "macos") { "this Mac" } else { "this PC" };
            answer["title"] = format!("The session is still on {computer}.").into();
            if let Some(field) = field {
                answer["reason"] = "session".into();
                answer["field"] = field.into();
            }
        }
        Self::Failed(status, answer)
    }

    fn public(self) -> Value {
        match self {
            Self::Moving(shown) => json!({ "state": "moving", "move": shown }),
            Self::Done(shown, note, stays) => {
                let mut result = json!({ "state": "done", "message": format!("Moved to {}.", shown.place), "move": shown });
                if let Some(stays) = stays {
                    result["stays"] = stays;
                }
                if shown.movement.trip.is_some() {
                    result["title"] = if kuvo_os::power::laptop() {
                        json!("You can close your laptop.")
                    } else {
                        json!(format!("It’s on {} now.", shown.place))
                    };
                    result["message"] = json!(format!("The session is on {}.", shown.place));
                }
                if let Some(note) = note {
                    result["note"] = note.into();
                }
                result
            }
            Self::Failed(_, mut answer) => {
                answer["state"] = "failed".into();
                answer
            }
        }
    }
}

pub(super) fn child_receipt(view: &View, run: &Path, id: &str) -> io::Result<Option<Value>> {
    match report(view, run, id) {
        Ok(report) => Ok(Some(report.public())),
        Err(error) if error.status() == StatusCode::NOT_FOUND => Ok(None),
        Err(_) => Err(io::Error::other("Couldn’t read the session’s move.")),
    }
}

/// Only a clean-up that failed is tried again. One still under way says nothing.
fn finished_note(record: &Journal, done: bool) -> Option<String> {
    if !done || record.cleanup_pending != Some(true) {
        return record.note.clone();
    }
    Some(match record.note.as_deref().filter(|note| !note.is_empty()) {
        Some(note) => format!("{note} {CLEANUP}"),
        None => CLEANUP.into(),
    })
}

fn report(view: &View, run: &Path, id: &str) -> Result<Report, Refusal> {
    let record = journals(run)
        .map_err(format_refusal)?
        .into_iter()
        .find(|record| record.id == id);
    if let Some(record) = record.as_ref().filter(|record| record.role == Role::From)
        && let Some(message) = record.failed.as_ref().filter(|message| !message.is_empty())
    {
        let status = record
            .extra
            .get("failedStatus")
            .and_then(Value::as_u64)
            .and_then(|status| u16::try_from(status).ok());
        return Ok(Report::failed(
            message.clone(),
            status,
            record.extra.contains_key("trip"),
            record.extra.get("failedSession").and_then(Value::as_str),
        ));
    }
    let kept = match move_id(id) {
        Some(_) => match OUTCOME.read(&run.join("moves").join(format!("{id}.outcome.json"))) {
            Ok(Some(versioned)) => serde_json::from_value::<Outcome>(versioned.fields.into()).ok(),
            Err(error @ format::Error::Unsupported { .. }) => return Err(format_refusal(error)),
            _ => None,
        },
        None => None,
    };
    let (movement, done, note, stays) = if let Some(outcome) = kept {
        if !outcome.ok {
            if let Some(message) = outcome.message {
                return Ok(Report::failed(message, outcome.status, outcome.project, outcome.field.as_deref()));
            }
            return Err(result_unavailable());
        }
        (outcome.movement, true, outcome.note, outcome.stays)
    } else if let Some(record) = record {
        let done = record.role == Role::From && record.stage == Stage::Finishing;
        let note = finished_note(&record, done);
        let movement = if done {
            record.shown()
        } else {
            record.shown_waiting(&view.move_waiting)
        };
        (movement, done, note, stayed(&record))
    } else {
        return Err(result_unavailable());
    };
    let movement = movement
        .filter(|movement| movement.role == Role::From)
        .ok_or_else(result_unavailable)?;
    let peer = name_of(&view.roster, &movement.to);
    let shown = movement.with_words(peer, None);
    if done {
        Ok(Report::Done(
            shown,
            note.filter(|note| !note.is_empty()),
            stays,
        ))
    } else {
        Ok(Report::Moving(shown))
    }
}

fn result_unavailable() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "The move’s result isn’t available. Check where it is before trying again.",
    )
}

fn format_refusal(error: format::Error) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

fn route_shape<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Refusal> {
    serde_json::from_value(value)
        .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

fn stayed(row: &Journal) -> Option<Value> {
    let left = row.extra.get("left")?;
    let count = left.get("leftCount")?.as_u64()?;
    (count != 0).then(
        || json!({"files":left.get("left").cloned().unwrap_or_else(||json!([])), "count":count}),
    )
}

pub(super) fn save_outcome(
    run: &Path,
    row: &Journal,
    note: Option<&str>,
    failure: Option<(u16, &str)>,
) -> io::Result<()> {
    let value = if let Some((status, message)) = failure {
        let mut result = json!({"ok":false, "status":status, "message":message});
        if row.extra.contains_key("trip") {
            result["project"] = true.into();
            if let Some(field) = row.extra.get("failedSession") {
                result["field"] = field.clone();
            }
        }
        result
    } else {
        let mut value = json!({"ok":true,"move":row.shown()});
        if let Some(stays) = stayed(row) {
            value["stays"] = stays;
        }
        if row.extra.get("verifiedPayloads") == Some(&Value::Bool(true)) {
            value["verifiedPayloads"] = true.into();
        }
        if let Some(note) = note {
            value["note"] = note.into();
        }
        value
    };
    let Value::Object(fields) = value else {
        unreachable!()
    };
    let file = run.join("moves").join(format!("{}.outcome.json", row.id));
    if OUTCOME
        .read(&file)
        .map_err(io::Error::other)?
        .is_some_and(|before| before.fields == fields)
    {
        return Ok(());
    }
    kuvo_store::files::write_atomic_through(
        &file,
        &serde_json::to_vec(&OUTCOME.encode(fields))?,
        run,
    )
}

struct MoveQuestion<'a> {
    kind: super::Kind,
    what: &'a str,
    source: &'a str,
    trash: &'a str,
    waits: &'a str,
    sides: usize,
    stays: &'a Stays,
    companions: Option<&'a Plan>,
}

impl MoveQuestion<'_> {
    // A look taken here for a sleeping source and a look by the source
    // itself must ask the same question for the same known selection.
    fn for_place(&self, view: &View, place: &mut Value, missing_account: Option<&str>) {
        let name = place["name"].as_str().unwrap_or_default();
        let companions = self.companions.and_then(|plan| {
            let key = place["key"].as_str()?;
            let peer = kuvo_wire::keys::decode_exact::<32>(key)?;
            let takes = if view.roster.here == Some(peer) {
                view.features().contains(&super::TOOL_MOVES)
            } else {
                view.advertises(&peer, super::TOOL_MOVES)
            };
            (takes && !plan.items.is_empty()).then(|| plan.preview(key))
        });
        let (kind, what, source, trash, waits) = (self.kind, self.what, self.source, self.trash, self.waits);
        let first=if kind==super::Kind::Bot{"Its memory, files, wake-ups and conversation move with it."}else{"Its conversation and wake-ups move with it."};
        let mut message = first.to_owned();
        match self.sides {
            0 => {}
            1 => message.push_str(" Its side chat moves with it too and opens beside it there."),
            count => message.push_str(&format!(" Its {count} side chats move with it too and open beside it there.")),
        }
        message.push_str(&format!("{waits} New messages and wake-ups wait during the move."));
        if let Some(agent)=self.stays.starts_over {message.push_str(&format!(" {agent} starts a new conversation there with what was said so far."));}
        if self.stays.agent==Some(true){message.push_str(&format!(" A copy of the coding agent’s conversation stays on {source} until a week after it first runs on {name}."));}
        if self.stays.sessions != 0 {
            let which = if companions.is_some() { "Unless you take them too, sessions" } else { "Sessions" };
            message.push_str(&format!(" {which} it started stay on {source}. It can still reach them from {name}."));
        }
        if self.stays.asks != 0 {
            message.push_str(&format!(" Its unanswered questions stay on {source}."));
        }
        message.push_str(&format!(" Vault items, integrations and browser sign-ins stay on {source}. The original goes to {trash} on {source}."));
        if let Some(account) = missing_account {
            message.push_str(&format!(" {account} isn’t signed in on {name} yet, so {what} waits there until you sign in."));
        }
        let title = if kind == super::Kind::Bot { format!("Move “{what}” to {name}?") }
            else { format!("Move {what} to {name}?") };
        place["confirm"] = json!({"title":title, "label":"Move", "message":message});
        if let Some(preview) = companions { place["companions"] = preview; }
    }
}

fn kept_subject(
    view: &View, source: &crate::directory::Member, kind: super::Kind, id: &str,
) -> Option<(String, Stays, Option<Plan>)> {
    let copy = view.lists.get(&source.key);
    let sessions = copy.map(|copy| copy.value.sessions.as_slice()).unwrap_or_default();
    let (what, row, root) = match kind {
        super::Kind::Bot => {
            // A session it started may carry the same bot id in its facts.
            let bot = view.announced.get(&kuvo_wire::keys::encode(&source.key)).and_then(|entry| {
                entry.list.iter().find(|bot| bot.kind == crate::directory::AgentKind::Bot
                    && bot.id.as_deref() == Some(id))
            });
            let root = copy.and_then(|copy| copy.value.bots.as_ref()?.get(id))
                .map(|bot| bot.session.as_str())
                .or_else(|| bot.map(|bot| bot.session.as_str()))
                .filter(|session| !session.is_empty())
                .or_else(|| sessions.iter().find(|s| s.facts.kind == crate::lists::Kind::Bot
                    && s.facts.bot.as_deref() == Some(id)).map(|s| s.id.as_str()));
            let row = root.and_then(|root| sessions.iter().find(|s| s.id == root));
            (bot.map(|bot| bot.name.clone()).unwrap_or_else(|| "this bot".into()), row, root)
        }
        super::Kind::Chat => {
            let row = sessions.iter().find(|s| s.id == id)?;
            if row.facts.kind != crate::lists::Kind::Chat || row.facts.project.is_some() { return None; }
            (super::driver::chat_name(&json!({"title":row.facts.title})), Some(row), Some(row.id.as_str()))
        }
        super::Kind::Group => return None,
    };
    let mut stays = Stays::default();
    if let Some(provider) = row.and_then(|s| s.agent.as_deref()) { stays.agent_lane(provider); }
    let plan = root.map(|root| Plan::kept(root, sessions));
    stays.sessions = plan.as_ref().map_or(0, |plan| plan.items.len());
    let companions = plan.filter(|_| kind == super::Kind::Bot && view.advertises(&source.key, super::TOOL_MOVES));
    Some((what, stays, companions))
}

#[derive(Default, Serialize)]
struct Stays {
    #[serde(skip_serializing_if = "zero")]
    sessions: usize,
    #[serde(skip_serializing_if = "zero")]
    asks: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<bool>,
    #[serde(rename = "startsOver", skip_serializing_if = "Option::is_none")]
    starts_over: Option<&'static str>,
}

impl Stays {
    fn agent_lane(&mut self, provider: &str) {
        use kuvo_agents::accounts::{AgentKind, Provider};
        self.starts_over = Provider::of_model(provider).and_then(|p|
            (!matches!(p.kind, AgentKind::Claude | AgentKind::Codex)).then_some(p.kind.display_name()));
        if self.starts_over.is_none() { self.agent = Some(true); }
    }
}

fn zero(count: &usize) -> bool {
    *count == 0
}

#[derive(Deserialize)]
struct WorkAsks {
    asks: Vec<WorkAsk>,
}

#[derive(Deserialize)]
struct WorkAsk {
    id: String,
    action: String,
    session: Option<String>,
    answered: Option<Value>,
}

fn stays_here(view: &View, run: &Path, root: &str) -> Stays {
    let sessions = view.local.list.as_ref().map_or(0, |list| {
        super::batch::started_here(list, root).count()
    });
    let asks = crate::kept::read::<WorkAsks>(&run.join("work/asks.json")).map_or(0, |book| {
        book.asks
            .into_iter()
            .filter(|ask| {
                !ask.id.is_empty()
                    && matches!(
                        ask.action.as_str(),
                        "makeProject" | "cloneProject" | "resetLimits"
                    )
                    && ask.session.as_deref() == Some(root)
                    && ask.answered.is_none()
            })
            .count()
    });
    Stays {
        sessions,
        asks,
        agent: None,
        starts_over: None,
    }
}

pub(crate) fn register_start(
    registry: &mut Registry,
    peers: &Reader,
    driver: super::Handle,
    engine: kuvo_engine::Engine,
) {
    let run = peers.run.clone();
    let cancel = driver.clone();
    registry.register::<kuvo_protocol::routes::post_kuvo_moves_id_cancel::Spec, _, _>(
        Access::Any,
        move |call| {
            let run = run.clone();
            let cancel = cancel.clone();
            async move {
                let id = call.param("id").unwrap_or_default();
                if move_id(id).is_none() { return Err(result_unavailable()); }
                {
                    let _lock = kuvo_store::locks::file_lock_within(
                        &run.join("moves/.admission-edit.lock"), std::time::Duration::from_secs(1),
                    ).map_err(|_| Refusal::new(StatusCode::CONFLICT, super::driver::MOVING))?;
                    let switched = || Refusal::new(StatusCode::CONFLICT, "The session has already switched computers.");
                    match Journal::read(&run, id).map_err(|_| result_unavailable())? {
                        Some(row) if row.role == Role::From && row.extra.contains_key("trip") => {
                            if row.stage.switched() { return Err(switched()); }
                            if row.live() {
                                kuvo_store::files::write_atomic(&run.join("moves").join(format!("{id}.cancel")), b"1")
                                    .map_err(|_| result_unavailable())?;
                            }
                        }
                        None => {
                            let done = OUTCOME.read(&run.join("moves").join(format!("{id}.outcome.json")))
                                .map_err(format_refusal)?.ok_or_else(result_unavailable)?;
                            let outcome: Outcome = serde_json::from_value(done.fields.into()).map_err(|_| result_unavailable())?;
                            if outcome.ok && outcome.movement.is_some_and(|m| m.trip.is_some()) { return Err(switched()); }
                            if !outcome.project { return Err(result_unavailable()); }
                        }
                        _ => return Err(result_unavailable()),
                    }
                }
                cancel.cancel(id.to_owned()).await?;
                Ok(RouteReply::json::<200>(route_shape(json!({}))?))
            }
        },
    );
    let look = peers.clone();
    let mover = driver.clone();
    let for_post = engine.clone();
    registry.register::<get_kuvo_moves_places::Spec, _, _>(Access::Any, move |call| {
        let look = look.clone();
        let engine = engine.clone();
        let mover=mover.clone();
        async move {
            let id = query(&call.request.path, "id").filter(|id| !id.is_empty());
            let kind = query(&call.request.path, "kind").and_then(|kind| serde_json::from_value::<super::Kind>(kind.into()).ok());
            let (Some(id), Some(kind)) = (id, kind) else {
                return Err(Refusal::new(StatusCode::BAD_REQUEST, "Say what: ?kind=bot|chat&id=…"));
            };
            // The owner rechecks after confirmation. Never guess a project's
            // settings or which other sessions and files would travel with it.
            if let Some(from) = query(&call.request.path, "from") {
                let view = look.view();
                let source = kuvo_wire::keys::decode_exact::<32>(&from)
                    .and_then(|key| view.roster.member(&key))
                    .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "That computer is no longer in your setup."))?;
                let mut places = Vec::new();
                if let Some(here) = view.roster.here {
                    let kind = if is_mac(&look.run) { "mac" } else { "machine" };
                    places.push(json!({"key":kuvo_wire::keys::encode(&here),"name":plain_name(&view.roster.name),"kind":kind,"ok":true}));
                }
                for peer in view.roster.members.iter().filter(|peer| peer.key != source.key) {
                    let key = kuvo_wire::keys::encode(&peer.key);
                    let name = plain_name(&peer.name);
                    let why = if view.lacks(&peer.key, "moves") {
                        Some(needs_update(&name))
                    } else if view.peer_is_away(&key, look.now()) && !mover.sleeping_rental(&key) {
                        Some(format!("{name} isn’t connected. Connect to it, then try again."))
                    } else { None };
                    let mut place = json!({"key":key,"name":name,"kind":peer.kind,"ok":why.is_none()});
                    if let Some(why) = why { place["why"] = why.into(); }
                    places.push(place);
                }
                if let Some((what, stays, companions)) = kept_subject(&view, source, kind, &id) {
                    let source_name = plain_name(&source.name);
                    let trash = if source.kind == crate::session::ComputerKind::Mac { "the Trash" } else { "Kuvo’s trash folder" };
                    let question = MoveQuestion {
                        kind, what: &what, source: &source_name, trash, waits: "", sides: 0, stays: &stays,
                        companions: companions.as_ref(),
                    };
                    for place in places.iter_mut().filter(|p| p["ok"] == true) {
                        question.for_place(&view, place, None);
                    }
                }
                return Ok(RouteReply::json::<200>(route_shape(json!({"places":places}))?));
            }
            let super::driver::Subject {
                root, name: what, lane, model, sides, in_project: project, folder_refusal,folder,
            } = mover.subject(&engine, &look.run, kind, &id).await?;
            let view = look.view();
            let source = plain_name(&view.roster.name);
            let moving = journals(&look.run).map_err(format_refusal)?.iter().any(|row| row.live() && row.covers(&id));
            // (Its side chats go with it: what keeps one here keeps it here.)
            let family: Vec<&str> = std::iter::once(root.as_str()).chain(sides.iter().map(|side| side.id.as_str())).collect();
            let background = if folder.is_none(){super::background::refusal(&look.run, family.iter().copied(), &what, look.now())}else{None};
            let mut stays = stays_here(&view, &look.run, &root);
            if lane {
                let provider=model.as_ref().map(|model|model.provider.as_str()).unwrap_or_default();
                stays.agent_lane(provider);
            }
            let busy=lane && { let agents=engine.agent_move().expect("agent conversation"); family.iter().any(|id| agents.running(id)) };
            let waits = if busy { super::TURN_RUNS } else { "" };
            let trash = if is_mac(&look.run) { "the Trash" } else { "Kuvo’s trash folder" };
            let accepted = checkpointed(&look.run);
            let mut details=None;
            let mut preview=kuvo_engine::TripPreview::default();
            let mut issue=None;
            if let Some(folder)=&folder {
                let places=engine.project_places().ok_or_else(result_unavailable)?;
                match places.trips().inspect(folder,Vec::new()).await {
                    Ok(value)=>preview=value,
                    Err(e)=>{issue=Some(e.to_string());preview.name=folder.file_name().unwrap_or_default().to_string_lossy().into_owned();}
                }
                // A tool approval is for this move only, even if a previous
                // Runs on choice would have included these files.
                if preview.copying_settings && query(&call.request.path, "askSettings").as_deref() == Some("1") {
                    preview.env = std::mem::take(&mut preview.remembered_files);
                    preview.copying_settings = false;
                }
                let others=engine.agent_move().ok_or_else(result_unavailable)?.project_sessions().await.map_err(|_| result_unavailable())?;
                let mut sessions=Vec::new();
                let mut ids=vec![root.clone()];
                for row in others {
                    let header=Value::Object(row.header);
                    let Some(id)=header["id"].as_str() else {continue};
                    if id==root || header["parentID"].is_string() || header.pointer("/metadata/kuvo/sideOf").is_some() || header.pointer("/metadata/kuvo/bot").is_some(){continue}
                    if header.pointer("/location/directory").or_else(||header.get("directory")).and_then(Value::as_str).map(Path::new)!=Some(folder.as_path()){continue}
                    ids.push(id.to_owned());
                    sessions.push(json!({"id":id,"title":header["title"].as_str().unwrap_or("New session"),"working":row.running}));
                }
                sessions.sort_by_key(|v|v["working"]!=true);
                let count=sessions.len();
                sessions.truncate(20);
                let ids = mover.family(&ids).await?;
                let (stops, stop_count)=super::background::commands(&look.run,&ids,look.now());
                let mut about=json!({"name":preview.name,"sessions":sessions,"stops":stops});
                if stop_count>0 {about["stopCount"]=json!(stop_count)}
                if count>20 {about["sessionCount"]=json!(count)}
                if !preview.env.is_empty(){about["env"]=json!({"files":preview.env,"identity":preview.identity})}
                if busy {
                    let agent=model.as_ref().and_then(|m|kuvo_agents::accounts::Provider::of_model(&m.provider)).map(|p|p.kind.display_name()).unwrap_or("The agent");
                    about["words"]=format!("{agent} finishes its current step, then goes on there.").into();
                }
                if preview.copying_settings {
                    let words=about["words"].as_str().unwrap_or("");
                    about["words"]=format!("{words} The local settings you approved go with this project.").trim().into();
                }
                fit_project(&mut about,count);
                details=Some(about);
            }
            let companions = if kind == super::Kind::Bot && stays.sessions != 0 && view.local.knows_its_own() {
                Some(Plan::read(&look, &mover, &engine, &root).await?)
            } else { None };
            let accounts = view.accounts(look.now());
            let mut places: Vec<_> = view.roster.members.iter().filter(|peer| Some(peer.key) != view.roster.here).map(|peer| {
                let key = kuvo_wire::keys::encode(&peer.key);
                let entry = view.announced.get(&key);
                let shown = plain_name(&peer.name);
                let name = if !shown.is_empty() { &shown } else if peer.kind == crate::session::ComputerKind::Mac { "Mac" } else { "Machine" };
                // (A rented computer on standby isn't away: a move there wakes it first.)
                let standby = mover.sleeping_rental(&key);
                let why = if let Some(name)=&project {Some((super::driver::in_project(name),"Works in a project"))} else if moving { Some((super::driver::MOVING.into(), "Moving already")) }
                    else if folder.is_some() && !starting_moves(&view, &key, accepted, lane) && !view.advertises(&peer.key,super::PROJECTS) {
                        Some((format!("{name} needs a newer version of Kuvo. It updates by itself."),"Needs a Kuvo update"))
                    }
                    else if let Some(why)=issue.as_ref() {
                        Some((why.clone(),"Check the project"))
                    }
                    else if let Some(reason) = &background { Some((reason.clone(), "Running something")) }
                    else if let Some(odd)=&folder_refusal {Some((odd.why(&what),odd.note()))}
                    else if starting_moves(&view, &key, accepted, lane) && !standby {
                        if view.reach.peer_is_away(&key, entry.and_then(|entry| entry.heard), look.now()) {
                            Some((format!("{name} isn’t connected. Connect to it, then try again."), "Can’t be reached"))
                        } else {
                            Some((still_starting(name), "Still starting"))
                        }
                    }
                    else if !supports_moves(&view, &key, accepted) || lane && !supports_agent_moves(&view,&key) {
                        Some((needs_update(if view.local_work_admitted() { name } else { "This computer" }), "Needs a Kuvo update"))
                    } else if !sides.is_empty() && !view.advertises(&peer.key, super::SIDE_CHATS_MOVE) {
                        Some((super::driver::sides_need_update(name, &what), "Needs a Kuvo update"))
                    } else if !standby && view.reach.peer_is_away(&key, entry.and_then(|entry| entry.heard), look.now()) {
                        Some((format!("{name} isn’t connected. Connect to it, then try again."), "Can’t be reached"))
                    } else { None };
                if let Some((why, note)) = why {
                    json!({"key":key,"name":name,"kind":peer.kind,"ok":false,"why":why,"note":note})
                } else {
                    let nobody = view.lists.get(&peer.key).is_some_and(|copy| copy.value.agent_signed_in == Some(false));
                    let need = accounts.iter().find(|t| t.origin.computer.id == key && !t.checking && !t.older
                        && view.advertises(&peer.key, "sign-in.waits") && !t.origin.standing.away())
                        .and_then(|t| t.accounts.as_ref())
                        .and_then(|accounts| model.iter().chain(sides.iter().filter_map(|side| side.model.as_ref()))
                            .find_map(|model| accounts.need_for_move(&view.local, &model.provider, &model.id, nobody)));
                    let mut place = json!({"key":key,"name":name,"kind":peer.kind,"ok":true});
                    MoveQuestion {
                        kind, what: &what, source: &source, trash, waits, sides: sides.len(), stays: &stays,
                        companions: companions.as_ref(),
                    }.for_place(&view, &mut place, need.as_ref().map(|n| n.account.name.as_str()));
                    if let Some(need) = need {
                        place["needs"] = need.shown(false, None, None);
                    }
                    place
                }
            }).collect();
            if let Some(info)=&details {
                for place in &mut places {
                    let Some(key)=place["key"].as_str() else {continue};
                    if preview.home.as_deref()==Some(key){place["home"]=true.into();}
                    if place["ok"]!=true {continue}
                    let name=place["name"].as_str().unwrap_or("the other computer");
                    let others=info["sessionCount"].as_u64().map_or_else(||info["sessions"].as_array().map_or(0,Vec::len),|n|n as usize);
                    let mut message=format!("The conversation and a copy of {} go to {name}.",preview.name);
                    if preview.copying_settings {
                        message.push_str(" The local settings you approved go with this project.");
                    } else {
                        message.push_str(" Local .env files stay here.");
                    }
                    if others!=0 {message.push_str(&format!(" Other sessions working here stay here ({others})."));}
                    if info["stopCount"].is_number() || info["stops"].as_array().is_some_and(|v|!v.is_empty()) {message.push_str(" Its running commands stop.");}
                    if let Some(account) = place["needs"]["account"]["name"].as_str() {
                        message.push_str(&format!(" {account} isn’t signed in on {name} yet, so {what} waits there until you sign in."));
                    }
                    let confirm=json!({"title":format!("Take this session to {name}?"),"label":"Take Along","message":message});
                    place["confirm"]=confirm;
                }
            }
            let mut answer = if stays.sessions != 0 || stays.asks != 0 || stays.agent.is_some() || stays.starts_over.is_some() {
                json!({"places":places, "stays":stays})
            } else {
                json!({"places":places})
            };
            if let Some(project)=details{answer["project"]=project;}
            Ok(RouteReply::json::<200>(route_shape(answer)?))
        }
    });
    let peers = peers.clone();
    registry.register::<post_kuvo_moves::Spec, _, _>(Access::Any, move |call| {
        let peers = peers.clone();
        let driver = driver.clone();
        let engine = for_post.clone();
        async move {
            let mut request: super::driver::Request = serde_json::from_slice(&call.request.body).map_err(|_| Refusal::new(
                StatusCode::BAD_REQUEST,
                r#"Say what moves where: {"kind": "bot" | "chat", "id": …, "to": <its computer's key>}."#,
            ))?;
            let immediate = request.receipt;
            request.select(&peers, &driver, &engine).await?;
            let row = driver.begin(request).await?;
            if immediate {
                let move_view = show(&row, &peers.view()).ok_or_else(result_unavailable)?;
                return Ok(RouteReply::json::<202>(route_shape(json!({"move":move_view}))?));
            }
            let mut peers = peers;
            let mut journals = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            journals.set_targets(Vec::new(), vec![(peers.run.join("moves"), false)]);
            loop {
                match report(&peers.view(), &peers.run, &row.id)? {
                    Report::Done(shown, note, _) => {
                        let mut reply = json!({"move":shown.movement});
                        if let Some(note) = note { reply["note"] = note.into(); }
                        return Ok(RouteReply::json::<200>(route_shape(reply)?));
                    }
                    Report::Failed(status, fields) => return Err(Refusal::json(status, fields)),
                    Report::Moving(_) => tokio::select! {
                        _ = journals.changed() => {},
                        changed = peers.changed() => if changed.is_err() { return Err(result_unavailable()); },
                        _ = call.cancel.cancelled() => return Err(result_unavailable()),
                    },
                }
            }
        }
    });
}

pub(crate) fn register(registry: &mut Registry, peers: &Reader) {
    let state = peers.clone();
    registry.register::<get_kuvo_moves::Spec, _, _>(Access::Any, move |_| {
        std::future::ready(
            list(&state.view(), &state.run, state.now())
                .and_then(route_shape)
                .map(RouteReply::json::<200>),
        )
    });
    let run = peers.run.clone();
    follow::<get_kuvo_moves_events::Spec>(
        registry,
        peers,
        move |view, now| {
            list(view, &run, now)
                .ok()
                .and_then(|value| route_shape(value).ok())
        },
        None,
    );
    let state = peers.clone();
    registry.register::<get_kuvo_moves_receipt::Spec, _, _>(Access::Any, move |call| {
        let id = query(&call.request.path, "id").unwrap_or_default();
        std::future::ready(
            report(&state.view(), &state.run, &id)
                .map(Report::public)
                .and_then(route_shape)
                .map(RouteReply::json::<200>),
        )
    });
}

/// Keep the choice small even in a folder shared by many conversations.
/// The totals always refer to the unabridged inventory.
fn fit_project(project: &mut Value, sessions: usize) {
    let bytes = |p: &Value| serde_json::to_vec(p).map_or(usize::MAX, |v| v.len());
    if bytes(project) < 1024 {return;}
    let stops = project["stopCount"].as_u64().map_or_else(||project["stops"].as_array().map_or(0, Vec::len), |n| n as usize);
    for (path, key, total) in [
        ("/sessions", "sessionCount", sessions),
        ("/stops", "stopCount", stops),
    ] {
        while bytes(project) >= 1024 {
            if project.pointer_mut(path).and_then(Value::as_array_mut).and_then(Vec::pop).is_none() {break}
            project[key] = total.into();
        }
    }
    // Consent must name the entire set. Keep local settings here if
    // the full question doesn't fit, even after dropping list rows.
    if bytes(project) >= 1024 {
        project.as_object_mut().unwrap().remove("env");
    }
    if bytes(project) >= 1024 {
        project["name"]="project".into();
    }
}

#[cfg(test)]
#[test]
fn the_project_menu_never_sends_the_whole_session_list() {
    let mut about = json!({"name":"website","sessions":[],"stops":[]});
    for n in 0..2500 {
        about["sessions"].as_array_mut().unwrap().push(json!({"id":format!("ses_{n}"),"title":"Working on the site","working":true}));
    }
    about["sessions"].as_array_mut().unwrap().truncate(20);
    fit_project(&mut about,2500);
    let bytes=serde_json::to_vec(&about).unwrap().len();
    eprintln!("project choices, 2500 conversations: {bytes} bytes");
    assert!(bytes<1024);
    assert_eq!(about["sessionCount"],2500);
    about["env"]=json!({"files":vec!["x".repeat(200);20]});
    fit_project(&mut about,2500);
    assert!(about.get("env").is_none());
}

#[cfg(test)]
#[test]
fn only_a_failed_cleanup_says_it_will_be_tried_again() {
    let run = tempfile::tempdir().unwrap();
    let id = "mov_0123456789abcdef01234567";
    std::fs::create_dir_all(run.path().join("moves")).unwrap();
    for (failed, note) in [(None, None), (Some(true), Some(CLEANUP))] {
        let journal = json!({"formatVersion":1, "id":id, "thing":"ses_trip", "name":"Trip", "kind":"chat", "peer":"b", "from":"a", "to":"b",
            "role":"from", "stage":"finishing", "sessions":["ses_trip"], "started":1, "cleanupPending":failed});
        std::fs::write(run.path().join("moves").join(format!("{id}.json")), journal.to_string()).unwrap();
        let record = journals(run.path()).ok().unwrap().remove(0);
        assert_eq!(finished_note(&record, true).as_deref(), note);
    }
}
