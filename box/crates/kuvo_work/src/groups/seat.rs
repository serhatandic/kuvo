//! A local bot's discussion seat, running on its coding agent. A group record is
//! the owner's state; the seat is a separate conversation, never the bot's own.
use super::{
    rules::{self, Said, SeatBot},
    settings::Settings,
    store::Group,
    view::Member,
};
use crate::{
    approval::Rule,
    bots::{Bots, here::BotHere, job::job_of},
};
use kuvo_engine::{AgentLinePrompt, AgentSessionPatch, AgentSessionSource, Engine};
use serde_json::{Value, json};
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

pub type Activity = Arc<dyn Fn(Vec<Value>) + Send + Sync>;
pub type Held = Arc<dyn Fn(bool) + Send + Sync>;

const WORDS: &str = "kuvo.seat";
const TURN_LIMIT: Duration = Duration::from_secs(600);

#[derive(Clone)]
pub struct Seats {
    home: PathBuf,
    engine: Engine,
    source: Arc<dyn AgentSessionSource>,
    bots: Bots,
    memory_key: &'static str,
    base: Arc<std::sync::Mutex<std::collections::HashMap<String, usize>>>,
}

#[derive(Clone, Debug)]
pub struct Prepared {
    pub id: String,
    pub fresh: bool,
}

fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn seat_bot(bot: &BotHere) -> SeatBot {
    let job = job_of(bot, false);
    SeatBot {
        id: bot.id.clone(),
        name: bot.name().to_owned(),
        job: job.line,
        instructions: job.details,
        folder: bot.folder.to_string_lossy().into_owned(),
        memory_file: bot.folder.join("MEMORY.md").to_string_lossy().into_owned(),
    }
}

impl Seats {
    pub fn new(
        home: PathBuf,
        engine: Engine,
        source: Arc<dyn AgentSessionSource>,
        bots: Bots,
        is_mac: bool,
    ) -> Self {
        Self {
            home,
            engine,
            source,
            bots,
            base: Arc::default(),
            memory_key: if is_mac {
                "kuvo.groups"
            } else {
                "kuvo.groups.machine"
            },
        }
    }

    fn bot(&self, id: &str) -> Option<BotHere> {
        BotHere::read(&self.home.join("bots"), id)
    }

    fn settings(&self) -> io::Result<Settings> {
        Settings::resolve(&self.home, self.bots.group_settings())
    }

    /// Authenticated remote calls must use the very same ownership check.
    pub async fn owns(&self, id: &str, group: &str, bot: &str) -> io::Result<bool> {
        let Some(fields) = self.source.session(id).await? else {
            return Ok(false);
        };
        Ok(fields.get("metadata").is_some_and(|metadata| {
            metadata["kuvo"]["seat"]["group"] == group && metadata["kuvo"]["seat"]["bot"] == bot
        }))
    }

    /// Prepare a conversation with its seat metadata and current read-only
    /// rules before any prompt can reach it. No engine session is made.
    pub async fn prepare(
        &self,
        group: &Group,
        bot_id: &str,
        previous: Option<&str>,
        scratch: bool,
    ) -> io::Result<Prepared> {
        self.prepare_with(group, bot_id, previous, scratch, None)
            .await
    }

