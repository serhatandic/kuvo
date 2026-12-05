//! list_sessions' words, for the caller's sessions here and on your other computers, and
//! make_project: a new project, made once the user allows it (at once for a bot they said Always
//! to), its tool waiting for their answer a while.

use std::{path::Path, time::Duration};

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{Caller, Said, calls::RowsThere, refused, said};
use crate::work::{
    Work,
    asks::{asks_in, folder_name, project_place},
    projects::{cloneable, named_place, shown_path, taken},
};

/// A count as the app writes it, with commas.
pub(super) fn counted(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// How long ago `at` was, in words.
fn ago(at: i64, now: i64) -> String {
    let minutes = ((now - at).max(0) as f64 / 60_000.0).round() as i64;
    if minutes < 2 {
        return "a minute ago".into();
    }
    if minutes < 90 {
        return format!("{minutes} minutes ago");
    }
    let hours = (minutes as f64 / 60.0).round() as i64;
    if hours < 36 {
        return format!("{hours} hours ago");
    }
    format!("{} days ago", (hours as f64 / 24.0).round() as i64)
}

impl Work {
    /// Where a session works, in words.
    fn place_words(&self, row: &Value) -> String {
        if let Some(project) = row["project"].as_str() {
            return format!("in {project}");
        }
        let folder = row["folder"].as_str().unwrap_or_default();
        if Path::new(folder) == self.home.join("chats") {
            return "in the chats".into();
        }
        let base = Path::new(folder)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        format!(
            "in {}",
            base.filter(|base| !base.is_empty())
                .as_deref()
                .unwrap_or(folder)
        )
    }

    /// One session in a line (and its last reply under it), as list_sessions says it.
    fn row_line(&self, row: &Value) -> String {
        let text = |field: &str| row[field].as_str().unwrap_or_default();
        let model = &row["model"];
        let model = match (model["providerID"].as_str(), model["id"].as_str()) {
            (Some(provider), Some(id)) => {
                let variant = model["variant"]
                    .as_str()
                    .filter(|variant| !variant.is_empty());
                let variant = variant
                    .map(|variant| format!(" ({variant})"))
                    .unwrap_or_default();
                format!(" · {provider}/{id}{variant}")
            }
            _ => String::new(),
        };
        let left = row["leftRunning"].as_array().into_iter().flatten();
        let left: Vec<&str> = left.filter_map(Value::as_str).collect();
        let state = match text("state") {
            "asking" => {
                let id = row["askID"]
                    .as_str()
                    .map(|id| format!(" (ask {id})"))
                    .unwrap_or_default();
                // A question, whole: every part, its choices, and how to answer it.
                match text("asks").strip_prefix("Asks: ") {
                    Some(question) => format!("asks{id}: {question}"),
                    None => {
                        let asks = text("asks");
                        let asks = asks.strip_prefix("Wants to ").unwrap_or(asks);
                        let asks = asks.strip_suffix('.').unwrap_or(asks);
                        format!("asks to {asks}{id}")
                    }
                }
            }
            "limit" => format!("stopped at a usage limit: {}", text("limit")),
            "waiting" => format!(
                "its turn ended; waiting on what it left running: {}",
                left.join(", ")
            ),
            "working" if !left.is_empty() => {
                format!("working (and left running: {})", left.join(", "))
            }
            state => state.to_owned(),
        };
        let under = if row["depth"].as_u64().unwrap_or(1) > 1 {
            format!(", started by {}", text("startedBy"))
        } else {
            String::new()
        };
        let reply = match row["lastReply"].as_str() {
            Some(reply) if !reply.is_empty() && text("state") != "asking" => {
                let head = if row["replyBeforeStop"] == true {
                    "Last reply, from its turn that ended before it was stopped"
                } else {
                    "Last reply"
                };
                format!("\n  {head}: {reply}")
            }
            _ => String::new(),
        };
        let context = &row["context"];
        let held = if let Some(used) = context["used"].as_u64() {
            format!(" · {} tokens in context now", counted(used))
        } else if context.is_object() {
            " · just summarized, context size known after its next step".into()
        } else {
            String::new()
        };
        let tokens = row["tokens"].as_u64().filter(|tokens| *tokens > 0);
        let tokens = tokens
            .map(|tokens| format!(" · {} tokens used in total", counted(tokens)))
            .unwrap_or_default();
        format!(
            "- {} (address {}), {}: {state}{model}{under}{held}{tokens}{reply}",
            text("title"),
            text("session"),
            self.place_words(row)
        )
    }

    /// list_sessions' words: the caller's sessions here (`rows`), then those on each other
    /// computer, live or as of when it last told.
    pub fn describe_list(&self, rows: &[Value], there: &[RowsThere]) -> Said {
        let others: Vec<&RowsThere> = there.iter().filter(|each| !each.rows.is_empty()).collect();
        if rows.is_empty() && others.is_empty() {
            return said(
                "You haven't started any sessions (or they're archived). Start one with start_session.",
            );
        }
        let lines = |rows: &[Value]| {
            rows.iter()
                .map(|row| self.row_line(row))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let mut parts = Vec::new();
        if !rows.is_empty() {
            let on = if others.is_empty() {
                String::new()
            } else {
                format!(" on {}", self.settings.here())
            };
            parts.push(format!(
                "Your sessions{on}, the latest first:\n{}",
                lines(rows)
            ));
        }
        let now = jiff::Timestamp::now().as_millisecond();
        for each in others {
            let name = &each.name;
            let head = match &each.away {
                Some(away) => {
                    let when = each
                        .as_of
                        .map_or_else(|| "when it last told".into(), |at| ago(at, now));
                    format!(
                        "On {name}, as of {when}. {name} isn't answering ({away}): what it asks waits, and a stop or an answer you give is kept and done when it's back."
                    )
                }
                None => format!("On {name}, the latest first:"),
            };
            parts.push(format!("{head}\n{}", lines(&each.rows)));
        }
        said(parts.join("\n\n"))
    }

    /// Whether the user said Always to `action` for the bot `bot`.
    fn bot_allows(&self, bot: &str, action: &str) -> bool {
        let here = crate::bots::here::BotHere::read(&self.bots, bot);
        here.is_some_and(|here| {
            let allowed = here
                .described
                .get("work")
                .and_then(|work| work["allowed"].as_array().cloned());
            allowed.unwrap_or_default().contains(&json!(action))
        })
    }

    /// make_project: a new project, in the projects folder the user picked (or the folder named
    /// for it), made once they allow it. Waits for their answer a while (not on Autopilot); after
    /// that it stays asked, and the conversation is told when they answer.
    pub async fn make_project_tool(&self, caller: &Caller, args: &Map<String, Value>) -> Said {
        let text = |field: &str| {
            args.get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty())
        };
        let Some(name) = text("name") else {
            return refused("Say what it's called (name).");
        };
        if folder_name(name).is_none() {
            return refused(format!(
                "{name} can't be a folder's name: use letters or numbers."
            ));
        }
        let clone = text("clone");
        if let Some(clone) = clone.filter(|clone| !cloneable(clone)) {
            return refused(format!(
                "{clone} isn't a repository address git can clone: give an https or ssh one."
            ));
        }
        let account = self.settings.account();
        let named = match text("folder") {
            Some(folder) => match named_place(Some(folder), account) {
                Ok(folder) => Some(folder),
                Err((_, why)) => return refused(why),
            },
            None => None,
        };
        // What would fail anyway isn't asked.
        let root = self.settings.projects_folder();
        let place = named
            .clone()
            .or_else(|| project_place(name, root.as_deref()));
        if let Some(place) = &place {
            let shown = shown_path(&place.to_string_lossy(), account);
            let projects = kuvo_services::git::read_projects(&self.home).unwrap_or_default();
            let listed = projects.iter().find(|each| {
                each.get("directory").and_then(Value::as_str) == Some(&*place.to_string_lossy())
                    && each.get("removed") != Some(&Value::Bool(true))
            });
            if let Some(listed) = listed {
                let base = place
                    .file_name()
                    .map(|base| base.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let called = listed
                    .get("name")
                    .and_then(Value::as_str)
                    .map_or(base, str::to_owned);
                return refused(format!(
                    "There's a project at {shown} already: {called}. Start sessions in it with start_session."
                ));
            }
            if let Some(why) = taken(place, named.is_some(), clone.is_some(), &shown) {
                return refused(why);
            }
        }
        let bot = caller.bot.as_ref();
        let asker = bot
            .and_then(|bot| bot.described.get("name").and_then(Value::as_str))
            .unwrap_or(&caller.name);
        let action = if clone.is_some() {
            "cloneProject"
        } else {
            "makeProject"
        };
        let mut given = json!({ "name": name });
        if args.get("git") == Some(&Value::Bool(false)) {
            given["git"] = json!(false);
        }
        if let Some(clone) = clone {
            given["clone"] = json!(clone);
        }
        if let Some(named) = &named {
            given["folder"] = json!(named);
        }
        let mut ask = json!({ "action": action, "session": caller.session, "name": asker, "project": name, "given": given });
        if let Some(bot) = bot {
            ask["bot"] = json!(bot.id);
            if self.bot_allows(&bot.id, action) && (named.is_some() || root.is_some()) {
                let (text, failed) = self.do_work(&ask).await;
                return Said {
                    text,
                    refused: failed,
                    delivery: None,
                    started_session: None,
                    answered_session: None,
                    send_result: None,
                };
            }
        }
        let Ok(id) = self.ask_work(ask, clone, named.as_deref(), root.as_deref()) else {
            return refused("Couldn't ask the user: this computer couldn't keep the ask.");
        };
        let wait = {
            let given = std::env::var("KUVO_WORK_ASK_WAIT")
                .ok()
                .and_then(|wait| wait.parse().ok());
            Duration::from_millis(given.filter(|wait| *wait > 0).unwrap_or(600_000))
        };
        match self.answer_of(&id, wait).await {
            Some(answer) => Said {
                text: answer["text"].as_str().unwrap_or_default().to_owned(),
                refused: answer["isError"] == true,
                delivery: None,
                started_session: None,
                answered_session: None,
                send_result: None,
            },
            None => said(format!(
                "The user hasn't answered yet: it stays asked on {}, and you'll hear when they answer. Carry on with what you can meanwhile.",
                self.settings.here()
            )),
        }
    }

    pub(super) async fn use_reset(
        &self,
        caller: Option<&Caller>,
        args: &Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Said {
        let Some(caller) = caller else {
            return refused("Only a conversation on this computer can use a reset from here.");
        };
        let Some(wanted) = args
            .get("account")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return refused("Say which account (account), as plan_limits lists it.");
        };
        if args.get("withdraw") == Some(&Value::Bool(true)) {
            // A saved row ID still works after an account disappears. If given a short
            // account name instead, resolve it exactly as the original reset request does.
            let mut withdrawn = self.reset_asks.withdraw(&caller.session, wanted);
            if !withdrawn
                && let Some(resets) = &self.resets
                && let Ok(row) = resets.find(wanted).await
                && let Some(id) = row["id"].as_str()
            {
                withdrawn = self.reset_asks.withdraw(&caller.session, id);
            }
            return if withdrawn {
                said("The pending reset ask was withdrawn.")
            } else {
                refused("No pending reset ask for that account in this conversation.")
            };
        }
        let Some(resets) = self.resets.as_ref() else {
            return refused("The coding agents aren't running here now, so no reset can be used.");
        };
        let row = match resets.find(wanted).await {
            Ok(row) => row,
            Err(why) => return refused(why),
        };
        let id = row["id"].as_str().unwrap_or_default();
        let name = row["title"].as_str().unwrap_or_default();
        let offer = match resets.offer(id).await {
            Ok(offer) => offer,
            Err(error) => {
                return refused(format!(
                    "{name}'s resets can't be used now: {}",
                    kuvo_services::usage::resets::refusal_words(error).await
                ));
            }
        };
        if offer["always"] == true {
            let (text, error) = resets.spend_for(id, &caller.name, false, true).await;
            return Said {
                text,
                refused: error,
                delivery: None,
                started_session: None,
                answered_session: None,
                send_result: None,
            };
        }
        let mut reset =
            json!({"row":id,"account":name,"service":row["service"],"count":offer["count"]});
        if let Some(refills) = offer.get("refills") {
            reset["refills"] = refills.clone();
        }
        let bot = caller.works_for();
        let wait = Duration::from_millis(
            std::env::var("KUVO_WORK_ASK_WAIT").ok().and_then(|s| s.parse().ok())
                .filter(|n| *n > 0).unwrap_or(600_000),
        );
        let (text, error) = self.reset_asks.ask(&caller.session, &caller.name,
            bot.as_ref().map(|bot| bot.bot.as_str()), reset, wait, cancel).await;
        if error { refused(text) } else { said(text) }
    }

    /// What's asked, kept for the user to answer (one open card a conversation for each
    /// project): its id.
    fn ask_work(
        &self,
        mut ask: Value,
        clone: Option<&str>,
        named: Option<&Path>,
        root: Option<&Path>,
    ) -> Result<String, (u16, String)> {
        let project = ask["project"].as_str().unwrap_or_default().to_owned();
        let folder = named
            .map(Path::to_path_buf)
            .or_else(|| project_place(&project, root));
        let id = self.change_asks(|asks| {
            let same = asks.iter_mut().find(|each| {
                !each["answered"].is_object()
                    && each["session"] == ask["session"]
                    && each["action"] == ask["action"]
                    && each["project"].as_str().unwrap_or_default().to_lowercase()
                        == project.to_lowercase()
            });
            if let Some(same) = same {
                same.as_object_mut().map(|same| same.shift_remove("late"));
                // (Asked again now: what its late answer answers was asked now, too.)
                same["lastAsked"] = json!(jiff::Timestamp::now().as_millisecond());
                return same["id"].as_str().unwrap_or_default().to_owned();
            }
            let mut bytes = [0u8; 12];
            let _ = getrandom::fill(&mut bytes);
            let letters = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
            let id: String = bytes
                .iter()
                .map(|byte| letters[usize::from(*byte) % 62] as char)
                .collect();
            let id = format!("wak_{id}");
            let base = named
                .and_then(Path::file_name)
                .map(|base| base.to_string_lossy().into_owned());
            ask["id"] = json!(id);
            if let Some(clone) = clone {
                ask["clone"] = json!(clone);
            }
            ask["folderName"] = json!(
                base.or_else(|| folder_name(&project))
                    .unwrap_or(project.clone())
            );
            ask["folder"] = json!(folder);
            ask["at"] = json!(jiff::Timestamp::now().as_millisecond());
            asks.push(ask.clone());
            id
        })?;
        if let Some(bot) = ask["bot"].as_str() {
            self.records.note_changed(bot);
        }
        Ok(id)
    }

    /// The answer to ask `id`, once the user gives it, until `wait` goes by: none then, and it
    /// stays asked (its conversation is told when they answer).
    async fn answer_of(&self, id: &str, wait: Duration) -> Option<Value> {
        match answered(&self.asks_file(), &self.bots, id, wait).await {
            Waited::Answered(answer) => return Some(answer),
            Waited::Gone => return None,
            Waited::TooLong => {}
        }
        // No longer waited for: told to its conversation once answered; one answered just now, here.
        self.change_asks(|asks| {
            let ask = asks.iter_mut().find(|each| each["id"] == id)?;
            if ask["answered"].is_object() {
                return Some(ask["answered"].clone());
            }
            ask["late"] = json!(true);
            None
        })
        .ok()
        .flatten()
    }
}

/// How a wait for an ask's answer ended.
#[derive(Debug, PartialEq)]
enum Waited {
    /// The user answered: their answer.
    Answered(Value),
    /// It isn't asked any more, or its bot is gone: there's no one to answer for.
    Gone,
    /// Its wait went by unanswered.
    TooLong,
}

/// The answer to ask `id` kept in `asks` (`asks.json`), as it's written there, until `wait` goes
/// by. Its bot's files in `bots` are watched too: a bot removed meanwhile ends it.
async fn answered(asks: &Path, bots: &Path, id: &str, wait: Duration) -> Waited {
    let until = tokio::time::Instant::now() + wait;
    // (Watched before each look: what's written in between is still heard of.)
    let mut told = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
    let mut watched = vec![asks.to_owned()];
    told.set_files(watched.clone());
    loop {
        let kept = asks_in(asks);
        let Some(ask) = kept.iter().find(|each| each["id"] == id) else {
            return Waited::Gone;
        };
        if let Some(bot) = ask["bot"].as_str() {
            let files = [bots.join(bot).join("bot.json"), bots.join(bot).join("session")];
            if !watched.contains(&files[0]) {
                watched.extend(files);
                // (From the bots' folder: a watch held inside a bot's own would keep it from
                // being removed on Windows.)
                told.set_files_at_roots(watched.clone(), vec![bots.to_owned()]);
            }
            if crate::bots::here::BotHere::read(bots, bot).is_none() {
                return Waited::Gone;
            }
        }
        if ask["answered"].is_object() {
            return Waited::Answered(ask["answered"].clone());
        }
        tokio::select! {
            () = told.changed() => {}
            () = tokio::time::sleep_until(until) => return Waited::TooLong,
        }
    }
}

#[cfg(test)]
mod answer_tests {
    //! A tool's wait for the user's answer to what a bot asks, as `asks.json` keeps it (the test
    //! writes it as the box's routes do) with the bot's own files. Real files and folder watch.

    use std::{path::Path, time::Duration};

    use serde_json::{Value, json};
    use tokio::time::Instant;

    use super::{Waited, answered};

    const ID: &str = "wak_askedHere";
    /// Well under the second the tool once waited between looks.
    const AT_ONCE: Duration = Duration::from_millis(900);
    const BOT: &str = "bot_asking";

    /// Once the wait's watches are in place (the asks' folder and the bots'): what's written then
    /// is heard of as it's written, not by the look the watches take as they start.
    async fn watching() {
        let hub = kuvo_os::watch::WatchHub::default();
        tokio::time::timeout(Duration::from_secs(30), async {
            while hub.watched_folders().await.unwrap_or(0) < 2 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the wait never watched its files");
    }

    fn keep(asks: &Path, ask: Value) {
        std::fs::write(asks, json!({"asks": [ask]}).to_string()).unwrap();
    }

    fn asked() -> Value {
        json!({"id": ID, "action": "makeProject", "project": "Notes", "bot": BOT, "session": "ses_bot"})
    }

    fn a_bot_here(bots: &Path) {
        let folder = bots.join(BOT);
        std::fs::create_dir_all(&folder).unwrap();
        let described = json!({"kuvo": crate::bots::here::DESCRIPTION, "id": BOT, "name": "Helper"});
        std::fs::write(folder.join("bot.json"), described.to_string()).unwrap();
        std::fs::write(folder.join("session"), "ses_bot").unwrap();
    }

    /// The user's answer is taken as it's kept, not on a later look (the tool once looked each
    /// second).
    #[tokio::test]
    async fn an_answer_is_taken_as_its_kept() {
        let home = tempfile::tempdir().unwrap();
        let (asks, bots) = (home.path().join("asks.json"), home.path().join("bots"));
        a_bot_here(&bots);
        keep(&asks, asked());
        let mut began = Instant::now();
        let (waited, ()) = tokio::join!(answered(&asks, &bots, ID, Duration::from_secs(60)), async {
            watching().await;
            began = Instant::now();
            let mut answer = asked();
            answer["answered"] = json!({"allow": true, "at": 5});
            keep(&asks, answer);
        });
        assert_eq!(waited, Waited::Answered(json!({"allow": true, "at": 5})));
        assert!(began.elapsed() < AT_ONCE, "taken after {:?}", began.elapsed());
    }

    /// Its bot removed while it waits: there's no one to answer for, and the wait ends then.
    #[tokio::test]
    async fn the_wait_ends_as_its_bot_is_removed() {
        let home = tempfile::tempdir().unwrap();
        let (asks, bots) = (home.path().join("asks.json"), home.path().join("bots"));
        a_bot_here(&bots);
        keep(&asks, asked());
        let mut began = Instant::now();
        let (waited, ()) = tokio::join!(answered(&asks, &bots, ID, Duration::from_secs(60)), async {
            watching().await;
            began = Instant::now();
            std::fs::remove_dir_all(bots.join(BOT)).unwrap();
        });
        assert_eq!(waited, Waited::Gone);
        assert!(began.elapsed() < AT_ONCE, "ended after {:?}", began.elapsed());
    }

    /// Unanswered, it ends at its deadline.
    #[tokio::test]
    async fn an_unanswered_ask_ends_at_its_deadline() {
        let home = tempfile::tempdir().unwrap();
        let (asks, bots) = (home.path().join("asks.json"), home.path().join("bots"));
        a_bot_here(&bots);
        keep(&asks, asked());
        let began = Instant::now();
        assert_eq!(answered(&asks, &bots, ID, Duration::from_millis(300)).await, Waited::TooLong);
        assert!(began.elapsed() >= Duration::from_millis(300));
    }
}
