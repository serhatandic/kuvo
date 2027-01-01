//! The person's bots, for any agent (the family of `skill_read` and `skill_propose`): read them
//! (`bot_read`), propose a new one (`bot_propose`) or a deletion (`bot_delete`), and change or pause
//! one (`bot_change`). Requested creations and job replacements can use the
//! same Undo as edits. Deletion still takes the person's answer on a card.

mod created;
mod remote;

use http::StatusCode;
use kuvo_engine::{ProposalPress, folded};
use kuvo_peers::{calls::{AGENT_LOOK, BOTS_FEATURE, DELETE_NAMED, JOB_ASKS, REQUESTED_BOTS}, directory::Member, reach::Standing};
use kuvo_server::Refusal;
use kuvo_services::proposals::{Answer, Asker, AtOnce, Change, Done, Draft, Later, Named, Offered, ProposalKind, Row, Style, Then, View, refused_text};
use kuvo_setup::bot_suggestions::{self, Suggestions};
use serde_json::{Map, Value, json};

use super::{
    Caller, Said,
    calls::{Keep, Unanswered, Went, name_of},
    refused, said,
};
use crate::work::{Work, unanswering};

pub const KIND: &str = "bot";
/// The title of the line that suggests one.
const SUGGESTED: &str = "A bot could do this";
const NOT_HERE: &str = "Bots can't be changed from this computer.";
const NEW_BOT: &str = "Tell the user so in words: they can make it in New Bot, under the + in the sidebar";
const GONE: &str = "It’s deleted already.";
/// How many bots one card can propose.
const MOST: usize = 8;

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

