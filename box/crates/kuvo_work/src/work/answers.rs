//! Your answer to what's asked (`POST kuvo/work/asks/:id`): allow, always or deny, with the
//! projects folder when none is picked here yet. What's asked is done here, on the box; its tool
//! has returned by then, so its conversation hears of it as a message. "Always" is kept with the
//! bot (`work.allowed` in its bot.json), so it asks once for each kind; Edit Bot takes it back.

use std::time::Duration;

use kuvo_engine::LateAnswer;
use kuvo_store::locks::Turn;
use serde_json::{Map, Value, json};

use super::{Work, projects, session_asks::{is_reset, needs_folder}};
use crate::bots::here::{BotHere, change_description};

/// What a bot may be allowed Always (kept with it): a project's; a reset's is the account's.
const BOT_ACTIONS: &[&str] = &["makeProject", "cloneProject"];
pub(super) const GONE: &str = "That's been answered, or it isn't asked any more.";
const MINUTE: i64 = 60_000;
const NO_MORE: &str =
    "Don't ask again for it: go on without it, or ask them in a line what they'd like instead.";
const OVERNIGHT: &str =
    "so it's no for now. Go on without it; it waits for the user in the morning report.";

pub(super) type Refused = (u16, String);

/// How long an answer being carried out keeps its ask from being answered again.
const CLAIM: i64 = 15 * MINUTE;

use kuvo_store::now_ms as now;

fn since(at: &Value) -> i64 {
    now() - at.as_f64().map_or(0, |at| at as i64)
}

fn failed(error: impl ToString) -> Refused {
    (500, error.to_string())
}

fn no<T>(status: u16, message: &str) -> Result<T, Refused> {
    Err((status, message.to_owned()))
}

/// Whether an answer to `ask` is being carried out now.
pub(super) fn being_answered(ask: &Value) -> bool {
    ask["answering"].is_number() && since(&ask["answering"]) < CLAIM
}

/// How long a reset stays asked: its limits have mostly refilled by themselves after that.
fn reset_life() -> i64 {
    let given = std::env::var("KUVO_WORK_ASK_WAIT").ok().and_then(|wait| wait.parse().ok());
    given.filter(|wait| *wait > 0).unwrap_or(24 * 60 * MINUTE)
}

/// Why a reset's ask is over without your answer, if it is: what its conversation is told.
/// And what its card says then.
fn reset_over(ask: &Value) -> Option<(&'static str, &'static str)> {
    if !is_reset(ask) || ask["answered"].is_object() || being_answered(ask) {
        return None;
    }
    if ask["answering"].is_number() {
        // (Spending it was cut short, and it can't be told whether it went through: never offered
        // again, so it's never spent twice.)
        return Some((
            "Using the reset was interrupted, so it may or may not have been used: read plan_limits before you ask again.",
            "Interrupted, so it may or may not have been used.",
        ));
    }
    (since(&ask["at"]) >= reset_life())
        .then_some((
            "The user didn't answer, so the reset isn't asked for any more. No reset was used.",
            "Not used: you didn’t answer within a day.",
        ))
}

/// What came of an answer: `text` for the agent, and `line` for the person, where theirs is
/// shorter.
pub(super) struct Came {
    pub text: String,
    pub failed: bool,
    line: Option<String>,
    /// What it made, for the card's Open.
    open: Option<String>,
}

impl Came {
    fn no(text: String, line: &str) -> Self {
        Self { text, failed: true, line: Some(line.to_owned()), open: None }
    }
}

impl From<(String, bool)> for Came {
    fn from((text, failed): (String, bool)) -> Self {
        Self { text, failed, line: None, open: None }
    }
}

/// The answered card as its conversation keeps it (`kuvo.proposal` on the answer's message, as a
/// proposal's is), so it lands where the answer does.
fn landed(ask: &Value, came: &Came) -> Value {
    let about = ask["project"].as_str().unwrap_or_default();
    let (kind, title) = if is_reset(ask) {
        ("reset", format!("Limit reset for {about}"))
    } else {
        ("project", format!("Project {about}"))
    };
    let mut card = json!({ "id": ask["id"], "kind": kind, "title": title, "changes": [], "words": came.line.as_ref().unwrap_or(&came.text) });
    if let Some(open) = &came.open {
        card["open"] = json!(open);
    }
    card
}

/// An answer taken, to be carried out (`finish_ask`): no other is taken meanwhile.
pub(super) struct Claimed {
    ask: Value,
    answer: String,
    picked: Option<std::path::PathBuf>,
    overnight: bool,
}

