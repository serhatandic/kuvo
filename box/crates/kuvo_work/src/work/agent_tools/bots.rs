//! The person's bots, for any agent (the family of `skill_read` and `skill_propose`): read them
//! (`bot_read`), propose a new one (`bot_propose`) or a deletion (`bot_delete`), and change or pause
//! one (`bot_change`). A change happens at once and its step carries an Undo. Making and deleting
//! only write a proposal: `BotProposals::apply` does them, and only the person's answer on the
//! card reaches it, in every approval mode.

use http::StatusCode;
use kuvo_engine::folded;
use kuvo_peers::{calls::BOTS_FEATURE, directory::Member};
use kuvo_server::Refusal;
use kuvo_services::proposals::{Answer, Asker, AtOnce, Change, Done, Draft, Later, ProposalKind, Style, View, refused_text};
use serde_json::{Map, Value, json};

use super::{
    Caller, Said,
    calls::{AWAY_WORDS, Keep, Went, name_of},
    refused, said,
};
use crate::work::Work;

pub const KIND: &str = "bot";
const NOT_HERE: &str = "Bots can't be changed from this computer.";
const NEW_BOT: &str = "Tell the user so in words: they can make it in New Bot (+ beside Bots)";
const GONE: &str = "It’s deleted already.";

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