    pub async fn prepare_remote(
        &self,
        group: &Group,
        bot_id: &str,
        previous: Option<&str>,
        scratch: bool,
        participants: &[super::peer::Participant],
    ) -> io::Result<Prepared> {
        self.prepare_with(group, bot_id, previous, scratch, Some(participants))
            .await
    }
    async fn prepare_with(
        &self,
        group: &Group,
        bot_id: &str,
        previous: Option<&str>,
        scratch: bool,
        participants: Option<&[super::peer::Participant]>,
    ) -> io::Result<Prepared> {
        let bot = self
            .bot(bot_id)
            .ok_or_else(|| error("it doesn’t live on this computer any more."))?;
        if bot.moving() {
            return Err(error("it’s moving to another computer."));
        }
        let settings = self.settings()?;
        let me = seat_bot(&bot);
        let members: Vec<_> = if let Some(participants) = participants {
            participants
                .iter()
                .map(|member| SeatBot {
                    id: member.id.clone(),
                    name: member.name.clone(),
                    job: member.job.clone(),
                    instructions: String::new(),
                    folder: String::new(),
                    memory_file: String::new(),
                })
                .collect()
        } else {
            group
                .members
                .iter()
                .filter_map(|member| self.bot(member).map(|bot| seat_bot(&bot)))
                .collect()
        };
        let others: Vec<_> = members
            .iter()
            .filter(|other| other.id != me.id)
            .cloned()
            .collect();
        let lead = group
            .members
            .first()
            .and_then(|lead| members.iter().find(|bot| &bot.id == lead));
        let text = rules::seat_instructions(
            &me,
            group,
            &others,
            lead,
            bot.field("personality")
                .and_then(|id| settings.personalities.get(id))
                .map(String::as_str),
            &settings.identity_note,
        );
        let permissions: Vec<Rule> =
            rules::seat_rules(&me.folder, settings.ask_first, &settings.denies);
        let permissions = serde_json::to_value(permissions)?;
        let model = match bot
            .described
            .get("model")
            .filter(|model| model["id"].is_string() && model["providerID"].is_string())
        {
            Some(model) => model.clone(),
            None => self
                .source
                .session(&bot.session)
                .await?
                .and_then(|fields| fields.get("model").cloned())
                .ok_or_else(|| error("Choose a model for this bot."))?,
        };
        if let Some(provider) = model["providerID"].as_str()
            && let Some(name) = self
                .engine
                .work_engine()
                .signed_out_agent(provider)
                .await
        {
            let place = if self.memory_key == "kuvo.groups.machine" {
                " on this machine"
            } else {
                ""
            };
            return Err(error(format!(
                "{} needs a sign-in{place}: sign in to {name} in Settings › Accounts, or choose another model.",
                model["id"].as_str().unwrap_or_default()
            )));
        }
        if let Some(id) = previous
            && self.owns(id, &group.id, bot_id).await?
            && let Some(fields) = self.source.session(id).await?
            && (!scratch
                || fields.get("metadata").is_some_and(|metadata| metadata["kuvo"]["seat"]["scratch"] == true))
        {
            if fields.get("model") != Some(&model)
                && !self.source.select_model(id, model.clone()).await?
            {
                return Err(error("Its seat couldn't change to the bot’s model."));
            }
            let patch = AgentSessionPatch {
                permissions: Some(permissions.clone()),
                ..Default::default()
            };
            if self.source.update(id, patch).await?.is_none() {
                return Err(error("Its seat couldn't be changed."));
            }
            if !self
                .source
                .set_instruction(id, WORDS, Some(text.clone()))
                .await?
            {
                return Err(error("Its seat couldn't be told."));
            }
            return Ok(Prepared {
                id: id.into(),
                fresh: false,
            });
        }
        let member = Member::here(&bot);
        let mut seat = json!({"group":group.id,"bot":bot_id});
        if scratch {
            seat["scratch"] = json!(true);
        }
        let title = format!("{} in {}", bot.name(), group.name);
        let body = json!({"title":title,"location":{"directory":member.directory},"model":model,"agent":"build","permissions":permissions,"metadata":{"kuvo":{"seat":seat}}});
        let made = self
            .engine
            .work_engine()
            .agent_create(body)
            .await
            .map_err(|error| io::Error::other(error.to_string()))?;
        let id = made["id"]
            .as_str()
            .ok_or_else(|| error("No conversation was made."))?
            .to_owned();
        match self.source.set_instruction(&id, WORDS, Some(text)).await {
            Ok(true) => Ok(Prepared { id, fresh: true }),
            result => {
                let _ = self.source.delete(&id).await;
                Err(result
                    .err()
                    .unwrap_or_else(|| error("Its seat couldn't be told.")))
            }
        }
    }

