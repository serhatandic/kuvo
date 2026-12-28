//! The person's computers, for any agent: how each stands (`computers_read`, as the Computers page
//! has it, from what this one already heard), and one of their conversations moved to another of
//! them (`move_session`). A move is always the person's to decide, on a card, in every approval
//! mode: the tool only proposes it, and only `Moves::apply` or `Moves::go_on` begins one.
//!
//! Reading the list never wakes a computer. Checking a requested move can wake its sandbox.

use std::{sync::Arc, time::Duration};

use http::{Method, StatusCode};
use http_body_util::BodyExt as _;
use kuvo_store::bot_turns::ON_A_CARD;
use kuvo_peers::{calls::COMPUTERS_FEATURE, directory::Member, moves::TURN_RUNS};
use kuvo_protocol::display_words::age;
use kuvo_server::{Caller as Requester, DispatchRequest, Dispatcher, LocalOrigin, Refusal, Transport, WeakDispatcher};
use kuvo_services::proposals::{Answer, Asker, Change, Done, Draft, Later, ProposalKind, Style, Then, View};
use kuvo_wire::keys::encode;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{Caller, Said, calls::{AWAY_WORDS, Keep, Went, name_of}, refused, said, session_id};
use crate::work::Work;

const KIND: &str = "move";
const STARTING: &str = "Kuvo is still starting on this computer. Try again in a moment.";
/// The same of one on another computer, which isn't asked again: true whether or not it still runs.
const TURN_WAITS: &str = " If a turn is running, the move waits up to a minute for it to finish.";
/// How many conversations at work a list of every computer says of each.
const AT_WORK: usize = 5;
/// How long a yes waits for how the move went, before it says it's under way.
const WAITS: Duration = Duration::from_secs(45);
/// How long a move that never says how it went is followed, in ms.
const FOLLOWS: i64 = 24 * 60 * 60 * 1000;
const LOOKS: Duration = Duration::from_secs(2);

/// How a move stands, as the computer it leaves says it.
enum Stands {
    Moving,
    Done(Option<String>),
    Failed(String),
    /// Its computer has nothing on it, or never said.
    Unknown,
}

impl Stands {
    fn read(receipt: &Value) -> Self {
        let text = |field: &str| receipt[field].as_str().map(str::to_owned);
        match receipt["state"].as_str() {
            Some("done") => Self::Done(text("note")),
            Some("failed") => Self::Failed(text("message").unwrap_or_else(|| "The move didn’t finish.".into())),
            Some("unknown") => Self::Unknown,
            _ => Self::Moving,
        }
    }
}

fn text<'a>(args: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    args.get(field).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty())
}

fn bad(why: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::CONFLICT, why)
}

