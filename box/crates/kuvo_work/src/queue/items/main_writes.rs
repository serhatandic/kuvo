//! Writes made on the main (#5340). On a computer that isn't the main, every new item and every
//! change to one of the main's items, from the app or an agent's tools, is made there; while the
//! main is away it waits here (`copies::waiting`), shows at once, and is sent once it's back. The
//! main takes them as its own app's and agents' writes.

use super::*;
use crate::queue::{
    copies::{self, Role, waiting::{self, Shown, Waiting, act_id}},
    acts::records::{Act, Reply},
};
use kuvo_engine::ActiveTool;
use kuvo_peers::directory::ComputerKey;
use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Transport};
use waiting::pending::{self, Outcome};

/// The forwarded acts' area for writes made on the main.
pub(in crate::queue) const AREA: &str = "work-queue-main";

/// What a write is: the app's request, or an agent's tool call.
enum Kind {
    Route,
    Tool,
}

impl Kind {
    fn item(&self) -> &'static str {
        match self {
            Kind::Route => "route",
            Kind::Tool => "tool",
        }
    }
}

/// The app routes a member makes on the main.
fn main_route(method: &http::Method, path: &str) -> bool {
    let path = path.split('?').next().unwrap_or_default();
    let Some(tail) = path.strip_prefix("kuvo/work-queue/") else {
        return false;
    };
    match (method.as_str(), tail.split('/').collect::<Vec<_>>().as_slice()) {
        ("POST", ["items"]) => true,
        ("PATCH" | "DELETE", ["items", _]) => true,
        ("POST", ["items", _, "restore"]) => true,
        // (Imports are made on the main too: it gives their numbers.)
        ("POST", ["import"]) => true,
        _ => false,
    }
}

/// The request headers that go along to the main: the operation that names the write.
const HEADERS: [&str; 2] = ["x-kuvo-operation", "idempotency-key"];

/// Files that came from another computer: each carried in the request itself, never a path on the
/// main.
fn carried(files: &Value) -> bool {
    files.is_null()
        || files.as_array().is_some_and(|files| {
            files.iter().all(|file| file["uri"].as_str().is_some_and(|uri| uri.starts_with("data:")))
        })
}

