//! The person's bots, for any agent (the family of `skill_read` and `skill_propose`): read them
//! (`bot_read`), propose a new one (`bot_propose`) or a deletion (`bot_delete`), and change or pause
//! one (`bot_change`). A change happens at once and its step carries an Undo. Making and deleting
//! only write a proposal: `BotProposals::apply` does them, and only the person's answer on the
//! card reaches it, in every approval mode.

use http::StatusCode;
use kuvo_engine::folded;
use kuvo_peers::{calls::BOTS_FEATURE, directory::Member};
use kuvo_server::Refusal;
use kuvo_services::proposals::{Answer, Asker, AtOnce, Change, Done, Draft, Later, Named, ProposalKind, Style, View, refused_text};
use serde_json::{Map, Value, json};

use super::{
    Caller, Said,
    calls::{AWAY_WORDS, Keep, Went, name_of},
    refused, said,
};
use crate::work::{Work, unanswering};

pub const KIND: &str = "bot";
const NOT_HERE: &str = "Bots can't be changed from this computer.";
const NEW_BOT: &str = "Tell the user so in words: they can make it in New Bot (+ beside Bots)";
const GONE: &str = "It’s deleted already.";

/// Why one of the bots' doings didn't come about.
struct Failed {
    why: String,
    /// Nothing was done. Otherwise it isn't known: it may have been.
    sure: bool,
}

impl Failed {
    fn sure(why: impl Into<String>) -> Self {
        Self { why: why.into(), sure: true }
    }
}

fn not_created(name: &str) -> Named {
    Named { title: name.into(), declined: format!("The bot {name} wasn’t created."), declined_words: "Not created".into() }
}

fn not_deleted(name: &str) -> Named {
    Named { title: name.into(), declined: format!("The bot {name} wasn’t deleted."), declined_words: "Not deleted".into() }
}

/// One of the person's bots, and the other computer it's on.
struct Found {
    id: String,
    name: String,
    there: Option<Member>,
    row: Value,
}

fn text<'a>(args: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    args.get(field).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty())
}

/// The conversation that calls, itself: never a subagent's, where the person doesn't read.
fn own(caller: Option<&Caller>) -> Option<&Caller> {
    caller.filter(|caller| !caller.data["parentID"].is_string() && !caller.data["metadata"]["kuvo"]["engineFor"].is_string())
}

fn asker(caller: &Caller) -> Asker {
    Asker {
        session: caller.session.clone(),
        bot: caller.bot.as_ref().map(|bot| bot.id.clone()),
        name: caller.bot.is_some().then(|| caller.name.clone()),
    }
}

fn line(key: &str, title: &str, now: &str) -> Change {
    Change { key: key.into(), title: title.into(), now: Some(now.into()), ..Change::default() }
}

/// One fact, whole in `now`; `about` is its icon.
fn fact(key: &str, about: impl Into<String>, title: &str, now: impl Into<String>) -> Change {
    Change { fact: Some(about.into()), ..line(key, title, &now.into()) }
}

/// The lines a card shows of a longer text until the rest is asked for.
const FIRST_LINES: usize = 2;

/// A schedule's words within a sentence ("every Monday at 09:00").
fn within(words: &str) -> String {
    match words.strip_prefix("Every ").map(|rest| format!("every {rest}")).or_else(|| words.strip_prefix("Weekdays").map(|rest| format!("weekdays{rest}"))) {
        Some(words) => words,
        None => words.to_owned(),
    }
}

/// When it works, in one phrase: the first few by name, and how many more.
fn schedule_words(wakes: &[(&str, &str)]) -> Option<String> {
    let (first, more) = wakes.split_at(wakes.len().min(3));
    let mut words: Vec<String> = first.iter().map(|(when, _)| within(when)).collect();
    if !more.is_empty() { words.push(format!("{} more", more.len())); }
    let last = words.pop()?;
    Some(if words.is_empty() { last } else { format!("{} and {last}", words.join(", ")) })
}