/// A refusal's own words.
pub(in crate::work) async fn words_of(refusal: Refusal) -> String {
    let bytes = refusal.reply().body.collect().await.map(|body| body.to_bytes()).unwrap_or_default();
    serde_json::from_slice::<Value>(&bytes).ok().and_then(|body| body["message"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "It couldn’t be done now.".into())
}

/// One conversation at work, in a few words.
fn at_work(row: &Value) -> String {
    let field = |key: &str| row[key].as_str().filter(|text| !text.is_empty());
    let mut told = match field("title").or(field("bot")) {
        Some(title) => format!("“{title}”"),
        None => "a conversation".into(),
    };
    let mut more: Vec<String> = field("id").map(str::to_owned).into_iter().collect();
    more.extend(field("bot").filter(|bot| field("title").is_some_and(|title| title != *bot)).map(|bot| format!("the bot {bot}")));
    more.extend(field("agent").map(str::to_owned));
    more.extend(field("project").map(|project| format!("project {project}")));
    more.extend(field("sinceShort").map(|since| if since == "now" { "just started".into() } else { format!("for {since}") }));
    if !more.is_empty() { told.push_str(&format!(" ({})", more.join(", "))); }
    told
}

/// A computer as the Computers page has it, in a line or two. `since`: when one on standby last
/// answered. What isn't known is said as that, never as off or idle.
fn computer_line(row: &Value, main: Option<&str>, since: Option<&str>, whole: bool) -> String {
    let field = |key: &str| row[key].as_str().filter(|text| !text.is_empty());
    let mut names: Vec<&str> = Vec::new();
    if row["here"] == true { names.push("this computer"); }
    if main.is_some() && main == field("key") { names.push("the main computer"); }
    let mut out = format!("- {}", field("name").unwrap_or("A computer"));
    if !names.is_empty() { out.push_str(&format!(" ({})", names.join(", "))); }
    let standby = row["sandbox"]["standby"].is_object();
    let heard = field("lastSeenWords").or(since).map(|words| format!(", last heard from {words}")).unwrap_or_default();
    let reach = field("reach");
    out.push_str(": ");
    match reach {
        _ if standby => out.push_str(&format!("on standby{heard}: asleep while nobody uses it, and it wakes by itself when it's used")),
        Some("connected") => out.push_str("on"),
        Some("away") if row["sandbox"]["state"] == "ended" => out.push_str(field("title").unwrap_or("Ended")),
        Some("away") => out.push_str(&format!("out of reach{heard}: {AWAY_WORDS}, which isn't known from here")),
        _ if row["sandbox"].is_object() || row["joining"].is_object() => {
            out.push_str(field("title").unwrap_or("Getting ready"));
        }
        _ => out.push_str("not heard from yet since Kuvo started here, so whether it's on isn't known"),
    }
    let kind = field("system").map(str::to_owned).or_else(|| match field("systemType") {
        Some("mac") => Some("a Mac".into()),
        Some("windows") => Some("Windows".into()),
        Some("linux") => Some("Linux".into()),
        _ => None,
    });
    let mut kinds: Vec<String> = kind.into_iter().collect();
    if row["wsl"].is_object() { kinds.push("in WSL".into()); }
    if row["sandbox"].is_object() { kinds.push("a sandbox rented through Kuvo".into()); }
    if let Some(version) = field("kuvo") { kinds.push(format!("Kuvo {version}")); }
    if !kinds.is_empty() { out.push_str(&format!(". {}", kinds.join(", "))); }
    let doing: Vec<String> = row["atWork"].as_array().into_iter().flatten().map(at_work).collect();
    let count = row["working"].as_u64().map_or(doing.len(), |count| usize::try_from(count).unwrap_or(doing.len()).max(doing.len()));
    let most = if whole { usize::MAX } else { AT_WORK };
    match reach {
        _ if count > 0 => {
            let when = if reach == Some("connected") { "At work" } else { "When last heard from, at work" };
            out.push_str(&format!(". {when}: "));
            if doing.is_empty() { out.push_str(&count.to_string()); }
            out.push_str(&doing.iter().take(most).map(String::as_str).collect::<Vec<_>>().join("; "));
            let more = count.saturating_sub(doing.len().min(most));
            if more > 0 && !doing.is_empty() { out.push_str(&format!("; and {more} more")); }
        }
        Some("connected") if row["working"].is_number() => out.push_str(". Nothing at work"),
        Some("connected") => out.push_str(". What's at work there isn't known yet"),
        _ => {}
    }
    if let Some(why) = row["agents"]["why"].as_str().filter(|_| row["agents"]["state"] != "running") {
        out.push_str(&format!(". Its agents aren't running: {why}"));
    }
    if whole && let Some(line) = field("detail").filter(|_| !standby) { out.push_str(&format!(". {line}")); }
    out
}

impl Work {
    /// This computer's own routes, once they're served.
    pub fn attach_routes(&self, dispatcher: &Dispatcher) {
        let _ = self.routes.set(dispatcher.downgrade());
    }

    pub(super) async fn own_route(&self, method: Method, path: String, body: Option<Value>, caller: Option<Requester>) -> Result<Value, Refusal> {
        let starting = || Refusal::new(StatusCode::SERVICE_UNAVAILABLE, STARTING);
        let dispatcher = self.routes.get().and_then(WeakDispatcher::upgrade).ok_or_else(starting)?;
        let request = DispatchRequest {
            method,
            path,
            headers: Default::default(),
            body: body.map(|body| body.to_string().into()).unwrap_or_default(),
            caller: caller.unwrap_or(Requester::Local(Transport::Http { origin: LocalOrigin::Direct, internal: false })),
        };
        let reply = dispatcher.dispatch(request, CancellationToken::new()).await;
        let status = reply.status;
        let bytes = reply.body.collect().await.map_err(|error| Refusal::new(StatusCode::BAD_GATEWAY, error.to_string()))?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or_default();
        if status.is_success() { Ok(body) } else { Err(Refusal::json(status, body)) }
    }

    pub(super) async fn computers_read_tool(&self, args: &Map<String, Value>) -> Said {
        let read = match self.own_route(Method::GET, "kuvo/computers".into(), None, None).await {
            Ok(read) => read,
            Err(refusal) => return refused(words_of(refusal).await),
        };
        let mut rows: Vec<&Value> = ["computers", "joining"].iter().filter_map(|list| read[*list].as_array()).flatten().collect();
        let wanted = text(args, "computer");
        if let Some(wanted) = wanted {
            let named: Vec<&Value> = rows.iter().copied().filter(|row| row["name"].as_str().is_some_and(|name| name.to_lowercase() == wanted.to_lowercase())).collect();
            rows = match (named.is_empty(), self.computer_of(args.get("computer"))) {
                (false, _) => named,
                (true, Ok(there)) => rows.into_iter().filter(|row| match &there {
                    Some(member) => row["key"] == encode(&member.key),
                    None => row["here"] == true,
                }).collect(),
                (true, Err(why)) => return refused(why),
            };
        }
        let view = self.peers.view();
        let now = self.peers.now();
        let lines: Vec<String> = rows.iter().map(|row| {
            let heard = row["key"].as_str().and_then(|key| view.announcement(key)?.heard);
            let since = heard.and_then(|heard| age(heard as f64, now as f64)).map(|age| age.words);
            computer_line(row, read["mainComputer"].as_str(), since.as_deref(), wanted.is_some())
        }).collect();
        let mut out = lines.join("\n");
        if read["computers"].as_array().is_some_and(|all| all.len() < 2) {
            out.push_str("\nIt's the only one set up with Kuvo so far. kuvo_help says how the user adds another.");
        }
        out.push_str("\n\nmove_session moves a conversation to another of them. Kuvo can't wake, put to sleep or turn off the user's own computers: they do that themselves. They also add and remove computers themselves, in Settings (kuvo_help says where).");
        said(out)
    }

    /// One of a move's doings, on the computer the conversation is on: how it could go to `to`
    /// (`place`), the move begun (`move`), and how that stands (`stands`).
    pub(in crate::work) async fn move_from_here(&self, args: &Map<String, Value>, caller: Option<Requester>) -> Result<Value, Refusal> {
        let given = |field: &str| text(args, field).ok_or_else(|| Refusal::new(StatusCode::BAD_REQUEST, format!("Send {field}.")));
        if args.get("do").and_then(Value::as_str) == Some("stands") {
            let id = given("move")?;
            if !id.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') { return Err(Refusal::new(StatusCode::BAD_REQUEST, "That isn't a move.")); }
            return match self.own_route(Method::GET, format!("kuvo/moves/receipt?id={id}"), None, None).await {
                Err(refusal) if refusal.status() == StatusCode::NOT_FOUND => Ok(json!({ "state": "unknown" })),
                stands => stands,
            };
        }
        let (session, to) = (given("session")?, given("to")?);
        if !session_id(session) { return Err(Refusal::new(StatusCode::BAD_REQUEST, "session is a conversation's address, like ses_…")); }
        // (A bot goes whole: its memory, files and wake-ups too.)
        let bot = self.bot_of_conversation(session);
        let (kind, id) = bot.as_ref().map_or(("chat", session), |bot| ("bot", bot.id.as_str()));
        match args.get("do").and_then(Value::as_str) {
            Some("place") => {
                let places = self.own_route(Method::GET, format!("kuvo/moves/places?kind={kind}&id={id}"), None, None).await?;
                let place = places["places"].as_array().into_iter().flatten().find(|place| place["key"] == to).cloned();
                let title = match &bot {
                    Some(bot) => bot.described.get("name").and_then(Value::as_str).map(str::to_owned),
                    None => self.list.engine().work_engine().session_data(session).await.ok().and_then(|data| data["title"].as_str().map(str::to_owned)),
                };
                Ok(json!({ "title": title.filter(|title| !title.is_empty()).unwrap_or_else(|| "New session".into()), "from": self.own_name(), "place": place }))
            }
            Some("move") => {
                let body = json!({ "kind": kind, "id": id, "to": to, "receipt": true });
                let begun = self.own_route(Method::POST, "kuvo/moves".into(), Some(body), caller).await?;
                Ok(json!({ "move": begun["move"]["id"] }))
            }
            _ => Err(Refusal::new(StatusCode::BAD_REQUEST, "Send do: place, move or stands.")),
        }
    }

    /// The same, wherever the conversation is. An error is said as it is.
    async fn move_do(&self, there: Option<&Member>, caller: Option<&Caller>, by: Option<Requester>, args: Value) -> Result<Value, String> {
        let args = args.as_object().cloned().unwrap_or_default();
        let Some(peer) = there else {
            return match self.move_from_here(&args, by).await {
                Ok(done) => Ok(done),
                Err(refusal) => Err(words_of(refusal).await),
            };
        };
        let name = name_of(peer);
        let older = format!("The conversation is on {name}, whose Kuvo is too old to move it from here, or hasn’t answered since this computer started. It updates by itself. Until then the user can move it in the app, from the conversation’s menu.");
        if !self.peers.view().advertises(&peer.key, COMPUTERS_FEATURE) { return Err(older); }
        let caller = caller.ok_or("Only a conversation on this computer can reach another.")?;
        let moves = args.get("do").is_some_and(|what| what == "move");
        match self.call_peer(peer, "computers", args, caller, Keep::No, None).await {
            Went::Answer(answer) if answer.refused => Err(answer.text),
            Went::Answer(answer) => serde_json::from_str(&answer.text).map_err(|_| format!("{name}’s answer couldn’t be read.")),
            Went::Failed(why) => Err(why),
            Went::Older => Err(older),
            Went::Offline { .. } => Err(self.offline_words(&name)),
            Went::Away { sent: true, .. } if moves => Err(format!("{name} didn’t answer in time, so it may be moving already. Check where it is before you try again: nothing moves twice.")),
            Went::Away { why: super::calls::Unanswered::Sandbox, .. } =>
                Err(format!("{name} is on standby. The latest move status isn’t kept here.")),
            Went::Away { why, .. } => Err(format!("The conversation is on {name}, which isn’t answering ({why}), so it can’t be moved now. Try again once it’s back.")),
        }
    }

    pub(super) async fn move_session_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let (Some((proposals, _)), Some(caller)) = (&self.proposing, caller) else {
            return refused("Only a conversation on this computer can ask to move one.");
        };
        let session = text(args, "session").unwrap_or(&caller.session);
        if !session_id(session) {
            return refused("session is the conversation's address, like ses_…: list_agents shows it. Leave it out for this conversation.");
        }
        if text(args, "computer").is_none() { return refused("Say which computer it goes to (computer), as computers_read names it."); }
        let to = match self.computer_of(args.get("computer")) {
            Ok(to) => to,
            Err(why) => return refused(why),
        };
        let view = self.peers.view();
        let here = match self.list.engine().bot_engine() {
            Some(engine) => self.has_session_here(&engine, session).await,
            None => return refused(STARTING),
        };
        let from = if here { None } else {
            match self.box_of(session, &view) {
                Some(peer) => Some(peer),
                None => return refused(format!("There's no conversation {session} on this computer or on one it knows of. list_agents shows them.")),
            }
        };
        let own = view.roster.here.as_ref().map(|key| encode(key)).unwrap_or_default();
        let key = to.as_ref().map_or(own.clone(), |to| encode(&to.key));
        let to_name = to.as_ref().map_or_else(|| self.own_name(), name_of);
        if key == from.as_ref().map_or(own, |from| encode(&from.key)) {
            return said(format!("It's on {to_name} already."));
        }
        let asked = json!({ "do": "place", "session": session, "to": key });
        let mut place = match self.move_do(from.as_ref(), Some(caller), None, asked).await {
            Ok(place) => place,
            Err(why) => return refused(format!("It can't be moved: {why}")),
        };
        if place["place"]["ok"] != true {
            let why = place["place"]["why"].as_str().map_or_else(|| format!("{to_name} isn't one of the computers it can go to."), str::to_owned);
            return refused(format!("It can't be moved to {to_name}: {why}"));
        }
        // (Never in a subagent's own conversation: the person doesn't read there.)
        if caller.data["parentID"].is_string() || caller.data["metadata"]["kuvo"]["engineFor"].is_string() {
            return refused("Moving a conversation is for the person to decide, and a subagent can't ask them. Say in your result what should move and why, so the conversation you work for asks.");
        }
        let title = place["title"].take().as_str().unwrap_or("New session").to_owned();
        let own_move = here && session == caller.session;
        let payload = json!({
            "session": session, "title": title, "own": own_move, "to": key, "toName": to_name,
            "from": from.as_ref().map(|from| encode(&from.key)), "fromName": place["from"], "asker": caller.session,
            // (Of one on another computer, what it said: reading the card asks it nothing.)
            "confirm": place["place"]["confirm"],
        });
        let asker = Asker {
            session: caller.session.clone(),
            bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
            name: caller.bot.is_some().then(|| caller.name.clone()),
        };
        let draft = Draft {
            kind: KIND,
            key: format!("move:{session}"),
            title: format!("Move “{title}” to {to_name}"),
            declined: format!("“{title}” wasn’t moved to {to_name}."),
            declined_words: "Not moved".into(),
            quiet: false,
            reason: text(args, "why").map(kuvo_agents::redact_credentials),
            payload,
        };
        let after = if own_move {
            "On a yes this conversation moves once your turn is over, so end your turn soon. No message comes: it goes on there when the user writes"
        } else {
            "You get their answer as a message, so go on or end your turn; don't wait"
        };
        match proposals.propose(asker, draft).await {
            Ok(made) => said(format!(
                "Moving “{title}” to {to_name} is for the user to decide: asked them, {ON_A_CARD}{}. Nothing has moved yet. {after}. If they leave it for three days it ends, and no message comes.",
                if made.replaced { ", in place of the one you asked before" } else { "" }
            )),
            Err(why) => refused(why),
        }
    }

    /// Moves are the person's to answer from here on.
    pub fn propose_moves(&self) {
        let Some((proposals, _)) = self.proposing.clone() else { return };
        proposals.register(KIND, Arc::new(Moves(self.clone())));
        // (An open card says whether it can go now, so it's read again once a turn there starts or
        // ends, or a computer goes, comes back or updates. With none open, nothing is read.)
        let (work, mut waiting, mut sessions, mut peers) = (self.clone(), proposals.waiting(), self.sessions.clone(), self.peers.clone());
        tokio::spawn(async move {
            let mut seen: Option<Vec<Value>> = None;
            loop {
                let asking: std::collections::BTreeSet<String> = waiting.borrow_and_update().iter().map(|ask| ask.session.clone()).collect();
                let open: Vec<Value> = asking.iter().flat_map(|session| proposals.open_with(session, KIND)).map(|open| open.payload).collect();
                let mut now = Vec::new();
                for payload in &open { now.push(json!([payload, work.move_stands(payload).await.unwrap_or_else(|why| json!(why))])); }
                if seen.as_ref().is_some_and(|seen| *seen != now && !open.is_empty()) { proposals.changed(); }
                seen = Some(now);
                tokio::select! {
                    heard = waiting.changed() => if heard.is_err() { return },
                    heard = peers.changed(), if !open.is_empty() => if heard.is_err() { return },
                    heard = sessions.changed_beyond_moments(), if !open.is_empty() => if !heard { return },
                }
            }
        });
    }

    /// Where the conversation could go now: from its computer where that's this one, else what it
    /// said when it was asked, as long as both are there.
    async fn move_stands(&self, payload: &Value) -> Result<Value, String> {
        let Some(from) = payload["from"].as_str() else {
            let asked = json!({ "do": "place", "session": payload["session"], "to": payload["to"] });
            let stands = self.move_do(None, None, None, asked).await?;
            let gone = || format!("{} isn’t one of your computers any more.", payload["toName"].as_str().unwrap_or("It"));
            return stands["place"].is_object().then(|| stands["place"].clone()).ok_or_else(gone);
        };
        let view = self.peers.view();
        for (key, name) in [(from, &payload["fromName"]), (payload["to"].as_str().unwrap_or_default(), &payload["toName"])] {
            let name = name.as_str().unwrap_or("The other computer");
            let Some(member) = view.roster.members.iter().find(|member| encode(&member.key) == key) else {
                if view.roster.here.as_ref().map(|key| encode(key)).as_deref() == Some(key) { continue; }
                return Err(format!("{name} isn’t one of your computers any more."));
            };
            // (A rented one on standby is woken for it.)
            if view.away(&member.key) && !view.wakes_by_itself(&member.key) { return Err(format!("{name} isn’t connected. It can move once it’s back.")); }
        }
        Ok(json!({ "ok": true, "confirm": payload["confirm"] }))
    }

    async fn move_view(&self, payload: &Value) -> Result<View, String> {
        let from = payload["fromName"].as_str().unwrap_or_default();
        let (title, to) = (payload["title"].as_str().unwrap_or_default(), payload["toName"].as_str().unwrap_or_default());
        let mut view = View {
            line: Some(format!("From {from} to {to}")),
            notice: Some(format!("Move “{title}” to {to}?")),
            base: json!([payload["session"], payload["from"], payload["to"]]).to_string(),
            ..View::default()
        };
        let place = match self.move_stands(payload).await {
            Ok(place) if place["ok"] == true => place,
            Ok(place) => return Ok(View { stale: Some(place["why"].as_str().unwrap_or("It can’t be moved now.").into()), ..view }),
            Err(why) => return Ok(View { stale: Some(why), ..view }),
        };
        let confirm = &place["confirm"];
        view.asks = Some((confirm["title"].as_str().map_or_else(|| format!("Move “{title}” to {to}?"), str::to_owned), format!("From {from}")));
        let goes = confirm["message"].as_str().unwrap_or_default();
        // (A yes is to what they read. A turn that ends or starts meanwhile changes none of it.)
        view.base = json!([view.base, goes.replace(TURN_RUNS, "")]).to_string();
        // One on another computer is said as that one said it, which isn't asked again.
        let (heading, goes) = if payload["from"].is_null() {
            ("What moves and what stays".to_owned(), goes.to_owned())
        } else {
            (format!("What moves and what stays, as {from} said when this was asked"), goes.replace(TURN_RUNS, TURN_WAITS))
        };
        view.changes = vec![Change { key: "goes".into(), title: heading, style: Style::Text, now: Some(goes), ..Change::default() }];
        view.verb = Some(confirm["label"].as_str().unwrap_or("Move").into());
        Ok(view)
    }

    /// The computer the conversation is on (`None`: this one), and the one that asks it.
    async fn move_from(&self, payload: &Value) -> Result<(Option<Member>, Option<Caller>), String> {
        let Some(key) = payload["from"].as_str() else { return Ok((None, None)) };
        let there = self.peers.view().roster.members.iter().find(|member| encode(&member.key) == key).cloned()
            .ok_or("The computer it was on isn’t one of yours any more.")?;
        Ok((Some(there), self.asking(payload["asker"].as_str().unwrap_or_default()).await))
    }

    /// Begins the move: the payload with its id, to follow it by. An error: it didn't begin.
    async fn begin_move(&self, payload: &Value, by: Option<Requester>) -> Result<Value, String> {
        let (there, caller) = self.move_from(payload).await?;
        let begun = self.move_do(there.as_ref(), caller.as_ref(), by, json!({ "do": "move", "session": payload["session"], "to": payload["to"] })).await?;
        let mut payload = payload.clone();
        payload["move"] = begun["move"].clone();
        payload["since"] = json!(self.peers.now());
        Ok(payload)
    }

    async fn how_it_went(&self, payload: &Value) -> Stands {
        let stands = match self.move_from(payload).await {
            Ok((there, caller)) => self.move_do(there.as_ref(), caller.as_ref(), None, json!({ "do": "stands", "move": payload["move"] })).await,
            Err(why) => Err(why),
        };
        // (While its computer can't say, it's still under way there.)
        let stands = stands.map_or(Stands::Moving, |receipt| Stands::read(&receipt));
        let since = payload["since"].as_i64().unwrap_or_default();
        if matches!(stands, Stands::Moving) && self.peers.now().saturating_sub(since) > FOLLOWS { Stands::Unknown } else { stands }
    }
}