    pub async fn remember(&self, bot_id: &str, text: Option<String>) -> io::Result<()> {
        let Some(bot) = self.bot(bot_id) else {
            return Ok(());
        };
        let entries = self.source.instructions(&bot.session).await?;
        let Some(entries) = entries else {
            return Ok(());
        };
        let former = if self.memory_key == "kuvo.groups" {
            "kuvo.groups.machine"
        } else {
            "kuvo.groups"
        };
        if entries.contains_key(former) {
            let _ = self
                .source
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

    pub fn message_id(&self) -> io::Result<String> {
        self.engine
            .agents_wake_engine()
            .ok_or_else(|| error("The coding agents aren’t running."))?
            .message_id()
            .map_err(|error| io::Error::other(error.to_string()))
    }

    pub async fn has_prompt(&self, seat: &str, prompt: &str) -> io::Result<bool> {
        let queued = self.source.line(seat).await?.unwrap_or_default();
        Ok(queued.iter().any(|item| item["id"] == prompt)
            || self.source.has_message(seat, prompt).await?)
    }

    pub(super) async fn has_work_prompt(&self, bot: &str, prompt: &str) -> io::Result<bool> {
        let Some(bot) = self.bot(bot) else {
            return Ok(false);
        };
        self.has_prompt(&bot.session, prompt).await
    }

    pub async fn prompt(&self, seat: &str, id: &str, text: String) -> io::Result<()> {
        kuvo_telemetry::origins::mark(seat, kuvo_telemetry::catalog::StartedBy::Bot);
        self.source
            .put_in_line(
                seat,
                AgentLinePrompt {
                    id: id.into(),
                    text,
                    files: vec![],
                    queue: false,
                    metadata: None,
                },
            )
            .await
    }

    pub async fn discard(&self, seat: &str, group: &str, bot: &str) -> io::Result<()> {
        if self.owns(seat, group, bot).await? {
            self.source.delete(seat).await?;
            if let Ok(mut base) = self.base.lock() {
                base.remove(seat);
            }
        }
        Ok(())
    }

    pub fn outgrown(&self, seat: &str, size: usize, chat_bytes: usize) -> bool {
        let Ok(mut all) = self.base.lock() else {
            return false;
        };
        let base = *all.entry(seat.into()).or_insert(size);
        let grown = size.saturating_sub(base);
        grown > 30_000 && grown > 2 * (chat_bytes / 4)
    }

    pub async fn stop(&self, seat: &str) -> io::Result<()> {
        self.source.interrupt(seat, false).await?;
        Ok(())
    }

    /// A work part is not a seat turn: it goes through the bot's ordinary
    /// conversation line and retains the user's approvals and stopped state.
    pub async fn give_work(
        &self,
        bot: &str,
        prompt: &str,
        text: String,
        group: &str,
    ) -> io::Result<()> {
        let bot = self.bot(bot).ok_or_else(|| error("the bot is gone"))?;
        let engine = self
            .engine
            .agents_wake_engine()
            .ok_or_else(|| error("The coding agents aren’t running."))?;
        engine
            .tell(
                &bot.session,
                kuvo_engine::BoxMessage {
                    id: prompt.to_owned(),
                    text: text.clone(),
                    metadata: None,
                    from: group,
                    words: &text,
                    steer: false,
                },
            )
            .await
            .map_err(|error| io::Error::other(error.to_string()))?;
        Ok(())
    }

    pub async fn follow_work(
        &self,
        bot: &str,
        prompt: &str,
        cancel: &CancellationToken,
        held: Option<Held>,
    ) -> io::Result<Said> {
        let mut missing = 0;
        let mut stopped = false;
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return Err(io::ErrorKind::Interrupted.into()),
                _ = tokio::time::sleep(Duration::from_secs(3)) => (),
            }
            let bot = self.bot(bot).ok_or_else(|| error("the bot is gone"))?;
            if let Some(engine) = self.engine.agents_wake_engine() {
                let next = engine.stopped(&bot.session).await;
                if stopped != next {
                    stopped = next;
                    if let Some(held) = &held {
                        held(stopped);
                    }
                }
            }
            let running = self
                .source
                .running_changes()
                .ok_or_else(|| error("The coding agents aren’t running."))?;
            if running.borrow().contains(&bot.session) {
                continue;
            }
            let line = self.source.line(&bot.session).await?.unwrap_or_default();
            let rows = self
                .source
                .transcript(&bot.session)
                .await?
                .unwrap_or_default();
            if let Some(at) = rows.iter().position(|row| row["id"] == prompt) {
                let rest = &rows[at + 1..];
                let end = rest
                    .iter()
                    .position(|row| row["type"] == "idle" && row["outcome"] != "interrupted");
                if end.is_none()
                    && !rest.iter().any(|row| {
                        row["type"] == "assistant" && !row["time"]["completed"].is_null()
                    })
                {
                    continue;
                }
                if running.borrow().contains(&bot.session) {
                    continue;
                }
                let found = rules::said(end.map_or(rest, |end| &rest[..end]));
                if found.text.is_empty() {
                    return Err(error(
                        found
                            .error
                            .unwrap_or_else(|| "it stopped without saying what it did".into()),
                    ));
                }
                return Ok(found);
            }
            let waiting_here = std::fs::read(self.home.join("run/queues.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                .is_some_and(|queues| {
                    queues[&bot.session]["waiting"]
                        .as_array()
                        .is_some_and(|items| items.iter().any(|item| item["id"] == prompt))
                });
            if line.iter().any(|item| item["id"] == prompt) || waiting_here {
                missing = 0;
            } else {
                missing += 1;
                if missing >= 2 {
                    return Err(error(format!(
                        "its message was taken back before {} read it",
                        bot.name()
                    )));
                }
            }
        }
    }

