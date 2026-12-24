//! Kuvo Code's own tools that aren't about other agents: a conversation's wake-ups and watches
//! (schedule_wake_up, watch_for_change, list_wake_ups, cancel_wake_up, and user_at_computer, which
//! can set one for when the person is back), through this computer's
//! `kuvo-wake` as an agent's own command would run it, and a bot's job (set_job).

use std::{future::Future, path::Path, pin::Pin, time::Duration};

use kuvo_store::at_computer::Presence;
use kuvo_os::{
    platform::{Environment, which},
    process::{Priority, Spawn, Stdio},
};
use serde_json::{Map, Value, json};

use super::{Caller, Said, receipts::Operation, refused, said};
use crate::{bots::here::MOVING, wakes::verbs::Verb, work::Work};

/// What an agent hears instead of a watch made without asking, in a conversation that asks before
/// commands: the same watch as a command, which asks the user with the check written out.
const WATCH_AS_COMMAND: &str = "This conversation asks before running commands, and a watch runs its check by itself, so the user approves it first: start it with the shell command kuvo-wake watch <every> \"<check>\" \"<what to do when it changes>\" instead, which asks them.";

/// Whether a conversation with these rules asks before commands, but nothing asked the user about
/// a watch's check before its tool ran (its rules are from before watches asked).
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