/// The cards for moves, and what answers them.
struct Moves(Work);

impl ProposalKind for Moves {
    fn view<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<View, String>> {
        Box::pin(self.0.move_view(payload))
    }

    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            let (title, to) = (payload["title"].as_str().unwrap_or_default(), payload["toName"].as_str().unwrap_or_default());
            // Its own conversation would take this card with it: the answer is kept there first.
            if payload["own"] == true {
                return Ok(Done {
                    line: format!("You said yes to moving this conversation to {to}."),
                    words: format!("Moves to {to} now."),
                    told: format!("The user said yes: this conversation moves to {to}."),
                    then: Then::Begins,
                    ..Done::default()
                });
            }
            let begun = self.0.begin_move(payload, Some(answer.request.caller.clone())).await.map_err(bad)?;
            // (It's under way whether or not this is kept: then only its end isn't told.)
            if let Err(error) = answer.keep.payload(begun.clone()) { eprintln!("A move's id couldn't be kept: {}", words_of(error).await); }
            let since = tokio::time::Instant::now();
            let stands = loop {
                let stands = self.0.how_it_went(&begun).await;
                if !matches!(stands, Stands::Moving) || since.elapsed() >= WAITS { break stands; }
                kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::MoveTransferHeartbeat, LOOKS).await;
            };
            match stands {
                Stands::Failed(why) => Err(bad(why)),
                Stands::Done(note) => {
                    let note = note.map(|note| format!(" {note}")).unwrap_or_default();
                    Ok(Done {
                        line: format!("You moved “{title}” to {to}."),
                        words: format!("Moved to {to}.{note}"),
                        told: format!("The user said yes: “{title}” moved to {to}.{note}"),
                        ..Done::default()
                    })
                }
                Stands::Moving | Stands::Unknown => Ok(Done {
                    line: format!("You said yes to moving “{title}” to {to}."),
                    words: format!("Moving to {to}. It shows there once it’s done."),
                    told: format!("The user said yes: “{title}” is moving to {to}, which isn't done yet. You get a message if it fails."),
                    then: Then::GoesOn,
                    ..Done::default()
                }),
            }
        })
    }

    fn go_on<'a>(&'a self, payload: &'a Value) -> Later<'a, Option<Value>> {
        Box::pin(async move {
            let work = &self.0;
            if work.routes.get().and_then(WeakDispatcher::upgrade).is_none() { return Some(payload.clone()); }
            let to = payload["toName"].as_str().unwrap_or_default();
            let what = if payload["own"] == true { "This conversation".to_owned() } else { format!("“{}”", payload["title"].as_str().unwrap_or_default()) };
            let mut payload = payload.clone();
            if payload["failed"].is_null() {
                let why = if payload["move"].is_null() {
                    match work.begin_move(&payload, None).await {
                        Ok(begun) => return Some(begun),
                        Err(why) => Some(why),
                    }
                } else {
                    match work.how_it_went(&payload).await {
                        Stands::Moving => return Some(payload),
                        Stands::Done(_) => return None,
                        Stands::Failed(why) => Some(why),
                        Stands::Unknown => None,
                    }
                };
                payload["failed"] = json!(match why {
                    Some(why) => format!("{what} didn't move to {to}: {why} Tell the user, and propose it again (move_session) once that's settled if they still want it."),
                    None => format!("It isn't known whether {what} moved to {to}: its computer didn't say. Look where it is (list_agents) and tell the user."),
                });
            }
            // (One that can't be told now is told the next time. One that lives elsewhere by now isn't:
            // the person sees there that nothing moved.)
            let asker = payload["asker"].as_str().unwrap_or_default();
            if let Ok(message) = work.message_id()
                && work.tell_lead(message, asker, payload["failed"].as_str().unwrap_or_default()).await.is_ok() { return None; }
            let gone = match work.list.engine().bot_engine() {
                Some(engine) => matches!(engine.session_here(asker).await, Ok(None)),
                None => false,
            };
            (!gone).then_some(payload)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_computer_is_said_as_it_stands_and_what_isnt_known_as_that() {
        let work = json!([{ "id": "ses_a", "title": "Fix login", "agent": "Claude Code", "project": "shop", "sinceShort": "5m" }]);
        let here = json!({ "key": "k1", "name": "Mini", "here": true, "reach": "connected", "system": "macOS 26.2", "kuvo": "0.8.0", "working": 1, "atWork": work });
        assert_eq!(computer_line(&here, Some("k1"), None, false),
            "- Mini (this computer, the main computer): on. macOS 26.2, Kuvo 0.8.0. At work: “Fix login” (ses_a, Claude Code, project shop, for 5m)");
        let away = json!({ "key": "k2", "name": "PC", "reach": "away", "systemType": "windows", "lastSeenWords": "3h ago", "working": 2, "atWork": work });
        assert_eq!(computer_line(&away, Some("k1"), None, false),
            "- PC: out of reach, last heard from 3h ago: it may be asleep, off or offline, which isn't known from here. Windows. When last heard from, at work: “Fix login” (ses_a, Claude Code, project shop, for 5m); and 1 more");
        let standby = json!({ "key": "k3", "name": "Box", "reach": "away", "systemType": "linux", "sandbox": { "standby": { "words": "x" } }, "working": 0, "atWork": [] });
        assert_eq!(computer_line(&standby, None, Some("2h ago"), false),
            "- Box: on standby, last heard from 2h ago: asleep while nobody uses it, and it wakes by itself when it's used. Linux, a sandbox rented through Kuvo");
        let unheard = json!({ "key": "k4", "name": "Lab", "reach": "connecting", "title": "Connecting" });
        assert_eq!(computer_line(&unheard, None, None, false), "- Lab: not heard from yet since Kuvo started here, so whether it's on isn't known");
        let quiet = json!({ "key": "k5", "name": "Lab", "reach": "connected" });
        assert_eq!(computer_line(&quiet, None, None, false), "- Lab: on. What's at work there isn't known yet");
    }

    #[test]
    fn every_conversation_at_work_is_said_of_one_computer_and_a_few_in_the_list() {
        let work: Vec<Value> = (0..7).map(|at| json!({ "id": format!("ses_{at}") })).collect();
        let row = json!({ "name": "Mini", "reach": "connected", "working": 7, "atWork": work });
        assert!(computer_line(&row, None, None, false).ends_with("a conversation (ses_4); and 2 more"));
        assert!(computer_line(&row, None, None, true).ends_with("a conversation (ses_6)"));
    }
}