fn capital(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

fn wakes_of(plan: &Value) -> Vec<(&str, &str)> {
    plan["wakes"].as_array().into_iter().flatten().filter_map(|wake| Some((wake["words"].as_str()?, wake["note"].as_str()?))).collect()
}

/// What of a new bot is different from how it was proposed before, by its lines' keys.
fn changed_keys(before: &Value, now: &Value) -> Vec<String> {
    let (was, is) = (&before["plan"], &now["plan"]);
    let mut keys: Vec<String> = [("name", "name"), ("job", "job"), ("model", "model"), ("personality", "personality"), ("project", "project")]
        .into_iter().filter(|(field, _)| was[field] != is[field]).map(|(_, key)| key.to_owned()).collect();
    let (then, wakes) = (wakes_of(was), wakes_of(is));
    if then.iter().map(|wake| wake.0).ne(wakes.iter().map(|wake| wake.0)) { keys.push("when".into()); }
    keys.extend((0..wakes.len()).filter(|at| then.get(*at).map(|wake| wake.1) != Some(wakes[*at].1)).map(|at| format!("wake:{at}")));
    if before["computer"]["key"] != now["computer"]["key"] { keys.push("computer".into()); }
    keys
}

/// Those in words: "Changed what it does and when."
fn changed_words(keys: &[String]) -> Option<String> {
    let mut said: Vec<&str> = Vec::new();
    for key in keys {
        let words = match key.as_str() {
            "name" => "its name", "job" => "what it does", "when" => "when", "model" => "its model",
            "personality" => "its personality", "project" => "its project", "computer" => "where it runs",
            _ => "what it’s told each time",
        };
        if !said.contains(&words) { said.push(words); }
    }
    let last = said.pop()?;
    Some(if said.is_empty() { format!("Changed {last}.") } else { format!("Changed {} and {last}.", said.join(", ")) })
}

impl Work {
    /// Bots' proposals are the person's to answer from here on.
    pub fn propose_bots(&self) {
        let Some((proposals, _)) = self.proposing.clone() else { return };
        proposals.register(KIND, std::sync::Arc::new(BotProposals(self.clone())));
        // (An open card says how things are now, so it's read again once a bot is renamed or gone,
        // its agent reads something new or is through with it, a computer goes or comes back, or a
        // usage limit ends.)
        let (work, mut changed, mut sessions) = (self.clone(), self.list.changes(), self.sessions.clone());
        tokio::spawn(async move {
            let mut seen = None;
            loop {
                let open: Vec<Value> = {
                    let asking: std::collections::BTreeSet<String> = proposals.waiting().borrow().iter().map(|ask| ask.session.clone()).collect();
                    asking.iter().flat_map(|session| proposals.open_with(session, KIND)).map(|open| open.payload).collect()
                };
                let undos = proposals.undo_payloads(KIND);
                let mut limit = None;
                if !open.is_empty() || !undos.is_empty() {
                    let mut now: Vec<Value> = work.all_bots().iter().map(|row| json!([row["id"], row["name"]])).collect();
                    for payload in &open {
                        let ends = work.limit_of(payload);
                        limit = limit.into_iter().chain(ends).min();
                        now.push(json!([work.holds(payload).await, work.offline(payload), ends]));
                    }
                    now.extend(undos.iter().map(|payload| json!(work.change_past(payload))));
                    if seen.as_ref() != Some(&now) { proposals.changed(); }
                    seen = Some(now);
                } else {
                    seen = None;
                }
                let wait = std::time::Duration::from_millis(limit.map_or(0, |ends| ends.saturating_sub(kuvo_store::now_ms_u64()) + 500));
                tokio::select! {
                    heard = changed.changed() => if heard.is_err() { return },
                    heard = sessions.changed_beyond_moments() => if !heard { return },
                    () = kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::WorkOfferEnd, wait), if limit.is_some() => {},
                }
            }
        });
    }

    /// Why a new bot can't be said yes to just now: its agent is on something the person wrote
    /// since, which may change it.
    async fn holds(&self, payload: &Value) -> Option<String> {
        if payload["accepted"] == true { return None; }
        let (session, at) = (payload["session"].as_str()?, payload["at"].as_u64()?);
        self.list.engine().reads_since(session, at).await.then(|| match payload["asker"].as_str() {
            Some(name) => format!("{name} is reading your message"),
            None => "Reading your message".into(),
        })
    }

    /// The computer a new bot would run on, while it can't be reached.
    fn offline(&self, payload: &Value) -> Option<String> {
        let member = self.member(payload["computer"]["key"].as_str()?)?;
        let view = self.peers.view();
        let away = !view.relay_connected || matches!(view.standing(member.key, self.peers.now()), kuvo_peers::reach::Standing::Away { .. });
        away.then(|| name_of(&member))
    }

    /// When the usage limit a new bot would start at ends, where this computer knows of one.
    fn limit_of(&self, payload: &Value) -> Option<u64> {
        if !payload["computer"].is_null() { return None; }
        let model = &payload["plan"]["model"];
        let model = unanswering::ModelRef::new(model["providerID"].as_str()?, model["id"].as_str()?);
        unanswering::hold_of(&model, &[], &self.unanswering.now())?.resets()
    }

    fn member(&self, key: &str) -> Option<Member> {
        self.members_now().into_iter().find(|member| kuvo_wire::keys::encode(&member.key) == key)
    }

    fn members_now(&self) -> Vec<Member> {
        self.peers.view().roster.members.clone()
    }

    fn all_bots(&self) -> Vec<Value> {
        let (said, _) = self.list.said();
        ["bots", "elsewhere"].iter().flat_map(|key| said[*key].as_array().cloned().unwrap_or_default())
            .filter(|row| row["unfinished"] != true && row["unlisted"] != true).collect()
    }

    fn found(&self, row: Value) -> Found {
        Found {
            id: row["id"].as_str().unwrap_or_default().to_owned(),
            name: row["name"].as_str().unwrap_or_default().to_owned(),
            there: row["box"].as_str().and_then(|key| self.member(key)),
            row,
        }
    }

    /// The bot an agent names, by name or id; its own where it names none.
    fn bot_named(&self, wanted: Option<&str>, caller: Option<&Caller>) -> Result<Found, String> {
        let own = caller.and_then(|caller| caller.bot.as_ref()).map(|bot| bot.id.clone());
        let Some(wanted) = wanted.map(str::to_owned).or(own) else {
            return Err("Say which bot, by name. bot_read lists them.".into());
        };
        let all = self.all_bots();
        let mut named: Vec<Value> = all.iter().filter(|row| row["id"] == *wanted || row["session"] == *wanted).cloned().collect();
        if named.is_empty() {
            named = all.into_iter().filter(|row| row["name"].as_str().is_some_and(|name| folded(name) == folded(&wanted))).collect();
        }
        match named.len() {
            0 => Err(format!("The user has no bot called {wanted}. bot_read lists them.")),
            1 => Ok(self.found(named.remove(0))),
            _ => {
                let ids: Vec<&str> = named.iter().filter_map(|row| row["id"].as_str()).collect();
                Err(format!("More than one bot is called {wanted}. Use its id: {}.", ids.join(", ")))
            }
        }
    }

    /// One of the bots' own doings (`Bots::for_agent`), on the computer the bot is on.
    async fn bots_do(&self, there: Option<&Member>, caller: Option<&Caller>, what: &str, mut args: Map<String, Value>) -> Result<Value, Failed> {
        args.insert("do".into(), json!(what));
        let Some(peer) = there else {
            return self.list.for_agent(&args).await.map_err(|(_, why)| Failed { why, sure: false });
        };
        let name = name_of(peer);
        let older = format!("{name} can’t do this from here yet: its Kuvo has to update first, or it hasn’t answered since this computer started.");
        if !self.peers.view().advertises(&peer.key, BOTS_FEATURE) {
            return Err(Failed::sure(older));
        }
        let caller = caller.ok_or_else(|| Failed::sure("Only a conversation on this computer can reach another."))?;
        match self.call_peer(peer, "bots", args, caller, Keep::No, None).await {
            Went::Answer(answer) if answer.refused => Err(Failed { why: answer.text, sure: false }),
            Went::Answer(answer) => serde_json::from_str::<Value>(&answer.text).ok().filter(|answer| answer.get("rows").is_none())
                .ok_or_else(|| Failed { why: format!("{name} answered, but its answer was too long to read here."), sure: false }),
            Went::Failed(why) => Err(Failed { why, sure: false }),
            Went::Older => Err(Failed::sure(older)),
            Went::Offline { .. } => Err(Failed::sure(self.offline_words(&name))),
            Went::Away { why, sent: false, .. } if why == AWAY_WORDS => Err(Failed::sure(format!("{name} isn’t answering, so nothing was done. Try again once it’s back."))),
            Went::Away { .. } => Err(Failed { why: format!("{name} didn’t answer in time, so it isn’t certain. Try again: nothing is done twice."), sure: false }),
        }
    }

    pub(super) async fn bot_read_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        if let Some(wanted) = text(args, "bot") {
            let found = match self.bot_named(Some(wanted), caller) {
                Ok(found) => found,
                Err(why) => return refused(why),
            };
            let given = Map::from_iter([("bot".to_owned(), json!(found.id))]);
            return match self.bots_do(found.there.as_ref(), caller, "read", given).await {
                Ok(read) => said(read["text"].as_str().unwrap_or_default()),
                Err(failed) => refused(failed.why),
            };
        }
        let rows: Vec<String> = self.all_bots().iter().map(|row| {
            let mut told = format!("- {} ({})", row["name"].as_str().unwrap_or_default(), row["id"].as_str().unwrap_or_default());
            if let Some(on) = row["computer"].as_str() { told.push_str(&format!(" on {on}")); }
            if let Some(job) = row["job"].as_str().filter(|job| !job.is_empty()) { told.push_str(&format!(": {job}")); }
            if row["paused"] == true { told.push_str(". Paused"); }
            if let Some(at) = row["now"]["finished"].as_f64().and_then(|at| jiff::Timestamp::from_millisecond(at as i64).ok()) {
                told.push_str(&format!(". Last at work {}", at.to_zoned(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d")));
            }
            told
        }).collect();
        said(if rows.is_empty() { "The user has no bots yet.".to_owned() } else { rows.join("\n") })
    }

    pub(super) async fn bot_propose_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let Some((proposals, _)) = &self.proposing else { return refused(NOT_HERE) };
        let Some(caller) = own(caller) else { return refused("Only a conversation on this computer can propose a bot here.") };
        let there = match self.computer_of(args.get("computer")) {
            Ok(there) => there,
            Err(why) => return refused(why),
        };
        // (Proposed before in this conversation, by this name or the one it replaces: the same card,
        // and the same bot.)
        let before = proposals.open_with(&caller.session, KIND).into_iter().filter(|open| open.payload["do"] == "make").find(|open| {
            let name = folded(open.payload["plan"]["name"].as_str().unwrap_or_default());
            [text(args, "replaces"), text(args, "name")].into_iter().flatten().any(|given| folded(given) == name)
        });
        // (Said yes to, and cut short: only that bot is still made from it.)
        if let Some(name) = before.as_ref().map(|before| &before.payload).filter(|before| before["accepted"] == true).and_then(|before| before["plan"]["name"].as_str()) {
            return refused(format!("The user already said yes to {name}, and creating it was cut short: its card finishes it. Tell them to press Create there again; change it after that with bot_change."));
        }
        let mut given = args.clone();
        for field in ["id", "look"] {
            given.remove(field);
            if let Some(kept) = before.as_ref().map(|before| before.payload["plan"][field].clone()).filter(|kept| !kept.is_null()) {
                given.insert(field.into(), kept);
            }
        }
        for not_there in ["computer", "replaces", "why"] {
            given.remove(not_there);
        }
        let plan = match self.bots_do(there.as_ref(), Some(caller), "plan", given).await {
            Ok(plan) => plan,
            Err(Failed { why, .. }) => return refused(match &there {
                Some(peer) => format!("{why} {NEW_BOT}, with {} under Runs on.", name_of(peer)),
                None => why,
            }),
        };
        let name = plan["name"].as_str().unwrap_or_default().to_owned();
        let mut payload = json!({ "do": "make", "session": caller.session, "plan": plan, "at": kuvo_store::now_ms(),
            "asker": caller.bot.is_some().then_some(&caller.name) });
        if let Some(peer) = &there {
            payload["computer"] = json!({ "key": kuvo_wire::keys::encode(&peer.key), "name": name_of(peer) });
        }
        if let Some(before) = &before { payload["changed"] = json!(changed_keys(before, &payload)); }
        let Named { title, declined, declined_words } = not_created(&name);
        let draft = Draft {
            kind: KIND,
            key: format!("bot:{}", payload["plan"]["id"].as_str().unwrap_or_default()),
            title,
            declined,
            declined_words,
            quiet: false,
            reason: text(args, "why").map(str::to_owned),
            payload,
        };
        // (Making the plan took a while: the person may have answered the one before meanwhile.)
        let made = match &before {
            Some(before) => proposals.propose_instead(asker(caller), draft, before).await,
            None => proposals.propose(asker(caller), draft).await,
        };
        match made {
            Ok(made) => said(format!(
                "Asked the user, on a card in this conversation{}. There's no bot until they choose Create; it then starts on its job by itself. You get their answer as a message, so go on or end your turn. If they see no card, their Kuvo is older: point them to New Bot (+ beside Bots).",
                if made.replaced { ", in place of the one you proposed before" } else { "" }
            )),
            Err(why) => refused(why),
        }
    }

    pub(super) async fn bot_delete_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let Some((proposals, _)) = &self.proposing else { return refused(NOT_HERE) };
        let Some(caller) = own(caller) else { return refused("Only a conversation on this computer can propose this here.") };
        let Some(wanted) = text(args, "bot") else { return refused("Say which bot, by name. bot_read lists them.") };
        let found = match self.bot_named(Some(wanted), Some(caller)) {
            Ok(found) => found,
            Err(why) => return refused(why),
        };
        let Named { title, declined, declined_words } = not_deleted(&found.name);
        let draft = Draft {
            kind: KIND,
            key: format!("bot:{}", found.id),
            title,
            declined,
            declined_words,
            quiet: false,
            reason: text(args, "why").map(str::to_owned),
            payload: json!({ "do": "delete", "bot": found.id }),
        };
        match proposals.propose(asker(caller), draft).await {
            Ok(_) => said("Asked the user, on a card in this conversation. It isn't deleted until they say so there. You get their answer as a message, so go on or end your turn. If they see no card, their Kuvo is older: they can delete it from its menu under Bots."),
            Err(why) => refused(why),
        }
    }

    pub(super) async fn bot_change_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let Some((proposals, _)) = &self.proposing else { return refused(NOT_HERE) };
        let Some(caller) = own(caller) else { return refused("Only a conversation on this computer can change a bot here.") };
        if !self.list.engine().can_change_job(&caller.session).await {
            return refused("Only the user can change a bot: ask them, and change it when they answer.");
        }
        let found = match self.bot_named(text(args, "bot"), Some(caller)) {
            Ok(found) => found,
            Err(why) => return refused(why),
        };
        let mut given = args.clone();
        given.remove("session");
        given.insert("bot".into(), json!(found.id));
        let done = match self.bots_do(found.there.as_ref(), Some(caller), "change", given).await {
            Ok(done) => done,
            Err(Failed { why, .. }) => return refused(match &found.there {
                Some(_) => format!("{why} The user can also change it on its page."),
                None => why,
            }),
        };
        // (A new name: its line says whose it was.)
        let name = done["name"].as_str().unwrap_or(&found.name).to_owned();
        let named = done["was"]["name"].as_str().unwrap_or(&name).to_owned();
        let look = found.row.get("look").cloned();
        let short = |value: &Value| kuvo_peers::calls::plain(value.as_str().unwrap_or_default(), 80);
        let (mut steps, mut told, mut lost) = (Vec::new(), Vec::new(), Map::new());
        let mut why_lost = None;
        // (One field a line, so that each goes back by itself.)
        for each in done["changes"].as_array().into_iter().flatten() {
            let key = each["key"].as_str().unwrap_or_default();
            let (words, undo) = changed_line(key, &each["now"], &done["now"][key]);
            let only = |of: &str| json!({ (key): done[of][key] });
            let payload = json!({ "bot": found.id, "name": named, "was": only("was"), "now": only("now"), "wasWords": each["was"], "session": caller.session });
            let change = Change {
                key: key.to_owned(),
                title: each["title"].as_str().unwrap_or_default().to_owned(),
                style: if each["style"] == "markdown" { Style::Markdown } else { Style::Line },
                was: each["was"].as_str().map(str::to_owned),
                now: each["now"].as_str().map(str::to_owned),
                ..Change::default()
            };
            // (A job shows the lines that differ; the rest is said by the line itself.)
            let changes = if key == "job" { vec![kuvo_services::proposals::changed(change, each["was"].as_str())] } else { Vec::new() };
            let kept = if why_lost.is_some() { Err(String::new()) } else {
                proposals.done_at_once(asker(caller), AtOnce {
                    kind: KIND, title: named.clone(), words, look: look.clone(), undo, changes,
                    open: Some(format!("bot:{}", found.id)), payload,
                })
            };
            match kept {
                Ok(step) => {
                    steps.push(step);
                    told.push(match key { "job" => "its job".to_owned(), _ => format!("{} “{}”, was “{}”", each["title"].as_str().unwrap_or_default().to_lowercase(), short(&each["now"]), short(&each["was"])) });
                }
                Err(why) => {
                    why_lost.get_or_insert(why);
                    lost.insert(key.to_owned(), json!(null));
                }
            }
        }
        // (Without its Undo a change doesn't stay.)
        let mut stopped = done["stopped"].as_str().map(|why| format!(" The rest wasn't changed: {why}")).unwrap_or_default();
        if let Some(why) = why_lost {
            let of = |of: &str| Value::Object(lost.keys().map(|key| (key.clone(), done[of][key].clone())).collect());
            let fields = lost.keys().cloned().collect::<Vec<_>>().join(", ");
            let back = self.take_back(found.there.as_ref(), Some(caller), &json!({ "bot": found.id, "was": of("was"), "now": of("now") })).await;
            let said = match back {
                Ok(_) => format!("{why} So this wasn't changed: {fields}."),
                Err(failed) => format!("{why} This is changed, and couldn't be changed back: {fields}. {} Tell the user.", failed.why),
            };
            if steps.is_empty() { return refused(said); }
            stopped.push_str(&format!(" {said}"));
        }
        let mut answer = said(format!("Changed {name}: {}. The user sees that here and can undo it.{stopped}", told.join("; ")));
        answer.wake.changed = Some(json!(steps));
        answer
    }

    async fn take_back(&self, there: Option<&Member>, caller: Option<&Caller>, payload: &Value) -> Result<Value, Failed> {
        let given = Map::from_iter(["bot", "was", "now"].map(|field| (field.to_owned(), payload[field].clone())));
        self.bots_do(there, caller, "undo", given).await
    }

    /// The conversation a card is in, as its calls to another computer are made for it.
    async fn asking(&self, session: &str) -> Option<Caller> {
        let finder = self.list.engine().work_engine();
        self.root_of(&finder, Some(session)).await.map(|(session, data, agents)| self.caller_of(session, data, agents))
    }

    async fn new_bot_view(&self, payload: &Value) -> Result<View, String> {
        let plan = &payload["plan"];
        let field = |key: &str| plan[key].as_str();
        let name = field("name").ok_or("Kuvo couldn't read this proposal.")?;
        // (Said yes to, and cut short: what was said yes to is what's made.)
        let accepted = payload["accepted"] == true;
        let mut changes = vec![
            Change { style: Style::Title, editable: !accepted, ..line("name", "Name", name) },
            Change { style: Style::Markdown, editable: !accepted, first: Some(FIRST_LINES), ..line("job", "Job", plan["job"]["details"].as_str().unwrap_or_default()) },
        ];
        let wakes = wakes_of(plan);
        let limit = self.limit_of(payload).and_then(|ends| {
            let zone = kuvo_store::time_labels::display_zone(&self.home);
            kuvo_store::time_labels::card_moment(ends, kuvo_store::now_ms_u64(), &zone).map(|at| at.words)
        });
        let starts = limit.as_ref().map_or_else(|| "Starts now".to_owned(), |at| format!("Starts {}{at}", if at.contains(' ') { "" } else { "at " }));
        changes.push(fact("when", "time", "Works", match schedule_words(&wakes) {
            Some(then) => format!("{starts}, then {then}"),
            None => starts,
        }));
        let provider = plan["model"]["providerID"].as_str().unwrap_or_default();
        let model = field("modelWords").unwrap_or_default();
        let model = model.strip_suffix(" · Default").unwrap_or(model);
        let account = kuvo_services::account_names::work_title(provider, "", None);
        changes.push(fact("model", format!("model:{provider}"), "Model", match limit {
            Some(at) => format!("{} at its usage limit until {at}", if account.is_empty() { format!("{model} is") } else { format!("Your {account} account is") }),
            None if account.is_empty() => format!("Uses {model}"),
            None => format!("Uses your {account} account with {model}"),
        }));
        // (What it's told each time, whole: the person says yes to that too.)
        let one = wakes.len() == 1;
        changes.extend(wakes.iter().enumerate().map(|(at, (when, note))| {
            let title = if one { "Told each time".to_owned() } else { format!("Told {}", within(when)) };
            Change { style: Style::Text, first: Some(FIRST_LINES), ..line(&format!("wake:{at}"), &title, note) }
        }));
        let more = |change: Change| Change { more: true, ..change };
        if let Some(words) = field("personalityWords") { changes.push(more(fact("personality", "personality", "Personality", format!("Personality: {words}")))); }
        if let Some(words) = field("projectWords") { changes.push(more(fact("project", "project", "Project", format!("Works in {words}")))); }
        let there = payload["computer"]["name"].as_str();
        if there.is_some() || !self.members_now().is_empty() {
            changes.push(more(fact("computer", "computer", "Runs on", format!("Runs on {}", there.unwrap_or(&self.own_name())))));
        }
        let different: Vec<String> = payload["changed"].as_array().into_iter().flatten().filter_map(|key| key.as_str().map(str::to_owned)).collect();
        for change in &mut changes {
            change.changed = different.contains(&change.key);
            // (What's different isn't behind Details.)
            change.more &= !change.changed;
        }
        let left = payload["computer"]["key"].as_str().is_some_and(|key| self.member(key).is_none());
        let taken = self.all_bots().iter().any(|row| row["id"] != plan["id"] && row["name"].as_str().is_some_and(|each| folded(each) == folded(name)));
        let offline = self.offline(payload);
        let there_now = accepted && self.all_bots().iter().any(|row| row["id"] == plan["id"]);
        Ok(View {
            named: Some(if there_now {
                Named { title: name.into(), declined: format!("You left the bot {name} as it is: it’s there, but it may not have started on its job."), declined_words: "Left as it is".into() }
            } else {
                not_created(name)
            }),
            base: if accepted { "accepted" } else { "" }.into(),
            line: Some("New bot".into()),
            look: Some(plan["look"].clone()),
            verb: (!left && offline.is_none()).then(|| "Create".to_owned()),
            holds: self.holds(payload).await,
            in_place: true,
            note: (!accepted).then(|| changed_words(&different).unwrap_or_else(|| "To change something, say so below or edit it here.".into())),
            warning: taken.then(|| format!("You already have a bot called {name}.")),
            stale: if left {
                Some(format!("{} isn’t one of your computers any more. Ask for the bot on another.", there.unwrap_or("That computer")))
            } else if let Some(there) = offline {
                Some(format!("{there} is offline. Create comes back once it’s connected, or ask for the bot on another computer."))
            } else {
                accepted.then(|| "Creating it was cut short. Create finishes it.".into())
            },
            changes,
            ..View::default()
        })
    }

    fn deletion_view(&self, payload: &Value) -> View {
        let row = self.all_bots().into_iter().find(|row| row["id"] == payload["bot"]);
        let shown = View { line: Some("Delete bot".into()), destructive: true, ..View::default() };
        let Some(row) = row else {
            return View { stale: Some(GONE.into()), base: "gone".into(), ..shown };
        };
        let found = self.found(row);
        let takes: Vec<&str> = found.row["deletes"].as_array().into_iter().flatten().filter_map(|line| line["words"].as_str()).collect();
        let mut changes = vec![Change { style: Style::Text, ..line("deletes", "What goes", &takes.join("\n")) }];
        if let Some(on) = found.row["computer"].as_str() { changes.insert(0, line("computer", "Runs on", on)); }
        View {
            asks: Some((format!("Delete {}?", found.name), "This can’t be undone.".into())),
            look: found.row.get("look").cloned(),
            verb: Some("Delete".into()),
            reject: Some("Keep".into()),
            named: Some(not_deleted(&found.name)),
            base: found.name,
            changes,
            ..shown
        }
    }

    async fn make_proposed(&self, payload: &Value, answer: &Answer) -> Result<Done, Refusal> {
        let mut plan = payload["plan"].clone();
        let again = payload["accepted"] == true;
        if let Some(name) = answer.edited.get("name") {
            let name = crate::bots::here::plain_name(name);
            if name.is_empty() { return Err(refused_text("name", kuvo_protocol::bot_words::NEEDS_NAME)); }
            plan["name"] = json!(name);
        }
        if let Some(job) = answer.edited.get("job") {
            if job.trim().is_empty() { return Err(refused_text("job", "Say what it does.")); }
            plan["job"] = json!({ "details": job });
        }
        let there = match payload["computer"]["key"].as_str() {
            None => None,
            Some(key) => Some(self.member(key).ok_or_else(|| Refusal::new(StatusCode::CONFLICT, "That isn’t one of your computers any more."))?),
        };
        let caller = self.asking(payload["session"].as_str().unwrap_or_default()).await;
        // What's made is kept first: cut short, it's this that's finished, not what the card said
        // before the person changed it. Where it's certain that there's no bot, it's theirs to
        // change again.
        let mut accepted = payload.clone();
        accepted["plan"] = plan.clone();
        accepted["accepted"] = json!(true);
        if !answer.edited.is_empty() { accepted["edited"] = json!(true); }
        if !again { answer.keep.payload(accepted.clone())?; }
        let given = Map::from_iter([("plan".to_owned(), plan.clone())]);
        let refuse = |why: String| Err(Refusal::new(StatusCode::CONFLICT, why));
        match self.bots_do(there.as_ref(), caller.as_ref(), "make", given).await {
            Ok(made) if made["made"] == false => {
                let open = if again { let mut open = payload.clone(); open["accepted"] = json!(false); open } else { payload.clone() };
                answer.keep.payload(open)?;
                return refuse(made["why"].as_str().unwrap_or("The bot couldn’t be made. Try again.").to_owned());
            }
            Ok(_) => {}
            Err(failed) => {
                if failed.sure && !again { answer.keep.payload(payload.clone())?; }
                return refuse(failed.why);
            }
        }
        let name = plan["name"].as_str().unwrap_or_default();
        let id = plan["id"].as_str().unwrap_or_default();
        let on = there.as_ref().map(|peer| format!(" on {}", name_of(peer))).unwrap_or_default();
        let when = schedule_words(&wakes_of(&plan)).map(|when| capital(&when));
        let runs = (there.is_some() || !self.members_now().is_empty()).then(|| there.as_ref().map_or_else(|| self.own_name(), name_of));
        let fixed = if accepted["edited"] != true { "" } else { " The user changed the text first: bot_read has it." };
        Ok(Done {
            line: format!("You created the bot {name}."),
            words: "Created. It’s starting on its job.".into(),
            title: Some(name.to_owned()),
            look: None,
            open: Some(format!("bot:{id}")),
            brief: Some(match (when, runs) {
                (Some(when), Some(on)) => format!("{when}, on {on}"),
                (Some(when), None) => when,
                (None, Some(on)) => format!("On {on}"),
                (None, None) => "Your bot".into(),
            }),
            told: format!("Created the bot {name} ({id}){on}. It started on its job by itself: don't send it the job.{fixed}"),
        })
    }

    async fn delete_proposed(&self, payload: &Value, answer: &Answer) -> Result<Done, Refusal> {
        // (The name they saw: an answer to an older one isn't taken.)
        let name = answer.base.as_str();
        let waits = match self.list.delete_for(payload["bot"].as_str().unwrap_or_default(), &answer.request.caller).await {
            Ok(waits) => waits,
            // (Gone already: a first answer that was cut short.)
            Err((404, _)) => false,
            Err((status, why)) => {
                let status = if status == 503 { StatusCode::SERVICE_UNAVAILABLE } else { StatusCode::CONFLICT };
                return Err(Refusal::new(status, why));
            }
        };
        let words = if waits { "Deleted. It goes from its computer once that’s connected." } else { "Deleted." };
        Ok(Done {
            line: format!("You deleted the bot {name}."),
            words: words.into(),
            title: None,
            look: None,
            open: None,
            brief: None,
            told: format!("The user deleted the bot {name}."),
        })
    }

    /// Why a change by an agent can't be taken back any more, as far as this computer knows: of a
    /// bot on another one, its name and whether it's paused; the rest is checked there once asked.
    fn change_past(&self, payload: &Value) -> Option<String> {
        let id = payload["bot"].as_str()?;
        let Some(row) = self.all_bots().into_iter().find(|row| row["id"] == id) else {
            return Some("Isn’t there any more".into());
        };
        let (key, now) = payload["now"].as_object()?.iter().next()?;
        let is = if row["box"].is_null() { self.list.field_for_agent(id, key)? } else { row.get(key.as_str()).filter(|_| matches!(key.as_str(), "name" | "paused"))?.clone() };
        if &is == now { return None; }
        Some(match key.as_str() {
            "job" => "Job was changed again since",
            "model" => "Model was changed again since",
            "personality" => "Personality was changed again since",
            "name" => "Name was changed again since",
            _ if is == true => "Paused again since",
            _ => "Resumed since",
        }.into())
    }

    async fn undo_change(&self, payload: &Value) -> Result<Done, Refusal> {
        let no = |why: String| Refusal::new(StatusCode::CONFLICT, why);
        let id = payload["bot"].as_str().unwrap_or_default();
        let found = self.bot_named(Some(id), None).map_err(|_| Refusal::new(StatusCode::NOT_FOUND, "That bot isn’t there any more."))?;
        let caller = self.asking(payload["session"].as_str().unwrap_or_default()).await;
        let done = self.take_back(found.there.as_ref(), caller.as_ref(), payload).await.map_err(|failed| no(failed.why))?;
        let name = done["name"].as_str().unwrap_or(&found.name).to_owned();
        Ok(Done {
            line: format!("You undid the change to {name}."),
            words: undone_line(payload),
            title: Some(name.clone()),
            look: found.row.get("look").cloned(),
            open: Some(format!("bot:{id}")),
            brief: None,
            told: format!("The user undid your change to the bot {name}: it's as it was. Don't change it again unless they ask."),
        })
    }
}