/// What kuvo-wake said, in its words; why it couldn't run where it didn't.
fn ran_words(ran: std::io::Result<std::process::Output>, program: &Path) -> Said {
    match ran {
        Ok(output) => {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            let failed = !output.status.success();
            let text = match text.trim() {
                "" if failed => "That didn't work.",
                "" => "Done.",
                text => text,
            };
            Said {
                text: text.to_owned(),
                refused: failed,
                delivery: None,
                started_session: None,
                answered_session: None,
                wake: Default::default(),
                send_result: None,
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => refused(format!(
            "Couldn't run kuvo-wake here: there's none at {}.",
            program.display()
        )),
        _ => refused("That didn't work."),
    }
}

/// Drain both pipes while the shared process owner keeps the whole command together.
async fn run_command(spawn: Spawn) -> std::io::Result<std::process::Output> {
    use std::io::{self, Read};
    use tokio::task::spawn_blocking;
    let mut child = spawn_blocking(move || spawn.spawn())
        .await
        .map_err(io::Error::other)??;
    let exited = child.identity().watch_exit()?;
    let read = |mut pipe: io::PipeReader| {
        spawn_blocking(move || {
            let mut bytes = Vec::new();
            pipe.read_to_end(&mut bytes)?;
            Ok::<_, io::Error>(bytes)
        })
    };
    let stdout = read(child.stdout.take().expect("requested stdout"));
    let stderr = read(child.stderr.take().expect("requested stderr"));
    let finished = tokio::time::timeout(Duration::from_secs(30), exited).await;
    if finished.is_err() {
        spawn_blocking(move || child.stop(Duration::ZERO, |_| {}))
            .await
            .map_err(io::Error::other)??;
        return Err(io::ErrorKind::TimedOut.into());
    }
    finished.unwrap().map_err(io::Error::other)??;
    let status = spawn_blocking(move || child.wait())
        .await
        .map_err(io::Error::other)??;
    Ok(std::process::Output {
        status,
        stdout: stdout.await.map_err(io::Error::other)??,
        stderr: stderr.await.map_err(io::Error::other)??,
    })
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
            return refused("Kuvo Code doesn't know this conversation yet. Try again in a moment.");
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
        let watched;
        let (verb, native): (Vec<&str>, Verb) = match name {
            "schedule_wake_up" => {
                let Some(when) = given("when") else {
                    return refused(
                        "Say when (when): +20m, +2h, +1d, or a time like 2026-10-21T09:00.",
                    );
                };
                let Some(note) = given("note") else {
                    return refused("Add a note for yourself (note): what to do when you wake up.");
                };
                let native = Verb::Add {
                    when: owned(when),
                    every: given("every").map(owned),
                    summary: given("summary").map(owned),
                    note: noted(note),
                };
                (vec![], native)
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
                let mut verb = vec!["watch", every, check];
                if let Some(summary) = given("summary") {
                    verb.extend(["--summary", summary]);
                }
                watched = noted(note);
                verb.push(&watched);
                let native = Verb::Watch {
                    every: owned(every),
                    check: owned(check),
                    summary: given("summary").map(owned),
                    note: watched.clone(),
                };
                (verb, native)
            }
            "user_at_computer" => (
                vec![],
                Verb::WhenBack { summary: given("summary").map(owned), note: given("wake_when_back").map(owned).unwrap_or_default() },
            ),
            "list_wake_ups" => (vec!["list"], Verb::List),
            _ => {
                let Some(id) = given("id") else {
                    return refused("Say which one (id), from list_wake_ups.");
                };
                (vec!["cancel", id], Verb::Cancel { id: owned(id) })
            }
        };
        let schedule = if matches!(&native, Verb::Add { .. } | Verb::Watch { .. } | Verb::WhenBack { .. }) {
            match self.list.wakes().roots().scheduling(owner) {
                Ok(guard) => guard,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return refused(crate::bots::BOT_GONE),
                Err(error) => return refused(error.to_string()),
            }
        } else { None };
        // Its folder: a bot's own, or the session's in the wake-ups folder, which kuvo-wake makes
        // with its first wake-up or watch.
        let folder = bot.as_ref().map_or_else(
            || self.home.join("wakes").join(owner),
            |bot| bot.folder.clone(),
        );
        let exists = folder
            .join(if bot.is_some() { "bot.json" } else { "session" })
            .exists();
        if !exists && name == "cancel_wake_up" {
            return refused(format!(
                "No wake-up \"{}\". See list_wake_ups.",
                given("id").unwrap_or_default()
            ));
        }
        if exists && crate::wakes::folder::moving(&folder) {
            return refused(MOVING);
        }
        let directory = caller.and_then(|caller| {
            caller.data["location"]["directory"]
                .as_str()
                .or(caller.data["directory"].as_str())
        });
        let cwd = directory
            .map(Path::new)
            .filter(|folder| folder.is_dir())
            .map_or_else(|| self.settings.account().to_owned(), Path::to_path_buf);
        let (wakes, tells) = (self.list.wakes().clone(), name != "list_wake_ups");
        // COMPAT(2027-03-11): Cancellation must share the resident's wake/watch locks and durable
        // tombstone; an unlink by the legacy command cannot retire an inbox replay.
        // Native Windows also runs the other verbs here.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        // Schedule here too so the saved due time travels with the command receipt.
        let feature = match &native {
            Verb::Add { .. } => Some(kuvo_telemetry::catalog::Feature::WakeUpScheduled),
            Verb::Watch { .. } => Some(kuvo_telemetry::catalog::Feature::WatchScheduled),
            _ => None,
        };
        let directly = cfg!(windows) || matches!(&native, Verb::Cancel { .. } | Verb::Add { .. } | Verb::WhenBack { .. });
        let run: Pin<Box<dyn Future<Output = Said> + Send>> = if directly {
            let (bot, owner) = (bot.map(|bot| bot.folder), owner.to_owned());
            Box::pin(async move {
                let _schedule = schedule;
                let mut wake = Default::default();
                match wakes.run_verb(bot.as_deref(), &owner, native, &mut wake).await {
                    Ok(text) => Said { wake, ..said(standing.map_or_else(|| text.clone(), |standing| format!("{standing} {text}"))) },
                    Err(why) => refused(why),
                }
            })
        } else {
            let program = std::env::var_os("KUVO_WAKE_COMMAND")
                .map_or_else(|| self.home.join("bin/kuvo-wake"), Into::into);
            let target = bot.as_ref().map_or(owner.to_owned(), |bot| {
                bot.folder.to_string_lossy().into_owned()
            });
            let mut env: Environment = std::env::vars_os().collect();
            env.insert("PWD".into(), cwd.clone().into_os_string());
            env.insert("KUVO_BOTS".into(), self.bots.clone().into_os_string());
            env.insert(
                "KUVO_WAKES".into(),
                self.home.join("wakes").into_os_string(),
            );
            env.insert("KUVO_WAKE_TOOL".into(), "1".into());
            // (Never as the box's own conversation, nor in a sandbox's folder: it's named.)
            env.remove(std::ffi::OsStr::new("OPENCODE_SESSION_ID"));
            env.remove(std::ffi::OsStr::new("KUVO_WAKE_FOLDER"));
            // A coding agent's conversation: its wake-ups go to the coding agents.
            match caller.is_some_and(|caller| caller.agents) {
                true => env.insert("KUVO_WAKE_VIA".into(), "bridge".into()),
                false => env.remove(std::ffi::OsStr::new("KUVO_WAKE_VIA")),
            };
            let executable = which(program.as_os_str(), &env, &[]);
            let mut command = Spawn::new(&program, env);
            command.args = std::iter::once(target.into())
                .chain(verb.iter().map(|arg| (*arg).into()))
                .collect();
            command.cwd = Some(cwd);
            command.priority = Priority::Background;
            command.stdout = Stdio::Pipe;
            command.stderr = Stdio::Pipe;
            Box::pin(async move {
                let _schedule = schedule;
                let ran = if let Some(executable) = executable {
                    command.executable = executable;
                    run_command(command).await
                } else {
                    Err(std::io::ErrorKind::NotFound.into())
                };
                if tells {
                    wakes.changed();
                }
                let result = ran_words(ran, &program);
                // The shell script makes watches itself, without the box's recording.
                if !result.refused && !directly && let Some(feature) = feature {
                    kuvo_telemetry::record(kuvo_telemetry::catalog::FeatureUsed { feature: Some(feature) });
                }
                result
            })
        };
        // One that changes something runs once for its operation, however often it's sent.
        match operation.filter(|_| tells) {
            Some(operation) => self.once(&operation.key, run).await,
            None => run.await,
        }
    }

    /// A tool's command for an operation, run once: claimed in `run/tool-commands/<key>.json`
    /// before it runs and its result kept there (as the TypeScript box keeps them), in a task of
    /// its own so a call cut short doesn't stop it. Sent again, it's that result; while it runs,
    /// what it comes to; one whose run the box stopping cut off says so, never runs again.
    async fn once(&self, key: &str, run: Pin<Box<dyn Future<Output = Said> + Send>>) -> Said {
        let folder = self.home.join("run/tool-commands");
        let file = folder.join(format!("{key}.json"));
        let kept = |file: &Path| {
            let text = kuvo_store::files::text_of(file)?;
            serde_json::from_str::<Value>(&text).ok()
        };
        let answer = |kept: &Value| {
            let result = kept.get("result")?;
            let output = result["output"].as_str().unwrap_or_default().trim();
            let failed = result["code"] != 0 || result["timedOut"] == true;
            let text = match output {
                "" if failed => "That didn't work.",
                "" => "Done.",
                output => output,
            };
            Some(Said {
                text: text.to_owned(),
                refused: failed,
                delivery: None,
                started_session: None,
                answered_session: None,
                wake: serde_json::from_value(result["wake"].clone()).unwrap_or_default(),
                send_result: None,
            })
        };
        let _ = kuvo_store::files::create_private_dirs(&folder);
        let claim = json!({ "pid": std::process::id() });
        let claimed = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&file);
        let Ok(mut claimed) = claimed else {
            for _ in 0..350 {
                let Some(kept) = kept(&file) else {
                    break;
                };
                if let Some(said) = answer(&kept) {
                    return said;
                }
                // COMPAT(2027-03-11): (Still running here, or in a worker of the TypeScript box's: waited for.)
                // Goes once no supported upgrade, repair or rollback can reach this older installation.
                let pid = kept["pid"]
                    .as_u64()
                    .and_then(|pid| u32::try_from(pid).ok())
                    .unwrap_or(0);
                let runs = pid == std::process::id()
                    || kuvo_os::process::legacy_process_runs(pid, "tool-command-worker");
                if !runs {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            return refused("The command worker was interrupted after accepting the command.");
        };
        let written = std::io::Write::write_all(&mut claimed, claim.to_string().as_bytes());
        drop(claimed);
        if written.is_err() {
            let _ = std::fs::remove_file(&file);
            return refused("That didn't work.");
        }
        let (done, said) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let ran = run.await;
            let code = i32::from(ran.refused);
            let result = json!({ "pid": std::process::id(), "result": { "wake": ran.wake, "output": ran.text, "code": code, "timedOut": false } });
            let _ = kuvo_store::files::write_secret(&file, result.to_string().as_bytes());
            let _ = done.send(ran);
        });
        said.await.unwrap_or_else(|_| refused("That didn't work."))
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
        if args.contains_key("passage") {
            if clear || details.is_some() {
                return refused("Give either a passage and its replacement, or the whole job.");
            }
            let mut change = Map::from_iter([("bot".into(), json!(bot.id))]);
            for (field, given) in [("passage", args.get("passage")), ("replacement", args.get("replacement")), ("changed", args.get("changed")), ("summary", args.get("summary").or(args.get("job")))] {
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
                    "Give a passage of your job and its replacement, or a summary and details for all of it, or clear: true to clear it.",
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
