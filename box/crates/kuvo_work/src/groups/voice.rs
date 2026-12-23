//! A bot speaks in a group from its own conversation: the group's words reach that conversation as
//! a message of their own, and the answer it gives there is what the group hears. One context and
//! one model for the bot, wherever it's asked.
use super::{
    rules::{self, Said},
    view,
};
use crate::bots::here::BotHere;
use kuvo_engine::{AgentSessionSource, BoxMessage, Engine, WakeEngine};
use serde_json::{Value, json};
use std::{io, path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// Rows read after the group's message to find its answer; a turn longer than this is read again
/// from where the last read ended.
const PAGE: u32 = 200;
/// How often the rows of a turn under way are read, for one of the bot's own that followed it.
const READ_EVERY: Duration = Duration::from_secs(5);

/// What a group says to one of its bots: who it's from, what the bot reads, and what the card in
/// its conversation shows (none: shown as the words themselves).
#[derive(Clone, Debug)]
pub struct Told {
    pub from: String,
    pub text: String,
    pub card: Option<String>,
    pub group: Option<String>,
    /// Only the discussion lead may hand out work; these are the members it was told.
    pub handout_members: Option<Vec<String>>,
}

/// The group a bot's answer was posted to, as its own conversation marks that answer
/// (`metadata.kuvo.posted`): the group, and its name then.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Posted {
    pub group: String,
    pub title: String,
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
    pub(crate) fn with_activity(mut self) -> Self {
        self.activity = true;
        self
    }
}

fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

/// How a bot's turn ended its part: with the turn, where another message came in, or resting
/// without an end of its own.
enum End {
    Turn(Value),
    CutIn,
    Rested,
}

/// Where in `rows` the part that read `prompt` ends: with its turn, or at another message. Your
/// answer to what it asked for its group isn't another: the turn goes on with it.
fn part_end(rows: &[Value], prompt: &Value) -> Option<usize> {
    rows.iter().position(|row| {
        row["type"] == "idle"
            || (row["type"] == "user" && !kuvo_engine::group_turn::answers_turn(row, prompt))
    })
}

/// What a bot's turn said for its part: its words, or why it gave none, in plain words.
fn answer(rows: &[Value], end: End, prompt: &Value) -> io::Result<Said> {
    let mut said = rules::said(rows);
    let marks = &prompt["metadata"]["kuvo"];
    said.passed = marks["groupPass"] == true;
    said.handout = serde_json::from_value(marks["groupHandout"].clone()).ok();
    // (Cut in on, its words so far are no answer: it goes on in its own conversation.)
    if !matches!(end, End::CutIn)
        && (!said.text.is_empty() || said.passed || said.handout.is_some())
    {
        return Ok(said);
    }
    let why = match (said.error, end) {
        (Some(error), _) => error,
        (None, End::Turn(end)) if end["outcome"] == "failed" => end["error"]["message"]
            .as_str()
            .unwrap_or("its turn failed")
            .to_owned(),
        (None, End::Turn(end)) if end["outcome"] == "interrupted" => {
            "it was stopped before it answered".to_owned()
        }
        (None, End::CutIn) => {
            "another message reached it first, in its own conversation, and it answers there".to_owned()
        }
        (None, _) => "it stopped without saying anything".to_owned(),
    };
    Err(error(why))
}

/// What following a bot's answer has seen so far.
#[derive(Default)]
struct Seen {
    busy: Option<bool>,
    stopped: bool,
    shown: Option<Value>,
    missing: u32,
    errors: u32,
    read: Option<tokio::time::Instant>,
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

    pub(super) fn session_of(&self, bot: &str) -> io::Result<String> {
        Ok(self.bot(bot)?.session)
    }

    fn bot_in(&self, bot: &str, expected: Option<&str>) -> io::Result<BotHere> {
        let bot = self.bot(bot)?;
        if expected.is_some_and(|session| session != bot.session) {
            return Err(error("Its conversation changed before this group turn could be recovered."));
        }
        Ok(bot)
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
        self.tell_in(bot, None, prompt, told).await
    }