/// What a change's line says under the bot's name, and what its way back is called.
fn changed_line(key: &str, words: &Value, value: &Value) -> (String, &'static str) {
    let words = words.as_str().unwrap_or_default();
    match key {
        "job" => ("Job changed".into(), "Undo"),
        "name" => (format!("Now called {words}"), "Undo"),
        "model" => (format!("Now uses {}", usual(words)), "Undo"),
        "personality" if value.is_null() => ("Has no personality now".into(), "Undo"),
        "personality" => (format!("Now has the personality {words}"), "Undo"),
        _ if value == true => ("Paused. It won’t start by itself.".into(), "Resume"),
        _ => ("No longer paused".into(), "Undo"),
    }
}

/// The line once it's taken back.
fn undone_line(payload: &Value) -> String {
    let words = payload["wasWords"].as_str().unwrap_or_default();
    let Some((key, was)) = payload["was"].as_object().and_then(|was| was.iter().next()) else { return "As it was".into() };
    match key.as_str() {
        "job" => "Job is as it was".into(),
        "name" => "Has its name back".into(),
        "model" => format!("Uses {} again", usual(words)),
        "personality" if was.is_null() => "Has no personality again".into(),
        "personality" => format!("Has the personality {words} again"),
        _ if was == true => "Paused again".into(),
        _ => "No longer paused".into(),
    }
}