impl Work {
    /// Resets no longer asked for, ended and their conversations told (`tell_late_answers`).
    pub(super) fn end_asks_over(&self) {
        if !self.kept_asks().iter().any(|ask| reset_over(ask).is_some()) {
            return;
        }
        let _ = self.change_asks(|asks| {
            for ask in asks {
                if let Some((why, line)) = reset_over(ask) {
                    let card = landed(ask, &Came::no(why.to_owned(), line));
                    ask["answered"] = json!({ "answer": "deny", "text": why, "isError": true, "at": now(), "card": card });
                }
            }
        });
    }

    /// When an open ask next changes by itself: an answer cut short, or a reset's time.
    pub(super) fn asks_due(&self) -> Option<i64> {
        let at = |at: &Value| at.as_f64().map_or(0, |at| at as i64);
        self.kept_asks()
            .iter()
            .filter(|ask| !ask["answered"].is_object())
            .filter_map(|ask| {
                if being_answered(ask) {
                    Some(at(&ask["answering"]) + CLAIM)
                } else {
                    is_reset(ask).then(|| at(&ask["at"]) + reset_life())
                }
            })
            .min()
    }

    /// The asks as `change` leaves them, each change in its turn,
    /// and their cards told: answered ones go once their conversation is told (a week at
    /// most); unanswered ones of a bot that's gone, or asked a week ago and more.
    pub(super) fn change_asks<T>(
        &self,
        change: impl FnOnce(&mut Vec<Value>) -> T,
    ) -> Result<T, Refused> {
        self.try_change_asks(|asks| Ok(change(asks)))
    }

    /// Only publish a change when the caller won the claim.
    pub(super) fn try_change_asks<T>(
        &self,
        change: impl FnOnce(&mut Vec<Value>) -> Result<T, Refused>,
    ) -> Result<T, Refused> {
        let folder = self.records.folder();
        std::fs::create_dir_all(folder).map_err(failed)?;
        let file = folder.join("asks.json");
        let turn = Turn::take(&file, Duration::from_secs(3)).map_err(failed)?;
        let mut asks = self.kept_asks();
        let made = change(&mut asks)?;
        let week = 7 * 24 * 60 * MINUTE;
        let here = |bot: &str| BotHere::read(&self.bots, bot).is_some();
        asks.retain(|each| match &each["answered"] {
            Value::Object(answered) => {
                let at = answered.get("at").unwrap_or(&Value::Null);
                let (since, untold) = (since(at), each["toldLate"] != true);
                since < 15 * MINUTE || (each["late"] == true && untold && since < week)
            }
            _ => each["bot"].as_str().is_none_or(here) && since(&each["at"]) < week,
        });
        let text = serde_json::to_string_pretty(&json!({ "asks": asks })).map_err(failed)?;
        kuvo_store::files::write_secret(&file, text.as_bytes()).map_err(failed)?;
        drop(turn);
        self.work_asks.changed();
        Ok(made)
    }

    /// "Always": `action` kept with the bot, for its next time.
    fn allow_always(&self, bot: &str, action: &str) -> std::io::Result<()> {
        let Some(here) = BotHere::read(&self.bots, bot) else {
            return Ok(());
        };
        let allow = |now: Option<Map<String, Value>>| {
            let mut described = now.unwrap_or(here.described.clone());
            let work = described.get("work").and_then(Value::as_object);
            let mut work = work.cloned().unwrap_or_default();
            let had = work.get("allowed").and_then(Value::as_array).cloned();
            let had = had.unwrap_or_default();
            let kept = |each: &&str| *each == action || had.contains(&json!(each));
            let allowed: Vec<&str> = BOT_ACTIONS.iter().copied().filter(kept).collect();
            work.insert("allowed".into(), json!(allowed));
            described.insert("work".into(), Value::Object(work));
            Ok(Some(described))
        };
        change_description(&here.folder, allow, false)?;
        self.list.changed();
        Ok(())
    }

    /// What the asked action does, in its maker's words, and whether it failed; done now.
    pub(super) async fn do_work(&self, ask: &Value) -> Came {
        let here = self.settings.here();
        let mut making = ask["given"].as_object().cloned().unwrap_or_default();
        let clones = ask["action"] == "cloneProject";
        let keep = |key: &String| ["name", "git", "folder"].contains(&key.as_str());
        making.retain(|key, value| !value.is_null() && (keep(key) || (clones && key == "clone")));
        let bot = ask["bot"].as_str();
        let made_by = bot.map(|bot| json!({ "bot": bot, "name": ask["name"], "at": now() }));
        let (settings, home) = (&self.settings, &self.home);
        match projects::make_project(&making, made_by, settings, home).await {
            Ok(made) => {
                bot.inspect(|bot| self.records.note_changed(bot));
                Came {
                    text: projects::made_words(&made, settings.account(), here),
                    failed: false,
                    line: Some(projects::made_line(&made, settings.account(), here)),
                    open: made.project["directory"].as_str().map(|directory| format!("project:{directory}")),
                }
            }
            Err((500, why)) => (format!("Couldn't do it: {why}"), true).into(),
            Err((_, why)) => (why, true).into(),
        }
    }

