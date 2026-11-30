//! A bot speaks in a group from its own conversation: the group's words reach that conversation as
//! a message of their own, and the answer it gives there is what the group hears. One context and
//! one model for the bot, wherever it's asked.
use super::rules::{self, Said};
use crate::bots::here::BotHere;
use kuvo_engine::{AgentSessionSource, BoxMessage, Engine, WakeEngine};
use serde_json::{Value, json};
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// Rows read after the group's message to find its answer; a turn longer than this is read again
/// from where the last read ended.
const PAGE: u32 = 200;

/// What a group says to one of its bots: who it's from, what the bot reads, and what the card in
/// its conversation shows (none: shown as the words themselves).
#[derive(Clone, Debug)]
pub struct Told {
    pub from: String,
    pub text: String,
    pub card: Option<String>,
}

/// How a bot's answer is going.
#[derive(Clone, Debug, PartialEq)]
pub enum Progress {
    /// Its message waits behind what the bot's doing (true), or the bot has it now (false).
    Busy(bool),
    /// You stopped the bot's conversation (true), or let it go on (false).
    Stopped(bool),
    /// Its latest step while it answers.
    Activity(Vec<Value>),
}

/// Who hears how an answer goes, and whether its steps are wanted.
#[derive(Clone)]
pub struct Watch {
    told: Arc<dyn Fn(Progress) + Send + Sync>,
    activity: bool,
}

impl Watch {
    pub fn tell(&self, progress: Progress) {
        (self.told)(progress);
    }
    pub fn new(told: impl Fn(Progress) + Send + Sync + 'static) -> Self {
        Self {
            told: Arc::new(told),
            activity: false,
        }
    }
    pub fn with_activity(mut self) -> Self {
        self.activity = true;
        self
    }
}

fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

/// The bots of this computer, as groups reach them.
#[derive(Clone)]
pub struct Voices {
    home: PathBuf,
    engine: Engine,
    source: Arc<dyn AgentSessionSource>,
    bots: crate::bots::Bots,
    memory_key: &'static str,
}

impl Voices {
    pub fn new(
        home: PathBuf,
        engine: Engine,
        source: Arc<dyn AgentSessionSource>,
        bots: crate::bots::Bots,
        is_mac: bool,
    ) -> Self {
        Self {
            home,
            engine,
            source,
            bots,
            memory_key: if is_mac {
                "kuvo.groups"
            } else {
                "kuvo.groups.machine"
            },
        }
    }

    fn bot(&self, id: &str) -> io::Result<BotHere> {
        BotHere::read(&self.home.join("bots"), id)
            .ok_or_else(|| error("it doesn’t live on this computer any more."))
    }

    fn agents(&self) -> io::Result<WakeEngine> {
        self.engine
            .agents_wake_engine()
            .ok_or_else(|| error("The coding agents aren’t running."))
    }

    pub fn message_id(&self) -> io::Result<String> {
        self.agents()?
            .message_id()
            .map_err(|error| io::Error::other(error.to_string()))
    }

    /// The group's words, as message `prompt` of the bot's own conversation: read after what it's
    /// doing now, or kept on the box while you stopped it.
    pub async fn tell(&self, bot: &str, prompt: &str, told: Told) -> io::Result<()> {
        let bot = self.bot(bot)?;
        if bot.moving() {
            return Err(error("it’s moving to another computer."));
        }
        let metadata = told
            .card
            .as_ref()
            .map(|card| json!({"kuvo":{"news":[{"title":told.from,"said":card}]}}));
        let words = told.card.as_deref().unwrap_or(&told.text);
        self.agents()?
            .tell(
                &bot.session,
                BoxMessage {
                    id: prompt.to_owned(),
                    text: told.text.clone(),
                    metadata,
                    from: &told.from,
                    words,
                    steer: false,
                },
            )
            .await
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(())
    }

    /// Whether the bot's conversation has message `prompt`, read or still waiting.
    pub async fn has_prompt(&self, bot: &str, prompt: &str) -> io::Result<bool> {
        let bot = self.bot(bot)?;
        Ok(self.source.has_message(&bot.session, prompt).await?
            || self.agents()?.waits(&bot.session, prompt).await)
    }