/// A model's words, without an effort that's only the usual one.
fn usual(words: &str) -> &str {
    words.strip_suffix(" · Default").unwrap_or(words)
}

/// The bots' kind of proposal.
struct BotProposals(Work);

impl ProposalKind for BotProposals {
    fn view<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<View, String>> {
        Box::pin(async move {
            match payload["do"].as_str() {
                Some("make") => self.0.new_bot_view(payload).await,
                Some("delete") => Ok(self.0.deletion_view(payload)),
                _ => Err("Kuvo couldn't read this proposal.".into()),
            }
        })
    }

    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            match payload["do"].as_str() {
                Some("make") => self.0.make_proposed(payload, &answer).await,
                Some("delete") => self.0.delete_proposed(payload, &answer).await,
                _ => Err(Refusal::new(StatusCode::CONFLICT, "Kuvo couldn't read this proposal.")),
            }
        })
    }

    fn undo<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(self.0.undo_change(payload))
    }

    fn past(&self, payload: &Value) -> Option<String> {
        self.0.change_past(payload)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(job: &str, wakes: &[(&str, &str)], on: Option<&str>) -> Value {
        let wakes: Vec<Value> = wakes.iter().map(|(when, note)| json!({ "words": when, "note": note })).collect();
        json!({ "plan": { "name": "Digest", "job": { "details": job }, "wakes": wakes }, "computer": { "key": on } })
    }

    #[test]
    fn a_new_bot_proposed_again_says_what_is_different() {
        let before = payload("Ten lines", &[("Every Monday at 09:00", "Sum it up")], None);
        assert_eq!(changed_words(&changed_keys(&before, &before)), None);
        let now = payload("Five lines", &[("Every Friday at 16:00", "Sum it up")], None);
        let keys = changed_keys(&before, &now);
        assert_eq!(keys, ["job", "when"]);
        assert_eq!(changed_words(&keys).as_deref(), Some("Changed what it does and when."));
        // Told something else, on another computer, and once more a day.
        let now = payload("Ten lines", &[("Every Monday at 09:00", "In five lines"), ("Every day at 08:00", "Look for fixes")], Some("k"));
        let keys = changed_keys(&before, &now);
        assert_eq!(keys, ["when", "wake:0", "wake:1", "computer"]);
        assert_eq!(changed_words(&keys).as_deref(), Some("Changed when, what it’s told each time and where it runs."));
    }

    #[test]
    fn when_it_works_is_one_phrase() {
        let said = |wakes: &[&str]| schedule_words(&wakes.iter().map(|when| (*when, "")).collect::<Vec<_>>());
        assert_eq!(said(&[]), None);
        assert_eq!(said(&["Every Monday at 09:00"]).as_deref(), Some("every Monday at 09:00"));
        assert_eq!(said(&["Weekdays at 08:00", "Every Friday at 16:00"]).as_deref(), Some("weekdays at 08:00 and every Friday at 16:00"));
        assert_eq!(said(&["Every hour", "Every day", "Every Monday", "Every Friday", "Every Sunday"]).as_deref(),
            Some("every hour, every day, every Monday and 2 more"));
    }
}