    pub(super) async fn tell_in(&self, bot: &str, session: Option<&str>, prompt: &str, told: Told) -> io::Result<()> {
        let bot = self.bot_in(bot, session)?;
        if bot.moving() {
            return Err(error("it’s moving to another computer."));
        }
        let mut metadata = match (&told.card, &told.group) {
            (Some(card), group) => {
                let mut news = json!({"title":told.from,"said":card});
                if let Some(group) = group {
                    news["group"] = json!(group);
                }
                Some(json!({"kuvo":{"news":[news]}}))
            }
            // (Shown as its words; the group it's from kept with it, for what its turn asks.)
            (None, Some(group)) => Some(json!({"kuvo":{"groupCard":group,"groupWork":true}})),
            (None, None) => None,
        };
        if let (Some(metadata), Some(members)) = (&mut metadata, &told.handout_members) {
            metadata["kuvo"]["groupHandoutMembers"] = json!(members);
        }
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
        self.has_prompt_in(bot, None, prompt).await
    }

    pub(super) async fn has_prompt_in(&self, bot: &str, session: Option<&str>, prompt: &str) -> io::Result<bool> {
        let bot = self.bot_in(bot, session)?;
        Ok(self.source.has_message(&bot.session, prompt).await?
            || self.agents()?.waits(&bot.session, prompt).await)
    }

    /// The bot's answer to message `prompt`, once the turn that reads it ends. Never sends it
    /// again; cancelled, it's taken back if it still waits, or its turn is stopped. A read that
    /// fails is tried again at the next look; several in a row end it.
    pub async fn follow(
        &self,
        bot_id: &str,
        prompt: &str,
        cancel: &CancellationToken,
        watch: Option<Watch>,
    ) -> io::Result<Said> {
        self.follow_in(bot_id, None, prompt, cancel, watch).await
    }

    pub(super) async fn follow_in(
        &self,
        bot_id: &str,
        session: Option<&str>,
        prompt: &str,
        cancel: &CancellationToken,
        watch: Option<Watch>,
    ) -> io::Result<Said> {
        let bot = self.bot_in(bot_id, session)?;
        let (session, name) = (bot.session.as_str(), bot.name());
        let agents = self.agents()?;
        let mut running = self
            .source
            .running_changes()
            .ok_or_else(|| error("The coding agents aren’t running."))?;
        let mut seen = Seen::default();
        loop {
            if cancel.is_cancelled() {
                return Err(self.take_back(session, prompt).await);
            }
            let active = running.borrow_and_update().contains(session);
            match self
                .look(&agents, session, prompt, active, &mut seen, watch.as_ref())
                .await
            {
                Ok(Some(answer)) => return answer,
                Ok(None) => seen.errors = 0,
                Err(error) => {
                    seen.errors += 1;
                    if seen.errors >= 5 {
                        return Err(error);
                    }
                }
            }
            if seen.missing >= 2 {
                return Err(error(format!("its message didn’t reach {name}")));
            }
            let pause = if seen.busy == Some(true) { 3000 } else { 1000 };
            tokio::select! {
                _ = cancel.cancelled() => return Err(self.take_back(session, prompt).await),
                changed = running.changed() => if changed.is_err() {
                    return Err(error("The coding agents aren’t running."));
                },
                _ = tokio::time::sleep(Duration::from_millis(pause)) => (),
            }
        }
    }

    /// One look at where message `prompt` has got to: its answer once its turn has ended.
    async fn look(
        &self,
        agents: &WakeEngine,
        session: &str,
        prompt: &str,
        active: bool,
        seen: &mut Seen,
        watch: Option<&Watch>,
    ) -> io::Result<Option<io::Result<Said>>> {
        let tell = |progress| {
            if let Some(watch) = watch {
                watch.tell(progress);
            }
        };
        let stopped = agents.stopped(session).await;
        if stopped != seen.stopped {
            seen.stopped = stopped;
            tell(Progress::Stopped(stopped));
        }
        if self.source.has_message(session, prompt).await? {
            seen.missing = 0;
            if seen.busy != Some(false) {
                seen.busy = Some(false);
                tell(Progress::Busy(false));
            }
            // (Its rows are read once the conversation rests, and now and then while it runs: a
            // turn of its own may have followed this one.)
            if !active || seen.read.is_none_or(|at| at.elapsed() >= READ_EVERY) {
                seen.read = Some(tokio::time::Instant::now());
                if let Some((rows, end, prompt)) = self.part(session, prompt, active).await? {
                    return Ok(Some(answer(&rows, end, &prompt)));
                }
            }
            if active && watch.is_some_and(|watch| watch.activity) {
                let latest = self.activity(session, prompt).await?;
                let shown = latest.clone().map(view::untimed);
                if shown != seen.shown {
                    tell(Progress::Activity(latest.into_iter().collect()));
                    seen.shown = shown;
                }
            }
        } else if agents.waits(session, prompt).await {
            seen.missing = 0;
            // (Busy only behind a turn of its own, or its conversation you stopped: an idle
            // conversation is about to read it.)
            if (active || stopped) && seen.busy != Some(true) {
                seen.busy = Some(true);
                tell(Progress::Busy(true));
            }
        } else {
            // (Between its line and its transcript for a moment: missing twice, it's gone.)
            seen.missing += 1;
        }
        Ok(None)
    }

