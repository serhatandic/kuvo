//! Kuvo Code's own tools that aren't about other agents: a conversation's wake-ups and watches
//! (schedule_wake_up, watch_for_change, list_wake_ups, cancel_wake_up, and user_at_computer, which
//! can set one for when the person is back), the same asked by its `kuvo-wake`, and a bot's job
//! (set_job).

use http::{HeaderMap, StatusCode};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_agents::permissions::Standing;
use kuvo_store::at_computer::Presence;
use serde_json::{Map, Value, json};

use super::{Caller, Said, receipts::{Claimed, Operation}, refused, said, session_id};
use crate::{
    bots::here::BotHere,
    wakes::{
        self, command,
        verbs::{Names, Verb},
    },
    work::Work,
};

/// What's said of one cut short, which never runs again: `list` tells.
pub(super) fn not_known(list: &str) -> String {
    format!("It isn't known whether this went through: Kuvo stopped while doing it, or is still at it. See {list} before you try again.")
}

/// What `kuvo-wake` asks, only from this computer.
struct WakeCommand;
impl kuvo_protocol::RouteSpec for WakeCommand {
    type Body = ();
    const ROUTE: &'static kuvo_protocol::Route = &kuvo_protocol::Route {
        method: "POST",
        path: command::ROUTE,
        feature: "wakes",
        answers: &[],
        body: None,
    };
}
impl kuvo_protocol::JsonStatus<200> for WakeCommand {
    type Body = Value;
}

const UNKNOWN: &str = "Kuvo Code doesn't know this conversation yet. Try again in a moment.";

/// What an agent hears instead of a watch made without asking, in a conversation that asks before
/// commands: the same watch as a command, which asks the user with the check written out.
const WATCH_AS_COMMAND: &str = "This conversation asks before running commands, and a watch runs its check by itself, so the user approves it first: start it with the shell command kuvo-wake watch <every> \"<check>\" \"<what to do when it changes>\" instead, which asks them.";

/// What an agent hears of a watch whose check your rules refuse.
const WATCH_REFUSED: &str = "Settings › Permissions don't let this check run.";
const WATCH_UNSURE: &str = "Kuvo couldn't check this computer's permissions for this check, so nothing was set. Try again in a moment.";
/// What an agent hears that sets a watch, without having been asked about it, for another
/// conversation that asks.
const WATCH_ELSEWHERE: &str = "That conversation asks before running commands, and a watch runs its check by itself: ask it to set this one, so the user is asked there.";

impl Work {
    /// A wake-up tool's call, for the conversation `caller` is part of (a subagent's, the one that
    /// started it; a bot's, its folder), run from the folder it works in. (A group chat's seat was
    /// refused already: see `agent_tool`.)
    pub(super) async fn wake_tool(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
        own: Option<&Value>,
        caller: Option<&Caller>,
    ) -> Said {
        let Some(session) = session else {
            return refused("This needs a conversation of its own.");
        };
        let owner = caller.map_or(session, |caller| caller.session.as_str());
        let bot = self.bot_of_conversation(owner);
        if bot.is_none() && caller.is_none() {
            return refused(UNKNOWN);
        }
        let given = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let owned = |text: &str| text.to_owned();
        // (Only a bot's words are kept from its chat: a session's are all there.)
        let noted = |note: &str| if bot.is_some() && given("for") == Some("me") { kuvo_store::bot_words::of_its_own(note) } else { note.to_owned() };
        if bot.is_some() && matches!(name, "schedule_wake_up" | "watch_for_change") && !matches!(given("for"), Some("me" | "user")) {
            return refused("Say who it's for (for): \"user\" if they should read what you write each time you wake up, \"me\" for a check of your own, where they get only what you begin with [for you].");
        }
        let mut standing = None;
        if name == "user_at_computer" {
            let presence = self.list.wakes().person().map(|person| *person.borrow()).unwrap_or_default();
            let words = presence.told(kuvo_store::now_ms());
            match (given("wake_when_back"), presence) {
                (None, _) => return said(words),
                (Some(_), Presence::Here) => return said(format!("{words} No wake-up was set.")),
                (Some(_), _) => standing = Some(words),
            }
        }
        let verb = match name {
            "schedule_wake_up" => {
                let Some(when) = given("when") else {
                    return refused(
                        "Say when (when): +20m, +2h, +1d, or a time like 2026-10-21T09:00.",
                    );
                };
                let Some(note) = given("note") else {
                    return refused("Add a note for yourself (note): what to do when you wake up.");
                };
                Verb::Add {
                    when: owned(when),
                    every: given("every").map(owned),
                    summary: given("summary").map(owned),
                    note: noted(note),
                }
            }
            "watch_for_change" => {
                let (Some(every), Some(check), Some(note)) =
                    (given("every"), given("check"), given("note"))
                else {
                    return refused(
                        "Give how often (every), the check (a shell command) and a note for when it changes.",
                    );
                };
                // It runs that whenever it's due: only what its agent may run on its own here.
                let data = caller.map(|caller| &caller.data).or(own);
                match self.watch_standing(data, check).await {
                    Ok(Standing::Allowed | Standing::AsBefore) => {}
                    Ok(Standing::Asks) => return refused(WATCH_AS_COMMAND),
                    Ok(Standing::Refused) => return refused(WATCH_REFUSED),
                    Err(why) => return refused(why),
                }
                Verb::Watch {
                    every: owned(every),
                    check: owned(check),
                    asked: false,
                    summary: given("summary").map(owned),
                    note: noted(note),
                }
            }
            "user_at_computer" => Verb::WhenBack {
                summary: given("summary").map(owned),
                note: given("wake_when_back").map(owned).unwrap_or_default(),
            },
            "list_wake_ups" => Verb::List,
            _ => {
                let Some(id) = given("id") else {
                    return refused("Say which one (id), from list_wake_ups.");
                };
                Verb::Cancel { id: owned(id) }
            }
        };
        let answer = self.wakes_of(owner, verb, Names::tools()).await;
        match standing {
            Some(standing) if !answer.refused => Said { text: format!("{standing} {}", answer.text), ..answer },
            _ => answer,
        }
    }