    /// Follow a previously admitted message, including a recovered turn.
    /// Never send it a second time. A cancelled turn's words aren't posted.
    pub async fn answer(
        &self,
        seat: &str,
        prompt: &str,
        cancel: &CancellationToken,
        activity: Option<Activity>,
    ) -> io::Result<Said> {
        let mut running = self
            .source
            .running_changes()
            .ok_or_else(|| error("The coding agents aren’t running."))?;
        let deadline = tokio::time::sleep(TURN_LIMIT);
        tokio::pin!(deadline);
        let mut missing = 0;
        let mut last_activity = None::<Value>;
        loop {
            if cancel.is_cancelled() {
                self.stop(seat).await?;
                return Err(io::ErrorKind::Interrupted.into());
            }
            let active = running.borrow_and_update().contains(seat);
            if !active && self.source.has_message(seat, prompt).await? {
                let messages = self
                    .source
                    .transcript(seat)
                    .await?
                    .ok_or_else(|| error("Its seat couldn't be read."))?;
                if let Some(at) = messages.iter().position(|message| message["id"] == prompt) {
                    let after = &messages[at + 1..];
                    let ended = after.iter().any(|row| {
                        row["type"] == "idle"
                            || (row["type"] == "assistant" && !row["time"]["completed"].is_null())
                    });
                    let line = self.source.line(seat).await?.unwrap_or_default();
                    if ended && line.is_empty() && !running.borrow().contains(seat) {
                        if after
                            .iter()
                            .rev()
                            .find(|row| row["type"] == "idle")
                            .is_some_and(|row| row["outcome"] == "interrupted")
                        {
                            return Err(error("its answer was cut off as Kuvo Code started over"));
                        }
                        let mut said = rules::said(after);
                        said.size = after
                            .iter()
                            .rev()
                            .find(|row| row["type"] == "assistant" && row["tokens"].is_object())
                            .map(|row| {
                                let tokens = &row["tokens"];
                                (tokens["input"].as_u64().unwrap_or(0)
                                    + tokens["cache"]["read"].as_u64().unwrap_or(0)
                                    + tokens["cache"]["write"].as_u64().unwrap_or(0))
                                    as usize
                            });
                        if let Some(end) = after.iter().rev().find(|row| row["type"] == "idle")
                            && end["outcome"] == "failed"
                            && said.error.is_none()
                        {
                            said.error = end["error"]["message"].as_str().map(str::to_owned);
                        }
                        return Ok(said);
                    }
                }
            }
            tokio::select! {
                _ = cancel.cancelled() => {
                    self.stop(seat).await?;
                    return Err(io::ErrorKind::Interrupted.into());
                }
                _ = &mut deadline => {
                    self.stop(seat).await?;
                    return Err(error("it took too long to answer."));
                }
                changed = running.changed() => {
                    if changed.is_err() { return Err(error("Its conversation stopped answering.")); }
                }
                _ = tokio::time::sleep(Duration::from_millis(700)) => {
                    // The transcript and turn state can arrive in either order.
                    self.source.decline_seat_asks(seat).await?;
                    if active && let Some(activity)=&activity {
                        let recent=self.source.recent(seat,8).await?;
                        let shown=self.engine.shown_rows(recent).await;
                        let now=rules::latest_activity(&shown);
                        if now!=last_activity {
                            activity(now.clone().into_iter().collect());
                            last_activity=now;
                        }
                    }
                    if !active && let Some(line) = self.source.line(seat).await? {
                        if line.iter().any(|item| item["id"] == prompt) {
                            self.source.advance_line(seat,prompt,false).await?;
                            missing=0;
                        } else if !self.source.has_message(seat,prompt).await? {
                            missing+=1;
                            if missing>=2 {return Err(io::ErrorKind::NotFound.into());}
                        } else {missing=0;}
                    }
                }
            }
        }
    }
}