    /// The rows of the turn that read `prompt`, once that part of it has ended: at its end, or
    /// where another message came into it (what follows answers that one).
    async fn part(
        &self,
        session: &str,
        prompt: &str,
        active: bool,
    ) -> io::Result<Option<(Vec<Value>, End, Value)>> {
        let mut rows: Vec<Value> = Vec::new();
        loop {
            let from = rows
                .last()
                .and_then(|row| row["id"].as_str())
                .unwrap_or(prompt)
                .to_owned();
            let page = self.source.after(session, &from, PAGE).await?;
            let more = page.len() == PAGE as usize;
            rows.extend(page);
            if rows.iter().any(|row| row["type"] == "idle" || row["type"] == "user") {
                let marked = self.prompt_before(session, prompt, &rows).await?;
                if let Some(at) = part_end(&rows, &marked) {
                    let end = if rows[at]["type"] == "idle" {
                        End::Turn(rows[at].clone())
                    } else {
                        End::CutIn
                    };
                    rows.truncate(at);
                    return Ok(Some((rows, end, marked)));
                }
            }
            if !more {
                break;
            }
        }
        // (A turn a restart ended may have no end of its own: done once nothing runs.)
        let rested = !active
            && rows
                .iter()
                .any(|row| row["type"] == "assistant" && !row["time"]["completed"].is_null());
        if rested {
            let marked = self.prompt_before(session, prompt, &rows).await?;
            Ok(Some((rows, End::Rested, marked)))
        } else {
            Ok(None)
        }
    }

    /// The tool calls are kept on the exact group prompt, not guessed from the agent's words
    /// or from its particular way of displaying tool calls. Read that row even after a restart.
    async fn prompt_before(&self, session: &str, prompt: &str, rows: &[Value]) -> io::Result<Value> {
        let first = rows.first().and_then(|row| row["id"].as_str())
            .ok_or_else(|| error("The group turn's answer could not be read."))?;
        self.source.before(session, first, 1).await?
            .into_iter().flatten()
            .find(|row| row["id"] == prompt)
            .ok_or_else(|| error("The group turn's prompt could not be read."))
    }

    /// The bot's latest step, while the turn under way is the one reading `prompt`, with its
    /// conversation's own line (`said`) as it's now.
    async fn activity(&self, session: &str, prompt: &str) -> io::Result<Option<Value>> {
        let recent = self.source.recent(session, 8).await?;
        let ours = recent
            .iter()
            .find(|row| row["type"] == "user")
            .is_some_and(|row| row["id"] == prompt);
        if !ours {
            return Ok(None);
        }
        let shown = self.engine.shown_rows(session, recent).await;
        let said = self.engine.activity(session);
        Ok(rules::latest_activity(&shown).map(|mut step| {
            if let Some(said) = said {
                step["said"] = said;
            }
            step
        }))
    }

    /// Message `prompt` taken back if it still waits, or the turn reading it stopped.
    pub(super) async fn stop_in(&self, bot: &str, expected: Option<&str>, prompt: &str) -> io::Result<()> {
        let bot = self.bot_in(bot, expected)?;
        let session = &bot.session;
        let agents = self.agents()?;
        let withdrawn = agents.withdraw(session, prompt).await
            .map_err(|error| io::Error::other(error.to_string()))?;
        if !self.source.has_message(session, prompt).await? {
            return if withdrawn { Ok(()) } else { Err(error("Its message is still being taken in.")) };
        }
        let active = self.source.running_changes()
            .ok_or_else(|| error("The coding agents aren’t running."))?
            .borrow().contains(session);
        if active && self.part(session, prompt, true).await?.is_none()
            && !self.source.interrupt(session, false).await?
        {
            return Err(error("Its turn could not be stopped yet."));
        }
        if !withdrawn && !agents.withdraw(session, prompt).await
            .map_err(|error| io::Error::other(error.to_string()))?
        {
            return Err(error("Its message is still being taken in."));
        }
        Ok(())
    }