    /// How `check` stands for the conversation `data`, by the check its watch goes through each time.
    async fn watch_standing(&self, data: Option<&Value>, check: &str) -> Result<Standing, &'static str> {
        let Some(data) = data else { return Err(UNKNOWN) };
        wakes::check::standing(&self.home, data, check).await.map_err(|error| {
            eprintln!("Kuvo could not check a watch: {error}");
            WATCH_UNSURE
        })
    }

    /// `kuvo-wake`, as it was typed: for the conversation whose shell ran it (a subagent's, the one
    /// that started it), or the bot or conversation it names. The exit status, and what it says:
    /// 0 done, 2 refused, 1 not known or not possible just now. One that changes something is
    /// claimed first, before anything that may have changed since it was done is looked at.
    async fn wake_command(&self, given: &Value) -> Result<(u8, String), Refusal> {
        let words: Vec<String> = serde_json::from_value(given["words"].clone()).unwrap_or_default();
        let Some(asked) = command::parse(&words) else {
            return Ok((2, command::USAGE.to_owned()));
        };
        let operation = Operation::of(&self.messages, &HeaderMap::new(), given, "kuvo-wake")?.filter(|_| asked.verb != Verb::List);
        let Some(operation) = operation else {
            return Ok(self.wake_asked(asked, given).await);
        };
        let _hold = match operation.claim(&self.in_hand).await? {
            Claimed::Do(hold) => hold,
            Claimed::Answered(answer) => {
                let status = answer["status"].as_u64().and_then(|status| u8::try_from(status).ok());
                let status = status.unwrap_or(if answer["isError"] == true { 2 } else { 0 });
                return Ok((status, answer["text"].as_str().unwrap_or_default().to_owned()));
            }
            Claimed::NotKnown => return Ok((1, not_known(&Names::command(asked.whose.as_deref()).list))),
        };
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("tool-claimed");
        let (status, text) = self.wake_asked(asked, given).await;
        #[cfg(debug_assertions)]
        kuvo_store::test_stop::at("tool-done");
        operation.finish(&json!({ "text": text, "isError": status != 0, "status": status })).await;
        Ok((status, text))
    }

    async fn wake_asked(&self, command::Asked { whose, mut verb }: command::Asked, given: &Value) -> (u8, String) {
        let names = Names::command(whose.as_deref());
        let found = match whose.as_deref().or(given["session"].as_str()) {
            Some(session) if session_id(session) => {
                let engine = self.list.engine().work_engine();
                if engine.session_here(session).await.is_err() {
                    return (1, "Kuvo couldn't read this conversation just now, so nothing was changed. Try again in a moment.".to_owned());
                }
                let root = self.root_of(&engine, Some(session)).await;
                let owner = root.as_ref().map_or(session, |(root, ..)| root).to_owned();
                (root.is_some() || self.bot_of_conversation(&owner).is_some()).then_some(owner)
            }
            Some(id) => BotHere::read(&self.bots, id).map(|bot| bot.session),
            None => return (2, "Name whose wake-ups these are: kuvo-wake <bot or session> <verb> ..., as this doesn't run in a conversation of its own.".to_owned()),
        };
        let Some(owner) = found else {
            return (2, match whose {
                Some(whose) => format!("There's no bot or conversation \"{whose}\" on this computer."),
                None => UNKNOWN.to_owned(),
            });
        };
        if let Verb::Watch { check, asked, .. } = &mut verb {
            let engine = self.list.engine().work_engine();
            let data = engine.session_data(&owner).await.ok().filter(|data| data["id"] == owner.as_str());
            match self.watch_standing(data.as_ref(), check).await {
                Ok(Standing::Allowed | Standing::AsBefore) => *asked = false,
                // (The person allowed the command that sets it, with its check written out: the one who
                // typed it, or in the conversation that runs it, if that one asks.)
                Ok(Standing::Asks) => {
                    let by = self.root_of(&engine, given["session"].as_str()).await.filter(|(by, ..)| *by != owner);
                    if let Some((_, by, _)) = by && self.watch_standing(Some(&by), check).await != Ok(Standing::Asks) {
                        return (2, WATCH_ELSEWHERE.to_owned());
                    }
                    *asked = true;
                }
                Ok(Standing::Refused) => return (2, WATCH_REFUSED.to_owned()),
                Err(why) => return (if why == UNKNOWN { 2 } else { 1 }, why.to_owned()),
            }
        }
        let said = self.wakes_of(&owner, verb, names).await;
        (if said.refused { 2 } else { 0 }, said.text)
    }

    pub(super) fn register_wake_command(&self, routes: &mut Registry) {
        let work = self.clone();
        routes.register::<WakeCommand, _, _>(Access::Internal, move |call| {
            let work = work.clone();
            async move {
                let given: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                // (In a task of its own: one that stops waiting doesn't cut it short.)
                let (status, text) = tokio::spawn(async move { work.wake_command(&given).await }).await
                    .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))??;
                Ok(RouteReply::json::<200>(json!({ "text": text, "status": status })))
            }
        });
    }

    /// `verb` for the wake-ups and watches of the conversation `owner` (its bot's, if it's one's).
    async fn wakes_of(
        &self,
        owner: &str,
        verb: Verb,
        names: Names,
    ) -> Said {
        let mut wake = Default::default();
        match self.list.wakes().run_verb(owner, verb, &names, &mut wake).await {
            Ok(text) => Said { wake, ..said(text) },
            Err(why) => refused(why),
        }
    }

    /// set_job: a bot keeping its job in its record, as Edit Bot changes it, for the bot whose
    /// conversation this is (a subagent's, the one that started it).
    pub(super) async fn set_job_tool(
        &self,
        args: &Map<String, Value>,
        session: Option<&str>,
        caller: Option<&Caller>,
    ) -> Said {
        let Some(session) = session else {
            return refused("This needs a conversation of its own.");
        };
        let Some(bot) =
            self.bot_of_conversation(caller.map_or(session, |caller| caller.session.as_str()))
        else {
            return refused("Only a bot keeps a job, and this conversation isn't one.");
        };
        let clear = args.get("clear") == Some(&Value::Bool(true));
        let line = args
            .get("summary")
            .or(args.get("job"))
            .and_then(Value::as_str);
        let details = args.get("details").and_then(Value::as_str);
        if args.contains_key("passage") || args.contains_key("add") {
            if clear || details.is_some() {
                return refused("Give one of these: a line to add, a passage and its replacement, or the whole job.");
            }
            let mut change = Map::from_iter([("bot".into(), json!(bot.id))]);
            for (field, given) in [("add", args.get("add")), ("passage", args.get("passage")), ("replacement", args.get("replacement")), ("changed", args.get("changed")), ("summary", args.get("summary").or(args.get("job")))] {
                if let Some(given) = given { change.insert(field.into(), given.clone()); }
            }
            return self.bot_change_tool(caller, &change).await;
        }
        let job = match (clear, line, details) {
            (true, ..) => json!({ "line": "", "details": "" }),
            (false, Some(line), Some(details)) if !line.trim().is_empty() => {
                json!({ "line": line, "details": details })
            }
            _ => {
                return refused(
                    "Give a line to add to your job, or a passage of it and its replacement. For another job, a summary and details; to clear it, clear: true.",
                );
            }
        };
        let mut change = Map::from_iter([("bot".into(), json!(bot.id)), ("job".into(), job)]);
        if let Some(changed) = args.get("changed") { change.insert("changed".into(), changed.clone()); }
        self.bot_change_tool(caller, &change).await
    }
}