    /// The bot's answer to message `prompt`, once the turn that reads it ends. Never sends it
    /// again; cancelled, it's taken back if it still waits, or its turn is stopped.
    pub async fn follow(
        &self,
        bot_id: &str,
        prompt: &str,
        cancel: &CancellationToken,
        watch: Option<Watch>,
    ) -> io::Result<Said> {
        let mut running = self
            .source
            .running_changes()
            .ok_or_else(|| error("The coding agents aren’t running."))?;
        let tell = |progress| {
            if let Some(watch) = &watch {
                watch.tell(progress);
            }
        };
        let (mut busy, mut stopped, mut shown) = (None, false, None::<Value>);
        let mut missing = 0;
        loop {
            let bot = self.bot(bot_id)?;
            let session = bot.session.as_str();
            let agents = self.agents()?;
            if cancel.is_cancelled() {
                return Err(self.take_back(session, prompt).await);
            }
            let active = running.borrow_and_update().contains(session);
            let now_stopped = agents.stopped(session).await;
            if now_stopped != stopped {
                stopped = now_stopped;
                tell(Progress::Stopped(stopped));
            }
            let waiting = if self.source.has_message(session, prompt).await? {
                if let Some(said) = self.answered(session, prompt, active).await? {
                    return said;
                }
                if active && watch.as_ref().is_some_and(|watch| watch.activity) {
                    let latest = self.activity(session, prompt).await?;
                    if latest != shown {
                        tell(Progress::Activity(latest.clone().into_iter().collect()));
                        shown = latest;
                    }
                }
                Some(false)
            } else if agents.waits(session, prompt).await {
                Some(true)
            } else {
                None
            };
            match waiting {
                Some(waiting) => {
                    missing = 0;
                    if busy != Some(waiting) {
                        busy = Some(waiting);
                        tell(Progress::Busy(waiting));
                    }
                }
                // (Between its line and its transcript for a moment: missing twice, it's gone.)
                None => {
                    missing += 1;
                    if missing >= 2 {
                        return Err(error(format!(
                            "its message was taken back before {} read it",
                            bot.name()
                        )));
                    }
                }
            }
            let pause = if waiting == Some(true) { 3000 } else { 1000 };
            tokio::select! {
                _ = cancel.cancelled() => return Err(self.take_back(session, prompt).await),
                changed = running.changed() => if changed.is_err() {
                    return Err(error("The coding agents aren’t running."));
                },
                _ = tokio::time::sleep(Duration::from_millis(pause)) => (),
            }
        }
    }

    /// The answer to `prompt` once its turn has ended: its words, or why it gave none.
    async fn answered(
        &self,
        session: &str,
        prompt: &str,
        active: bool,
    ) -> io::Result<Option<io::Result<Said>>> {
        let mut rows = Vec::new();
        loop {
            let from = rows
                .last()
                .and_then(|row: &Value| row["id"].as_str())
                .unwrap_or(prompt)
                .to_owned();
            let page = self.source.after(session, &from, PAGE).await?;
            let more = page.len() == PAGE as usize;
            rows.extend(page);
            if let Some(end) = rows.iter().position(|row| row["type"] == "idle") {
                rows.truncate(end + 1);
                break;
            }
            if !more {
                break;
            }
        }
        let end = rows.last().filter(|row| row["type"] == "idle");
        let finished = end.is_some()
            || (!active
                && rows
                    .iter()
                    .any(|row| row["type"] == "assistant" && !row["time"]["completed"].is_null()));
        if !finished {
            return Ok(None);
        }
        let mut said = rules::said(&rows);
        if said.text.is_empty() && said.error.is_none() {
            said.error = Some(match end.map(|end| &end["outcome"]) {
                Some(outcome) if outcome == "failed" => end
                    .and_then(|end| end["error"]["message"].as_str())
                    .map_or_else(|| "its turn failed".to_owned(), str::to_owned),
                Some(outcome) if outcome == "interrupted" => {
                    "it was stopped before it answered".to_owned()
                }
                _ => "it stopped without saying anything".to_owned(),
            });
        }
        Ok(Some(if said.text.is_empty() {
            Err(error(said.error.unwrap_or_default()))
        } else {
            Ok(said)
        }))
    }

    /// The bot's latest step, while the turn under way is the one reading `prompt`.
    async fn activity(&self, session: &str, prompt: &str) -> io::Result<Option<Value>> {
        let recent = self.source.recent(session, 8).await?;
        let ours = recent
            .iter()
            .find(|row| row["type"] == "user")
            .is_some_and(|row| row["id"] == prompt);
        if !ours {
            return Ok(None);
        }
        let shown = self.engine.shown_rows(recent).await;
        Ok(rules::latest_activity(&shown))
    }