    /// Your answer to the ask `id` (`POST kuvo/work/asks/:id`): done, and its conversation told.
    /// What was answered, or a status and why not.
    pub async fn answer_work(
        &self,
        id: &str,
        given: &Map<String, Value>,
    ) -> Result<Value, Refused> {
        let answer = given.get("answer").and_then(Value::as_str).unwrap_or_default();
        let folder = given.get("folder").filter(|folder| !folder.is_null());
        let overnight = given.get("overnight") == Some(&json!(true));
        let claimed = self.claim_ask(id, answer, folder, overnight)?;
        // (Carried out even if the client that answered goes away.)
        let work = self.clone();
        tokio::spawn(async move { work.finish_ask(claimed).await }).await.map_err(failed)?
    }

    /// The answer to the ask `id`, taken: one at a time, so another given meanwhile (on another
    /// computer, say) finds it gone. `folder`: where new projects go, where none is picked yet.
    pub(super) fn claim_ask(
        &self,
        id: &str,
        answer: &str,
        folder: Option<&Value>,
        overnight: bool,
    ) -> Result<Claimed, Refused> {
        self.end_asks_over();
        self.try_change_asks(|asks| {
            let Some(kept) = asks.iter_mut().find(|each| {
                each["id"] == id && !each["answered"].is_object() && !being_answered(each)
            }) else {
                return no(404, GONE);
            };
            if !["allow", "always", "deny"].contains(&answer) {
                return no(400, "Answer allow, always or deny.");
            }
            // Picking the offered folder may create it. A withdrawal must
            // compete before that first effect, under the same file lock.
            let mut picked = None;
            if answer != "deny" && needs_folder(kept, &self.settings) {
                let Some(folder) = folder else {
                    return no(400, "Pick the folder new projects go in.");
                };
                picked = Some(self.picked_folder(folder)?);
            }
            let ask = kept.clone();
            kept["answering"] = json!(now());
            kept["late"] = json!(true);
            Ok(Claimed { ask, answer: answer.to_owned(), picked, overnight })
        })
    }

    /// `folder` as the projects folder: one that's there, or the usual `~/Projects`, made now.
    fn picked_folder(&self, folder: &Value) -> Result<std::path::PathBuf, Refused> {
        let refused = match self.settings.folder_given(folder) {
            Ok(folder) => return Ok(folder),
            Err(why) => why,
        };
        let offered = self.settings.offered();
        let shown = projects::shown_path(&offered.to_string_lossy(), self.settings.account());
        let given = folder.as_str().map(|given| given.trim().trim_end_matches(['/', '\\']));
        if given == offered.to_str() || given == Some(shown.as_str()) {
            std::fs::create_dir_all(&offered).map_err(failed)?;
            return Ok(offered);
        }
        no(400, &refused)
    }

    /// The answer taken carried out, kept with its ask, and told to its conversation.
    pub(super) async fn finish_ask(&self, claimed: Claimed) -> Result<Value, Refused> {
        let Claimed { ask, answer, picked, overnight } = claimed;
        let id = ask["id"].as_str().unwrap_or_default();
        let came = if is_reset(&ask) {
            self.finish_reset(&ask, &answer).await
        } else {
            self.finish_project(&ask, &answer, picked, overnight).await
        };
        let at = now();
        let answered = json!({ "answer": answer, "text": came.text, "isError": came.failed, "at": at });
        let card = landed(&ask, &came);
        self.change_asks(|asks| {
            if let Some(kept) = asks.iter_mut().find(|each| each["id"] == id) {
                kept["answered"] = answered.clone();
                kept["answered"]["card"] = card;
                kept.as_object_mut().map(|kept| kept.shift_remove("answering"));
            }
        })?;
        let bot = ask["bot"].as_str();
        bot.inspect(|bot| self.records.note_changed(bot));
        self.tell_late(id).await;
        Ok(answered)
    }

    async fn finish_reset(&self, ask: &Value, answer: &str) -> Came {
        if answer == "deny" {
            let named = ask["project"].as_str().unwrap_or_default();
            let text = format!("The user said no to using one of {named}'s resets. Don't ask again for it.");
            return Came::no(text, "Not used.");
        }
        let Some(resets) = &self.resets else {
            return ("The coding agents aren't running here, so the reset wasn't used.".to_owned(), true).into();
        };
        let row = ask["reset"]["row"].as_str().unwrap_or_default();
        let by = ask["name"].as_str().unwrap_or_default();
        resets.spend_for(row, by, answer == "always", false).await.into()
    }