/// Operations the owning runner needs from the computer that runs a seat.
pub trait Port: Send + Sync {
    fn remember<'a>(
        &'a self,
        _bot: &'a str,
        _text: Option<String>,
    ) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    fn zone(&self) -> Option<jiff::tz::TimeZone> {
        None
    }
    fn prepare<'a>(
        &'a self,
        group: &'a Group,
        bot: &'a str,
        previous: Option<&'a str>,
        scratch: bool,
    ) -> kuvo_engine::AgentCall<'a, Prepared>;
    fn prepare_group<'a>(
        &'a self,
        group: &'a Group,
        bot: &'a str,
        previous: Option<&'a str>,
        scratch: bool,
        _participants: &'a [super::peer::Participant],
    ) -> kuvo_engine::AgentCall<'a, Prepared> {
        self.prepare(group, bot, previous, scratch)
    }
    fn outgrown(&self, _seat: &str, _size: usize, _chat_bytes: usize) -> bool {
        false
    }
    fn owns<'a>(
        &'a self,
        seat: &'a str,
        group: &'a str,
        bot: &'a str,
    ) -> kuvo_engine::AgentCall<'a, bool>;
    fn message_id(&self) -> io::Result<String>;
    fn prompt<'a>(
        &'a self,
        seat: &'a str,
        id: &'a str,
        text: String,
    ) -> kuvo_engine::AgentCall<'a, ()>;
    fn answer<'a>(
        &'a self,
        seat: &'a str,
        prompt: &'a str,
        cancel: &'a CancellationToken,
        activity: Option<Activity>,
    ) -> kuvo_engine::AgentCall<'a, Said>;
    fn give_work<'a>(
        &'a self,
        _bot: &'a str,
        _prompt: &'a str,
        _text: String,
        _group: &'a str,
    ) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }
    fn follow_work<'a>(
        &'a self,
        _bot: &'a str,
        _prompt: &'a str,
        _cancel: &'a CancellationToken,
        _held: Option<Held>,
    ) -> kuvo_engine::AgentCall<'a, Said> {
        Box::pin(async { Err(io::ErrorKind::Unsupported.into()) })
    }
    fn discard<'a>(
        &'a self,
        seat: &'a str,
        group: &'a str,
        bot: &'a str,
    ) -> kuvo_engine::AgentCall<'a, ()>;
}

impl Port for Seats {
    fn remember<'a>(
        &'a self,
        bot: &'a str,
        text: Option<String>,
    ) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(Seats::remember(self, bot, text))
    }
    fn zone(&self) -> Option<jiff::tz::TimeZone> {
        Some(
            Settings::read(&self.home)
                .unwrap_or_default()
                .zone(self.bots.group_zone().as_deref()),
        )
    }
    fn prepare<'a>(
        &'a self,
        group: &'a Group,
        bot: &'a str,
        previous: Option<&'a str>,
        scratch: bool,
    ) -> kuvo_engine::AgentCall<'a, Prepared> {
        Box::pin(Seats::prepare(self, group, bot, previous, scratch))
    }
    fn prepare_group<'a>(
        &'a self,
        group: &'a Group,
        bot: &'a str,
        previous: Option<&'a str>,
        scratch: bool,
        participants: &'a [super::peer::Participant],
    ) -> kuvo_engine::AgentCall<'a, Prepared> {
        Box::pin(Seats::prepare_remote(
            self,
            group,
            bot,
            previous,
            scratch,
            participants,
        ))
    }
    fn outgrown(&self, seat: &str, size: usize, chat_bytes: usize) -> bool {
        Seats::outgrown(self, seat, size, chat_bytes)
    }
    fn owns<'a>(
        &'a self,
        seat: &'a str,
        group: &'a str,
        bot: &'a str,
    ) -> kuvo_engine::AgentCall<'a, bool> {
        Box::pin(Seats::owns(self, seat, group, bot))
    }
    fn message_id(&self) -> io::Result<String> {
        Seats::message_id(self)
    }
    fn prompt<'a>(
        &'a self,
        seat: &'a str,
        id: &'a str,
        text: String,
    ) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(Seats::prompt(self, seat, id, text))
    }
    fn answer<'a>(
        &'a self,
        seat: &'a str,
        prompt: &'a str,
        cancel: &'a CancellationToken,
        activity: Option<Activity>,
    ) -> kuvo_engine::AgentCall<'a, Said> {
        Box::pin(Seats::answer(self, seat, prompt, cancel, activity))
    }
    fn give_work<'a>(
        &'a self,
        bot: &'a str,
        prompt: &'a str,
        text: String,
        group: &'a str,
    ) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(Seats::give_work(self, bot, prompt, text, group))
    }
    fn follow_work<'a>(
        &'a self,
        bot: &'a str,
        prompt: &'a str,
        cancel: &'a CancellationToken,
        held: Option<Held>,
    ) -> kuvo_engine::AgentCall<'a, Said> {
        Box::pin(Seats::follow_work(self, bot, prompt, cancel, held))
    }
    fn discard<'a>(
        &'a self,
        seat: &'a str,
        group: &'a str,
        bot: &'a str,
    ) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(Seats::discard(self, seat, group, bot))
    }
}