    /// Message `prompt` taken back if it still waits, or the turn reading it stopped.
    pub async fn stop(&self, bot: &str, prompt: &str) -> io::Result<()> {
        let bot = self.bot(bot)?;
        self.take_back(&bot.session, prompt).await;
        Ok(())
    }

    /// `prompt` taken back if it still waits, or the turn reading it stopped.
    async fn take_back(&self, session: &str, prompt: &str) -> io::Error {
        if let Ok(agents) = self.agents()
            && agents.waits(session, prompt).await
        {
            let _ = agents.withdraw(session, prompt).await;
        } else if self
            .source
            .recent(session, 40)
            .await
            .is_ok_and(|recent| {
                recent
                    .iter()
                    .find(|row| row["type"] == "user")
                    .is_some_and(|row| row["id"] == prompt)
            })
        {
            let _ = self.source.interrupt(session, false).await;
        }
        io::ErrorKind::Interrupted.into()
    }

    /// The recap of its groups that the bot's conversation keeps in its instructions.
    pub async fn remember(&self, bot_id: &str, text: Option<String>) -> io::Result<()> {
        let Ok(bot) = self.bot(bot_id) else {
            return Ok(());
        };
        let Some(entries) = self.source.instructions(&bot.session).await? else {
            return Ok(());
        };
        let former = if self.memory_key == "kuvo.groups" {
            "kuvo.groups.machine"
        } else {
            "kuvo.groups"
        };
        if entries.contains_key(former) {
            self.source
                .set_instruction(&bot.session, former, None)
                .await?;
        }
        if entries.get(self.memory_key).and_then(Value::as_str) != text.as_deref() {
            self.source
                .set_instruction(&bot.session, self.memory_key, text)
                .await?;
        }
        Ok(())
    }

    /// A seat conversation from before bots spoke in their own, deleted: only one made for this
    /// group's bot.
    pub async fn retire(&self, seat: &str, group: &str, bot: &str) -> io::Result<()> {
        let Some(fields) = self.source.session(seat).await? else {
            return Ok(());
        };
        let theirs = fields.get("metadata").is_some_and(|metadata| {
            metadata["kuvo"]["seat"]["group"] == group && metadata["kuvo"]["seat"]["bot"] == bot
        });
        if theirs {
            self.source.delete(seat).await?;
        }
        Ok(())
    }
}

/// What the group's owner needs from the computer a bot lives on.
pub trait Port: Send + Sync {
    fn remember<'a>(&'a self, bot: &'a str, text: Option<String>) -> kuvo_engine::AgentCall<'a, ()>;
    fn zone(&self) -> Option<jiff::tz::TimeZone> {
        None
    }
    fn message_id(&self) -> io::Result<String>;
    fn tell<'a>(&'a self, bot: &'a str, prompt: &'a str, told: Told) -> kuvo_engine::AgentCall<'a, ()>;
    fn follow<'a>(
        &'a self,
        bot: &'a str,
        prompt: &'a str,
        cancel: &'a CancellationToken,
        watch: Option<Watch>,
    ) -> kuvo_engine::AgentCall<'a, Said>;
    fn retire<'a>(&'a self, seat: &'a str, group: &'a str, bot: &'a str) -> kuvo_engine::AgentCall<'a, ()>;
}

impl Port for Voices {
    fn remember<'a>(&'a self, bot: &'a str, text: Option<String>) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(Voices::remember(self, bot, text))
    }
    fn zone(&self) -> Option<jiff::tz::TimeZone> {
        Some(
            super::settings::Settings::read(&self.home)
                .unwrap_or_default()
                .zone(self.bots.group_zone().as_deref()),
        )
    }
    fn message_id(&self) -> io::Result<String> {
        Voices::message_id(self)
    }
    fn tell<'a>(&'a self, bot: &'a str, prompt: &'a str, told: Told) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(Voices::tell(self, bot, prompt, told))
    }
    fn follow<'a>(
        &'a self,
        bot: &'a str,
        prompt: &'a str,
        cancel: &'a CancellationToken,
        watch: Option<Watch>,
    ) -> kuvo_engine::AgentCall<'a, Said> {
        Box::pin(Voices::follow(self, bot, prompt, cancel, watch))
    }
    fn retire<'a>(&'a self, seat: &'a str, group: &'a str, bot: &'a str) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(Voices::retire(self, seat, group, bot))
    }
}