    async fn finish_project(
        &self,
        ask: &Value,
        answer: &str,
        picked: Option<std::path::PathBuf>,
        overnight: bool,
    ) -> Came {
        let action = ask["action"].as_str().unwrap_or_default();
        let project = ask["project"].as_str().unwrap_or_default();
        let clone = ask["clone"].as_str().unwrap_or_default();
        let what = match action {
            "cloneProject" => format!("cloning {clone} as {project}"),
            _ => format!("making {project}"),
        };
        if answer == "deny" {
            let text = if overnight {
                format!("No one could answer {what} overnight, {OVERNIGHT}")
            } else {
                format!("The user said no to {what}. {NO_MORE}")
            };
            return Came::no(text, "Not made.");
        }
        // Whatever goes wrong is its answer, so the ask is never left half answered.
        let mut ready = Ok(());
        if let Some(picked) = picked.filter(|_| !matches!(self.settings.projects_folder(), Ok(Some(_)))) {
            let set = self.settings.change(&json!({ "projectsFolder": picked }));
            ready = set.map(drop).map_err(|(_, why)| why);
        }
        let bot = ask["bot"].as_str().filter(|_| BOT_ACTIONS.contains(&action));
        if let (Ok(()), "always", Some(bot)) = (&ready, answer, bot) {
            ready = self.allow_always(bot, action).map_err(|error| error.to_string());
        }
        match ready {
            Ok(()) => {
                // An answer can arrive days later, with a newly picked folder.
                // Weigh the actual clone and destination before doing the work.
                let check = async {
                    let engine = self.list.engine();
                    let id = ask["session"].as_str();
                    let header = match id {
                        Some(id) => engine.work_engine().session_data(id).await.unwrap_or(Value::Null),
                        None => Value::Null,
                    };
                    let access = kuvo_services::tool_access::ToolAccess::new(&self.home, engine, &header, id, &Default::default()).await?.confirmed();
                    if let Some(address) = ask["given"]["clone"].as_str() { access.website(address).await?; }
                    let root = self.settings.projects_folder().map_err(|(_, why)| why)?;
                    if let Some(place) = ask["given"]["folder"].as_str().map(std::path::PathBuf::from)
                        .or_else(|| super::asks::project_place(project, root.as_deref()))
                    {
                        access.folder(&place).await?;
                        access.files("edit", &[place]).await?;
                    }
                    Ok::<_, String>(())
                }.await;
                if let Err(why) = check { return Came::no(why, "Not made."); }
                self.do_work(ask).await
            }
            Err(error) => (format!("Couldn't do it: {error}"), true).into(),
        }
    }

    /// A deleted conversation's own asks go with it. (A bot's go with the bot.)
    pub fn forget_session(&self, session: &str) {
        let theirs = |ask: &Value| ask["bot"].is_null() && ask["session"] == session;
        if self.kept_asks().iter().any(theirs) {
            let _ = self.change_asks(|asks| asks.retain(|ask| !theirs(ask)));
        }
    }

    /// An answered one told to its conversation here (its tool has returned), and noted once
    /// it is. Not while it moves to or from another computer, nor while it can't be reached (nor
    /// where it isn't this engine's): tried again later.
    pub async fn tell_late(&self, id: &str) {
        let _delivery = self.late_delivery.lock().await;
        let asks = self.kept_asks();
        let Some(ask) = asks.iter().find(|each| each["id"] == id) else {
            return;
        };
        let (text, session) = (ask["answered"]["text"].as_str(), ask["session"].as_str());
        let untold = ask["late"] == true && ask["toldLate"] != true;
        let (Some(text), Some(session), true) = (text, session, untold) else {
            return;
        };
        let Some(engine) = self.list.engine().agents_wake_engine() else {
            return;
        };
        if !matches!(engine.session(session).await, Ok(Some(_))) {
            return;
        }
        // (When it was last asked: what its conversation's starter asked of it then is re-opened
        // by it, `watch::turns::late_answer`.)
        let asked = ask.get("lastAsked").filter(|at| at.is_number()).unwrap_or(&ask["at"]);
        let line = format!("You answered: {text}");
        let told = engine.tell_answer(LateAnswer {
            session,
            ask: id,
            again: "",
            asked: asked.clone(),
            told: text,
            line: &line,
            card: Some(&ask["answered"]["card"]).filter(|card| card.is_object()),
        });
        if told.await.is_ok() {
            let _ = self.change_asks(|asks| {
                let kept = asks.iter_mut().filter(|each| each["id"] == id);
                kept.for_each(|kept| kept["toldLate"] = json!(true));
            });
        }
    }
}
