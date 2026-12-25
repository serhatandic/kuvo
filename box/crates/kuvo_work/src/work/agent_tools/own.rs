//! Kuvo Code's own tools that aren't about other agents: a conversation's wake-ups and watches
//! (schedule_wake_up, watch_for_change, list_wake_ups, cancel_wake_up, and user_at_computer, which
//! can set one for when the person is back), the same asked by its `kuvo-wake`, and a bot's job
//! (set_job).

use std::{future::Future, path::{Path, PathBuf}, pin::Pin, time::Duration};

use http::HeaderMap;
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::at_computer::Presence;
use serde_json::{Map, Value, json};

use super::{Caller, Said, receipts::Operation, refused, said, session_id};
use crate::{
    bots::here::{BotHere, MOVING},
    wakes::{
        command,
        verbs::{Names, Verb},
    },
    work::Work,
};

fn not_known(list: &str) -> String {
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

/// Whether a conversation with these rules asks before commands, but nothing asked the user about
/// a watch's check before its tool ran: its rules are from before watches asked, or the coding
/// agents run it (`agents`), whose tools aren't checked against them.
fn watch_went_unasked(rules: &Value, agents: bool) -> bool {
    let rules: Vec<&Value> = rules.as_array().into_iter().flatten().collect();
    let is = |rule: &&Value, action: &str, effect: &str| {
        let (permission, pattern, effect_of) = (
            rule["permission"].as_str().or(rule["action"].as_str()),
            rule["pattern"].as_str().or(rule["resource"].as_str()),
            rule["action"]
                .as_str()
                .filter(|_| rule["permission"].is_string())
                .or(rule["effect"].as_str()),
        );
        permission == Some(action)
            && (action != "shell" || pattern == Some("*"))
            && effect_of == Some(effect)
    };
    rules.iter().any(|rule| is(rule, "shell", "ask"))
        && (agents
            || !rules
                .iter()
                .any(|rule| is(rule, "kuvo_watch_for_change", "ask")))
}

impl Work {
    /// A wake-up tool's call, for the conversation `caller` is part of (a subagent's, the one that
    /// started it; a bot's, its folder), run from the folder it works in. (A group chat's seat was
    /// refused already: see `agent_tool`.)
    pub(super) async fn wake_tool(
        &self,
        name: &str,
        args: &Map<String, Value>,
        session: Option<&str>,
        own: Option<(&Value, bool)>,
        caller: Option<&Caller>,
        operation: Option<&Operation>,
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
                // A watch runs a command whenever it's due: in Ask First, only once the user was asked.
                if own
                    .or(caller.map(|caller| (&caller.data, caller.agents)))
                    .is_some_and(|(data, agents)| watch_went_unasked(&data["permissions"], agents))
                {
                    return refused(WATCH_AS_COMMAND);
                }
                let (Some(every), Some(check), Some(note)) =
                    (given("every"), given("check"), given("note"))
                else {
                    return refused(
                        "Give how often (every), the check (a shell command) and a note for when it changes.",
                    );
                };
                Verb::Watch {
                    every: owned(every),
                    check: owned(check),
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
        let answer = self.wakes_of(owner, bot, verb, Names::tools(), operation).await.unwrap_or_else(refused);
        match standing {
            Some(standing) if !answer.refused => Said { text: format!("{standing} {}", answer.text), ..answer },
            _ => answer,
        }
    }

    /// `kuvo-wake`, as it was typed: for the conversation whose shell ran it (a subagent's, the one
    /// that started it), or the bot or conversation it names. The exit status, and what it says:
    /// 0 done, 2 refused, 1 not known or not possible just now.
    async fn wake_command(&self, given: &Value) -> Result<(u8, String), Refusal> {
        let spoken = |answer: Result<Said, String>| match answer {
            Ok(said) => (if said.refused { 2 } else { 0 }, said.text),
            Err(unknown) => (1, unknown),
        };
        let words: Vec<String> = serde_json::from_value(given["words"].clone()).unwrap_or_default();
        let Some(command::Asked { whose, verb }) = command::parse(&words) else {
            return Ok((2, command::USAGE.to_owned()));
        };
        let operation = Operation::of(&self.home.join("run"), &HeaderMap::new(), given, "kuvo-wake")?;
        let names = Names::command(whose.as_deref());
        // (Before anything that may have changed since it was done.)
        if let Some(operation) = &operation && let Some(answer) = self.answered(&operation.key, &names.list).await {
            return Ok(spoken(answer));
        }
        let found = match whose.as_deref().or(given["session"].as_str()) {
            Some(session) if session_id(session) => {
                let engine = self.list.engine().work_engine();
                if engine.session_here(session).await.is_err() {
                    return Ok((1, "Kuvo couldn't read this conversation just now, so nothing was changed. Try again in a moment.".to_owned()));
                }
                let root = self.root_of(&engine, Some(session)).await;
                let owner = root.as_ref().map_or(session, |(root, ..)| root).to_owned();
                let bot = self.bot_of_conversation(&owner);
                (root.is_some() || bot.is_some()).then_some((owner, bot))
            }
            Some(id) => BotHere::read(&self.bots, id).map(|bot| (bot.session.clone(), Some(bot))),
            None => return Ok((2, "Name whose wake-ups these are: kuvo-wake <bot or session> <verb> ..., as this doesn't run in a conversation of its own.".to_owned())),
        };
        let Some((owner, bot)) = found else {
            return Ok((2, match whose {
                Some(whose) => format!("There's no bot or conversation \"{whose}\" on this computer."),
                None => UNKNOWN.to_owned(),
            }));
        };
        Ok(spoken(self.wakes_of(&owner, bot, verb, names, operation.as_ref()).await))
    }

    pub(super) fn register_wake_command(&self, routes: &mut Registry) {
        let work = self.clone();
        routes.register::<WakeCommand, _, _>(Access::Internal, move |call| {
            let work = work.clone();
            async move {
                let given: Value = serde_json::from_slice(&call.request.body).unwrap_or_default();
                let (status, text) = work.wake_command(&given).await?;
                Ok(RouteReply::json::<200>(json!({ "text": text, "status": status })))
            }
        });
    }

    /// `verb` for the wake-ups and watches of the conversation `owner` (`bot`'s, if it's one's).
    /// An error says that it isn't known whether it was done.
    async fn wakes_of(
        &self,
        owner: &str,
        bot: Option<BotHere>,
        verb: Verb,
        names: Names,
        operation: Option<&Operation>,
    ) -> Result<Said, String> {
        // One that changes something runs once for its operation, however often it's sent: sent
        // again it's answered before what may have changed since is looked at.
        let operation = operation.filter(|_| verb != Verb::List);
        if let Some(operation) = operation && let Some(answer) = self.answered(&operation.key, &names.list).await {
            return answer;
        }
        let schedule = if matches!(&verb, Verb::Add { .. } | Verb::Watch { .. } | Verb::WhenBack { .. }) {
            match self.list.wakes().roots().scheduling(owner).await {
                Ok(guard) => guard,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(refused(crate::bots::BOT_GONE)),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(refused("Nothing was changed: another change to this conversation's wake-ups is taking long. Try again in a moment.")),
                Err(error) => return Ok(refused(error.to_string())),
            }
        } else { None };
        // Its folder: a bot's own, or the session's in the wake-ups folder, made with its first
        // wake-up or watch.
        let folder = bot.as_ref().map_or_else(
            || self.home.join("wakes").join(owner),
            |bot| bot.folder.clone(),
        );
        let exists = folder
            .join(if bot.is_some() { "bot.json" } else { "session" })
            .exists();
        if !exists && let Verb::Cancel { id } = &verb {
            return Ok(refused(names.none(id)));
        }
        if exists && crate::wakes::folder::moving(&folder) {
            return Ok(refused(MOVING));
        }
        let wakes = self.list.wakes().clone();
        let (bot, owner, list) = (bot.map(|bot| bot.folder), owner.to_owned(), names.list.clone());
        let run = Box::pin(async move {
            let _schedule = schedule;
            let mut wake = Default::default();
            match wakes.run_verb(bot.as_deref(), &owner, verb, &names, &mut wake).await {
                Ok(text) => Said { wake, ..said(text) },
                Err(why) => refused(why),
            }
        });
        match operation {
            Some(operation) => self.once(&operation.key, &list, run).await,
            None => Ok(run.await),
        }
    }

    fn claim(&self, key: &str) -> PathBuf {
        self.home.join("run/tool-commands").join(format!("{key}.json"))
    }

    /// What an operation's command came to, waited for while it runs; none where it wasn't sent
    /// before. One whose run the box stopping cut off isn't known (`list` tells), and never runs again.
    async fn answered(&self, key: &str, list: &str) -> Option<Result<Said, String>> {
        let file = self.claim(key);
        if !file.exists() {
            return None;
        }
        for _ in 0..350 {
            let kept = kuvo_store::files::text_of(&file).and_then(|text| serde_json::from_str::<Value>(&text).ok());
            let Some(kept) = kept else { break };
            if let Some(result) = kept.get("result") {
                let failed = result["code"] != 0 || result["timedOut"] == true;
                let text = match result["output"].as_str().unwrap_or_default().trim() {
                    "" if failed => "That didn't work.",
                    "" => "Done.",
                    output => output,
                };
                let wake = serde_json::from_value(result["wake"].clone()).unwrap_or_default();
                return Some(Ok(Said { refused: failed, wake, ..said(text) }));
            }
            // COMPAT(2027-03-11): (Still running here, or in a worker of the TypeScript box's: waited for.)
            // Goes once no supported upgrade, repair or rollback can reach this older installation.
            let pid = kept["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()).unwrap_or(0);
            if pid != std::process::id() && !kuvo_os::process::legacy_process_runs(pid, "tool-command-worker") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Some(Err(not_known(list)))
    }

    /// A command for an operation, run once: claimed in `run/tool-commands/<key>.json` before it
    /// runs and its result kept there (as the TypeScript box keeps them), in a task of its own so a
    /// call cut short doesn't stop it.
    async fn once(&self, key: &str, list: &str, run: Pin<Box<dyn Future<Output = Said> + Send>>) -> Result<Said, String> {
        let file = self.claim(key);
        let _ = kuvo_store::files::create_private_dirs(&self.home.join("run/tool-commands"));
        let mut claimed = match std::fs::OpenOptions::new().write(true).create_new(true).open(&file) {
            Ok(claimed) => claimed,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return self.answered(key, list).await.unwrap_or_else(|| Err(not_known(list)));
            }
            Err(error) => return Ok(refused(format!("Nothing was changed: Kuvo couldn't write to its folder ({error})."))),
        };
        let claim = json!({ "pid": std::process::id() });
        let written = std::io::Write::write_all(&mut claimed, claim.to_string().as_bytes());
        drop(claimed);
        if let Err(error) = written {
            let _ = std::fs::remove_file(&file);
            return Ok(refused(format!("Nothing was changed: Kuvo couldn't write to its folder ({error}).")));
        }
        let (done, said) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let ran = run.await;
            let code = i32::from(ran.refused);
            let result = json!({ "pid": std::process::id(), "result": { "wake": ran.wake, "output": ran.text, "code": code, "timedOut": false } });
            let _ = kuvo_store::files::write_secret(&file, result.to_string().as_bytes());
            let _ = done.send(ran);
        });
        said.await.map_err(|_| not_known(list))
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

#[cfg(test)]
mod tests {
    use super::watch_went_unasked;
    use serde_json::json;

    #[test]
    fn a_watch_goes_unasked_only_where_commands_ask_and_the_tool_itself_doesnt() {
        let asks = json!([{ "permission": "shell", "pattern": "*", "action": "ask" }]);
        assert!(watch_went_unasked(&asks, false));
        let both = json!([{ "permission": "shell", "pattern": "*", "action": "ask" }, { "permission": "kuvo_watch_for_change", "pattern": "*", "action": "ask" }]);
        assert!(!watch_went_unasked(&both, false));
        // (A rule by the tools' old name no longer asks about them: the engine names them anew.)
        let older = json!([{ "permission": "shell", "pattern": "*", "action": "ask" }, { "permission": "kuvo-browser_watch_for_change", "pattern": "*", "action": "ask" }]);
        assert!(watch_went_unasked(&older, false));
        // (The coding agents don't check Kuvo Code's tools against its rules.)
        assert!(watch_went_unasked(&both, true));
        assert!(!watch_went_unasked(
            &json!([{ "action": "shell", "resource": "*", "effect": "allow" }]),
            true
        ));
        assert!(!watch_went_unasked(&json!(null), false));
    }
}