    /// `prompt` taken back if it still waits; read already (or as it was taken back), the turn
    /// reading it is stopped.
    async fn take_back(&self, session: &str, prompt: &str) -> io::Error {
        if let Ok(agents) = self.agents()
            && agents.waits(session, prompt).await
        {
            let _ = agents.withdraw(session, prompt).await;
        }
        if self
            .source
            .has_message(session, prompt)
            .await
            .unwrap_or(false)
            && !matches!(self.part(session, prompt, true).await, Ok(Some(_)))
        {
            let _ = self.source.interrupt(session, false).await;
        }
        io::ErrorKind::Interrupted.into()
    }

    /// COMPAT(2027-03-11): A prompt saved by an older box may have only the group's name. The resumed
    /// turn knows which exact message it is, even when the bot passes.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub async fn grouped(&self, bot: &str, prompt: &str, group: &str) {
        self.grouped_in(bot, None, prompt, group).await
    }

    pub(super) async fn grouped_in(&self, bot: &str, session: Option<&str>, prompt: &str, group: &str) {
        if let Ok(bot) = self.bot_in(bot, session) {
            if let Err(error) = self.source.mark_row(&bot.session, prompt, "groupCard", json!(group)).await {
                eprintln!("Kuvo could not mark a resumed group message: {error}");
            }
        }
    }

    /// The rows its answer is from, marked in the bot's conversation as posted to a group.
    pub async fn posted(&self, bot: &str, rows: &[String], posted: Posted) -> io::Result<()> {
        self.posted_in(bot, None, rows, posted).await
    }

    pub(super) async fn posted_in(&self, bot: &str, session: Option<&str>, rows: &[String], posted: Posted) -> io::Result<()> {
        let bot = self.bot_in(bot, session)?;
        let mark = serde_json::to_value(posted)?;
        for row in rows {
            self.source
                .mark_row(&bot.session, row, "posted", mark.clone())
                .await?;
        }
        Ok(())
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
        let theirs = fields
            .get("metadata")
            .and_then(kuvo_engine::old_seat::note)
            .is_some_and(|note| {
                kuvo_engine::old_seat::group(note) == Some(group)
                    && kuvo_engine::old_seat::bot(note) == Some(bot)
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
    /// An old prompt resumed by an owner that knows its group.
    fn grouped<'a>(&'a self, _bot: &'a str, _prompt: &'a str, _group: &'a str) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    /// The bot's answer, from `rows` of its conversation, marked as posted.
    fn posted<'a>(&'a self, bot: &'a str, rows: &'a [String], posted: Posted) -> kuvo_engine::AgentCall<'a, ()>;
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
    fn grouped<'a>(&'a self, bot: &'a str, prompt: &'a str, group: &'a str) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(async move { Voices::grouped(self, bot, prompt, group).await; Ok(()) })
    }
    fn posted<'a>(&'a self, bot: &'a str, rows: &'a [String], posted: Posted) -> kuvo_engine::AgentCall<'a, ()> {
        Box::pin(Voices::posted(self, bot, rows, posted))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn your_answer_to_what_a_group_turn_asked_leaves_its_reply_the_groups() {
        let prompt = json!({"type":"user","id":"msg_1","metadata":{"kuvo":{"news":[{"title":"Team","group":"grp_team"}]}}});
        let step = json!({"type":"assistant","id":"msg_2","content":[{"type":"tool","name":"kuvo_vault_ask"}]});
        let given = |marks: Value| json!({"type":"user","id":"msg_3","text":"It was answered.","metadata":{"kuvo":marks}});
        let reply = json!({"type":"assistant","id":"msg_4","content":[{"type":"text","text":"Deployed to staging."}]});
        let idle = json!({"type":"idle","id":"msg_5","outcome":"succeeded"});
        let rows = |marks| vec![step.clone(), given(marks), reply.clone(), idle.clone()];

        // The answer written into the turn, taken or still on its way.
        for marks in [json!({"groupCard":"grp_team"}), json!({"groupCard":"grp_team","steerPending":true})] {
            let rows = rows(marks);
            let at = part_end(&rows, &prompt).unwrap();
            assert_eq!(at, 3);
            let said = answer(&rows[..at], End::Turn(rows[at].clone()), &prompt).unwrap();
            assert_eq!(said.text, "Deployed to staging.");
        }
        // Anything else that came in is answered in the bot's own conversation.
        for marks in [
            json!({}),
            json!({"groupCard":"grp_other"}),
            json!({"groupCard":"grp_team","groupWork":true}),
            json!({"groupCard":"grp_team","news":[{"group":"grp_team"}]}),
        ] {
            assert_eq!(part_end(&rows(marks), &prompt), Some(1));
        }
    }
}