impl RouteWrite {
    /// A mail that predates the retained IDs might also be a first delivery
    /// from an older, out-of-order writer. Never guess it succeeded or apply
    /// it again. A refusal goes back to the writer and its waiting notice.
    pub(super) fn replay(write: Option<&Self>, store: &Store, item: &Item) -> Result<bool, Refusal> {
        let Some(write) = write else { return Ok(false) };
        if write.too_old(item) {
            return Err(Refusal::new(StatusCode::CONFLICT,
                "This change is too old to tell whether it was saved. Check the item before trying again."));
        }
        if write.accepted(item) {
            storage::seal_item(&store.root.join("queues"), &item.owner, &item.id).map_err(storage_refusal)?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn record(&self, row: &mut Value) -> Result<(), Refusal> {
        let invalid = || internal("Invalid Work Queue write receipts");
        if !row["routeWrites"].is_null() && !row["routeWrites"].is_object() {
            return Err(invalid());
        }
        let kept = &mut row["routeWrites"][&self.sender];
        if kept.is_null() {
            *kept = json!([]);
        }
        let ids = kept.as_array_mut().ok_or_else(invalid)?;
        let index = ids.partition_point(|id| id.as_str().is_some_and(|id| id > self.id.as_str()));
        ids.insert(index, self.id.clone().into());
        ids.truncate(waiting::RECENT + 1);
        Ok(())
    }
}

impl Writer {
    /// What a waiting write shows of the fields it sets, as the main would take them (a status,
    /// priority or label by its id, whatever word was given); one it can't tell is left out.
    async fn shown_fields(&self, given: &Value) -> Result<Fields, Refusal> {
        let (store, setup, given) = (self.store.clone(), self.setup.queue_setup(), given.clone());
        blocking(move || {
            let book = labels::shown(&store, setup.as_ref())?;
            let mut fields = Fields::new();
            for name in ["title", "body"] {
                if let Some(text) = given.get(name).filter(|value| value.is_string()) {
                    fields.insert(name.into(), text.clone());
                }
            }
            if let Some(status) = given.get("status").and_then(|value| status_of(value).ok()) {
                fields.insert("status".into(), status.into());
            }
            if let Some(Some(priority)) = given.get("priority").and_then(|value| priority_of(value).ok()) {
                fields.insert("priority".into(), priority.into());
            }
            if let Some(labels) = given.get("labels").filter(|value| !value.is_null()).and_then(|value| labels_of(value, &book).ok()) {
                fields.insert("labels".into(), labels.into());
            }
            Ok(fields)
        })
        .await
    }

    async fn check_join_references(&self, item: Option<&str>, body: &Value, was_moving: bool) -> Result<(), Refusal> {
        let writer = self.clone();
        let item = item.map(str::to_owned);
        let body = body.clone();
        let ambiguous = blocking(move || {
            if !was_moving && !writer.joining_queue() { return Ok(false); }
            let numbered = |value: &Value| value.as_str().map(str::to_owned)
                .or_else(|| value.as_u64().map(|number| number.to_string()))
                .is_some_and(|text| matches!(writer.refs.parse(&text), Some(crate::queue::refs::Reference::Number { .. })));
            if item.as_deref().is_some_and(|text| matches!(writer.refs.parse(text), Some(crate::queue::refs::Reference::Number { .. })))
                || ["item", "before", "after", "parent"].iter().any(|key| numbered(&body[key]))
                || numbered(&body["itemRelation"]["item"])
                || store::array(body.get("relate")).iter().any(|link| numbered(&link["item"]))
                || store::array(body.get("unrelate")).iter().any(numbered)
            {
                return Ok(true);
            }
            Ok(false)
        }).await?;
        if ambiguous {
            return Err(Refusal::new(StatusCode::CONFLICT, "This computer's Work Queue is moving to the main. Use an item's ID or try again when it has its new number."));
        }
        Ok(())
    }

    /// Whether a change to `reference` is made on the main: one of the items shown here (in this
    /// computer's copy, waiting for the main, or its own not yet moved there). None: there's no such
    /// item here. True: it's one of this computer's own, which waits for its move to the main.
    async fn goes_to_main(&self, reference: &str) -> Result<Option<bool>, Refusal> {
        let writer = self.clone();
        let reference = reference.to_owned();
        blocking(move || {
            let Some(parsed) = writer.refs.parse(&reference) else {
                return Ok(None);
            };
            let seen = writer.store.items()?;
            let Some(item) = writer.refs.find(&seen, &parsed) else {
                // A different session may still have the provisional ID.
                if pending::known_id(&writer.store, reference.trim())?.is_some() {
                    return Ok(Some(false));
                }
                return Ok(None);
            };
            Ok(Some(!item.on_main && !item.waiting && writer.unmoved()))
        })
        .await
    }

    /// The app's write, made on the main when this computer isn't it and the write is for the
    /// main's items (or makes one). None: made here, as before.
    pub(super) async fn app_to_main(
        &self,
        request: &DispatchRequest,
        item: Option<&str>,
    ) -> Result<Option<Value>, Refusal> {
        let paired = !local_work_queue_app(&request.caller);
        let Some((main, computer)) = self.copies.main_for_writes() else {
            self.copies.settle().await;
            return Ok(None);
        };
        if !main_route(&request.method, &request.path) {
            return Ok(None);
        }
        let mut body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        self.check_join_references(item, &body, false).await?;
        let after_move = match item {
            Some(item) => match self.goes_to_main(item).await? {
                Some(after_move) => after_move,
                None => return Ok(None),
            },
            None => false,
        };
        self.check_join_references(item, &body, after_move).await?;
        if super::notes::changing(&body) && !self.peers.view().advertises(&main, "work-queue.notes.edit") {
            return Err(bad(kuvo_peers::needs_newer_kuvo(
                computer["name"].as_str().unwrap_or("Your main computer"),
                "change a note",
            )));
        }
        if request.path.starts_with("kuvo/work-queue/import") {
            // (The Markdown files named are on this computer: their text goes along.)
            let given = body["files"].clone();
            let texts = blocking(move || Ok(importing::texts(&given))).await?.map_err(bad)?;
            body["texts"] = texts.into();
            if let Some(fields) = body.as_object_mut() {
                fields.remove("files");
            }
        } else if body["files"].as_array().is_some_and(|files| !files.is_empty()) {
            // (Files go along in the request: a path here means nothing on the main.)
            let given = body["files"].clone();
            let name = computer["name"].as_str().unwrap_or_default().to_owned();
            let files = self.files.clone();
            body["files"] = tokio::task::spawn_blocking(move || files.for_peer(&given, &name))
                .await
                .map_err(internal)??;
        }
        let headers: Fields = request
            .headers
            .iter()
            .filter(|(name, _)| HEADERS.contains(&name.as_str()))
            .filter_map(|(name, value)| Some((name.as_str().to_owned(), value.to_str().ok()?.into())))
            .collect();
        // (A paired device's change isn't kept to send later: its grant is checked here, now.)
        let shown = if paired || super::notes::changing(&body) { None } else { self.shown_for_app(request, &body, item).await? };
        let path = if let Some(id) = self.item_id(item).await? {
            let rest = request.path.strip_prefix("kuvo/work-queue/items/").unwrap_or_default();
            let suffix = rest.find(['/', '?']).map_or("", |at| &rest[at..]);
            format!("kuvo/work-queue/items/{id}{suffix}")
        } else { request.path.clone() };
        let act = json!({"method":request.method.as_str(),"path":path,"headers":headers,"body":body});
        let answer = self.to_main(main, computer, Kind::Route, act, shown, None, after_move).await?;
        Ok(Some(answer))
    }

    async fn shown_for_app(
        &self,
        request: &DispatchRequest,
        body: &Value,
        item: Option<&str>,
    ) -> Result<Option<Shown>, Refusal> {
        let path = request.path.split('?').next().unwrap_or_default();
        let by = json!({"user":true});
        if request.method == http::Method::POST && path == "kuvo/work-queue/items" {
            let Ok(nonce) = nonce(&request.headers, body) else {
                return Ok(None);
            };
            let scope = self.setup.queue_setup().map_or_else(String::new, |setup| setup.id);
            let operation = key(json!([scope, nonce]));
            return Ok(Some(Shown {
                item: format!("wqi_{}", &operation[..20]),
                create: true,
                owner: body["owner"].as_str().map(str::to_owned),
                fields: self.shown_fields(body).await?,
                by,
                ..Shown::default()
            }));
        }
        let Some(id) = self.item_id(item).await? else {
            return Ok(None);
        };
        let removed = match request.method {
            http::Method::DELETE => Some(true),
            http::Method::POST if path.ends_with("/restore") => Some(false),
            http::Method::PATCH
                if (body["files"].is_null() || body["files"].as_array().is_some_and(Vec::is_empty))
                    && body.get("itemRelation").is_none() && body.get("removeInlineImages").is_none() => None,
            _ => return Ok(None),
        };
        Ok(Some(Shown { item: id, fields: self.shown_fields(body).await?, removed, by, ..Shown::default() }))
    }

    /// The item a reference names, among those shown here.
    pub(super) async fn item_id(&self, reference: Option<&str>) -> Result<Option<String>, Refusal> {
        let Some(reference) = reference.map(str::to_owned) else {
            return Ok(None);
        };
        let writer = self.clone();
        blocking(move || {
            let seen = writer.store.items()?;
            if let Some(item) = writer.refs.parse(&reference).and_then(|parsed| writer.refs.find(&seen, &parsed)) {
                return Ok(Some(item.id.clone()));
            }
            pending::known_id(&writer.store, reference.trim())
        })
        .await
    }

    /// An agent's tool call, made on the main when this computer isn't it and the call adds items
    /// or changes one of the main's. None: made here, as before.
    pub(super) async fn tool_to_main(
        &self,
        name: &str,
        args: &Value,
        caller: &ActiveTool,
        operation: Option<&str>,
    ) -> Result<Option<Value>, Refusal> {
        let Some((main, computer)) = self.copies.main_for_writes() else {
            // (Only a write waits for a main that's catching up: a read is answered at once.)
            if matches!(name, "queue_add" | "queue_import" | "queue_update" | "queue_remove" | "queue_hand") {
                self.copies.settle().await;
            }
            return Ok(None);
        };
        if matches!(name, "queue_add" | "queue_update" | "queue_remove" | "queue_hand") {
            self.check_join_references(None, args, false).await?;
        }
        let (item, after_move) = match name {
            "queue_add" | "queue_import" => (None, false),
            "queue_update" | "queue_remove" | "queue_hand" => {
                let reference = self.tool_item_reference(&args["item"])?;
                match self.goes_to_main(&reference).await? {
                    Some(after_move) => (Some(reference), after_move),
                    None => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        // An older main would ignore the condition and overwrite newer statuses.
        if args.get("_kuvoLifecycle").is_some()
            && !self.peers.view().advertises(&main, "work-queue.lifecycle")
        {
            return Ok(Some(tools::said("The main computer does not support automatic Work Queue updates.")));
        }
        if super::notes::changing(args) && !self.peers.view().advertises(&main, "work-queue.notes.edit") {
            return Err(bad(kuvo_peers::needs_newer_kuvo(
                computer["name"].as_str().unwrap_or("Your main computer"),
                "change a note",
            )));
        }
        let mut args = args.clone();
        if let Some(id) = self.item_id(item.as_deref()).await? {
            args["item"] = id.into();
        }
        if let Some(given) = args.get("files").cloned().filter(|given| !given.is_null()) {
            // (The agent's files go along: its folder is on this computer.)
            let writer = self.clone();
            let directory = caller.directory.clone();
            let root = caller.root.clone();
            let there = computer["name"].as_str().unwrap_or_default().to_owned();
            args["files"] = tokio::task::spawn_blocking(move || {
                writer
                    .files
                    .stage_agent(&writer.store, Some(&given), directory.as_deref(), Some(&root))?
                    .for_computer(&there)
            })
            .await
            .map_err(internal)??;
        }
        let owner = self.tool_owner(caller, false)?;
        let who = tools::actor(caller);
        let agent = json!({"session":caller.root,"name":caller.name,"owner":owner,"seat":caller.seat,"group":caller.group});
        let shown = match name {
            "queue_add" if args.get("issue").is_none() => {
                let id = waiting::new_id(kuvo_store::now_ms()).map_err(internal)?;
                // Changes can name this provisional ID until the main assigns one.
                Some(Shown {
                    item: format!("wqi_{}", &key(json!(["waiting", id]))[..20]),
                    create: true,
                    fixed: true,
                    owner: Some(owner.clone()),
                    fields: self.shown_fields(&args).await?,
                    by: who,
                    ..Shown::default()
                })
            }
            "queue_update" if !super::notes::changing(&args) => match self.item_id(item.as_deref()).await? {
                Some(id) => {
                    // A delayed automatic change is conditional on what the
                    // authority keeps then; don't hide a newer protected status
                    // behind an optimistic local overlay while the main is away.
                    let permitted = args.get("_kuvoLifecycle").is_none();
                    Some(Shown {
                        item: id,
                        // Keep the conditional write, without guessing its result.
                        fields: if permitted { self.shown_fields(&args).await? } else { Fields::new() },
                        note: if permitted { args["note"].as_str().filter(|note| !note.trim().is_empty()).map(str::to_owned) } else { None },
                        by: who,
                        ..Shown::default()
                    })
                },
                None => None,
            },
            "queue_remove" => self.item_id(item.as_deref()).await?.map(|id| Shown {
                item: id,
                removed: Some(args["undo"] != true),
                by: who,
                ..Shown::default()
            }),
            _ => None,
        };
        let act = json!({"name":name,"args":args,"agent":agent,"operation":operation});
        self.to_main(main, computer, Kind::Tool, act, shown, Some(caller.root.clone()), after_move)
            .await
            .map(Some)
    }

    /// A session a tool started, linked on the main to the main's item it's for. False: linked
    /// here, as before. (Not kept while the main is away: the session links itself as it works.)
    pub(super) async fn link_on_main(&self, item: Option<&Value>, task: &str, starter: &Value, session: &str) -> bool {
        let Some((main, computer)) = self.copies.main_for_writes() else {
            return false;
        };
        let reference = match item.filter(|item| !item.is_null()) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            Some(_) => return false,
            None => match self.refs.mentions.find_in_task(task).first() {
                Some(mention) => mention.number.to_string(),
                None => return false,
            },
        };
        // (One of this computer's own, not yet on the main, links itself as the session works.)
        if self.goes_to_main(&reference).await.ok().flatten() != Some(false) {
            return false;
        }
        let Ok(id) = waiting::new_id(kuvo_store::now_ms()) else {
            return false;
        };
        let body = json!({"item":reference,"task":task,"starter":starter,"session":session});
        if self.forward.main_call(main, computer, "link", body, act_id(&id)).await.is_err() {
            eprintln!("Work Queue: a started session couldn't be linked on the main computer.");
        }
        true
    }

    /// Sends a write to the main; while it's away (or catching up), keeps it to send later and
    /// answers with what it shows now.
    async fn to_main(
        &self,
        main: ComputerKey,
        computer: Value,
        kind: Kind,
        act: Value,
        shown: Option<Shown>,
        session: Option<String>,
        after_move: bool,
    ) -> Result<Value, Refusal> {
        // One admission order for app and tool calls. A later call can't see
        // an empty outbox while its predecessor is deciding whether to stage.
        let mut last = self.main_write_order.clone().lock_owned().await;
        let store = self.store.clone();
        let (tail, act, refused) = blocking(move || {
            // If the create left the queue during admission, its outcome is
            // already durable. Otherwise this call must stage behind it.
            let tail = waiting::entries(&store)?.last().map(|entry| entry.at);
            let mut act = act;
            let refused = pending::resolve(&store, &mut act)?;
            Ok((tail, act, refused))
        }).await?;
        if let Some(title) = refused {
            return Err(bad(format!("The main computer couldn't add \"{title}\". Add the item again before changing it.")));
        }
        // The outbox and the main's receipt cutoff both order by this stamp.
        // Keep it increasing even across equal clock ticks and queued restarts.
        let now = kuvo_store::now_ms().max((*last).max(tail.unwrap_or_default()).saturating_add(1));
        *last = now;
        let id = waiting::new_id(now).map_err(internal)?;
        let behind = tail.is_some() || after_move;
        let name = computer["name"].as_str().unwrap_or_default().to_owned();
        if after_move && shown.is_none() {
            // (The main doesn't have it yet, and this can't wait for it to.)
            return Err(Refusal::json(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"message":format!("It's on its way to {name} with this computer's other items: try again in a moment, once it's there."),"computer":computer}),
            ));
        }
        // Paired calls and changes that require a live reply cannot be
        // staged. Return to the caller before sending anything out of order.
        if behind && shown.is_none() {
            return Err(Refusal::json(StatusCode::SERVICE_UNAVAILABLE, json!({
                "message":format!("Earlier Work Queue changes are waiting for {name}. Try again once they’re saved."),
                "computer":computer,
            })));
        }
        let mut main_answered = false;
        if !behind {
            match self.forward.main_call(main, computer.clone(), kind.item(), act.clone(), act_id(&id)).await {
                Ok(reply) if reply.status == 503 => main_answered = true,
                Ok(reply) => return answer(reply, &kind),
                Err(error) => {
                    let reply = error.reply();
                    if reply.status != StatusCode::SERVICE_UNAVAILABLE {
                        return Err(Refusal::json(reply.status, refusal_value(reply).await));
                    }
                }
            }
        }
        let Some(mut shown) = shown else {
            let message = if main_answered {
                format!("{name} isn't ready to take Work Queue writes yet. Try again in a moment.")
            } else {
                format!("{name} keeps the Work Queue and didn't answer, so this may not have been done. Try again in a moment.")
            };
            return Err(Refusal::json(StatusCode::SERVICE_UNAVAILABLE, json!({"message":message,"computer":computer})));
        };
        // Tool calls with an explicit operation already carry it in the act.
        // App creates use their deterministic item ID and creation receipt.
        if let Some(here) = self.peers.view().roster.here {
            let sender = kuvo_wire::keys::encode(&here);
            match kind {
                Kind::Tool if !act["operation"].is_string() => {
                    shown.operation = Some(key(json!(["forwarded-tool", sender, act_id(&id)])));
                }
                Kind::Route if !shown.create => shown.sender = Some(sender),
                _ => {}
            }
        }
        let mut act = act;
        if shown.fixed {
            act["returnItem"] = true.into();
        }
        if !self.forward.main_write_fits_mail(kind.item(), &act, &act_id(&id), now) {
            return Err(Refusal::json(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({"message":format!("That change is too big to send to {name}."),"computer":computer}),
            ));
        }
        let entry = Waiting { id, at: now, act, session, main: name.clone(), shown };
        let waits = if after_move {
            format!("This item is on its way to {name} with this computer's other items, so this waits and is made there once it arrives.")
        } else if behind {
            format!("This waits behind earlier Work Queue changes and is sent to {name} in order.")
        } else {
            let view = self.peers.view();
            if !main_answered && !view.relay_connected {
                format!("This computer isn't connected to {name} now, so this waits and is made once they're connected again.")
            } else if !main_answered && view.standing(main, self.peers.now()).updating() == Some(true) {
                format!("{name} is updating, so this waits and is made once it's ready.")
            } else if !main_answered && view.away(&main) {
                format!("{name} keeps the Work Queue and is away now, so this waits for it and is made once it's back.")
            } else {
                format!("{name} isn't ready to take Work Queue writes yet (it may be restarting or busy), so this waits and is made once it's ready.")
            }
        };
        let (store, kept) = (self.store.clone(), entry.clone());
        blocking(move || {
            // Cancellation must not release the next caller during the write.
            let _order = last;
            waiting::stage(&store, &kept)
        }).await?;
        self.waiting_changed.notify_one();
        // GroupChat delivery is an outbox job. Its caller needs a confirmed
        // write, while ordinary tools return the waiting explanation.
        if matches!(kind, Kind::Tool) && entry.act["operation"].as_str()
            .is_some_and(|id| id.starts_with("group_chat-note-"))
        {
            return self.group_chat_acknowledgement(entry.id).await;
        }
        match kind {
            Kind::Tool => {
                let what = if entry.shown.create {
                    format!("Added \"{}\". ", entry.shown.fields.get("title").and_then(Value::as_str).unwrap_or_default())
                } else {
                    String::new()
                };
                let number = if entry.shown.create { " It gets its number then." } else { "" };
                Ok(tools::said(format!("{what}{waits}{number}")))
            }
            Kind::Route => {
                let writer = self.clone();
                let item = entry.shown.item.clone();
                blocking(move || {
                    let seen = writer.store.items()?;
                    let assignees = Assignees::read(&writer.store);
                    Ok(seen.iter().find(|row| row.id == item).map(|row| view::mutation(row, &assignees)).unwrap_or(Value::Null))
                })
                .await
            }
        }
    }

    /// On the main: a write another computer sent, made as this computer's app's or agent's own.
    pub(super) async fn from_member(&self, act: Act, sender: &str) -> Reply {
        let here = self.peers.view().roster.name.clone();
        if !matches!(self.copies.role(), Role::Main { .. }) {
            return Reply { status: 503, value: json!({"message":format!("{here} isn't the main computer now.")}) };
        }
        self.copies.settle().await;
        if let Some(refusal) = self.copies.refusal() {
            return Reply { status: 503, value: json!({"message":refusal}) };
        }
        // (It may have handed over meanwhile.)
        if !matches!(self.copies.role(), Role::Main { .. }) {
            return Reply { status: 503, value: json!({"message":format!("{here} isn't the main computer now.")}) };
        }
        let operation = key(json!(["forwarded-tool", sender, act.id]));
        let mut body = act.body.unwrap_or_default();
        if body["args"].get("_kuvoTurnComputer").is_some() {
            let correct = body["agent"]["session"].as_str()
                .is_some_and(|session| self.turn_from_owner(session, &json!(sender)));
            if correct {
                body["args"]["_kuvoTurnComputer"] = sender.into();
            } else if body["args"]["_kuvoLifecycle"].is_string() {
                return Reply { status: 200, value: tools::said("The session is no longer on that computer.") };
            } else if let Some(args) = body["args"].as_object_mut() {
                // The ordinary tool is still a write on the agent's behalf;
                // only its automatic turn receipt requires the current owner.
                args.remove("_kuvoTurnComputer");
                args.remove("_kuvoTurn");
            }
        }
        // (Its conversations are on the computer that sent it: their links say so.)
        for session in [body["agent"]["session"].as_str(), body["session"].as_str()].into_iter().flatten() {
            self.session_computers.lock().unwrap_or_else(|error| error.into_inner()).insert(session.to_owned(), sender.to_owned());
        }
        match act.item.as_str() {
            "route" => self.member_route(body, RouteWrite::new(sender, &act.id)).await,
            "tool" => self.member_tool(body, operation).await,
            "link" => {
                let (Some(session), true) = (body["session"].as_str().filter(|id| store::session_id(id)), body["task"].is_string()) else {
                    return Reply { status: 400, value: json!({"message":"That isn't a Work Queue write."}) };
                };
                let item = Some(&body["item"]).filter(|item| !item.is_null());
                StartLink::new(self.clone()).link(item, body["task"].as_str().unwrap_or_default(), body["starter"].clone(), session).await;
                self.copies.confirm().await;
                Reply { status: 200, value: json!({}) }
            }
            _ => Reply { status: 400, value: json!({"message":"That isn't a Work Queue write."}) },
        }
    }

    async fn member_route(&self, body: Value, write: RouteWrite) -> Reply {
        use http_body_util::BodyExt;
        let refused = |message: &str| Reply { status: 400, value: json!({"message":message}) };
        let Some(method) = body["method"].as_str().and_then(|method| http::Method::from_bytes(method.as_bytes()).ok()) else {
            return refused("That isn't a Work Queue write.");
        };
        let path = body["path"].as_str().unwrap_or_default().to_owned();
        if !main_route(&method, &path) {
            return refused("That isn't a Work Queue write.");
        }
        if !carried(&body["body"]["files"]) {
            return refused("Files from another computer come in the request itself.");
        }
        let Some(dispatcher) = self.archives.get().and_then(|(_, dispatch)| dispatch.upgrade()) else {
            return Reply { status: 503, value: json!({"message":"The Work Queue isn't ready yet. Try again in a moment."}) };
        };
        let mut headers = HeaderMap::new();
        for (name, value) in body["headers"].as_object().into_iter().flatten() {
            if let (Ok(name), Some(Ok(value))) = (
                http::HeaderName::from_bytes(name.as_bytes()),
                value.as_str().map(http::HeaderValue::from_str),
            ) && HEADERS.contains(&name.as_str())
            {
                headers.insert(name, value);
            }
        }
        let request = DispatchRequest {
            method,
            path,
            headers,
            body: serde_json::to_vec(&body["body"]).unwrap_or_default().into(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: true }),
        };
        let mut extensions = http::Extensions::new();
        extensions.insert(write);
        let reply = dispatcher.dispatch_scoped(request, Default::default(), extensions).await;
        let status = reply.status.as_u16();
        let value = match reply.body.collect().await {
            Ok(bytes) => serde_json::from_slice(&bytes.to_bytes()).unwrap_or(json!({})),
            Err(_) => json!({}),
        };
        Reply { status, value }
    }

    async fn member_tool(&self, body: Value, fallback_operation: String) -> Reply {
        let agent = &body["agent"];
        let (Some(name), Some(session)) = (
            body["name"].as_str().filter(|name| matches!(*name, "queue_add" | "queue_import" | "queue_update" | "queue_remove" | "queue_hand")),
            agent["session"].as_str().filter(|id| store::session_id(id)),
        ) else {
            return Reply { status: 400, value: json!({"message":"That isn't a Work Queue write."}) };
        };
        let caller = ActiveTool {
            call: None,
            root: session.to_owned(),
            session: session.to_owned(),
            name: agent["name"].as_str().map(str::to_owned),
            seat: agent["seat"] == true,
            group: agent["group"].as_str().map(str::to_owned),
            directory: None,
        };
        let operation = body["operation"].as_str().map(str::to_owned).or(Some(fallback_operation));
        let args = body["args"].clone();
        if !carried(&args["files"]) {
            return Reply { status: 200, value: tools::refused("Files from another computer come with the call itself.") };
        }
        // (Only writes come here: the Work Queue preference shapes what the reads say, and a read is
        // answered on the computer that asked.)
        let mut value = match self.run_tool(name, args, caller, operation.clone(), &self.engine, false).await {
            Ok(answer) => answer,
            Err(error) => {
                let reply = error.reply();
                let status = reply.status;
                let value = refusal_value(reply).await;
                if status == StatusCode::SERVICE_UNAVAILABLE {
                    return Reply { status: 503, value };
                }
                tools::refused(value["message"].as_str().unwrap_or("The Work Queue couldn't do that."))
            }
        };
        // Adding the item and setting its links are separate writes. Even
        // when a link failed, return the saved item's ID to a waiting sender.
        if name == "queue_add" && body["returnItem"] == true && let Some(operation) = operation {
            let store = self.store.clone();
            let receipt = tokio::task::spawn_blocking(move || {
                let items = store.committed_items().map_err(storage_refusal)?;
                tools::kept(&store, &items, &operation)
            }).await;
            match receipt {
                Ok(Ok(Some((_, id)))) => value["createdItem"] = id.into(),
                Ok(Ok(None)) if value["isError"] == true => {}
                _ => return Reply { status: 503, value: json!({"message":"The Work Queue couldn't confirm the new item yet."}) },
            }
        }
        self.copies.confirm().await;
        Reply { status: 200, value }
    }

    /// Sends what waited for the main, in order, once it's back. A refused one is told to the
    /// conversation that made it, and in the bell.
    pub(super) async fn send_waiting(&self) -> Result<(), Error> {
        // Sent to the main; or, where this computer has become the main (or keeps the queue alone),
        // made here, as the main makes another computer's.
        let target = match self.copies.role() {
            Role::Main { .. } if self.copies.refusal().is_none() => None,
            Role::Main { .. } => return Ok(()),
            Role::Alone => None,
            Role::Member { .. } => {
                let Some((main, computer)) = self.copies.main_for_writes() else {
                    return Ok(());
                };
                let view = self.peers.view();
                if !view.relay_connected || view.away(&main) || view.lacks(&main, copies::FEATURE) {
                    return Ok(());
                }
                Some((main, computer))
            }
        };
        // Take a stable prefix. New arrivals can stage behind it while we
        // wait for answers. Only one send_waiting task drains the outbox.
        let order = self.main_write_order.lock().await;
        let (writer, sending) = (self.clone(), target.is_some());
        let (entries, own) = tokio::task::spawn_blocking(move || {
            let own = if sending {
                let rows = crate::queue::copies::files::own_rows(&writer.store)?;
                if writer.moved() {
                    Own::default()
                } else {
                    rows.iter().fold(Own::default(), |mut own, row| {
                        own.ids.extend(row.id().map(str::to_owned));
                        own.numbers.extend(row.item["number"].as_u64());
                        own
                    })
                }
            } else {
                Own::default()
            };
            Ok::<_, Error>((waiting::entries(&writer.store)?, own))
        })
        .await
        .map_err(io::Error::other)??;
        drop(order);
        for entry in entries {
            if own.named(&entry.shown.item, &entry.act) {
                break;
            }
            // Resolve at the head, even when the create and edit were in the
            // same snapshot. The original bytes stay available for recovery.
            let store = self.store.clone();
            let (entry, refused) = tokio::task::spawn_blocking(move || {
                let mut entry = entry;
                let refused = pending::resolve(&store, &mut entry.act)?;
                Ok::<_, Error>((entry, refused))
            }).await.map_err(io::Error::other)??;
            if let Some(title) = refused {
                self.refuse_waiting(&entry, Failure::MissingItem(&title)).await?;
                continue;
            }
            let kind = if entry.act.get("name").is_some() { Kind::Tool } else { Kind::Route };
            let reply = match &target {
                Some((main, computer)) => {
                    if entry.act["args"].get("_kuvoLifecycle").is_some()
                        && !self.peers.view().advertises(main, "work-queue.lifecycle")
                    {
                        let (store, id) = (self.store.clone(), entry.id.clone());
                        tokio::task::spawn_blocking(move || waiting::remove(&store, &id)).await.map_err(io::Error::other)??;
                        continue;
                    }
                    match self.forward.main_call(*main, computer.clone(), kind.item(), entry.act.clone(), act_id(&entry.id)).await {
                        Ok(reply) => reply,
                        // (An entry too big for peer mail can never be sent: refuse it like any
                        // other permanent refusal, keeping the copy and telling its conversation.)
                        Err(error) if error.status() == StatusCode::PAYLOAD_TOO_LARGE => {
                            let value = refusal_value(error.reply()).await;
                            let message = value["message"].as_str().unwrap_or("That change is too big to send.").to_owned();
                            self.refuse_waiting(&entry, Failure::Rejected(&message)).await?;
                            continue;
                        }
                        // (Not the main's answer: it's tried again.)
                        Err(_) => return Ok(()),
                    }
                }
                None => match kind {
                    Kind::Route => {
                        let here = self.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key)).unwrap_or_default();
                        let write = RouteWrite::new(entry.shown.sender.as_deref().unwrap_or(&here), &act_id(&entry.id));
                        self.member_route(entry.act.clone(), write).await
                    }
                    Kind::Tool => {
                        let here = self.peers.view().roster.here.map(|key| kuvo_wire::keys::encode(&key));
                        let operation = entry.shown.operation.clone()
                            .unwrap_or_else(|| key(json!(["forwarded-tool", here, act_id(&entry.id)])));
                        let reply = self.member_tool(entry.act.clone(), operation).await;
                        self.copies.confirm().await;
                        reply
                    }
                },
            };
            // Made, refused for good, or (the main busy or not sure) tried again.
            let refusal = match reply.status {
                200..=299 if reply.value["isError"] != true => None,
                200..=299 => Some(reply.value["text"].as_str().unwrap_or_default().to_owned()),
                408 | 429 => return Ok(()),
                400..=499 => Some(reply.value["message"].as_str().or(reply.value["text"].as_str()).unwrap_or_default().to_owned()),
                _ => return Ok(()),
            };
            let created = entry.shown.fixed && self.remember_created(&entry, &reply.value).await?;
            if let Some(message) = refusal {
                // Keep both the original text and a notice before releasing
                // the next write. On a storage failure the entry stays queued.
                let failure = if created { Failure::Partial(&message) } else { Failure::Rejected(&message) };
                self.refuse_waiting(&entry, failure).await?;
                continue;
            }
            if entry.shown.fixed && !created {
                // An older main's answer can beat the copy containing its
                // receipt. Keep the same operation at the head until then.
                return Ok(());
            }
            let (store, id) = (self.store.clone(), entry.id);
            tokio::task::spawn_blocking(move || waiting::remove(&store, &id)).await.map_err(io::Error::other)??;
        }
        Ok(())
    }

    async fn remember_created(&self, entry: &Waiting, reply: &Value) -> Result<bool, Error> {
        let created = reply["createdItem"].as_str().filter(|id| store::item_id(id)).map(str::to_owned);
        let store = self.store.clone();
        let id = entry.shown.item.clone();
        let operation = entry.act["operation"].as_str().or(entry.shown.operation.as_deref())
            .map(str::to_owned).unwrap_or_else(|| key(json!(["forwarded-tool", self.here_computer(), act_id(&entry.id)])));
        tokio::task::spawn_blocking(move || {
            if let Some(item) = created {
                pending::record(&store, &id, Outcome::Created(item))?;
                return Ok(true);
            }
            // Older mains and previously cached replies omit createdItem.
            let copy = store.copy_items()?;
            let own = store.committed_items()?;
            let Some(item) = copy.iter().chain(own.iter()).find(|row| {
                row.saved.get("toolReplies").is_some_and(|replies| replies.get(&operation).is_some())
            }) else { return Ok(false) };
            pending::record(&store, &id, Outcome::Created(item.id.clone()))?;
            Ok(true)
        }).await.map_err(io::Error::other)?
    }

    async fn refuse_waiting(&self, entry: &Waiting, failure: Failure<'_>) -> Result<(), Error> {
        let (store, id) = (self.store.clone(), entry.id.clone());
        tokio::task::spawn_blocking(move || waiting::keep_refused(&store, &id)).await.map_err(io::Error::other)??;
        self.tell_refused(entry, failure).await?;
        if entry.shown.fixed && !matches!(failure, Failure::Partial(_)) {
            let store = self.store.clone();
            let id = entry.shown.item.clone();
            let title = entry.shown.fields.get("title").and_then(Value::as_str).unwrap_or("Untitled item").to_owned();
            tokio::task::spawn_blocking(move || pending::record(&store, &id, Outcome::Refused(title)))
                .await.map_err(io::Error::other)??;
        }
        let (store, id) = (self.store.clone(), entry.id.clone());
        tokio::task::spawn_blocking(move || waiting::remove(&store, &id)).await.map_err(io::Error::other)??;
        Ok(())
    }

    async fn tell_refused(&self, entry: &Waiting, failure: Failure<'_>) -> Result<(), Error> {
        let title = entry.shown.fields.get("title").and_then(Value::as_str);
        let what = match (entry.shown.create, title) {
            (true, Some(title)) => format!("\"{title}\", added while it was away"),
            _ => "a Work Queue change made while it was away".to_owned(),
        };
        let recovery = self.store.root.join("refused").join(format!("{}.json", entry.id));
        let reason = match failure {
            Failure::Rejected(message) => format!("{} didn't take {what}: {message}", entry.main),
            Failure::MissingItem(title) => lost_change(entry, title),
            Failure::Partial(message) => format!("{} added \"{}\" but couldn't save every change. {message}",
                entry.main, title.unwrap_or("Untitled item")),
        };
        let line = format!("{reason} The original change is kept at {}.", recovery.display());
        let home = self.store.root.parent().and_then(Path::parent).expect("Work Queue under home");
        let mut data = serde_json::Map::new();
        data.insert("recovery".into(), recovery.display().to_string().into());
        if let Some(session) = &entry.session {
            data.insert("session".into(), session.clone().into());
        } else if matches!(failure, Failure::Rejected(_)) && !entry.shown.create && !entry.shown.item.is_empty() {
            data.insert("open".into(), format!("item:{}", entry.shown.item).into());
        }
        if !crate::notices::Notices::new(home).tell(crate::notices::Notice {
            title: match failure {
                Failure::MissingItem(_) => "Work Queue item couldn’t be added".into(),
                Failure::Partial(_) => "Work Queue item added with changes missing".into(),
                Failure::Rejected(_) => format!("{} didn't take a Work Queue change", entry.main),
            },
            body: Some(line.clone()),
            category: "work-queue".into(),
            thread: entry.session.clone(),
            data,
            ..Default::default()
        }) {
            return Err(io::Error::other("Could not save the Work Queue refusal notice").into());
        }
        let Some(session) = entry.session.as_deref() else {
            return Ok(());
        };
        let Some(engine) = self.engine.agents_wake_engine() else {
            return Ok(());
        };
        let Ok(id) = engine.message_id() else {
            return Ok(());
        };
        let note = json!({"kuvo":{"note":{"from":"Work Queue","line":line}}});
        let _ = engine
            .tell(session, kuvo_engine::BoxMessage {
                id,
                text: format!("[Kuvo Code] {line}"),
                metadata: Some(note),
                from: "Work Queue",
                words: &line,
                steer: false,
            })
            .await;
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Failure<'a> {
    Partial(&'a str),
    Rejected(&'a str),
    MissingItem(&'a str),
}

/// Name the missing item and what the caller wanted to do. The full text
/// (including notes and attachments) stays in the private recovery copy.
fn lost_change(entry: &Waiting, title: &str) -> String {
    let args = if entry.act.get("name").is_some() { &entry.act["args"] } else { &entry.act["body"] };
    let mut changes = Vec::new();
    if entry.shown.create {
        let child = args["title"].as_str().unwrap_or("a linked item");
        changes.push(format!("add \"{child}\""));
    } else if let Some(removed) = entry.shown.removed {
        changes.push(if removed { "remove the item" } else { "restore the item" }.to_owned());
    }
    if let Some(status) = entry.shown.fields.get("status").and_then(Value::as_str) {
        changes.push(format!("move it to {}", tools::status_name(status)));
    }
    if let Some(working) = args["working"].as_bool() {
        changes.push(if working { "mark this session as working" } else { "stop working on it" }.to_owned());
    }
    if args["note"].is_string() || args["comment"]["text"].is_string() {
        changes.push("add the note".into());
    }
    if changes.is_empty() {
        let field = [
            ("title", "the title"), ("body", "the description"), ("priority", "the priority"),
            ("labels", "the labels"), ("due", "the due date"), ("assignee", "the assignee"),
            ("files", "the attachments"), ("progress", "the progress"), ("progress_note", "the progress note"),
            ("parent", "the parent item"), ("before", "the order"), ("after", "the order"),
            ("sessions", "the linked sessions"), ("unlink", "the linked sessions"),
        ].into_iter().find_map(|(key, label)| args.get(key).map(|_| label)).unwrap_or("the links");
        changes.push(format!("change {field}"));
    }
    let title = plain_name(title);
    let mut short = limit(&title, 32);
    if short != title {
        short.push('…');
    }
    format!("Couldn't {} because \"{short}\" wasn't added. Add the item again and retry the change.",
        changes.join(" and "))
}

/// This computer's own items, before they're on the main: what a waiting change names of them.
#[derive(Default)]
struct Own {
    ids: HashSet<String>,
    numbers: HashSet<u64>,
}

impl Own {
    /// Whether a change is to one of them or names one: as its item, its parent, a relation or a
    /// place in a status.
    fn named(&self, item: &str, act: &Value) -> bool {
        if self.ids.is_empty() {
            return false;
        }
        const REFERENCES: [&str; 10] = ["item", "items", "parent", "under", "relate", "unrelate", "itemRelation", "relations", "before", "after"];
        fn names(own: &Own, value: &Value, reference: bool) -> bool {
            match value {
                Value::String(text) => {
                    reference && (own.ids.contains(text) || text.trim_start_matches('#').parse().is_ok_and(|number| own.numbers.contains(&number)))
                }
                Value::Number(number) => reference && number.as_u64().is_some_and(|number| own.numbers.contains(&number)),
                Value::Array(values) => values.iter().any(|value| names(own, value, reference)),
                Value::Object(fields) => fields
                    .iter()
                    .any(|(key, value)| names(own, value, reference || REFERENCES.contains(&key.as_str()))),
                _ => false,
            }
        }
        self.ids.contains(item) || names(self, act, false)
    }
}

/// The main's answer, as the app or the tool gets it.
fn answer(reply: Reply, kind: &Kind) -> Result<Value, Refusal> {
    if (200..300).contains(&reply.status) {
        return Ok(reply.value);
    }
    if matches!(kind, Kind::Tool) {
        let message = reply.value["message"].as_str().unwrap_or("The main computer couldn't do that.");
        return Ok(tools::refused(message));
    }
    Err(Refusal::json(
        StatusCode::from_u16(reply.status).unwrap_or(StatusCode::BAD_GATEWAY),
        reply.value,
    ))
}

async fn refusal_value(reply: kuvo_server::Reply) -> Value {
    use http_body_util::BodyExt;
    match reply.body.collect().await {
        Ok(bytes) => serde_json::from_slice(&bytes.to_bytes()).unwrap_or_else(|_| json!({})),
        Err(_) => json!({}),
    }
}

impl Writer {
    async fn group_chat_acknowledgement(&self, id: String) -> Result<Value, Refusal> {
        let mut writes = store::writes();
        loop {
            let (store, id) = (self.store.clone(), id.clone());
            let saved = blocking(move || {
                if waiting::entries(&store)?.iter().any(|e| e.id == id) {
                    return Ok(None);
                }
                Ok(Some(!store.root.join("refused").join(format!("{id}.json")).try_exists()?))
            }).await?;
            match saved {
                Some(true) => return Ok(tools::said("Group chat result saved.")),
                Some(false) => return Err(bad("The main computer refused the group chat note. Check the Work Queue notice.")),
                None => writes.changed().await.map_err(internal)?,
            }
        }
    }
}

impl StartLink {
    /// Use only the stable item resolved at open and the immutable result.
    /// A restart rejoins an existing offline write. A replay after the main
    /// committed the note finds the same tool receipt under the writer lock.
    pub async fn group_chat_note(&self, group_chat: &crate::group_chats::GroupChat) -> crate::group_chats::Reply<()> {
        use crate::group_chats::{GroupChatError, result};
        // The resident mounts group chat routes before the cold queue read finishes.
        self.0.store.wait_ready().await.map_err(|_| GroupChatError::Unavailable("The Work Queue isn’t ready yet.".into()))?;
        let link = group_chat.item.as_ref().ok_or(GroupChatError::Missing)?;
        let result = group_chat.result.as_ref().ok_or(GroupChatError::Missing)?;
        let leader = group_chat.member(&group_chat.leader_id()).ok_or(GroupChatError::Missing)?;
        let session = leader.admission.conversation.clone().ok_or(GroupChatError::Missing)?;
        let operation = format!("group_chat-note-{}", key(json!([group_chat.group_chat, result.id])));
        let writer = &self.0;
        let _flight = writer.tool_operations.enter(&operation)
            .map_err(|_| GroupChatError::Unavailable("The result is already being saved.".into()))?;
        let caller = ActiveTool {
            call: None, root: session.clone(), session, name: Some(leader.name.clone()),
            group: None, seat: false, directory: None,
        };
        let args = json!({"item":link.id, "note":result::note(group_chat)?});
        let (store, op) = (writer.store.clone(), operation.clone());
        let queued = blocking(move || Ok(waiting::entries(&store)?.into_iter()
            .find(|e| e.act["operation"] == op).map(|e| e.id))).await;
        let answer = match queued {
            Ok(Some(id)) => writer.group_chat_acknowledgement(id).await,
            Ok(None) => writer.run_tool("queue_update", args, caller, Some(operation), &writer.engine, false).await,
            Err(error) => Err(error),
        };
        match answer {
            Ok(value) if value["isError"] == true => Err(GroupChatError::Refused(value["text"].as_str()
                .unwrap_or("The Work Queue refused the group chat note.").to_owned())),
            Ok(_) => Ok(()),
            Err(error) => {
                let transient = error.status().is_server_error();
                let reply = refusal_value(error.reply()).await;
                let reason = reply["message"].as_str().unwrap_or("The group chat note couldn’t be saved.").to_owned();
                Err(if transient { GroupChatError::Unavailable(reason) } else { GroupChatError::Refused(reason) })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_work_queue_writes_are_made_on_the_main() {
        assert!(main_route(&http::Method::POST, "kuvo/work-queue/items"));
        assert!(main_route(&http::Method::PATCH, "kuvo/work-queue/items/wqi_x"));
        assert!(main_route(&http::Method::POST, "kuvo/work-queue/items/%2312/restore"));
        assert!(main_route(&http::Method::POST, "kuvo/work-queue/import"));
        assert!(!main_route(&http::Method::GET, "kuvo/work-queue/items/wqi_x"));
        assert!(!main_route(&http::Method::POST, "kuvo/settings"));
        assert!(!main_route(&http::Method::POST, "kuvo/work-queue/labels"));
    }

    #[test]
    fn a_waiting_change_that_names_an_item_not_yet_on_the_main_waits_for_it() {
        let own = Own { ids: HashSet::from(["wqi_own".to_owned()]), numbers: HashSet::from([7]) };
        assert!(own.named("wqi_own", &json!({})));
        assert!(own.named("wqi_main", &json!({"name":"queue_update","args":{"item":"#3","parent":"#7"}})));
        assert!(own.named("", &json!({"method":"PATCH","body":{"itemRelation":{"item":"wqi_own","kind":"blocks"}}})));
        assert!(own.named("", &json!({"name":"queue_add","args":{"title":"Under it","parent":7}})));
        // (Its words and other fields aren't references: one that only says #7 goes.)
        assert!(!own.named("wqi_main", &json!({"name":"queue_update","args":{"item":"#3","note":"Like #7","progress":7}})));
        assert!(!Own::default().named("wqi_own", &json!({"args":{"parent":"#7"}})));
    }
}

#[cfg(test)]
mod group_chat_tests {
    use super::*;
    use kuvo_peers::{
        devices::Devices, session::ComputerKind, setup_lists::{ResidentPeers, system_clock},
    };

    // A real standalone queue. Replay after losing the acknowledgement
    // must leave one ordinary note, without linking or starting any work.
    #[tokio::test]
    async fn group_chat_note_replay_preserves_the_item() {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path();
        let setup = kuvo_setup::SetupRuntime::prepare(home, "Test".into(), false, None)
            .await.unwrap().start_resident(None).unwrap();
        let bootstrap = Devices::load(home, "Test".into(), ComputerKind::Machine).await.unwrap();
        let peers = ResidentPeers::start(home, bootstrap.roster, None, None, Arc::new(system_clock)).await.unwrap();
        let accepted = setup.handle();
        let owners = ownership::Handle::new(peers.reader(), None, bootstrap.devices, move || accepted.ownership_state());
        let memory = kuvo_peers::memory_read::Handle::new(peers.reader(), None, || None);
        let mut registry = Registry::new();
        let engine = Engine::new(home.to_owned(), Default::default()).unwrap();
        let sessions = engine.register(&mut registry);
        let queue = crate::queue::register(&mut registry, home, sessions, engine, setup.handle(),
            crate::queue::Network { peers: peers.reader(), relay: None, owners, memory }).await.unwrap();
        queue.load(Default::default()).await.unwrap();
        let link = queue.start_link();
        let writer = &link.0;
        let caller = ActiveTool {
            call: None, root: "ses_owner".into(), session: "ses_owner".into(),
            group: None, seat: false, directory: None, name: None,
        };
        writer.run_tool("queue_add", json!({"title":"Ship","status":"todo"}), caller,
            None, &writer.engine, false).await.unwrap_or_else(|e| panic!("{}", e.status()));
        let before = writer.store.items().unwrap()[0].clone();
        let group_chat: crate::group_chats::GroupChat = serde_json::from_value(json!({
            "kuvo":1,"groupChat":{"host":"A","id":"group_chat_review"},"creator":{"bot":"bot_lead"},
            "leader":"bot_lead","name":"Review","item":{"id":before.id,"number":418},"purpose":"Ready?",
            "createdAt":1,"updatedAt":2,"revision":2,"state":"closed",
            "members":[{"spec":{"bot":"bot_lead"},"name":"Lead","readThrough":0,
                "admission":{"operation":"op","member":{"bot":"bot_lead"},"computer":"A",
                    "conversation":"ses_lead","status":"joined"}}],
            "agenda":[],"messages":[],"viewedThrough":0,"mentions":[],"requests":[],"checks":[],
            "result":{"id":"result_review","end":"decided","fallback":false,"summary":"Hold.",
                      "decided":[],"open":[],"assignments":[]},"tasks":[],"outbox":[],"receipts":[]
        })).unwrap();
        link.group_chat_note(&group_chat).await.unwrap();
        queue.start_link().group_chat_note(&group_chat).await.unwrap();
        let rows = writer.store.items().unwrap();
        assert_eq!(rows.len(), 1);
        let after = &rows[0];
        assert_eq!(after.notes.len(), 1);
        assert_eq!(after.notes[0]["text"], crate::group_chats::result::note(&group_chat).unwrap());
        assert_eq!(after.notes[0]["by"]["session"], "ses_lead");
        assert_eq!(after.owner, before.owner);
        assert_eq!(after.number, before.number);
        assert_eq!(after.status, before.status);
        assert_eq!(after.sessions, before.sessions);
    }
}
