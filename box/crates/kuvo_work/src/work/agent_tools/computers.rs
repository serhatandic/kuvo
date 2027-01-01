//! The person's computers, for any agent: how each stands (`computers_read`, as the Computers page
//! has it, from what this one already heard), and one of their conversations moved to another of
//! them (`move_session`).
//! Agent requests use the same places, folder choices and move journal as Runs on.
//! A direct request and an answered card share the durable follow-up.
//!
//! A look never wakes a computer. Only starting the move can wake its sandbox.

use std::{sync::Arc, time::Duration};

use http::{Method, StatusCode};
use http_body_util::BodyExt as _;
use kuvo_store::bot_turns::ON_A_CARD;
use kuvo_peers::{calls::COMPUTERS_FEATURE, directory::{AgentKind, Member}, lists::Kind as SessionKind, moves::{NEXT_BYTES, PROJECTS, TOOL_MOVES, TURN_RUNS}};
use kuvo_protocol::display_words::age;
use kuvo_server::{Caller as Requester, DispatchRequest, Dispatcher, LocalOrigin, Refusal, Transport, WeakDispatcher};
use kuvo_services::proposals::{Answer, Asker, Change, Done, Draft, Later, ProposalKind, Row, Style, Then, View};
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

/// Only a positive reading for the selected account says it is signed in.
/// An installed OpenCode does not establish any of its providers' sign-ins.
fn agent_status(rows: &[Value], provider: &str) -> Option<String> {
    let agent = kuvo_agents::accounts::Provider::of_model(provider)?.kind;
    let known = |id: &str| rows.iter().find(|row| row["id"] == id && row["metadata"]["unchecked"] != true && row["section"] != "addCodingAgent");
    let account = known(provider);
    let installed = known(agent.provider());
    let name = agent.display_name();
    if installed.is_some_and(|row| row["state"] == "notInstalled") {
        return Some(format!("{name} isn’t installed"));
    }
    if let Some(row) = account {
        let name = row["name"].as_str().unwrap_or(name);
        match row["state"].as_str()? {
            "signedIn" => return Some(format!("{name} installed and signed in")),
            "signedOut" | "ended" => return Some(format!("{name} installed, signed out")),
            "notInstalled" => return Some(format!("{name} isn’t installed")),
            _ => {}
        }
    }
    installed.filter(|row| matches!(row["state"].as_str(), Some("signedIn" | "signedOut" | "ended" | "installed")))
        .map(|_| format!("{name} installed"))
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

    pub(super) async fn computers_read_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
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
        let accounts = view.accounts(now);
        let provider = caller.and_then(|caller| caller.data["model"]["providerID"].as_str());
        let project = caller.filter(|_| !view.local.from_last_run).and_then(|caller| view.local.list.as_ref()?.sessions.get(&caller.session))
            .map(|row| &row.facts).filter(|facts| facts.kind == kuvo_peers::lists::Kind::Project);
        let mut nearby = std::collections::HashSet::new();
        if let Some(facts) = project {
            let home = facts.home.as_ref().map(|home| home.computer.clone()).unwrap_or_else(|| view.roster.local().id);
            nearby.insert(home.clone());
            let directory = facts.project.as_ref().unwrap_or(&facts.directory);
            for (lists, origin) in view.list_origins(now) {
                if lists.sessions.iter().any(|other| other.facts.home.as_ref().is_some_and(|from| from.computer == home)
                    && other.facts.project.as_ref() == Some(directory) && other.facts.away != Some(true))
                {
                    nearby.insert(origin.computer.id);
                }
            }
        }
        let lines: Vec<String> = rows.iter().map(|row| {
            let heard = row["key"].as_str().and_then(|key| view.announcement(key)?.heard);
            let since = heard.and_then(|heard| age(heard as f64, now as f64)).map(|age| age.words);
            let mut line = computer_line(row, read["mainComputer"].as_str(), since.as_deref(), wanted.is_some());
            let here = row["here"] == true;
            let mut facts = Vec::new();
            if here {
                if kuvo_os::power::laptop() { facts.push("laptop".to_owned()); }
                if let Ok(Some(bytes)) = kuvo_store::files::read(&self.home.join("setup-takeover.json"))
                    && let Ok(settings) = serde_json::from_slice::<Value>(&bytes)
                    && settings["alwaysOn"] == true
                {
                    facts.push("set as always on".into());
                }
                if let Ok(free) = kuvo_os::platform::available_space(&self.home) {
                    facts.push(format!("{:.1} GB free disk space", free as f64 / 1e9));
                }
            }
            if let Some(size) = row["sandbox"]["size"].as_str() {
                facts.push(format!("plan size {size}"));
            }
            if let Some(provider) = provider
                && let Some(told) = accounts.iter().find(|t| if here { t.origin.here } else { row["key"] == t.origin.computer.id })
                && !told.checking && !told.older
                && let Some(accounts) = &told.accounts
                && accounts.unread.is_none()
                && let Some(status) = agent_status(&accounts.rows, provider)
            {
                facts.push(status);
            }
            if here && project.is_some() || row["key"].as_str().is_some_and(|key| nearby.contains(key)) {
                facts.push("this project is here".into());
            }
            if !facts.is_empty() {
                let when = if here { "" } else { "Last reported, " };
                line.push_str(&format!(". {when}{}", facts.join(", ")));
            }
            line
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
                let places = self.own_route(Method::GET, format!("kuvo/moves/places?kind={kind}&id={id}&askSettings=1"), None, None).await?;
                let place = places["places"].as_array().into_iter().flatten().find(|place| place["key"] == to).cloned();
                let title = match &bot {
                    Some(bot) => bot.described.get("name").and_then(Value::as_str).map(str::to_owned),
                    None => self.list.engine().work_engine().session_data(session).await.ok().and_then(|data| data["title"].as_str().map(str::to_owned)),
                };
                if places["project"].is_object() && place.as_ref().is_some_and(|place| place["ok"] == true)
                    && let Some(peer) = self.peers.view().roster.members.iter().find(|peer| encode(&peer.key) == to)
                    && !self.peers.view().advertises(&peer.key, TOOL_MOVES)
                {
                    return Err(bad(format!("{} needs a newer version of Kuvo. It updates by itself.", name_of(peer))));
                }
                let mut answer = json!({ "bot": bot.is_some(), "title": title.filter(|title| !title.is_empty()).unwrap_or_else(|| "New session".into()), "from": self.own_name(), "place": place });
                if places["project"].is_object() {
                    answer["project"] = places["project"].clone();
                }
                Ok(answer)
            }
            Some("move") => {
                let mut body = json!({ "kind": kind, "id": id, "to": to, "receipt": true });
                if let Some(agent) = args.get("agent") {
                    let ticket = agent["ticket"].as_str().filter(|id| id.strip_prefix("mov_")
                        .is_some_and(|tail| tail.len() == 24 && tail.bytes().all(|b| b.is_ascii_hexdigit())))
                        .ok_or_else(|| bad("That move request is incomplete."))?;
                    // The owner may have begun it before the asker saved its receipt.
                    match self.own_route(Method::GET, format!("kuvo/moves/receipt?id={ticket}"), None, None).await {
                        Ok(_) => return Ok(json!({"move":ticket})),
                        Err(error) if error.status() == StatusCode::NOT_FOUND => {}
                        Err(error) => return Err(error),
                    }
                    body["agent"] = agent.clone();
                }
                for field in ["project", "with", "env", "envFiles", "envIdentity", "takeSessions", "takeSettings", "answer"] {
                    if let Some(value) = args.get(field) { body[field] = value.clone(); }
                }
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
        let view = self.peers.view();
        if !view.advertises(&peer.key, COMPUTERS_FEATURE) { return Err(older); }
        if args.get("do").is_some_and(|action| action == "place") && view.on_standby(&peer.key, self.peers.now()) {
            // Ask the very same kept-places route as the app. A missing fact
            // must never turn this read into a request to start the sandbox.
            let session = text(&args, "session").ok_or("Give a session.")?;
            let from = encode(&peer.key);
            let bot = view.announcement(&from).and_then(|entry| entry.list.iter()
                .find(|a| a.session == session && a.kind == AgentKind::Bot)?.id.as_deref());
            let facts = view.peer_sessions(&peer.key).and_then(|rows| rows.iter().find(|s| s.id == session)).map(|s| &s.facts);
            let bot = bot.or_else(|| facts.filter(|f| f.kind == SessionKind::Bot)?.bot.as_deref());
            let (kind, id) = bot.map_or(("chat", session), |id| ("bot", id));
            let unknown = || format!("{name} is on standby. Kuvo can’t confirm what would move until it’s awake.");
            if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') { return Err(unknown()); }
            let title = view.peer_session_name(&peer.key, session).ok_or_else(unknown)?;
            let path = format!("kuvo/moves/places?kind={kind}&id={id}&from={from}");
            let places = self.own_route(Method::GET, path, None, None).await.map_err(|_| unknown())?;
            let place = places["places"].as_array().into_iter().flatten().find(|p| p["key"] == args["to"])
                .filter(|p| p["ok"] != true || p["confirm"].is_object()).ok_or_else(unknown)?;
            return Ok(json!({"bot":bot.is_some(), "title":title, "from":name, "place":place}));
        }
        if args.contains_key("agent") && !view.advertises(&peer.key, TOOL_MOVES) {
            return Err(format!("{name} needs a newer version of Kuvo. It updates by itself."));
        }
        let caller = caller.ok_or("Only a conversation on this computer can reach another.")?;
        let moves = args.get("do").is_some_and(|what| what == "move");
        let ticket = args.get("agent").and_then(|ask| ask["ticket"].as_str()).map(str::to_owned);
        match self.call_peer(peer, "computers", args, caller, Keep::No, None).await {
            Went::Answer(answer) if answer.refused => Err(answer.text),
            Went::Answer(answer) => serde_json::from_str(&answer.text).map_err(|_| format!("{name}’s answer couldn’t be read.")),
            Went::Failed(why) => Err(why),
            Went::Older => Err(older),
            Went::Offline { .. } => Err(self.offline_words(&name)),
            // A lost answer isn't a refusal. The original ticket lets the
            // ordinary receipt follower find the decision on the source.
            Went::Away { sent: true, .. } if moves && ticket.is_some() => Ok(json!({"move":ticket,"unconfirmed":true})),
            Went::Away { sent: true, .. } if moves => Err(format!("{name} didn’t answer in time, so it may be moving already. Check where it is before you try again: nothing moves twice.")),
            Went::Away { why: super::calls::Unanswered::Sandbox, .. } =>
                Err(format!("{name} is on standby. The latest move status isn’t kept here.")),
            Went::Away { why, .. } => Err(format!("The conversation is on {name}, which isn’t answering ({why}), so it can’t be moved now. Try again once it’s back.")),
        }
    }

    pub(super) async fn move_session_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>, request: Option<&str>) -> Said {
        let (Some((proposals, _)), Some(caller)) = (&self.proposing, caller) else {
            return refused("Only a conversation on this computer can ask to move one.");
        };
        let then = text(args, "then").map(kuvo_agents::redact_credentials);
        if then.as_ref().is_some_and(|work| work.len() > NEXT_BYTES) {
            return refused(format!("Keep then to a short next step, up to {NEXT_BYTES} bytes."));
        }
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
            // A sleeping bot can be listed by its bot id alone in the
            // ownership index. Require one unambiguous saved conversation.
            let kept = || {
                let mut owners = view.roster.members.iter().filter(|peer| {
                    view.on_standby(&peer.key, self.peers.now()) && view.peer_session_name(&peer.key, session).is_some()
                });
                let one = owners.next()?;
                owners.next().is_none().then(|| one.clone())
            };
            match self.box_of(session, &view).or_else(kept) {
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
        // A plain chat or bot can still use the original card and receipt.
        // Never send an older source an option it would silently ignore.
        let older = from.iter().chain(to.iter()).find(|peer| !view.advertises(&peer.key, TOOL_MOVES));
        let take = args.get("take_sessions").and_then(Value::as_bool).unwrap_or_default();
        let project = from.as_ref().is_some_and(|peer| {
            view.peer_sessions(&peer.key).is_some_and(|rows| rows.iter().any(|row|
                row.id == session && row.facts.kind == SessionKind::Project))
        });
        if let Some(peer) = older.filter(|_| then.is_some() || take || project) {
            return refused(format!("{} needs a newer version of Kuvo. It updates by itself.", name_of(peer)));
        }
        let asked = json!({ "do": "place", "session": session, "to": key });
        let mut place = match self.move_do(from.as_ref(), Some(caller), None, asked).await {
            Ok(place) => place,
            Err(why) => {
                // A 105 source gave the same refusal for a project outside
                // the saved list and a conversation it no longer had.
                if why == "It isn’t on this computer any more."
                    && let Some(peer) = from.as_ref().filter(|p| !view.advertises(&p.key, PROJECTS))
                {
                    let name = name_of(peer);
                    return refused(format!("Kuvo couldn’t confirm this conversation on {name}. If it works in a project, {name} needs a newer version of Kuvo. It updates by itself."));
                }
                return refused(format!("It can't be moved: {why}"));
            }
        };
        // A 106 source forwards only the place, with a project-specific
        // verb, without the project object. Keep a bot's own refusal intact.
        if let Some(peer) = older.filter(|_| place["project"].is_object() || place["place"]["confirm"]["label"] == "Take Along") {
            return refused(format!("{} needs a newer version of Kuvo. It updates by itself.", name_of(peer)));
        }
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
        let companions = &place["place"]["companions"];
        if take && !companions["revision"].is_string() {
            return refused("Kuvo couldn’t confirm which sessions this bot can take. Check its sessions and try again.");
        }
        let summary = if take { companions_words(companions) } else { String::new() };
        // The verified request authorizes a move, never a choice of private files.
        let requested = request.filter(|_| older.is_none() && !place["project"]["env"].is_object() && !(take && companions["settings"].is_array()));
        let direct = requested.is_some();
        let mut bytes = [0; 12];
        if let Some(message) = requested {
            // A harness can retry the same call across a restart. The request,
            // destination and conversation identify one decision.
            use sha2::{Digest, Sha256};
            let request = format!("move/{}/{message}/{session}/{key}/{take}", caller.session);
            bytes.copy_from_slice(&Sha256::digest(request)[..12]);
        } else if getrandom::fill(&mut bytes).is_err() {
            return refused(STARTING);
        }
        let ticket = older.is_none().then(|| format!("mov_{}", hex::encode(bytes)));
        let mut payload = json!({
            "session": session, "title": title, "own": own_move, "to": key, "toName": to_name,
            "ticket": ticket, "direct": direct, "project": place["project"], "bot": place["bot"],
            "from": from.as_ref().map(|from| encode(&from.key)), "fromName": place["from"], "asker": caller.session,
            // (Of one on another computer, what it said: reading the card asks it nothing.)
            "confirm": place["place"]["confirm"],
        });
        if companions.is_object() {
            payload["companions"] = companions.clone();
            payload["take"] = take.into();
        }
        let continues = then.is_some();
        if let Some(work) = then { payload["then"] = work.into(); }
        let asker = Asker {
            session: caller.session.clone(),
            child: caller.child.clone(),
            bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
            name: caller.bot.is_some().then(|| caller.name.clone()),
        };
        let mut draft = Draft {
            kind: KIND,
            key: format!("move:{session}"),
            title: format!("Move “{title}” to {to_name}"),
            declined: format!("“{title}” wasn’t moved to {to_name}."),
            declined_words: "Not moved".into(),
            quiet: false,
            reason: text(args, "why").map(kuvo_agents::redact_credentials),
            payload,
        };
        if direct {
            // Do not return the tool result until the source owns the queue.
            draft.payload = match self.begin_move(&draft.payload, None, None).await {
                Ok(started) => started,
                Err(why) => return refused(why),
            };
            return match proposals.follow(asker, draft) {
                Ok(_) => {
                    let after = if own_move { " End this turn now." } else { "" };
                    said(format!("Moving “{title}” to {to_name}.{summary}{after} Kuvo will report the result in the chat."))
                }
                Err(_) => said(format!("The move to {to_name} started. Check the conversation there for the result.")),
            };
        }
        let after = if own_move && continues {
            "On a yes this conversation moves once your turn is over. End this turn now. Kuvo will give you the next step there"
        } else if own_move {
            "On a yes this conversation moves once your turn is over. End your turn soon. No next step was requested"
        } else {
            "You get their answer as a message, so go on or end your turn; don't wait"
        };
        match proposals.propose(asker, draft).await {
            Ok(made) => said(format!(
                "Moving “{title}” to {to_name} is for the user to decide: asked them, {ON_A_CARD}{}. Nothing has moved yet.{summary} {after}. If they leave it for three days it ends, and no message comes.",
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
            if payload["companions"].is_object() && stands["place"]["companions"]["revision"] != payload["companions"]["revision"] {
                return Err("The bot’s sessions changed. Check which ones can go and try again.".into());
            }
            if stands["place"]["ok"] == true && choices(&stands["project"]) != choices(&payload["project"]) {
                return Err("The project changed. Ask for the move again to see what would go.".into());
            }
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
        // (A place's own words say "this session" to someone looking at it. In another conversation that would be the one they're in.)
        let asks = match confirm["title"].as_str() {
            Some(_) if payload["own"] != true && confirm["label"] == "Take Along" => format!("Take “{title}” to {to}?"),
            Some(asks) => asks.to_owned(),
            None => format!("Move “{title}” to {to}?"),
        };
        view.asks = Some((asks, format!("From {from}")));
        let goes = confirm["message"].as_str().unwrap_or_default();
        // (A yes is to what they read. A turn that ends or starts meanwhile changes none of it.)
        view.base = json!([view.base, goes.replace(TURN_RUNS, ""), choices(&payload["project"])]).to_string();
        // One on another computer is said as that one said it, which isn't asked again.
        let (heading, goes) = if payload["from"].is_null() {
            ("What moves and what stays".to_owned(), goes.to_owned())
        } else {
            (format!("What moves and what stays, as {from} said when this was asked"), goes.replace(TURN_RUNS, TURN_WAITS))
        };
        view.changes = vec![Change { key: "goes".into(), title: heading, style: Style::Text, now: Some(goes), ..Change::default() }];
        if let Some(work) = payload["then"].as_str() {
            view.changes.push(Change { key: "then".into(), title: "Once it gets there".into(),
                style: Style::Text, now: Some(work.to_owned()), ..Change::default() });
        }
        let project = &payload["project"];
        for other in project["sessions"].as_array().into_iter().flatten() {
            if let Some(id) = other["id"].as_str() {
                view.rows.push(Row {
                    id: id.to_owned(), title: other["title"].as_str().unwrap_or("New session").into(),
                    picked: Some(false), ..Row::default()
                });
            }
        }
        if let Some(files) = project["env"]["files"].as_array().filter(|_| project["env"]["identity"].is_string()) {
            let names = files.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
            view.rows.push(Row {
                id: "env".into(), title: format!("Include local settings ({names})"),
                picked: Some(false), ..Row::default()
            });
        }
        if let Some(count) = payload["companions"]["count"].as_u64() {
            let staying = payload["companions"]["stayingCount"].as_u64().unwrap_or_default();
            if let Some(message) = view.changes[0].now.as_mut() {
                message.push_str(&staying_words(&payload["companions"]));
            }
            if staying < count {
                view.rows.push(Row {
                    id: "companions".into(),
                    title: kuvo_protocol::bot_words::take_sessions(count as usize, staying as usize),
                    picked: Some(payload["take"] == true),
                    words: Some(COMPANIONS.into()), ..Row::default()
                });
            }
            for option in payload["companions"]["settings"].as_array().into_iter().flatten() {
                if let (Some(id), Some(files)) = (option["id"].as_str(), option["files"].as_array()) {
                    let files = files.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ");
                    let title = option["title"].as_str().unwrap_or("New session");
                    view.rows.push(Row { id: format!("settings_{id}"), title: format!("Include {files} for “{title}”"),
                        picked: Some(false), ..Row::default() });
                }
            }
        }
        if !view.rows.is_empty() {
            view.rows.insert(0, Row {
                id: payload["session"].as_str().unwrap_or_default().into(),
                title: title.into(), picked: Some(true), ..Row::default()
            });
        }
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
    async fn begin_move(&self, payload: &Value, by: Option<Requester>, answer: Option<Value>) -> Result<Value, String> {
        let (there, caller) = self.move_from(payload).await?;
        let mut request = json!({ "do": "move", "session": payload["session"], "to": payload["to"] });
        if let Some(answer) = answer {
            request["answer"] = answer;
        }
        if let Some(ticket) = payload["ticket"].as_str() {
            request["agent"] = json!({
                "ticket": ticket, "own": payload["own"], "direct": payload["direct"], "then": payload["then"],
            });
        }
        if payload["take"] == true {
            request["takeSessions"] = payload["companions"]["revision"].clone();
            if let Some(ids) = payload["takeSettings"].as_array() { request["takeSettings"] = json!(ids); }
        }
        if payload["project"].is_object() {
            request["project"] = true.into();
            if let Some(ids) = payload["with"].as_array() { request["with"] = json!(ids); }
            // Never let an omitted field consult a choice from a different move.
            request["env"] = (payload["env"] == true).into();
            if payload["env"] == true {
                let env = &payload["project"]["env"];
                request["envFiles"] = env["files"].clone();
                request["envIdentity"] = env["identity"].clone();
            }
        }
        let begun = self.move_do(there.as_ref(), caller.as_ref(), by, request).await?;
        let mut payload = payload.clone();
        payload["move"] = begun["move"].clone();
        if begun["unconfirmed"] == true { payload["unconfirmed"] = true.into(); }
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
        let age = self.peers.now().saturating_sub(since);
        match stands {
            Stands::Moving if age > FOLLOWS => Stands::Unknown,
            Stands::Unknown if payload["unconfirmed"] == true && age < 60_000 => Stands::Moving,
            other => other,
        }
    }
}

const COMPANIONS: &str = "Its sessions go first, with their project files. Local settings stay here unless selected.";

fn companions_words(plan: &Value) -> String {
    format!(" {COMPANIONS}{}", staying_words(plan))
}

fn staying_words(plan: &Value) -> String {
    let mut text = String::new();
    let mut shown = 0;
    for left in plan["staying"].as_array().into_iter().flatten() {
        if let (Some(name), Some(why)) = (left["title"].as_str(), left["why"].as_str()) {
            text.push_str(&format!(" “{name}” stays. {why}"));
            shown += 1;
        }
    }
    if let Some(more) = plan["stayingCount"].as_u64().filter(|n| *n > shown) {
        text.push_str(&format!(" {} more can’t go.", more - shown));
    }
    text
}

// Working and idle can change while a card is open. What a yes would
// carry must not change silently.
fn choices(project: &Value) -> Value {
    let mut sessions: Vec<_> = project["sessions"].as_array().into_iter().flatten()
        .filter_map(|row| row["id"].as_str()).collect();
    sessions.sort_unstable();
    json!([project["name"], project["env"], sessions])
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
            let mut chosen = payload.clone();
            if !answer.picked.is_empty() {
                let root = payload["session"].as_str().unwrap_or_default();
                if !answer.picked.iter().any(|id| id == root) {
                    return Err(bad("Keep the conversation you asked to move selected."));
                }
                chosen["take"] = answer.picked.iter().any(|id| id == "companions").into();
                let settings: Vec<_> = answer.picked.iter().filter_map(|id| id.strip_prefix("settings_")).collect();
                if !settings.is_empty() && chosen["take"] != true {
                    return Err(bad("Select the bot’s sessions to include their settings."));
                }
                // The proposal can outlive a failed start. Replace the entire
                // selection, including an explicitly empty settings choice.
                if settings.is_empty() {
                    chosen.as_object_mut().expect("move proposal").remove("takeSettings");
                } else {
                    chosen["takeSettings"] = json!(settings);
                }
                chosen["with"] = json!(answer.picked.iter().filter(|id| id.as_str() != root && session_id(id)).collect::<Vec<_>>());
                chosen["env"] = answer.picked.iter().any(|id| id == "env").into();
            }
            // A press starts a new attempt, including an identical press after a
            // failure. Only retries *within* an attempt reuse its receipt.
            if payload["move"].is_string() || payload["with"].is_array() {
                if payload["ticket"].is_string() {
                    let mut bytes = [0; 12];
                    getrandom::fill(&mut bytes).map_err(|_| bad(STARTING))?;
                    chosen["ticket"] = format!("mov_{}", hex::encode(bytes)).into();
                }
                for field in ["move", "since", "unconfirmed"] {
                    chosen.as_object_mut().expect("move proposal").remove(field);
                }
            }
            if !chosen["with"].is_array() { chosen["with"] = json!([]); }
            answer.keep.payload(chosen.clone())?;
            let payload = &chosen;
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
            let begun = self.0.begin_move(payload, Some(answer.request.caller.clone()), None).await.map_err(bad)?;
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

    fn begin_with_answer<'a>(&'a self, payload: &'a Value, answer: Value) -> Later<'a, Result<Value, Refusal>> {
        Box::pin(async move { self.0.begin_move(payload, None, Some(answer)).await.map_err(bad) })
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
                    // Routes can be attached before the local agent driver
                    // and the peer announcements are ready after a restart.
                    let view = work.peers.view();
                    let started = payload["starting"].as_i64().unwrap_or_else(|| work.peers.now());
                    let feature = if payload["ticket"].is_string() { TOOL_MOVES } else { "moves" };
                    let ready = view.relay_connected && work.list.engine().agent_move().is_some()
                        && (!payload["project"].is_object() || work.list.engine().project_places().is_some())
                        && [&payload["from"], &payload["to"]].into_iter().filter_map(Value::as_str).all(|id| {
                            view.roster.here.as_ref().is_some_and(|key| encode(key) == id)
                                || view.roster.members.iter().any(|peer| encode(&peer.key) == id && view.advertises(&peer.key, feature))
                        });
                    if !ready && work.peers.now().saturating_sub(started) < 60_000 {
                        payload["starting"] = started.into();
                        return Some(payload);
                    }
                    match work.begin_move(&payload, None, None).await {
                        Ok(begun) => return Some(begun),
                        Err(why) => Some(why),
                    }
                } else {
                    match work.how_it_went(&payload).await {
                        Stands::Moving => return Some(payload),
                        Stands::Done(note) => {
                            if payload["direct"] == true && payload["own"] != true {
                                let from = payload["fromName"].as_str().unwrap_or_default();
                                let moved = if payload["project"].is_object() {
                                    " and its project files"
                                } else if payload["bot"] == true {
                                    " with its conversation, files, memory and wake-ups"
                                } else { " and its wake-ups" };
                                let mut line = format!("Moved {what}{moved} from {from} to {to}. Vault items, integrations and browser sign-ins stayed on {from}.");
                                if payload["project"].is_object() { line.push_str(" Other project sessions stayed in place."); }
                                if let Some(note) = note { line.push(' '); line.push_str(&note); }
                                let Some(wake) = work.list.engine().agents_wake_engine() else { return Some(payload) };
                                let saved = wake.keep_unanswered(&kuvo_engine::LateAnswer {
                                    session: payload["asker"].as_str().unwrap_or_default(),
                                    ask: payload["ticket"].as_str().unwrap_or_default(), again: "",
                                    asked: payload["since"].clone(), line: &line, told: "", card: None,
                                }).await;
                                if saved.is_err() { return Some(payload); }
                            }
                            return None;
                        }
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
    fn only_a_known_account_can_say_it_is_signed_in() {
        let rows = vec![json!({"id":"codex-cli","name":"Codex","state":"signedIn"}),
            json!({"id":"claude-code","state":"signedOut","metadata":{"unchecked":true}})];
        assert_eq!(agent_status(&rows, "codex-cli").as_deref(), Some("Codex installed and signed in"));
        assert!(agent_status(&rows, "claude-code").is_none());
        assert!(agent_status(&[], "codex-cli").is_none());
    }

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