/// The bots an open card would make.
fn members(payload: &Value) -> Vec<Value> {
    match payload["do"].as_str() {
        Some("make") => vec![payload.clone()],
        Some("team") => payload["members"].as_array().cloned().unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn pending(member: &Value) -> bool {
    member["made"] != true && member["out"] != true
}

fn name_in(member: &Value) -> String {
    folded(member["plan"]["name"].as_str().unwrap_or_default())
}

/// "Mira, Digest and Scout".
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// How a team's card is called, and what's said once it's put away: also after some were made.
fn not_created_team(members: &[Value]) -> Named {
    let names = |made: bool| -> Vec<String> {
        members.iter().filter(|member| member["out"] != true && (member["made"] == true) == made).filter_map(|member| member["plan"]["name"].as_str().map(str::to_owned)).collect()
    };
    let (made, not) = (names(true), names(false));
    let all = made.len() + not.len();
    if made.is_empty() {
        return Named { title: format!("{all} new bots"), declined: format!("The bots {} weren’t created.", listed(&not)), declined_words: "Not created".into() };
    }
    let were = if not.len() == 1 { "wasn’t" } else { "weren’t" };
    Named {
        title: format!("{} of {all} bots created", made.len()),
        declined: format!("You created {}. {} {were} created.", listed(&made), listed(&not)),
        declined_words: format!("{} {were} created", listed(&not)),
    }
}

/// The first line a job says something in, without its list's mark; a heading only where there's
/// nothing else.
fn first_line(job: &str) -> String {
    let said = |heading: bool| job.lines().filter(|line| line.trim_start().starts_with('#') == heading)
        .map(|line| line.trim_start_matches(['#', '-', '*', '>', ' ', '\t']).trim()).find(|line| !line.is_empty());
    said(false).or_else(|| said(true)).unwrap_or_default().to_owned()
}

/// Whose model a bot uses, within a sentence ("your Claude account").
fn account_of(plan: &Value) -> String {
    let account = kuvo_services::account_names::work_title(plan["model"]["providerID"].as_str().unwrap_or_default(), "", None);
    if account.is_empty() { usual(plan["modelWords"].as_str().unwrap_or_default()).to_owned() } else { format!("your {account} account") }
}

/// Which bots of a team aren't made, and why: those with one reason, together.
fn not_made(failures: &[(String, String)]) -> Option<String> {
    let mut whys: Vec<(&str, Vec<String>)> = Vec::new();
    for (name, why) in failures {
        match whys.iter_mut().find(|(each, _)| each == why) {
            Some((_, names)) => names.push(name.clone()),
            None => whys.push((why, vec![name.clone()])),
        }
    }
    (!whys.is_empty()).then(|| whys.iter().map(|(why, names)| format!("{} couldn’t be made: {why}", listed(names))).collect::<Vec<_>>().join(" "))
}

/// One new bot, as its card says it.
struct NewBot {
    name: String,
    look: Value,
    accepted: bool,
    /// What's different from how it was proposed before, by the lines' keys.
    different: Vec<String>,
    /// Why it can't be made now.
    stops: Option<String>,
    taken: bool,
    changes: Vec<Change>,
}

/// Another job in place of a bot's own, as its card is called.
fn job_kept(name: &str) -> Named {
    Named { title: name.into(), declined: format!("{name} kept its job."), declined_words: "Kept its job".into() }
}

/// A job's text, or its line where that's all of it.
fn job_text(job: &Value) -> &str {
    match job["details"].as_str() {
        Some(details) if !details.is_empty() => details,
        _ => job["line"].as_str().unwrap_or_default(),
    }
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

// Lists keep their standing through a brief disconnect. An action that
// needs the owner must also heed a disconnect the relay already reported.
fn offline(view: &kuvo_peers::setup_lists::View, peer: &Member, standing: Standing) -> bool {
    !view.relay_connected || (view.away(&peer.key) || standing.away()) && !view.wakes_by_itself(&peer.key)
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
        child: caller.child.clone(),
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
    let mut keys: Vec<String> = [("name", "name"), ("look", "look"), ("job", "job"), ("model", "model"), ("personality", "personality"), ("project", "project")]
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
            "name" => "its name", "look" => "its look", "job" => "what it does", "when" => "when", "model" => "its model",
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
            let mut preferences = work.suggestions.as_ref().map(|settings| settings.subscribe());
            let mut peers = work.peers.clone();
            let mut waiting = proposals.waiting();
            loop {
                let open: Vec<Value> = {
                    let asking: std::collections::BTreeSet<String> = waiting.borrow().iter().map(|ask| ask.session.clone()).collect();
                    asking.iter().flat_map(|session| proposals.open_with(session, KIND)).map(|open| open.payload).collect()
                };
                let mut watch_owner = false;
                let undos = proposals.undo_payloads(KIND);
                let mut limit = None;
                if !open.is_empty() || !undos.is_empty() {
                    let mut now: Vec<Value> = work.all_bots().iter().map(|row| json!([row["id"], row["name"], row["box"]])).collect();
                    for payload in &open {
                        if payload["do"] == "delete" || payload["do"] == "job" {
                            watch_owner = true;
                            let view = if payload["do"] == "delete" { work.deletion_view(payload) } else { work.job_view(payload) };
                            now.push(json!([view.base, view.stale]));
                        }
                        now.push(json!(work.holds(payload).await));
                        for member in members(payload) {
                            watch_owner |= member["computer"]["key"].is_string();
                            let ends = work.limit_of(&member);
                            limit = limit.into_iter().chain(ends).min();
                            now.push(json!([work.offline(&member), ends]));
                        }
                    }
                    now.extend(undos.iter().map(|payload| json!(work.change_past(payload))));
                    if seen.as_ref() != Some(&now) { proposals.changed(); }
                    seen = Some(now);
                } else {
                    seen = None;
                }
                let wait = std::time::Duration::from_millis(limit.map_or(0, |ends| ends.saturating_sub(kuvo_store::now_ms_u64()) + 500));
                tokio::select! {
                    _ = async {
                        match &mut preferences {
                            Some(changes) => { let _ = changes.changed().await; }
                            None => std::future::pending::<()>().await,
                        }
                    } => proposals.changed(),
                    heard = waiting.changed() => if heard.is_err() { return },
                    heard = peers.changed(), if watch_owner => if heard.is_err() { return },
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
        offline(&view, &member, view.standing(member.key, self.peers.now())).then(|| name_of(&member))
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
            Went::Away { why: Unanswered::Away, sent: false, .. } => Err(Failed::sure(format!("{name} isn’t answering, so nothing was done. Try again once it’s back."))),
            Went::Away { why: Unanswered::Sandbox, sent: false, .. } => Err(Failed::sure(Unanswered::Sandbox.advice(&name, "nothing was done"))),
            Went::Away { .. } => Err(Failed { why: format!("{name} didn’t answer in time, so it isn’t certain. Try again: nothing is done twice."), sure: false }),
        }
    }

    fn look_waits(&self, found: &Found) -> Option<String> {
        let peer = found.there.as_ref()?;
        let view = self.peers.view();
        let name = name_of(peer);
        if !view.advertises(&peer.key, AGENT_LOOK) {
            return Some(format!("waiting for Kuvo on {name} to update"));
        }
        (found.row["waiting"] == true || view.rental_asleep(&peer.key) || view.listed_away(&peer.key, self.peers.now())
            || view.away(&peer.key) || !view.relay_connected).then(|| format!("waiting for {name}"))
    }

    pub(super) async fn bot_read_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        if let Some(wanted) = text(args, "bot") {
            let found = match self.bot_named(Some(wanted), caller) {
                Ok(found) => found,
                Err(why) => return refused(why),
            };
            if let Some(peer) = &found.there {
                let view = self.peers.view();
                let note = self.standby_copy(peer).or_else(|| {
                    (view.listed_away(&peer.key, self.peers.now()) || view.away(&peer.key)).then(|| "away, last known".into())
                });
                if note.is_some() || found.row["waiting"] == true {
                    let note = note.unwrap_or_else(|| "last known".into());
                    let job = found.row["job"].as_str().unwrap_or_default();
                    let state = if found.row["waiting"] == true { "Including waiting edits." } else { "Only the last listing is kept here." };
                    return said(format!("{} ({}) on {} ({note}). {job} {state}\n{}",
                        found.name, found.id, name_of(peer), self.list.look_for_agent(&found.row["look"])));
                }
            }
            let given = Map::from_iter([("bot".to_owned(), json!(found.id))]);
            return match self.bots_do(found.there.as_ref(), caller, "read", given).await {
                Ok(read) => {
                    let mut words = read["text"].as_str().unwrap_or_default().to_owned();
                    if let Some(peer) = &found.there && !self.peers.view().advertises(&peer.key, AGENT_LOOK) {
                        words.push_str(&format!("\nLast known here. Look edits wait for an update.\n{}", self.list.look_for_agent(&found.row["look"])));
                    }
                    said(words)
                }
                Err(failed) => refused(failed.why),
            };
        }
        let rows: Vec<String> = self.all_bots().iter().map(|row| {
            let mut told = format!("- {} ({})", row["name"].as_str().unwrap_or_default(), row["id"].as_str().unwrap_or_default());
            if let Some(on) = row["computer"].as_str() { told.push_str(&format!(" on {on}")); }
            if let Some(note) = row["box"].as_str().and_then(|key| self.member(key)).and_then(|peer| self.standby_copy(&peer)) {
                told.push_str(&format!(" ({note})"));
            }
            if let Some(job) = row["job"].as_str().filter(|job| !job.is_empty()) { told.push_str(&format!(": {job}")); }
            if row["paused"] == true { told.push_str(". Paused"); }
            if let Some(at) = row["now"]["finished"].as_f64().and_then(|at| jiff::Timestamp::from_millisecond(at as i64).ok()) {
                told.push_str(&format!(". Last at work {}", at.to_zoned(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d")));
            }
            told
        }).collect();
        said(if rows.is_empty() { "The user has no bots yet.".to_owned() } else { rows.join("\n") })
    }

    pub(super) async fn bot_propose_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>, request: Option<&str>) -> Said {
        let Some((proposals, _)) = &self.proposing else { return refused(NOT_HERE) };
        let Some(caller) = own(caller) else { return refused("Only a conversation on this computer can propose a bot here.") };
        let suggest = match text(args, "suggest") {
            None => None,
            Some(why) => match self.may_suggest(args.get("new_subject") == Some(&json!(true))) {
                Ok(_) => Some(why),
                Err(why) => return said(why),
            },
        };
        let mut given: Vec<Map<String, Value>> = match args.get("bots") {
            None | Some(Value::Null) => vec![args.clone()],
            Some(bots) => match bots.as_array().and_then(|bots| bots.iter().map(|bot| bot.as_object().cloned()).collect::<Option<Vec<_>>>()) {
                Some(bots) if (1..=MOST).contains(&bots.len()) => bots,
                Some(_) => return refused(format!("Propose 1 to {MOST} bots at once.")),
                None => return refused("Give each of the bots as an object, with a name and a job."),
            },
        };
        for one in &mut given {
            if let Err(why) = self.list.prepare_look(one) { return refused(why); }
        }
        // Assign previous rows before planning. A rename owns its old row, even if another
        // teammate takes that name earlier in the list.
        let mut renamed = std::collections::BTreeSet::new();
        for old in given.iter().filter_map(|one| text(one, "replaces")).map(folded) {
            if !renamed.insert(old) { return refused("Only one bot can replace each previous bot."); }
        }
        let previous = |one: &Map<String, Value>| text(one, "replaces").map(folded)
            .or_else(|| text(one, "name").map(folded).filter(|name| !renamed.contains(name)));
        let matches = |member: &Value| given.iter().any(|one| previous(one) == Some(name_in(member)));
        for (at, one) in given.iter().enumerate() {
            let name = text(one, "name").map(folded);
            if name.is_some() && given[..at].iter().any(|other| text(other, "name").map(folded) == name) {
                return refused("Give each bot a name of its own.");
            }
        }
        // (Proposed before in this conversation, by one of these names or the one it replaces: the
        // same card, and the same bots.)
        let before = proposals.open_with(&caller.session, KIND).into_iter().find(|open| {
            suggest.is_none() && members(&open.payload).iter().any(matches)
        });
        // (Said yes to, and cut short: only those bots are still made from it.)
        if let Some(before) = before.as_ref().filter(|before| before.payload["accepted"] == true) {
            let left: Vec<String> = members(&before.payload).iter().filter(|member| pending(member))
                .filter_map(|member| member["plan"]["name"].as_str().map(str::to_owned)).collect();
            return refused(format!("The user already said yes to {}, and creating it was cut short: its card finishes it. Tell them to press the button there again; change it after that with bot_change.", listed(&left)));
        }
        let kept = before.as_ref().map(|before| members(&before.payload)).unwrap_or_default();
        // (Some of a team are there already, and the rest couldn't be made.)
        if let Some(there) = kept.iter().find(|member| member["made"] == true && matches(member)) {
            return refused(format!("{} is there already: change it with bot_change, and propose only the others again.", there["plan"]["name"].as_str().unwrap_or_default()));
        }
        // (One of a team, proposed again alone: the others stay as they are.)
        let others = (args.get("bots").is_none_or(Value::is_null) && kept.len() > 1).then(|| kept.clone());
        // One plan for the whole team. If any owner needs cards, let
        // every owner plan it for the same card, as on older computers.
        let directly = request.is_some() && before.is_none() && suggest.is_none() && renamed.is_empty()
            && given.iter().all(|one| self.computer_of(one.get("computer")).is_ok_and(|peer| {
                peer.is_none_or(|peer| self.takes_requests(&peer))
            }));
        let mut made = Vec::new();
        for one in &given {
            if directly && let Ok(Some(peer)) = self.computer_of(one.get("computer")) {
                if one.contains_key("look") && !self.peers.view().advertises(&peer.key, AGENT_LOOK) {
                    return refused(format!("Update Kuvo on {} before asking for a new bot with a look.", name_of(&peer)));
                }
                let name = crate::bots::here::plain_name_of(one.get("name"));
                if name.is_empty() || text(one, "job").is_none() {
                    return refused("Give the bot a name and a job.");
                }
                made.push((None, remote::member(&peer, &name, one)));
                continue;
            }
            let was = kept.iter().find(|member| previous(one) == Some(name_in(member)));
            let mut now = match self.planned(caller, one, was).await {
                Ok(now) => now,
                Err(why) if made.is_empty() && kept.len() < 2 && args.get("bots").is_none_or(Value::is_null) => return refused(why),
                Err(why) => return refused(format!("{}: {why}", text(one, "name").unwrap_or("A bot"))),
            };
            if let Some(was) = was {
                now["changed"] = json!(changed_keys(was, &now));
            } else if before.is_some() {
                now["changed"] = json!(["name"]);
            }
            made.push((was.map(name_in), now));
        }
        if let Some(mut team) = others {
            for (was, now) in made.drain(..) {
                if let Some(place) = team.iter_mut().find(|member| Some(name_in(member)) == was) { *place = now; }
            }
            for member in &mut team {
                if !given.iter().any(|one| text(one, "name").map(folded) == Some(name_in(member))) && let Some(member) = member.as_object_mut() { member.remove("changed"); }
            }
            made = team.into_iter().map(|member| (None, member)).collect();
        } else {
            made.splice(0..0, kept.iter().filter(|member| member["made"] == true).map(|member| (None, member.clone())));
        }
        let mut made: Vec<Value> = made.into_iter().map(|(_, member)| member).collect();
        for (at, one) in made.iter().enumerate() {
            if made[..at].iter().any(|other| name_in(other) == name_in(one)) {
                return refused("Another bot on that card has this name already.");
            }
        }
        let from = json!({ "session": caller.session, "at": kuvo_store::now_ms(), "asker": caller.bot.is_some().then_some(&caller.name) });
        let mut payload = if made.len() == 1 { made.remove(0) } else { json!({ "members": made }) };
        payload["do"] = json!(if payload["members"].is_array() { "team" } else { "make" });
        for (key, value) in from.as_object().into_iter().flatten() { payload[key.as_str()] = value.clone(); }
        let Named { title, declined, declined_words } = match payload["members"].as_array() {
            Some(members) => not_created_team(members),
            None => not_created(payload["plan"]["name"].as_str().unwrap_or_default()),
        };
        let first = members(&payload).first().and_then(|member| member["plan"]["id"].as_str()).unwrap_or_default().to_owned();
        let draft = Draft {
            kind: KIND,
            // (The card it's in place of is found by its key.)
            key: before.as_ref().map_or_else(|| format!("make:{first}"), |before| before.key.clone()),
            title,
            declined,
            declined_words,
            quiet: false,
            reason: text(args, "why").map(str::to_owned),
            payload,
        };
        if let Some(why) = suggest { return self.suggest(caller, proposals, why, draft).await; }
        if let Some(request) = request
            && directly
        {
            if serde_json::to_vec_pretty(&draft.payload).is_ok_and(|bytes| bytes.len() <= 768 * 1024) {
                return self.create_requested(caller, proposals, request, draft).await;
            }
            if members(&draft.payload).iter().any(|one| one["request"].is_string()) {
                return refused("That team is too large. Ask for fewer bots together.");
            }
        }
        // (Making the plan took a while: the person may have answered the one before meanwhile.)
        let made = match &before {
            Some(before) => proposals.propose_instead(asker(caller), draft, before).await,
            None => proposals.propose(asker(caller), draft).await,
        };
        match made {
            Ok(made) => said(format!(
                "Asked the user, on a card in this conversation{}. There's no bot until they choose Create; it then starts on its job by itself. You get their answer as a message, so go on or end your turn. If they see no card, their Kuvo is older: point them to New Bot, under the + in the sidebar.",
                if made.replaced { ", in place of the one you proposed before" } else { "" }
            )),
            Err(why) => refused(why),
        }
    }

    /// Whether a bot may be suggested now, or what the agent hears instead.
    fn may_suggest(&self, new_subject: bool) -> Result<Suggestions, String> {
        const NOT_NOW: &str = "Not shown, and don't mention it:";
        let kept = self.suggestions.as_ref().and_then(|settings| settings.bot_suggestions())
            .ok_or_else(|| format!("{NOT_NOW} Kuvo can't tell just now whether the user wants suggestions."))?;
        if kept.off { return Err(format!("{NOT_NOW} the user switched suggestions off.")); }
        if kuvo_store::now_ms_u64() < kept.at.saturating_add(bot_suggestions::APART_MS) {
            return Err(format!("{NOT_NOW} one was suggested in the last week."));
        }
        if !kept.not.is_empty() && !new_subject {
            return Err(format!("Not shown yet. The user doesn't want a bot suggested for:\n- {}\nIf this is one of those, leave it and don't mention it. If not, call this again with new_subject.", kept.not.join("\n- ")));
        }
        Ok(kept)
    }

    /// One line under the answer, which the person can turn into the card or say no to.
    async fn suggest(&self, caller: &Caller, proposals: &kuvo_services::proposals::Proposals, why: &str, draft: Draft) -> Said {
        const LATER: &str = "Not shown, and don't mention it: Kuvo couldn't keep it just now.";
        let Some(settings) = &self.suggestions else { return said(LATER) };
        // (Making the plan took a while: another may have been shown meanwhile, or one turned down.)
        let mut kept = match self.may_suggest(true) {
            Ok(kept) => kept,
            Err(why) => return said(why),
        };
        let bots = members(&draft.payload);
        let jobs: Vec<String> = bots.iter().map(|bot| first_line(bot["plan"]["job"]["details"].as_str().unwrap_or_default())).collect();
        let what = jobs.join(" ");
        // new_subject helps with paraphrases. The computer always checks the actual jobs.
        if jobs.iter().chain([&what]).any(|job| kept.declined(job)) {
            return said("Not shown. The user doesn't want a bot suggested for this. Don't mention it.");
        }
        let before = kept.clone();
        kept.at = kuvo_store::now_ms_u64();
        if !matches!(settings.set_bot_suggestions(&before, &kept).await, Ok(true)) { return said(LATER); }
        let step = proposals.done_at_once(asker(caller), AtOnce {
            kind: KIND,
            title: SUGGESTED.into(),
            words: kuvo_peers::calls::plain(why, 200),
            line: None,
            look: bots.first().map(|bot| bot["plan"]["look"].clone()),
            undo: "No, Thanks",
            show: Some("Show Me"),
            changes: Vec::new(),
            open: None,
            payload: json!({ "do": "suggest", "what": what, "jobs": jobs, "card": {
                "payload": draft.payload, "key": draft.key, "title": draft.title, "declined": draft.declined, "declinedWords": draft.declined_words,
            } }),
        });
        match step {
            Ok(step) => {
                let mut answer = said("Shown as one line under your answer, with Show Me and No, Thanks. Don't write about it yourself.");
                answer.wake.changed = Some(json!([step]));
                answer
            }
            Err(_) => said(LATER),
        }
    }

    async fn suggestion_pressed(&self, payload: &Value, action: ProposalPress) -> Result<Offered, Refusal> {
        let no = payload["no"] == true;
        if action == ProposalPress::Show {
            if no { return Err(Refusal::new(StatusCode::CONFLICT, "You said no to this. Press Undo first.")); }
            let card = &payload["card"];
            let words = |key: &str| card[key].as_str().unwrap_or_default().to_owned();
            let mut plan = card["payload"].clone();
            plan["at"] = json!(kuvo_store::now_ms());
            return Ok(Offered::Card(Draft {
                kind: KIND, key: words("key"), title: words("title"), declined: words("declined"), declined_words: words("declinedWords"),
                quiet: false, reason: None, payload: plan,
            }));
        }
        let decline = action == ProposalPress::Undo;
        if decline == no { return Ok(Offered::Stays(payload.clone())); }
        let unread = || Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "That couldn’t be kept just now. Try again.");
        let settings = self.suggestions.as_ref().ok_or_else(unread)?;
        let mut kept = settings.bot_suggestions().ok_or_else(unread)?;
        if kept.off { return Err(unread()); }
        let before = kept.clone();
        let jobs = payload["jobs"].as_array().map(Vec::as_slice).unwrap_or_else(|| std::slice::from_ref(&payload["what"]));
        for what in jobs.iter().filter_map(Value::as_str) {
            if decline { kept.never(what) } else { kept.after_all(what) }
        }
        settings.set_bot_suggestions(&before, &kept).await?;
        let mut now = payload.clone();
        now["no"] = json!(decline);
        Ok(Offered::Stays(now))
    }

    /// What one bot would be, as its computer plans it; the same bot as `was`.
    async fn planned(&self, caller: &Caller, given: &Map<String, Value>, was: Option<&Value>) -> Result<Value, String> {
        let there = self.computer_of(given.get("computer"))?;
        let picked = given.contains_key("look") || was.is_some_and(|old| old["pickedLook"] == true);
        if picked && let Some(peer) = &there && !self.peers.view().advertises(&peer.key, AGENT_LOOK) {
            return Err(format!("Update Kuvo on {} before asking for a new bot with a look.", name_of(peer)));
        }
        let mut asked = given.clone();
        asked.remove("id");
        asked.remove("previousLook");
        if let Some(was) = was {
            asked.insert("id".into(), was["plan"]["id"].clone());
            let key = if given.contains_key("look") { "previousLook" } else { "look" };
            asked.insert(key.into(), was["plan"]["look"].clone());
        }
        for not_there in ["computer", "replaces", "why", "bots", "user_request"] {
            asked.remove(not_there);
        }
        // (Computers ask each other with the name it had first.)
        if let Some(wakes) = asked.remove("wake_ups") {
            asked.insert("wakes".into(), wakes);
        }
        let plan = self.bots_do(there.as_ref(), Some(caller), "plan", asked).await.map_err(|Failed { why, .. }| match &there {
            Some(peer) => format!("{why} {NEW_BOT}, with {} under Runs on.", name_of(peer)),
            None => why,
        })?;
        let mut member = json!({ "plan": plan });
        if picked { member["pickedLook"] = json!(true); }
        if let Some(peer) = &there {
            member["computer"] = json!({ "key": kuvo_wire::keys::encode(&peer.key), "name": name_of(peer) });
        }
        Ok(member)
    }

    pub(super) async fn bot_delete_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let Some((proposals, _)) = &self.proposing else { return refused(NOT_HERE) };
        let Some(caller) = own(caller) else { return refused("Only a conversation on this computer can propose this here.") };
        let Some(wanted) = text(args, "bot") else { return refused("Say which bot, by name. bot_read lists them.") };
        let found = match self.bot_named(Some(wanted), Some(caller)) {
            Ok(found) => found,
            Err(why) => return refused(why),
        };
        let draft = created::deletion(&found.id, &found.name, text(args, "why").map(str::to_owned));
        match proposals.propose(asker(caller), draft).await {
            Ok(_) => said("Asked the user, on a card in this conversation. It isn't deleted until they say so there. You get their answer as a message, so go on or end your turn. If they see no card, their Kuvo is older: they can delete it from its menu under Bots."),
            Err(why) => refused(why),
        }
    }

    pub(super) async fn bot_change_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>, request: Option<&str>, own_step: Option<&str>) -> Said {
        let Some((proposals, _)) = &self.proposing else { return refused(NOT_HERE) };
        let Some(caller) = own(caller) else { return refused("Only a conversation on this computer can change a bot here.") };
        let may_change = self.list.engine().can_change_job(&caller.session).await;
        let found = match self.bot_named(text(args, "bot"), Some(caller)) {
            Ok(found) => found,
            Err(why) => return refused(why),
        };
        let settling = if request.is_none() && may_change && found.there.is_none()
            && caller.bot.as_ref().is_some_and(|bot| bot.id == found.id)
            && (args.contains_key("job") || args.contains_key("passage"))
            && let Some(tool) = own_step
        {
            match kuvo_services::direct::starting_job(self.list.engine(), &self.home, self.settings.is_mac(),
                &caller.session, &caller.data, tool).await {
                Ok(yes) => yes,
                Err(why) => return refused(why),
            }
        } else { false };
        if let (Some(peer), Some(message), Some(job)) = (&found.there, request, args.get("job"))
            && may_change && self.takes_requests(peer)
            && !["passage", "add", "name", "look", "personality", "model", "effort", "paused"].iter().any(|field| args.contains_key(*field))
            && !proposals.open_with(&caller.session, KIND).iter().any(|old| old.key == format!("job:{}", found.id))
        {
            return self.request_job(caller, &found, peer, message, job).await;
        }
        // (An older one puts any job in place without asking.)
        if let Some(peer) = &found.there
            && ["job", "passage", "add"].iter().any(|field| args.contains_key(*field))
            && !self.peers.view().advertises(&peer.key, JOB_ASKS)
        {
            return refused(format!("{}’s Kuvo has to update before a job can be changed from here. The user can change it on the bot's page.", name_of(peer)));
        }
        let mut given = args.clone();
        given.remove("session");
        // Only the card here needs the reason, even when the bot lives elsewhere.
        given.remove("why");
        given.remove("user_request");
        given.insert("bot".into(), json!(found.id));
        given.insert("asks".into(), json!(true));
        // (Who changed it, for a person who's editing the same. An older computer ignores it.)
        given.remove("by");
        if caller.bot.is_some() {
            given.insert("by".into(), json!(caller.name));
        }
        if let Err(why) = self.list.prepare_look(&mut given) { return refused(why); }
        let waiting = args.get("look").and_then(|_| self.look_waits(&found));
        let change = if found.there.is_none() {
            self.list.change_by_agent(&found.id, &given, may_change).await.map_err(|(_, why)| Failed::sure(why))
        } else if may_change && let Some(reason) = &waiting {
            if args.keys().any(|key| !matches!(key.as_str(), "bot" | "look" | "why" | "user_request" | "session")) {
                return refused(format!("Nothing changed. The look is {reason}. Ask for the look separately or try again later."));
            }
            self.list.wait_for_look(&found.row, &given["look"], false).await.map_err(|(_, why)| Failed::sure(why))
        } else if may_change {
            self.bots_do(found.there.as_ref(), Some(caller), "change", given).await
        } else {
            return refused("Only the user can change a bot: ask them, and change it when they answer.");
        };
        let done = match change {
            Ok(done) => done,
            Err(Failed { why, .. }) => {
                if (request.is_some() || settling) && found.there.is_none()
                    && let Some((mut step, saved)) = proposals.saved_change(&caller.session, KIND, &json!(kuvo_wire::json::digest(&Value::Object(args.clone()))))
                    && saved["bot"] == found.id
                    && self.list.still_for_agent(&found.id, "job", &saved["now"]["job"]) == Some(true)
                    && !proposals.already_shown(&caller.session, &step["id"]).await
                {
                    step["words"] = json!("Job changed");
                    step["open"] = json!(format!("bot:{}", found.id));
                    let mut reply = said("The new job is already in place. The user can undo that here.");
                    reply.wake.changed = Some(json!([step]));
                    return reply;
                }
                return refused(match &found.there {
                    Some(_) => format!("{why} The user can also change it on its page."),
                    None => why,
                });
            }
        };
        // (A new name: its line says whose it was.)
        let name = done["name"].as_str().unwrap_or(&found.name).to_owned();
        let named = done["was"]["name"].as_str().unwrap_or(&name).to_owned();
        let look = done["now"].get("look").or_else(|| found.row.get("look")).cloned();
        let short = |value: &Value| kuvo_peers::calls::plain(value.as_str().unwrap_or_default(), 80);
        let (mut steps, mut told, mut lost) = (Vec::new(), Vec::new(), Map::new());
        let mut why_lost = None;
        // (One field a line, so that each goes back by itself.)
        for each in done["changes"].as_array().into_iter().flatten() {
            let key = each["key"].as_str().unwrap_or_default();
            let (mut words, undo) = changed_line(key, &each["now"], &done["now"][key]);
            let own = caller.bot.as_ref().is_some_and(|bot| bot.id == found.id);
            // (Whose, where it isn't the bot's own chat.)
            if key == "look" && done["waiting"] == true { words = "Look saved for later".into(); }
            if key == "job" && !own { words = format!("{named}’s job changed"); }
            let line = if key == "job" { few_words(args) } else { None };
            let only = |of: &str| json!({ (key): done[of][key] });
            let payload = json!({ "bot": found.id, "name": named, "was": only("was"), "now": only("now"), "wasWords": each["was"], "session": caller.session, "words": line });
            let change = Change {
                key: key.to_owned(),
                title: each["title"].as_str().unwrap_or_default().to_owned(),
                style: if each["style"] == "markdown" { Style::Markdown } else { Style::Line },
                was: each["was"].as_str().map(str::to_owned),
                now: each["now"].as_str().map(str::to_owned),
                ..Change::default()
            };
            // (A job opens whole, with what changed marked; the rest is said by the line itself.)
            let changes = if key == "job" { vec![marked_job(change)] } else { Vec::new() };
            let kept = if why_lost.is_some() { Err(String::new()) } else {
                proposals.done_at_once(asker(caller), AtOnce {
                    kind: KIND, title: named.clone(), words, line, look: look.clone(), undo, show: None, changes,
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
        if let Some(reason) = waiting {
            stopped.push_str(&format!(" The look is saved here, {reason}."));
        }
        if let Some(warning) = done["warning"].as_str() { stopped.push_str(&format!(" {warning}")); }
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
        let replace = done["asks"].is_object() && may_change && found.there.is_none()
            && (request.is_some() || settling && !job_text(&done["asks"]["now"]).trim().is_empty())
            && !proposals.open_with(&caller.session, KIND).iter().any(|old| old.key == format!("job:{}", found.id));
        if replace {
            match self.replace_requested(caller, &found, &done["asks"], args).await {
                Ok(step) => {
                    steps.push(step);
                    told.push("its job".to_owned());
                }
                Err(why) if steps.is_empty() => return refused(why),
                Err(why) => stopped.push_str(&format!(" {why}")),
            }
        }
        let mut answer = said(if steps.is_empty() { String::new() } else {
            format!("Changed {name}: {}. The user sees that here and can undo it.{stopped} ", told.join("; "))
        });
        answer.wake.changed = (!steps.is_empty()).then(|| json!(steps));
        if done["asks"].is_object() && !replace {
            match self.ask_job(caller, proposals, &found.id, &name, &done["asks"], text(args, "why")).await {
                Ok(words) => answer.text.push_str(&words),
                Err(why) if steps.is_empty() => return refused(why),
                Err(why) => answer.text.push_str(&format!("Its job wasn't changed: {why}")),
            }
        }
        answer.text.truncate(answer.text.trim_end().len());
        answer
    }

    /// Keep the old job before replacing it. The same compare-and-set
    /// as a card's yes protects a concurrent edit on the bot's page.
    async fn replace_requested(&self, caller: &Caller, bot: &Found, asks: &Value, args: &Map<String, Value>) -> Result<Value, String> {
        let (proposals, _) = self.proposing.as_ref().ok_or(NOT_HERE)?;
        let (was, now) = (&asks["was"], &asks["now"]);
        let change = Change {
            key: "job".into(), title: "Job".into(), style: Style::Markdown,
            was: Some(job_text(was).to_owned()), now: Some(job_text(now).to_owned()), ..Change::default()
        };
        let line = few_words(args);
        let own = caller.bot.as_ref().is_some_and(|own| own.id == bot.id);
        let undo = AtOnce {
            kind: KIND, title: bot.name.clone(), undo: "Undo", show: None, look: bot.row.get("look").cloned(),
            words: if own { "Job changed".into() } else { format!("{}’s job changed", bot.name) },
            open: Some(format!("bot:{}", bot.id)), line: line.clone(), changes: vec![marked_job(change)],
            payload: json!({ "bot": bot.id, "name": bot.name, "session": caller.session, "words": line,
                "retry": kuvo_wire::json::digest(&Value::Object(args.clone())),
                "was": { "job": was }, "now": { "job": now }, "wasWords": job_text(was) }),
        };
        let step = proposals.done_at_once(asker(caller), undo)?;
        let given = Map::from_iter([("bot".into(), json!(bot.id)), ("was".into(), was.clone()), ("now".into(), now.clone())]);
        match self.bots_do(None, Some(caller), "replace", given).await {
            Ok(done) if done["already"] != true => Ok(step),
            Err(_) if self.list.still_for_agent(&bot.id, "job", now) == Some(true) => Ok(step),
            other => {
                if let Some(id) = step["id"].as_str() { proposals.forget_done(id); }
                Err(other.err().map_or_else(|| "That job is already in place.".to_owned(), |failed| failed.why))
            }
        }
    }

    /// Another job in place of the one a bot has: asked on a card, and nothing waits for it.
    async fn ask_job(&self, caller: &Caller, proposals: &kuvo_services::proposals::Proposals, id: &str, name: &str, asks: &Value, why: Option<&str>) -> Result<String, String> {
        let Named { title, declined, declined_words } = job_kept(name);
        proposals.propose(asker(caller), Draft {
            kind: KIND,
            key: format!("job:{id}"),
            title,
            declined,
            declined_words,
            quiet: false,
            reason: why.map(str::to_owned),
            payload: json!({ "do": "job", "bot": id, "was": asks["was"], "now": asks["now"] }),
        }).await?;
        let whose = if caller.bot.as_ref().is_some_and(|bot| bot.id == id) { "your".to_owned() } else { format!("{name}'s") };
        Ok(format!("This puts another job in place of {whose} whole job, so the user is asked on a card in this conversation, and nothing changed yet. If they only gave a task, do it now: a task needs no change of the job. To add something to the job, use add."))
    }

    /// The job a card would put another in place of, as it is now: of a bot on another computer, as
    /// it was when it was asked. None: the bot isn't there any more.
    fn job_now(&self, payload: &Value) -> Option<(Found, Value)> {
        let id = payload["bot"].as_str()?;
        let row = self.all_bots().into_iter().find(|row| row["id"] == id)?;
        let job = if row["box"].is_null() { self.list.field_for_agent(id, "job")? } else { payload["was"].clone() };
        Some((self.found(row), job))
    }

    fn job_view(&self, payload: &Value) -> View {
        let shown = View { line: Some("Another job".into()), ..View::default() };
        let Some((found, is)) = self.job_now(payload) else {
            return View { stale: Some(GONE.into()), base: "gone".into(), ..shown };
        };
        let stale = self.owner_holds(&found, JOB_ASKS);
        let (had, new) = (job_text(&is), job_text(&payload["now"]));
        let clears = new.is_empty();
        let first = |key: &str, title: &str, text: &str, lines| Change { style: Style::Markdown, first: Some(lines), ..line(key, title, text) };
        let mut changes = vec![first("was", if clears { "What goes" } else { "In place of" }, had, FIRST_LINES)];
        if !clears { changes.insert(0, first("job", "New job", new, 3 * FIRST_LINES)); }
        View {
            asks: Some(if clears {
                (format!("Clear {}’s job?", found.name), "It has no job after that.".into())
            } else {
                (format!("Give {} another job?", found.name), "It takes the place of the one it has.".into())
            }),
            look: found.row.get("look").cloned(),
            verb: stale.is_none().then(|| if clears { "Clear Job" } else { "Change Job" }.into()),
            stale,
            reject: Some("Keep Its Job".into()),
            named: Some(job_kept(&found.name)),
            base: is.to_string(),
            changes,
            ..shown
        }
    }

    /// The person's yes to another job.
    async fn change_job_asked(&self, payload: &Value, answer: &Answer) -> Result<Done, Refusal> {
        let conflict = |why: String| Refusal::new(StatusCode::CONFLICT, why);
        let id = payload["bot"].as_str().unwrap_or_default();
        let found = self.all_bots().into_iter().find(|row| row["id"] == id)
            .map(|row| self.found(row)).ok_or_else(|| conflict(GONE.into()))?;
        let caller = self.asking(&answer.session).await;
        // (In place of the one they saw.)
        let was: Value = serde_json::from_str(&answer.base).map_err(|_| conflict(GONE.into()))?;
        let given = Map::from_iter([("bot".into(), json!(id)), ("was".into(), was.clone()), ("now".into(), payload["now"].clone())]);
        self.bots_do(found.there.as_ref(), caller.as_ref(), "replace", given).await.map_err(|failed| conflict(failed.why))?;
        // (Going back to before it brings the job back, as for one changed without asking.)
        if let (Some(caller), Some((proposals, _))) = (&caller, &self.proposing) {
            let kept = proposals.done_at_once(asker(caller), AtOnce {
                kind: KIND, title: found.name.clone(), words: String::new(), line: None, look: None, undo: "Undo", show: None, changes: Vec::new(), open: None,
                payload: json!({ "bot": id, "name": found.name, "was": { "job": was }, "now": { "job": payload["now"] }, "session": caller.session }),
            });
            if let Err(why) = kept { eprintln!("{why}"); }
        }
        let (name, clears) = (found.name, job_text(&payload["now"]).is_empty());
        let own = caller.as_ref().and_then(|caller| caller.bot.as_ref()).is_some_and(|bot| bot.id == id);
        let whose = if own { "your job".to_owned() } else { format!("the job of the bot {name}") };
        Ok(Done {
            line: if clears { format!("You cleared {name}’s job.") } else { format!("You gave {name} another job.") },
            words: if clears { "Job cleared" } else { "Job changed" }.into(),
            open: Some(format!("bot:{id}")),
            told: if clears { format!("The user said yes: {whose} is cleared.") } else { format!("The user said yes: {whose} is now the one you asked about.") },
            ..Done::default()
        })
    }

    async fn take_back(&self, there: Option<&Member>, caller: Option<&Caller>, payload: &Value) -> Result<Value, Failed> {
        if there.is_some() && payload["was"].get("look").is_some()
            && let Ok(found) = self.bot_named(payload["bot"].as_str(), None)
            && self.look_waits(&found).is_some()
        {
            return self.list.wait_for_look(&found.row, payload, true).await.map_err(|(_, why)| Failed::sure(why));
        }
        let given = Map::from_iter(["bot", "was", "now"].map(|field| (field.to_owned(), payload[field].clone())));
        self.bots_do(there, caller, "undo", given).await
    }

    /// The conversation a card is in, as its calls to another computer are made for it.
    pub(super) async fn asking(&self, session: &str) -> Option<Caller> {
        let finder = self.list.engine().work_engine();
        self.root_of(&finder, Some(session)).await.map(|(session, data, agents)| self.caller_of(session, data, agents))
    }

    /// All that one new bot's card says it would be, and what's known of making it.
    fn new_bot(&self, payload: &Value) -> Result<NewBot, String> {
        let plan = &payload["plan"];
        let field = |key: &str| plan[key].as_str();
        let name = field("name").ok_or("Kuvo couldn't read this proposal.")?;
        // (Said yes to, and cut short: what was said yes to is what's made.)
        let accepted = payload["accepted"] == true || payload["made"] == true;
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
        // (Another computer than this one is said at once.)
        let there = payload["computer"]["name"].as_str();
        let runs_on = |name: &str| fact("computer", "computer", "Runs on", format!("Runs on {name}"));
        changes.extend(there.map(runs_on));
        // (What it's told each time, whole: the person says yes to that too.)
        let one = wakes.len() == 1;
        changes.extend(wakes.iter().enumerate().map(|(at, (when, note))| {
            let title = if one { "Told each time".to_owned() } else { format!("Told {}", within(when)) };
            Change { style: Style::Text, first: Some(FIRST_LINES), ..line(&format!("wake:{at}"), &title, note) }
        }));
        let more = |change: Change| Change { more: true, ..change };
        if let Some(words) = field("personalityWords") { changes.push(more(fact("personality", "personality", "Personality", format!("Personality: {words}")))); }
        if let Some(words) = field("projectWords") { changes.push(more(fact("project", "project", "Project", format!("Works in {words}")))); }
        if there.is_none() && !self.members_now().is_empty() {
            changes.push(more(runs_on(&self.own_name())));
        }
        let different: Vec<String> = payload["changed"].as_array().into_iter().flatten().filter_map(|key| key.as_str().map(str::to_owned)).collect();
        for change in &mut changes {
            change.changed = different.contains(&change.key);
            // (What's different isn't behind Details.)
            change.more &= !change.changed;
        }
        let left = payload["computer"]["key"].as_str().is_some_and(|key| self.member(key).is_none());
        let stops = if left {
            Some(format!("{} isn’t one of your computers any more. Ask for the bot on another.", there.unwrap_or("That computer")))
        } else {
            self.offline(payload).map(|there| format!("{there} is offline. Create comes back once it’s connected, or ask for the bot on another computer."))
        };
        let taken = self.all_bots().iter().any(|row| row["id"] != plan["id"] && row["name"].as_str().is_some_and(|each| folded(each) == folded(name)));
        Ok(NewBot { name: name.to_owned(), look: plan["look"].clone(), accepted, different, stops, taken, changes })
    }

    async fn new_bot_view(&self, payload: &Value) -> Result<View, String> {
        let NewBot { name, look, accepted, different, stops, taken, changes } = self.new_bot(payload)?;
        let there_now = accepted && self.all_bots().iter().any(|row| row["id"] == payload["plan"]["id"]);
        Ok(View {
            named: Some(if there_now {
                Named { title: name.clone(), declined: format!("You left the bot {name} as it is: it’s there, but it may not have started on its job."), declined_words: "Left as it is".into() }
            } else {
                not_created(&name)
            }),
            base: if accepted { "accepted" } else { "" }.into(),
            line: Some("New bot".into()),
            look: Some(look),
            verb: stops.is_none().then(|| "Create".to_owned()),
            holds: self.holds(payload).await,
            in_place: true,
            note: (!accepted).then(|| changed_words(&different).unwrap_or_else(|| "To change something, say so below or edit it here.".into())),
            warning: taken.then(|| format!("You already have a bot called {name}.")),
            stale: stops.or_else(|| accepted.then(|| "Creating it was cut short. Create finishes it.".into())),
            changes,
            ..View::default()
        })
    }

    /// Several new bots on one card: a row each, which opens to all of what a card of its own says.
    async fn team_view(&self, payload: &Value) -> Result<View, String> {
        let members = members(payload);
        let begun = members.iter().any(|member| member["made"] == true);
        // (Those the person left out aren't part of what's still to finish.)
        let members: Vec<Value> = members.into_iter().filter(|member| !begun || member["out"] != true).collect();
        let (mut rows, mut stale, mut taken, mut again, mut older) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let said = |change: Option<&Change>| change.and_then(|change| change.now.clone()).unwrap_or_default();
        let mut same: Vec<(String, String)> = Vec::new();
        for member in &members {
            let bot = self.new_bot(member)?;
            let made = member["made"] == true;
            let of = |key: &str| bot.changes.iter().find(|change| change.key == key);
            let when = said(of("when"));
            same.push((account_of(&member["plan"]), member["computer"]["name"].as_str().map_or_else(|| self.own_name(), str::to_owned)));
            older.push(Change { style: Style::Text, ..line(member["plan"]["id"].as_str().unwrap_or_default(), &bot.name, &bot.changes.iter().filter(|change| change.key != "name").map(|change| match change.fact {
                Some(_) => change.now.clone().unwrap_or_default(),
                None => format!("{}: {}", change.title, change.now.clone().unwrap_or_default()),
            }).collect::<Vec<_>>().join("\n")) });
            let failed = (!made).then(|| bot.stops.clone().or_else(|| member["failed"].as_str().map(str::to_owned))).flatten();
            if let Some(why) = &failed { stale.push((bot.name.clone(), why.clone())); }
            if bot.taken && !made { taken.push(bot.name.clone()); }
            if !bot.different.is_empty() { again.push(bot.name.clone()); }
            rows.push(Row {
                id: member["plan"]["id"].as_str().unwrap_or_default().to_owned(),
                title: bot.name,
                look: Some(bot.look),
                words: Some(first_line(member["plan"]["job"]["details"].as_str().unwrap_or_default())),
                small: Some(when),
                // (Said yes to already, it's only finished.)
                picked: (!made && bot.stops.is_none()).then(|| member["out"] != true),
                made,
                failed,
                open: made.then(|| format!("bot:{}", member["plan"]["id"].as_str().unwrap_or_default())),
                changes: bot.changes,
            });
        }
        let can = rows.iter().filter(|row| row.picked.is_some()).count();
        let accepted = payload["accepted"] == true;
        let verbs: Vec<String> = (1..=can).map(|many| match many {
            _ if accepted || begun => "Try Again".to_owned(),
            1 => "Create 1 Bot".to_owned(),
            many => format!("Create {many} Bots"),
        }).collect();
        let alike = |of: fn(&(String, String)) -> &String| same.first().map(of).filter(|first| !first.is_empty() && same.iter().all(|each| of(each) == *first)).cloned();
        let runs = alike(|each| &each.1).filter(|_| !self.members_now().is_empty());
        Ok(View {
            named: Some(not_created_team(&members)),
            // (An answer to it as it was before some of them were made isn't taken.)
            base: rows.iter().map(|row| match (row.made, row.picked.is_some()) { (true, _) => '+', (_, true) => '.', _ => '-' }).chain(accepted.then_some('!')).collect(),
            line: match (alike(|each| &each.0), runs) {
                (Some(account), Some(on)) => Some(format!("All use {account}, on {on}")),
                (Some(account), None) => Some(format!("All use {account}")),
                (None, Some(on)) => Some(format!("All on {on}")),
                (None, None) => None,
            },
            verb: verbs.last().cloned(),
            verbs,
            holds: self.holds(payload).await,
            in_place: true,
            note: Some(if again.is_empty() || accepted { "Press one to read or change all of it.".to_owned() } else { format!("Changed {}.", listed(&again)) }),
            warning: (!taken.is_empty()).then(|| format!("You already have {} called {}.", if taken.len() == 1 { "a bot" } else { "bots" }, listed(&taken))),
            stale: match (accepted, not_made(&stale)) {
                (_, Some(why)) => Some(why),
                (true, None) => Some("Creating them was cut short. Try Again finishes it.".into()),
                (false, None) => None,
            },
            changes: older,
            rows,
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
        let stale = self.owner_holds(&found, DELETE_NAMED);
        let takes: Vec<&str> = found.row["deletes"].as_array().into_iter().flatten().filter_map(|line| line["words"].as_str()).collect();
        let mut changes = vec![Change { style: Style::Text, ..line("deletes", "What goes", &takes.join("\n")) }];
        if let Some(on) = found.row["computer"].as_str() { changes.insert(0, line("computer", "Runs on", on)); }
        View {
            asks: Some((format!("Delete {}?", found.name), "This can’t be undone.".into())),
            look: found.row.get("look").cloned(),
            verb: stale.is_none().then(|| "Delete".into()),
            stale,
            reject: Some("Keep".into()),
            named: Some(not_deleted(&found.name)),
            base: found.name,
            changes,
            ..shown
        }
    }

    fn owner_holds(&self, found: &Found, feature: &str) -> Option<String> {
        found.row["box"].as_str().and_then(|key| {
            let Some(peer) = &found.there else { return Some("Checking where this bot runs.".into()) };
            let view = self.peers.view();
            let on = name_of(peer);
            let standing = view.standing(peer.key, self.peers.now());
            if matches!(standing, Standing::Updating) && view.relay_connected {
                Some(format!("{on} is updating. Try again when it’s back."))
            } else if offline(&view, peer, standing) {
                Some(format!("{} is on {on}, which is offline. Try again when it’s back.", found.name))
            } else if !view.wakes_by_itself(&peer.key) && view.confirmed_announcement(key).is_none() {
                Some(format!("Waiting for {on} to answer."))
            } else if !view.advertises(&peer.key, feature) {
                if feature == JOB_ASKS { return Some(format!("Update Kuvo on {on} to change this bot’s job.")); }
                Some(format!("Update Kuvo on {on} to check the name before deleting {}.", found.name))
            } else { None }
        })
    }

    /// The person's yes to one, or to those of a team they left in.
    async fn make_proposed(&self, payload: &Value, answer: &Answer) -> Result<Done, Refusal> {
        let team = payload["do"] == "team";
        // (A text of a team's is said by its row.)
        let key_of = |member: &Value, key: &str| if team { format!("{}/{key}", member["plan"]["id"].as_str().unwrap_or_default()) } else { key.to_owned() };
        let mut all = members(payload);
        let mut to_make = Vec::new();
        for (at, member) in all.iter_mut().enumerate() {
            if member["made"] == true { continue; }
            if team && !answer.picked.iter().any(|id| member["plan"]["id"] == **id) {
                // (One whose computer is away wasn't theirs to pick: it's still to be made.)
                if self.offline(member).is_none() && member["computer"]["key"].as_str().is_none_or(|key| self.member(key).is_some()) { member["out"] = json!(true); }
                continue;
            }
            if let Some(name) = answer.edited.get(&key_of(member, "name")) {
                let name = crate::bots::here::plain_name(name);
                if name.is_empty() { return Err(refused_text(&key_of(member, "name"), kuvo_protocol::bot_words::NEEDS_NAME)); }
                member["plan"]["name"] = json!(name);
                member["edited"] = json!(true);
            }
            if let Some(job) = answer.edited.get(&key_of(member, "job")) {
                if job.trim().is_empty() { return Err(refused_text(&key_of(member, "job"), "Say what it does.")); }
                member["plan"]["job"] = json!({ "details": job });
                member["edited"] = json!(true);
            }
            member["out"] = Value::Null;
            to_make.push(at);
        }
        if team {
            for (at, member) in all.iter().enumerate() {
                if member["out"] != true && all[..at].iter().any(|other| other["out"] != true && name_in(other) == name_in(member)) {
                    return Err(refused_text(&key_of(member, "name"), "Another bot on this card has that name."));
                }
            }
        }
        let caller = self.asking(payload["session"].as_str().unwrap_or_default()).await;
        // What's made is kept first: cut short, it's this that's finished, not what the card said
        // before the person changed it. Where it's certain that there's no bot, it's theirs to
        // change again.
        let whole = |all: &[Value], accepted: bool| {
            let mut now = if team { let mut now = payload.clone(); now["members"] = json!(all); now } else { all[0].clone() };
            now["accepted"] = json!(accepted);
            now
        };
        for at in &to_make {
            all[*at]["accepted"] = json!(true);
            all[*at]["failed"] = Value::Null;
        }
        answer.keep.payload(whole(&all, true))?;
        let mut failures = Vec::new();
        for at in to_make {
            let mut before = members(payload).swap_remove(at);
            match self.make_one(&all[at], caller.as_ref()).await {
                Ok(()) => all[at]["made"] = json!(true),
                Err((Failed { why, sure }, none)) => {
                    failures.push((all[at]["plan"]["name"].as_str().unwrap_or_default().to_owned(), why.clone()));
                    if none || sure && before["accepted"] != true {
                        before["accepted"] = json!(false);
                        before["out"] = Value::Null;
                        all[at] = before;
                    }
                    if team { all[at]["failed"] = json!(why); }
                }
            }
            // (With all of them made, it's the answer that's kept next: cut short before that, a
            // press finds the last one there and finishes.)
            if all.iter().any(pending) {
                let going = all.iter().any(|member| pending(member) && member["accepted"] == true);
                answer.keep.payload(whole(&all, going))?;
            }
        }
        // A retry may have skipped a computer that was available at the first press. The
        // saved rows, including those skipped this time, decide whether the card is finished.
        if team {
            failures = all.iter().filter(|member| pending(member)).map(|member| {
                let why = self.offline(member).map(|there| format!("{there} is offline."))
                    .or_else(|| member["failed"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| "Check which computer it runs on and try again.".into());
                (member["plan"]["name"].as_str().unwrap_or_default().to_owned(), why)
            }).collect();
        }
        if !team && let Some((_, why)) = failures.first() { return Err(Refusal::new(StatusCode::CONFLICT, why.clone())); }
        if let Some(why) = not_made(&failures) { return Err(Refusal::new(StatusCode::CONFLICT, why)); }
        Ok(if team { self.team_done(&all) } else { self.one_done(&all[0]) })
    }

    /// Made on its computer, its first work begun. Or why not, and whether that computer says for
    /// certain that there's no such bot.
    async fn make_one(&self, member: &Value, caller: Option<&Caller>) -> Result<(), (Failed, bool)> {
        let there = match member["computer"]["key"].as_str() {
            None => None,
            Some(key) => Some(self.member(key).ok_or_else(|| (Failed::sure("That isn’t one of your computers any more."), false))?),
        };
        if member["pickedLook"] == true && let Some(peer) = &there && !self.peers.view().advertises(&peer.key, AGENT_LOOK) {
            return Err((Failed::sure(format!("Update Kuvo on {} to create this bot with its look.", name_of(peer))), true));
        }
        let given = Map::from_iter([("plan".to_owned(), member["plan"].clone())]);
        match self.bots_do(there.as_ref(), caller, "make", given).await {
            Ok(made) if made["made"] == false => Err((Failed::sure(made["why"].as_str().unwrap_or("The bot couldn’t be made. Try again.")), true)),
            Ok(_) => Ok(()),
            Err(failed) => Err((failed, false)),
        }
    }

    /// When a bot that was made works, and where.
    fn brief_of(&self, member: &Value) -> Option<String> {
        let when = schedule_words(&wakes_of(&member["plan"])).map(|when| capital(&when));
        let there = member["computer"]["name"].as_str().map(str::to_owned);
        let runs = (there.is_some() || !self.members_now().is_empty()).then(|| there.unwrap_or_else(|| self.own_name()));
        match (when, runs) {
            (Some(when), Some(on)) => Some(format!("{when}, on {on}")),
            (Some(when), None) => Some(when),
            (None, Some(on)) => Some(format!("On {on}")),
            (None, None) => None,
        }
    }

    fn one_done(&self, member: &Value) -> Done {
        let name = member["plan"]["name"].as_str().unwrap_or_default();
        let id = member["plan"]["id"].as_str().unwrap_or_default();
        let on = member["computer"]["name"].as_str().map(|on| format!(" on {on}")).unwrap_or_default();
        let fixed = if member["edited"] != true { "" } else { " The user changed the text first: bot_read has it." };
        Done {
            line: format!("You created the bot {name}."),
            words: "Created. It’s starting on its job.".into(),
            title: Some(name.to_owned()),
            open: Some(format!("bot:{id}")),
            brief: Some(self.brief_of(member).unwrap_or_else(|| "Your bot".into())),
            told: format!("Created the bot {name} ({id}){on}. It started on its job by itself: don't send it the job.{fixed}"),
            ..Done::default()
        }
    }

    fn team_done(&self, all: &[Value]) -> Done {
        let (made, out): (Vec<&Value>, Vec<&Value>) = all.iter().partition(|member| member["made"] == true);
        let name = |member: &Value| member["plan"]["name"].as_str().unwrap_or_default().to_owned();
        let names: Vec<String> = made.iter().map(|member| name(member)).collect();
        let told: Vec<String> = made.iter().map(|member| {
            let on = member["computer"]["name"].as_str().map(|on| format!(" on {on}")).unwrap_or_default();
            format!("{} ({}){on}", name(member), member["plan"]["id"].as_str().unwrap_or_default())
        }).collect();
        let mut told = format!("Created {}. Each started on its job by itself: don't send them their jobs.", listed(&told));
        let fixed: Vec<String> = made.iter().filter(|member| member["edited"] == true).map(|member| name(member)).collect();
        if !fixed.is_empty() { told.push_str(&format!(" The user changed the text of {} first: bot_read has it.", listed(&fixed))); }
        if !out.is_empty() {
            told.push_str(&format!(" The user left out {}: don't propose that again unless they ask.", listed(&out.iter().map(|member| name(member)).collect::<Vec<_>>())));
        }
        Done {
            line: format!("You created {}.", listed(&names)),
            words: if made.len() == 1 { "Created. It’s starting on its job.".into() } else { "Created. They’re starting on their jobs.".into() },
            title: Some(if made.len() == 1 { "1 bot created".into() } else { format!("{} bots created", made.len()) }),
            brief: (!out.is_empty()).then(|| format!("Without {}", listed(&out.iter().map(|member| name(member)).collect::<Vec<_>>()))),
            rows: made.iter().map(|member| {
                let id = member["plan"]["id"].as_str().unwrap_or_default();
                Row {
                    id: id.to_owned(),
                    title: name(member),
                    look: Some(member["plan"]["look"].clone()),
                    words: Some("Created. It’s starting on its job.".into()),
                    small: self.brief_of(member),
                    made: true,
                    open: Some(format!("bot:{id}")),
                    ..Row::default()
                }
            }).collect(),
            told,
            ..Done::default()
        }
    }
    async fn delete_proposed(&self, payload: &Value, answer: &Answer) -> Result<Done, Refusal> {
        // (The name they saw: an answer to an older one isn't taken.)
        let name = answer.base.as_str();
        let conflict = |why: String| Refusal::new(StatusCode::CONFLICT, why);
        let found = self.all_bots().into_iter().find(|row| row["id"] == payload["bot"])
            .map(|row| self.found(row)).ok_or_else(|| conflict(GONE.into()))?;
        let caller = if found.there.is_some() { self.asking(&answer.session).await } else { None };
        let given = Map::from_iter([("bot".into(), json!(found.id)), ("name".into(), json!(name))]);
        self.bots_do(found.there.as_ref(), caller.as_ref(), "delete", given).await.map_err(|failed| conflict(failed.why))?;
        Ok(Done {
            line: format!("You deleted the bot {name}."),
            words: "Deleted.".into(),
            told: format!("The user deleted the bot {name}."),
            ..Done::default()
        })
    }

    /// Why a change by an agent can't be taken back any more, as far as this computer knows: of a
    /// bot on another one, its name and whether it's paused; the rest is checked there once asked.
    fn change_past(&self, payload: &Value) -> Option<String> {
        if payload["do"] == "suggest" { return (payload["no"] == true).then(|| "Kuvo won’t suggest this again".into()); }
        let id = payload["bot"].as_str()?;
        let Some(row) = self.all_bots().into_iter().find(|row| row["id"] == id) else {
            return Some("Isn’t there any more".into());
        };
        let (key, now) = payload["now"].as_object()?.iter().next()?;
        let (still, is) = if row["box"].is_null() {
            (self.list.still_for_agent(id, key, now)?, self.list.field_for_agent(id, key)?)
        } else {
            let is = row.get(key.as_str()).filter(|_| matches!(key.as_str(), "name" | "paused"))?.clone();
            (&is == now, is)
        };
        if still { return None; }
        Some(match key.as_str() {
            "job" => "Job was changed again since",
            "model" => "Model was changed again since",
            "personality" => "Personality was changed again since",
            "look" => "Look was changed again since",
            "name" => "Name was changed again since",
            _ if is == true => "Paused again since",
            _ => "Resumed since",
        }.into())
    }

    /// The bot a change is taken back of, who changed it, and what its computer answered.
    async fn way_back(&self, payload: &Value) -> Result<(Found, Option<Caller>, Value), Refusal> {
        let found = self.bot_named(payload["bot"].as_str(), None).map_err(|_| Refusal::new(StatusCode::NOT_FOUND, "That bot isn’t there any more."))?;
        let caller = self.asking(payload["session"].as_str().unwrap_or_default()).await;
        let done = self.take_back(found.there.as_ref(), caller.as_ref(), payload).await.map_err(|failed| Refusal::new(StatusCode::CONFLICT, failed.why))?;
        Ok((found, caller, done))
    }

    async fn undo_change(&self, payload: &Value) -> Result<Done, Refusal> {
        let id = payload["bot"].as_str().unwrap_or_default();
        let (found, caller, done) = self.way_back(payload).await?;
        let name = done["name"].as_str().unwrap_or(&found.name).to_owned();
        if payload["now"].get("job").is_some() {
            let own = caller.as_ref().and_then(|caller| caller.bot.as_ref()).is_some_and(|bot| bot.id == id);
            let whose = if own { "your job".to_owned() } else { format!("the job of the bot {name}") };
            let what = payload["words"].as_str().map(|words| format!(" ({words})")).unwrap_or_default();
            return Ok(Done {
                line: format!("You undid the change to {name}’s job."),
                words: undone_line(payload),
                title: Some(name),
                look: found.row.get("look").cloned(),
                open: Some(format!("bot:{id}")),
                told: format!("The user undid your change to {whose}{what}: it's as it was before that. Don't change it back unless they ask."),
                then: Then::NextTurn,
                ..Done::default()
            });
        }
        Ok(Done {
            line: format!("You undid the change to {name}."),
            words: if done["waiting"] == true { "Earlier look saved for later".into() } else { undone_line(payload) },
            title: Some(name.clone()),
            look: payload["was"].get("look").or_else(|| found.row.get("look")).cloned(),
            open: Some(format!("bot:{id}")),
            brief: None,
            rows: Vec::new(),
            told: format!("The user undid your change to the bot {name}: it's as it was. Don't change it again unless they ask."),
            ..Done::default()
        })
    }
}

/// What a change's line says under the bot's name, and what its way back is called.
fn changed_line(key: &str, words: &Value, value: &Value) -> (String, &'static str) {
    let words = words.as_str().unwrap_or_default();
    match key {
        "job" => ("Job changed".into(), "Undo"),
        "name" => (format!("Now called {words}"), "Undo"),
        "look" => (format!("New look · {words}"), "Undo"),
        "model" => (format!("Now uses {}", usual(words)), "Undo"),
        "personality" if value.is_null() => ("Has no personality now".into(), "Undo"),
        "personality" => (format!("Now has the personality {words}"), "Undo"),
        _ if value == true => ("Paused. It won’t start by itself.".into(), "Resume"),
        _ => ("No longer paused".into(), "Undo"),
    }
}

/// What changed of a job, in the agent's few words.
fn few_words(args: &Map<String, Value>) -> Option<String> {
    let words = kuvo_peers::calls::plain(text(args, "changed")?, 80);
    Some(words.trim_end_matches('.').to_owned()).filter(|words| !words.is_empty())
}

/// A changed job as its line carries it: the whole of it with what changed marked, and the lines that
/// differ, for an app from before that.
fn marked_job(change: Change) -> Change {
    let (was, now) = (change.was.clone().unwrap_or_default(), change.now.clone().unwrap_or_default());
    let (lines, ..) = kuvo_services::artifacts::changes::marked(&was, &now);
    Change { marked: Some(json!(kuvo_services::artifacts::changes::phrases(lines))), was: None, now: None, ..kuvo_services::proposals::changed(change, Some(&was)) }
}

/// The line once it's taken back.
fn undone_line(payload: &Value) -> String {
    let words = payload["wasWords"].as_str().unwrap_or_default();
    let Some((key, was)) = payload["was"].as_object().and_then(|was| was.iter().next()) else { return "As it was".into() };
    match key.as_str() {
        "job" => "Job is as it was".into(),
        "name" => "Has its name back".into(),
        "look" => "Has its earlier look back".into(),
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
                Some("team") => self.0.team_view(payload).await,
                Some("delete") => Ok(self.0.deletion_view(payload)),
                Some("job") => Ok(self.0.job_view(payload)),
                _ => Err("Kuvo couldn't read this proposal.".into()),
            }
        })
    }

    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            match payload["do"].as_str() {
                Some("make" | "team") => self.0.make_proposed(payload, &answer).await,
                Some("delete") => self.0.delete_proposed(payload, &answer).await,
                Some("job") => self.0.change_job_asked(payload, &answer).await,
                _ => Err(Refusal::new(StatusCode::CONFLICT, "Kuvo couldn't read this proposal.")),
            }
        })
    }

    fn confirm_undo<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<Vec<Draft>, Refusal>> {
        Box::pin(self.0.check_created(payload))
    }

    fn undo<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<Done, Refusal>> {
        if payload["do"] == "created" { return Box::pin(self.0.undo_created(payload)); }
        if payload["do"] == "owner-job" { return Box::pin(self.0.undo_owner_job(payload)); }
        Box::pin(self.0.undo_change(payload))
    }

    fn with_message<'a>(&'a self, payload: &'a Value, back: bool, _left: Option<&'a Value>) -> Later<'a, Result<Option<Value>, Refusal>> {
        Box::pin(async move {
            if payload["do"] == "created" {
                return Err(Refusal::new(StatusCode::CONFLICT, "Use Undo on the creation line to remove a bot and its chat."));
            }
            if payload["do"] == "owner-job" {
                let done = self.0.owner_back(payload, back).await?;
                return Ok((done["already"] != true).then_some(Value::Null));
            }
            let mut wanted = payload.clone();
            if !back {
                wanted["was"] = payload["now"].clone();
                wanted["now"] = payload["was"].clone();
            }
            self.0.way_back(&wanted).await.map(|(_, _, done)| (done["already"] != true).then_some(Value::Null))
        })
    }

    fn here(&self, payload: &Value) -> bool {
        self.0.bot_named(payload["bot"].as_str(), None).is_ok_and(|found| found.there.is_none())
    }

    fn thing(&self, payload: &Value) -> Option<String> {
        let name = payload["name"].as_str()?;
        if payload["do"] == "owner-job" { return Some(format!("{name}’s job")); }
        let (field, _) = payload["was"].as_object()?.iter().next()?;
        Some(match field.as_str() {
            "paused" => format!("whether {name} is paused"),
            field => format!("{name}’s {field}"),
        })
    }

    fn offers_enabled(&self) -> bool {
        self.0.suggestions.as_ref().and_then(|settings| settings.bot_suggestions()).is_some_and(|kept| !kept.off)
    }

    fn offered<'a>(&'a self, payload: &'a Value, action: ProposalPress) -> Later<'a, Result<Offered, Refusal>> {
        Box::pin(self.0.suggestion_pressed(payload, action))
    }

    fn past(&self, payload: &Value) -> Option<String> {
        // A remote bot's announcement can be late or absent.
        if payload["do"] == "owner-job" { return None; }
        if payload["do"] == "created" {
            let all = self.0.all_bots();
            return payload["members"].as_array().filter(|members| members.iter().all(|one|
                one["computer"].is_null() && !all.iter().any(|row| row["id"] == one["plan"]["id"])
                && one["plan"]["id"].as_str().is_some_and(|id| matches!(self.0.bots.join(id).try_exists(), Ok(false)))
            )).map(|_| GONE.to_owned());
        }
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