impl Work {
    /// Bots' proposals are the person's to answer from here on.
    pub fn propose_bots(&self) {
        if let Some((proposals, _)) = &self.proposing {
            proposals.register(KIND, std::sync::Arc::new(BotProposals(self.clone())));
        }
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
    async fn bots_do(&self, there: Option<&Member>, caller: Option<&Caller>, what: &str, mut args: Map<String, Value>) -> Result<Value, String> {
        args.insert("do".into(), json!(what));
        let Some(peer) = there else {
            return self.list.for_agent(&args).await.map_err(|(_, why)| why);
        };
        let name = name_of(peer);
        let older = format!("{name} can’t do this from here yet: its Kuvo has to update first, or it hasn’t answered since this computer started.");
        if !self.peers.view().advertises(&peer.key, BOTS_FEATURE) {
            return Err(older);
        }
        let caller = caller.ok_or("Only a conversation on this computer can reach another.")?;
        match self.call_peer(peer, "bots", args, caller, Keep::No, None).await {
            Went::Answer(answer) if answer.refused => Err(answer.text),
            Went::Answer(answer) => serde_json::from_str::<Value>(&answer.text).ok().filter(|answer| answer.get("rows").is_none())
                .ok_or_else(|| format!("{name} answered, but its answer was too long to read here.")),
            Went::Failed(why) => Err(why),
            Went::Older => Err(older),
            Went::Offline { .. } => Err(self.offline_words(&name)),
            Went::Away { why, sent: false, .. } if why == AWAY_WORDS => Err(format!("{name} isn’t answering, so nothing was done. Try again once it’s back.")),
            Went::Away { .. } => Err(format!("{name} didn’t answer in time, so it isn’t certain. Try again: nothing is done twice.")),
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
                Err(why) => refused(why),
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
        let before = proposals.open_payloads(&caller.session, KIND).into_iter().filter(|payload| payload["do"] == "make").find(|payload| {
            let name = folded(payload["plan"]["name"].as_str().unwrap_or_default());
            [text(args, "replaces"), text(args, "name")].into_iter().flatten().any(|given| folded(given) == name)
        });
        let mut given = args.clone();
        for field in ["id", "look"] {
            given.remove(field);
            if let Some(kept) = before.as_ref().map(|before| before["plan"][field].clone()).filter(|kept| !kept.is_null()) {
                given.insert(field.into(), kept);
            }
        }
        for not_there in ["computer", "replaces", "why"] {
            given.remove(not_there);
        }
        let plan = match self.bots_do(there.as_ref(), Some(caller), "plan", given).await {
            Ok(plan) => plan,
            Err(why) => return refused(match &there {
                Some(peer) => format!("{why} {NEW_BOT}, with {} under Runs on.", name_of(peer)),
                None => why,
            }),
        };
        let name = plan["name"].as_str().unwrap_or_default().to_owned();
        let mut payload = json!({ "do": "make", "session": caller.session, "plan": plan });
        if let Some(peer) = &there {
            payload["computer"] = json!({ "key": kuvo_wire::keys::encode(&peer.key), "name": name_of(peer) });
        }
        let draft = Draft {
            kind: KIND,
            key: format!("bot:{}", payload["plan"]["id"].as_str().unwrap_or_default()),
            declined: format!("The bot {name} wasn’t created."),
            title: name,
            declined_words: "Not created".into(),
            quiet: false,
            reason: text(args, "why").map(str::to_owned),
            payload,
        };
        match proposals.propose(asker(caller), draft).await {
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
        let draft = Draft {
            kind: KIND,
            key: format!("bot:{}", found.id),
            title: found.name.clone(),
            declined: format!("The bot {} wasn’t deleted.", found.name),
            declined_words: "Not deleted".into(),
            quiet: false,
            reason: text(args, "why").map(str::to_owned),
            payload: json!({ "do": "delete", "bot": found.id, "name": found.name }),
        };
        match proposals.propose(asker(caller), draft).await {
            Ok(_) => said("Asked the user, on a card in this conversation. It isn't deleted until they say so there. You get their answer as a message, so go on or end your turn. If they see no card, their Kuvo is older: they can delete it from its menu under Bots."),
            Err(why) => refused(why),
        }
    }

    pub(super) async fn bot_change_tool(&self, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let Some((proposals, _)) = &self.proposing else { return refused(NOT_HERE) };
        let Some(caller) = own(caller) else { return refused("Only a conversation on this computer can change a bot here.") };
        if !matches!(self.list.engine().delegation(&caller.session, "", None).await, kuvo_engine::group_turn::Delegation::Ordinary) {
            return refused("A discussion or report cannot change a bot.");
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
            Err(why) => return refused(match &found.there {
                Some(_) => format!("{why} The user can also change it on its page."),
                None => why,
            }),
        };
        let name = done["name"].as_str().unwrap_or(&found.name).to_owned();
        let changes: Vec<Change> = done["changes"].as_array().into_iter().flatten().map(|each| {
            let field = |key: &str| each[key].as_str().map(str::to_owned);
            Change {
                key: field("key").unwrap_or_default(),
                title: field("title").unwrap_or_default(),
                style: if each["style"] == "markdown" { Style::Markdown } else { Style::Line },
                was: field("was"),
                now: field("now"),
                ..Change::default()
            }
        }).collect();
        let short = |value: &Option<String>| kuvo_peers::calls::plain(value.as_deref().unwrap_or_default(), 80);
        let told: Vec<String> = changes.iter().map(|change| match change.key.as_str() {
            "job" => "its job".to_owned(),
            _ => format!("{} “{}”, was “{}”", change.title.to_lowercase(), short(&change.now), short(&change.was)),
        }).collect();
        let kept = proposals.done_at_once(asker(caller), AtOnce {
            kind: KIND,
            title: name.clone(),
            words: "Changed.".into(),
            changes,
            open: Some(format!("bot:{}", found.id)),
            payload: json!({ "bot": found.id, "name": name, "was": done["was"], "now": done["now"], "session": caller.session }),
        });
        let mut answer = said(match &kept {
            Ok(_) => format!("Changed {name}: {}. The user can undo it here.", told.join("; ")),
            Err(why) => format!("Changed {name}: {}. {why}", told.join("; ")),
        });
        answer.wake.changed = kept.ok();
        answer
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
        let mut changes = vec![
            Change { style: Style::Title, editable: true, ..line("name", "Name", name) },
            Change { style: Style::Markdown, editable: true, ..line("job", "Job", plan["job"]["details"].as_str().unwrap_or_default()) },
        ];
        let wakes: Vec<&str> = plan["wakes"].as_array().into_iter().flatten().filter_map(|wake| wake["words"].as_str()).collect();
        if !wakes.is_empty() { changes.push(line("wakes", "Works", &wakes.join("\n"))); }
        changes.push(line("first", "First", "Starts on its job right after you create it."));
        changes.push(line("model", "Model", field("modelWords").unwrap_or_default()));
        let provider = plan["model"]["providerID"].as_str().unwrap_or_default();
        let plan_words = kuvo_services::account_names::work_title(provider, "", None);
        if !plan_words.is_empty() { changes.push(line("plan", "Plan", &plan_words)); }
        if let Some(words) = field("personalityWords") { changes.push(line("personality", "Personality", words)); }
        if let Some(words) = field("projectWords") { changes.push(line("project", "Project", words)); }
        let there = payload["computer"]["name"].as_str();
        if there.is_some() || !self.members_now().is_empty() {
            changes.push(line("computer", "Runs on", there.unwrap_or(&self.own_name())));
        }
        let left = payload["computer"]["key"].as_str().is_some_and(|key| self.member(key).is_none());
        let taken = self.all_bots().iter().any(|row| row["id"] != plan["id"] && row["name"].as_str().is_some_and(|each| folded(each) == folded(name)));
        Ok(View {
            line: Some("New bot".into()),
            look: Some(plan["look"].clone()),
            verb: (!left).then(|| "Create".to_owned()),
            warning: taken.then(|| format!("You already have a bot called {name}.")),
            stale: left.then(|| format!("{} isn’t one of your computers any more. Ask for the bot on another.", there.unwrap_or("That computer"))),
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
            look: found.row.get("look").cloned(),
            verb: Some("Delete Bot".into()),
            base: found.name,
            changes,
            ..shown
        }
    }

    async fn make_proposed(&self, payload: &Value, answer: &Answer) -> Result<Done, Refusal> {
        let mut plan = payload["plan"].clone();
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
        let given = Map::from_iter([("plan".to_owned(), plan.clone())]);
        self.bots_do(there.as_ref(), caller.as_ref(), "make", given).await.map_err(|why| Refusal::new(StatusCode::CONFLICT, why))?;
        let name = plan["name"].as_str().unwrap_or_default();
        let id = plan["id"].as_str().unwrap_or_default();
        let on = there.as_ref().map(|peer| format!(" on {}", name_of(peer))).unwrap_or_default();
        let fixed = if answer.edited.is_empty() { "" } else { " The user changed the text first: bot_read has it." };
        Ok(Done {
            line: format!("You created the bot {name}."),
            words: "Created. It’s starting on its job.".into(),
            title: Some(name.to_owned()),
            open: Some(format!("bot:{id}")),
            told: format!("Created the bot {name} ({id}){on}. It started on its job by itself: don't send it the job.{fixed}"),
        })
    }

    async fn delete_proposed(&self, payload: &Value, answer: &Answer) -> Result<Done, Refusal> {
        let name = payload["name"].as_str().unwrap_or_default();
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
            open: None,
            told: format!("The user deleted the bot {name}."),
        })
    }

    async fn undo_change(&self, payload: &Value) -> Result<Done, Refusal> {
        let no = |why: String| Refusal::new(StatusCode::CONFLICT, why);
        let id = payload["bot"].as_str().unwrap_or_default();
        let found = self.bot_named(Some(id), None).map_err(|_| Refusal::new(StatusCode::NOT_FOUND, "That bot isn’t there any more."))?;
        let caller = self.asking(payload["session"].as_str().unwrap_or_default()).await;
        let given = Map::from_iter(["bot", "was", "now"].map(|field| (field.to_owned(), payload[field].clone())));
        let done = self.bots_do(found.there.as_ref(), caller.as_ref(), "undo", given).await.map_err(no)?;
        let name = done["name"].as_str().unwrap_or(&found.name).to_owned();
        Ok(Done {
            line: format!("You undid the change to {name}."),
            words: "Undone.".into(),
            open: Some(format!("bot:{id}")),
            told: format!("The user undid your change to the bot {name}: it's as it was. Don't change it again unless they ask."),
            title: Some(name),
        })
    }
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
}
