use kuvo_os::timer_fires::{self, Timer};
use std::{io, path::Path, time::Duration};

use futures_util::StreamExt;
use jiff::Timestamp;
use kuvo_server::Refusal;
use kuvo_store::time_labels::display_zone;
pub use kuvo_store::time_labels::{reset_time, resets_in};
use kuvo_protocol::usage_limit::{LimitScope, scope};
pub use kuvo_protocol::usage_limit::limit_reached;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::{HeldBy, LimitStop, drain, inbox};
use crate::{Engine, disk};

pub(super) fn classify(value: &Value, at: u64) -> Option<LimitStop> {
    let scope = scope(value)?;
    let mut message = value["message"].as_str().unwrap_or_default().trim();
    let absolute = value["limit"]["resetsAt"].as_u64();
    if absolute.is_some()
        && message.ends_with('.')
        && let Some((reason, _)) = message.rsplit_once(" It resets at ")
    {
        message = reason;
    }
    Some(LimitStop {
        cap: None,
        provider: None,
        model: None,
        account: None,
        pays: false,
        tries: 0,
        message: if message.is_empty() {
            "The model reached a usage limit.".to_owned()
        } else {
            message.to_owned()
        },
        resets_at: absolute.or_else(|| resets_in(message, at)).or_else(|| {
            kuvo_store::time_labels::printed_claude_reset(
                message,
                at,
                jiff::tz::TimeZone::system(),
            )
        }),
        stopped_at: Some(at),
        model_scoped: scope == LimitScope::Model,
        releasing: false,
    })
}

pub(crate) fn is_limit(error: &Value) -> bool {
    scope(error).is_some()
}

/// The queue will continue the turn without anyone sending another message.
pub enum LimitResume {
    Reset(u64),
    Check,
    /// It went on already, on another model say.
    WentOn,
}

/// The queue and the starter's watcher hear the same failure independently. Subscribe
/// before reading so even a stop saved during that read can't go unnoticed.
pub(crate) async fn automatic_resume(engine: &Engine, session: &str, error: &Value) -> Option<LimitResume> {
    if !is_limit(error) {
        return None;
    }
    let mut changed = engine.queues.limit_changes();
    let mut skipped = engine.queues.limits_unkept();
    let decision = async {
        let recent = match engine.agent_source() {
            Some(source) => source.recent(session, 6).await.unwrap_or_default(),
            None => Vec::new(),
        };
        let ended = super::failed_end(&recent).and_then(|end| end["time"]["created"].as_u64());
        let mut unkept = false;
        loop {
            let queue = engine.queues.get(session).await.ok()?;
            if let Some(stop) = queue.hold.limit().filter(|stop| stop.cap.is_none()) {
                if stop.releasing {
                    return Some(LimitResume::WentOn);
                }
                return match Status::of(stop) {
                    Status::At { at, tries: false } => Some(LimitResume::Reset(at)),
                    Status::At { tries: true, .. } => Some(LimitResume::Check),
                    Status::You(_) => None,
                };
            }
            if queue.is_paused() {
                return None;
            }
            if ended.is_some_and(|ended| queue.resumed.is_some_and(|resumed| resumed >= ended)) {
                return Some(LimitResume::WentOn);
            }
            if unkept {
                return None;
            }
            tokio::select! {
                result = changed.changed() => result.ok()?,
                id = skipped.recv() => unkept = id.ok()? == session,
            }
        }
    };
    // Wait for the queue's decision: saving a stop can take longer than a few seconds,
    // and calling a pause a failure before it is saved tells the starter the wrong thing.
    decision.await
}

/// Whether a turn that ended at a limit at `ended`, and that the queue was to go on with, still
/// goes on by itself: held for a reset, a try or a cap of yours, or let go since.
pub(crate) async fn goes_on_still(engine: &Engine, session: &str, ended: u64) -> bool {
    engine.queues.get(session).await.is_ok_and(|queue| match queue.hold.limit() {
        Some(stop) => stop.releasing || stop.goes_on().is_some(),
        None => !queue.is_paused() && queue.resumed.is_some_and(|resumed| resumed >= ended),
    })
}

/// How long a message may wait at a limit and still go by itself when it resets.
pub(crate) const OLD: u64 = 7 * 24 * 3_600_000;

/// Without a known reset, when to look again after each try that ended at the limit again: never
/// sooner than a quarter of an hour, then less often, up to every four hours.
const CHECKS: [u64; 5] = [15, 30, 60, 120, 240];

impl LimitStop {
    pub(super) fn due(&self, now: u64) -> bool {
        self.cap.is_none() && self.resets_at.is_some_and(|reset| reset <= now)
    }

    /// Whether what it holds goes on by itself, and when where that's known.
    pub(super) fn goes_on(&self) -> Option<Option<u64>> {
        (!self.releasing && (self.cap.is_some() || self.resets_at.is_some() || self.check_at().is_some()))
            .then_some(self.resets_at)
    }

    /// When a try goes by itself where its reset isn't known; none for an account that may cost
    /// money to try, which waits for the person.
    pub(super) fn check_at(&self) -> Option<u64> {
        if self.cap.is_some() || self.resets_at.is_some() || self.pays || self.releasing {
            return None;
        }
        self.floor()
    }

    /// The soonest anything goes by itself on what Kuvo reads of the account (Usage), however
    /// sure it is: a quarter of an hour after it stopped, then less often with each try that ended
    /// at the limit again. What failed at a limit is never sent again at once (#5749).
    pub(super) fn floor(&self) -> Option<u64> {
        let minutes = CHECKS[(self.tries as usize).min(CHECKS.len() - 1)];
        Some(self.stopped_at?.saturating_add(minutes * 60_000))
    }

    /// The stop as it's kept: a reset that isn't after it isn't one, and after a try Kuvo made by
    /// itself that ended at the limit again, its reset is no sooner than its `floor`. So a limit
    /// that says it resets at once, again and again, is tried less and less often (#5749). (A
    /// reset gone by as it stops is most often an old reading, as Codex's last window: trying at
    /// once would end at the limit again. Its row then says when it tries instead, and keeps to it.)
    pub(super) fn settle(&mut self) {
        let Some(stopped) = self.stopped_at else { return };
        if self.resets_at.is_some_and(|reset| reset <= stopped) {
            self.resets_at = None;
        }
        if self.tries > 0
            && let (Some(reset), Some(floor)) = (self.resets_at, self.floor())
        {
            self.resets_at = Some(reset.max(floor));
        }
    }
}

/// The limit as a client draws it (`limit` on a held queue): when it stopped, its reset or the
/// next look, and how it goes on: by itself at the reset (`reset`) or at the look (`check`), or
/// once the person sends (`you`); and its words (`said`).
pub(super) fn shown(home: &Path, stop: &LimitStop) -> Value {
    let mut shown = serde_json::json!({
        "scope": if stop.model_scoped { "model" } else { "plan" },
        "goesOn": if stop.resets_at.is_some() { "reset" } else if stop.check_at().is_some() { "check" } else { "you" },
    });
    if let Some(at) = stop.stopped_at {
        shown["since"] = at.into();
    }
    if let Some(at) = stop.resets_at {
        shown["resetsAt"] = at.into();
    }
    if let Some(at) = stop.check_at() {
        shown["checkAt"] = at.into();
    }
    if let Some(account) = &stop.account {
        shown["account"] = account.clone().into();
    }
    shown["said"] = said(home, stop.account.as_deref(), Status::of(stop), disk::now());
    if let Some(cap) = &stop.cap {
        shown["cap"] = serde_json::json!({"account":cap.account,"window":cap.window,"percent":cap.percent,"resetsAt":cap.resets_at,"from":cap.from});
        shown["said"]["title"] = "Paused at your cap".into();
        shown["said"]["note"] = format!("{} Send Now sends a message past it.", stop.message).into();
        // (No reset known, or one due and not yet seen: it goes on once a reading shows room, never
        // at a time made up.)
        let due = stop.resets_at.is_some_and(|at| at <= disk::now());
        if stop.resets_at.is_none() || due {
            if let Some(said) = shown["said"].as_object_mut() { said.remove("countdown"); }
            let (status, row) = if due { ("Checking the reset", "checking the reset") } else { ("Waiting for a new usage reading", "waiting for a new usage reading") };
            shown["said"]["status"] = status.into();
            shown["said"]["row"] = row.into();
            let service = cap.account.split(" · ").next().unwrap_or(&cap.account);
            shown["said"]["note"] = if due {
                format!("{} Kuvo goes on once a reading shows room.", stop.message)
            } else {
                format!("{} {service} didn’t say when it resets; Kuvo goes on once a reading shows room.", stop.message)
            }.into();
            shown["goesOn"] = "check".into();
        }
    }
    shown
}

/// How a held conversation goes on, for its words.
pub(super) enum Status {
    /// By itself at its reset, or at its next try where none is known.
    At { at: u64, tries: bool },
    /// It waits for the person: no reset known on an account that may cost money (`None`), or
    /// what waited wasn't sent at the reset (`Some`).
    You(Option<super::WaitReason>),
}

impl Status {
    fn of(stop: &LimitStop) -> Self {
        match (stop.resets_at, stop.check_at()) {
            (Some(at), _) => Status::At { at, tries: false },
            (None, Some(at)) => Status::At { at, tries: true },
            (None, None) => Status::You(None),
        }
    }
}

/// A held conversation's words, as a client puts them in place (#5631): over what waits, its
/// `title`, the `account`, its `status` and `countdown`, and a `note` where it waits for you; in
/// the conversation, the turn's end says `row` while it's held.
pub(super) fn said(home: &Path, account: Option<&str>, status: Status, now: u64) -> Value {
    let mut said = serde_json::json!({ "title": "Usage limit" });
    if let Some(account) = account {
        said["account"] = account.into();
    }
    match status {
        Status::At { at, tries } => {
            let when = when(home, at, now);
            let (row, status) = if tries { (format!("tries again {when}"), format!("Tries again {when}")) } else { (format!("goes on {when}"), format!("Goes on {when}")) };
            said["row"] = row.into();
            said["status"] = status.into();
            said["countdown"] = countdown(at, now).into();
        }
        Status::You(reason) => {
            said["row"] = "waits for you".into();
            said["status"] = "Waits for you".into();
            said["note"] = match reason {
                None => "Kuvo doesn't know when this limit resets, and trying again could cost money. Send them when you're ready.",
                Some(reason) => waits_line(reason),
            }.into();
        }
    }
    said
}

/// When, in the person's time zone, as words go on from "goes on": "at 15:11", "tomorrow at
/// 05:26", "Friday at 05:26" within the week, else "Dec 21 at 05:26".
pub fn when(home: &Path, at: u64, now: u64) -> String {
    let zone = display_zone(home);
    let zoned = |ms: u64| Timestamp::from_millisecond(i64::try_from(ms).unwrap_or(i64::MAX)).map(|at| at.to_zoned(zone.clone()));
    let (Ok(at), Ok(now)) = (zoned(at), zoned(now)) else { return String::new() };
    let clock = at.strftime("%H:%M").to_string();
    let days = (at.date() - now.date()).get_days();
    match days {
        ..=0 => format!("at {clock}"),
        1 => format!("tomorrow at {clock}"),
        2..=6 => format!("{} at {clock}", at.strftime("%A")),
        _ => format!("{} at {clock}", at.strftime("%b %-d")),
    }
}

/// How long until `at`, by the box's countdown rule: "in 52m", "in 2h 18m", "in 3d".
pub(crate) fn countdown(at: u64, now: u64) -> String {
    kuvo_protocol::display_words::countdown(at as f64, now as f64).map(|time| time.words).unwrap_or_default()
}

/// Why what waited isn't sent by itself, in words (for clients before `waitsForYou`).
pub(super) fn waits_line(reason: super::WaitReason) -> &'static str {
    match reason {
        super::WaitReason::Folder => "The limit reset, but this conversation’s folder is gone, so nothing was sent. Send or remove them.",
        super::WaitReason::Old => "The limit reset, but these waited over a week, so they weren’t sent. Send or remove them.",
    }
}

/// A model as it's picked for a conversation: its account and id.
#[derive(Clone)]
pub(super) struct Selected {
    provider: String,
    model: String,
}

impl Selected {
    pub(super) fn of(model: &Value) -> Option<Self> {
        Some(Self { provider: model["providerID"].as_str()?.to_owned(), model: model["id"].as_str()?.to_owned() })
    }

    /// Whether a conversation on it isn't held at `stop`: another account's, or another model's,
    /// which can have an allowance of its own on the same account.
    pub(super) fn leaves(&self, stop: &LimitStop) -> bool {
        stop.provider.as_deref().is_some_and(|was| was != self.provider)
            || stop.model.as_deref().is_some_and(|was| was != self.model)
    }
}

/// The stop as it's kept: the account and model its turn ran on (`ran_on`; the conversation's
/// where its turn doesn't say), what Usage calls the account and whether trying may cost money,
/// and the tries made before it (`probes`). What the conversation is on now, where that's known.
pub(super) async fn describe(engine: &Engine, session: &str, stop: &mut LimitStop, probes: u32, ran_on: Option<Selected>) -> Option<Selected> {
    stop.tries = probes;
    stop.pays = true;
    let source = engine.agent_source()?;
    let now = match tokio::time::timeout(Duration::from_secs(1), source.plan_limit_context(session)).await {
        Ok(Ok(Some(context))) => Some(Selected { provider: context.provider, model: context.model }),
        _ => None,
    };
    let context = ran_on.or_else(|| now.clone())?;
    if let Some(models) = engine.agent_models.as_ref() {
        if let Some(account) = models.plan_account(&context.provider) {
            stop.account = Some(account.title);
            stop.pays = account.pays;
        }
        if stop.resets_at.is_none() {
            // Save an already known reset with the stop. The starter may read
            // it before the watcher has a chance to check the account again.
            let read = disk::now();
            stop.resets_at = models.plan_limit_reset(
                &context.provider, &context.model, stop.stopped_at.unwrap_or(read), stop.model_scoped,
            ).filter(|reset| *reset > read);
            if stop.resets_at.is_none() {
                models.plan_limit_read(&context.provider);
            }
        }
    }
    stop.provider = Some(context.provider);
    stop.model = Some(context.model);
    now
}

/// What a conversation's cap is read for: its account and model, and itself with its same-plan
/// leads and their bots.
#[derive(Clone)]
struct CapContext {
    provider: String,
    model: String,
    conversations: Vec<String>,
    identity: Option<String>,
}

impl CapContext {
    fn cap(&self, models: &dyn crate::AgentModelSource) -> Option<crate::PlanCap> {
        models.plan_cap(&self.provider, &self.model, &self.conversations)
    }
}

/// `late`: a saved conversation it needs hadn't been read in time, so what's missing from
/// `context` says nothing of the cap. One that can't be read at all isn't late.
struct CapReading {
    context: Option<CapContext>,
    late: bool,
}

/// How long each saved conversation is waited for where the conversation's turn is held.
pub(super) const RECORD_WAIT: Duration = Duration::from_secs(1);
const CAP_READ: Option<Duration> = Some(RECORD_WAIT);

async fn saved_context(
    source: &dyn crate::AgentSessionSource,
    session: &str,
    within: Option<Duration>,
    late: &mut bool,
) -> Option<crate::PlanLimitContext> {
    let read = source.plan_limit_context(session);
    let read = match within {
        Some(within) => match tokio::time::timeout(within, read).await {
            Ok(read) => read,
            Err(_) => {
                *late = true;
                return None;
            }
        },
        None => read.await,
    };
    read.ok().flatten()
}

/// Read the saved model and any same-plan local lead. No model discovery or usage refresh is
/// required to decide; only the account's accepted reading is used.
async fn cap_reading(engine: &Engine, session: &str, within: Option<Duration>) -> CapReading {
    let mut late = false;
    let (Some(models), Some(source)) = (engine.agent_models.as_ref(), engine.agent_source()) else {
        return CapReading { context: None, late };
    };
    let Some(context) = saved_context(source.as_ref(), session, within, &mut late).await else {
        return CapReading { context: None, late };
    };
    let identity = models.plan_identity(&context.provider);
    let mut conversations = vec![session.to_owned()];
    let mut parent = context.started_by;
    let mut remote = context.cap_lead;
    if let Some(bot) = context.bot { conversations.push(bot); }
    // Bound ancestry reads and avoid loops in imported histories.
    for _ in 0..8 {
        let Some(id) = parent.take().filter(|id| !conversations.contains(id)) else { break };
        let Some(lead) = saved_context(source.as_ref(), &id, within, &mut late).await else { break };
        if lead.provider != context.provider && (identity.is_none() || models.plan_identity(&lead.provider) != identity) { break; }
        conversations.push(id);
        if let Some(bot) = lead.bot { conversations.push(bot); }
        parent = lead.started_by;
        remote = lead.cap_lead;
    }
    // Another computer's provider name alone does not establish the same account.
    // Its signed-in account identity, carried with the start, does.
    if let (Some(identity), Some(remote)) = (&identity, remote)
        && remote["account"].as_str() == Some(identity.as_str())
    {
        for id in remote["conversations"].as_array().into_iter().flatten().filter_map(Value::as_str).take(20) {
            if !conversations.iter().any(|known| known == id) {
                conversations.push(id.to_owned());
            }
        }
    }
    let context = CapContext { provider: context.provider, model: context.model, conversations, identity };
    CapReading { context: Some(context), late }
}

/// The account, model and conversations `session`'s meters are read for, as its next turn's cap is.
/// None where its saved state or a lead's is late, as a stricter cap may be missing from what was
/// read, or where its account isn't known.
pub(crate) async fn meter_context(engine: &Engine, session: &str) -> Option<(String, String, Vec<String>)> {
    let CapReading { context: Some(context), late: false } = cap_reading(engine, session, CAP_READ).await else {
        return None;
    };
    context.identity.as_ref()?;
    Some((context.provider, context.model, context.conversations))
}

/// The checks made away from their conversation's turn, as its saved state was late: one at a time
/// for each conversation.
#[derive(Clone, Default)]
pub(super) struct CapChecks(std::sync::Arc<std::sync::Mutex<std::collections::HashMap<String, CapCheck>>>);

enum CapCheck {
    Reading,
    /// Read, and being taken to the queue.
    Read(Option<CapContext>),
}

impl CapChecks {
    fn checks(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, CapCheck>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether a check is to start: one still reading answers for this ask too.
    fn begin(&self, session: &str) -> bool {
        !matches!(self.checks().insert(session.to_owned(), CapCheck::Reading), Some(CapCheck::Reading))
    }

    /// What the check that just ended read, where one did.
    fn read(&self, session: &str) -> Option<Option<CapContext>> {
        match self.checks().get(session) {
            Some(CapCheck::Read(context)) => Some(context.clone()),
            _ => None,
        }
    }

    fn end(&self, session: &str) {
        let mut checks = self.checks();
        if matches!(checks.get(session), Some(CapCheck::Read(_))) {
            checks.remove(session);
        }
    }
}

/// Look at the conversation's cap without holding its turn or the agents' actor, however long its
/// saved state takes to read; then what waits is held at the cap, or goes on.
pub(super) fn check_later(engine: &Engine, session: &str) {
    if !engine.queues.cap_checks.begin(session) {
        return;
    }
    let (engine, session) = (engine.clone(), session.to_owned());
    tokio::spawn(async move {
        let context = if engine.agent_models.as_ref().is_some_and(|models| models.has_plan_caps()) {
            cap_reading(&engine, &session, None).await.context
        } else {
            None
        };
        engine.queues.cap_checks.checks().insert(session.clone(), CapCheck::Read(context));
        if let Err(error) = checked(&engine, &session).await {
            eprintln!("Kuvo could not go on with what waits in {session} after looking at its usage cap: {error}");
        }
        engine.queues.cap_checks.end(&session);
    });
}

/// Once a check has read what it needs: the cap is decided now, with the conversation's turn held,
/// as it's set and read at this moment. The agents' line is always answered, if it asked.
async fn checked(engine: &Engine, session: &str) -> io::Result<()> {
    let _turn = engine.turn(session).await;
    let Some(source) = engine.agent_source() else { return Ok(()) };
    let target = super::Target(source.as_ref());
    let admitted = crate::session_move::admit(engine, session, None).await.ok();
    let goes = match &admitted {
        Some(_) => may_go(engine, target, session).await,
        None => Ok(false),
    };
    let asked = source.go_on(session, matches!(goes, Ok(true))).await?;
    if !goes? || asked {
        return Ok(());
    }
    let saved = engine.queues.get(session).await?;
    let entries = inbox(engine, target, session).await.map_err(io::Error::other)?;
    drain(engine, target, session, &saved, &entries).await.map(drop)
}

/// Whether the cap lets the conversation go on. Not whether its queue is held: the line that asks
/// has picked a message that isn't (one steered out of a held queue too), and `drain` looks itself.
async fn may_go(engine: &Engine, target: super::Target<'_>, session: &str) -> io::Result<bool> {
    let saved = engine.queues.get(session).await?;
    if saved.hold.limit().is_some() {
        return Ok(false);
    }
    Ok(!hold_at_cap(engine, target, session).await?)
}

impl Engine {
    /// Account and same-account ancestors of a lead, for a start on another computer.
    /// No credentials or readings are sent. Waits for a slow record rather than dropping the
    /// lead's cap; a record that can't be read still says nothing of it.
    pub async fn plan_cap_lead(&self, session: &str) -> Option<Value> {
        let context = cap_reading(self, session, None).await.context?;
        Some(serde_json::json!({"account":context.identity?, "conversations":context.conversations}))
    }
}

fn cap_stop(provider: String, model: String, cap: crate::PlanCap, since: u64) -> LimitStop {
    LimitStop {
        message: cap_words(&cap),
        resets_at: cap.resets_at,
        stopped_at: Some(since),
        account: Some(cap.account.clone()),
        provider: Some(provider),
        model: Some(model),
        model_scoped: false,
        releasing: false,
        // COMPAT(2027-03-11): Old boxes understand a missing reset as "wait for you", not an automatic retry.
        // Goes when all supported peers, clients and rollback releases use the replacement.
        pays: cap.resets_at.is_none(),
        tries: 0,
        cap: Some(cap),
    }
}

/// Why a conversation waits at a cap, in a sentence: the share of which limit, and the setting
/// it comes from ("80% of the weekly limit is used: Mira’s own cap.").
fn cap_words(cap: &crate::PlanCap) -> String {
    let window = match cap.minutes {
        300 => "5-hour limit".to_owned(),
        10080 => "weekly limit".to_owned(),
        _ => format!("{} limit", cap.window.to_lowercase()),
    };
    let name = cap.name.as_deref().filter(|name| !name.trim().is_empty());
    let from = match (cap.from.as_deref(), name) {
        (Some("own"), _) => "this session’s own cap".to_owned(),
        (Some("bot"), Some(name)) => format!("{name}’s own cap"),
        (Some("bot"), None) => "this bot’s own cap".to_owned(),
        (Some("default"), _) => "the cap in Settings".to_owned(),
        (Some("account"), _) => format!("the cap for every conversation on {}", cap.account),
        (Some("lead"), Some(name)) => format!("{name}’s cap, as {name} started this session on the same plan"),
        (Some("lead"), None) => "the cap of the conversation that started it on the same plan".to_owned(),
        _ => "your cap".to_owned(),
    };
    format!("{}% of the {window} is used: {from}.", cap.percent)
}

/// The cap with its bot's name, as its folder here says it (none where it isn't a bot's, or the
/// bot isn't kept here).
async fn named(engine: &Engine, mut cap: crate::PlanCap) -> crate::PlanCap {
    if let Some(id) = &cap.whose {
        cap.name = bot_name(engine, id).await;
    }
    cap
}

pub(crate) async fn bot_name(engine: &Engine, id: &str) -> Option<String> {
    let id = Some(id).filter(|id| id.starts_with("bot_") && id[4..].bytes().all(|b| b.is_ascii_alphanumeric()) && id.len() > 4)?;
    let bytes = tokio::fs::read(engine.home.join("bots").join(id).join("bot.json")).await.ok()?;
    let bot = serde_json::from_slice::<Value>(&bytes).ok()?;
    bot["name"].as_str().map(str::trim).filter(|name| !name.is_empty() && name.chars().count() <= 80).map(str::to_owned)
}

/// At the handoff boundary, while the conversation's turn lock is held. Keep existing manual
/// and provider stops; a configured cap is separate and must not overwrite either.
/// True too where the conversation's saved state is late: that says nothing of its cap, so what
/// waits stays until `check_later` has read it.
pub(crate) async fn hold_at_cap(engine: &Engine, target: super::Target<'_>, session: &str) -> io::Result<bool> {
    // (Its project isn't here yet, or it has no model: what's sent waits in the queue, as at a cap.)
    if engine.holds(session) {
        return Ok(true);
    }
    let saved = engine.queues.get(session).await?;
    if saved.hold.account() || super::sign_in::check(engine, target, session, &saved, None).await? {
        return Ok(true);
    }
    if saved.is_paused() && saved.hold.limit().is_some_and(|s| s.cap.is_some() && !s.releasing) {
        return Ok(true);
    }
    let Some(models) = engine.agent_models.as_ref().filter(|models| models.has_plan_caps()) else { return Ok(false) };
    let mut reading = cap_reading(engine, session, CAP_READ).await;
    // An older saved conversation may not have a model yet. Resolve the same
    // starting model its next prompt would use before the admission decision.
    if reading.context.is_none() && !reading.late
        && let Ok(Ok(Some(header))) = tokio::time::timeout(Duration::from_secs(1), target.0.session(session)).await
        && !header.get("model").is_some_and(|model| model["providerID"].is_string())
        && let Some(model) = crate::start_session::starting_model(engine).await
        && target.0.select_model(session, model).await?
    {
        reading = cap_reading(engine, session, CAP_READ).await;
    }
    let mut cap = reading.context.as_ref().and_then(|context| context.cap(models.as_ref()));
    if cap.is_none() && reading.late {
        let Some(context) = engine.queues.cap_checks.read(session) else {
            if !saved.is_paused() { check_later(engine, session); }
            return Ok(true);
        };
        cap = context.as_ref().and_then(|context| context.cap(models.as_ref()));
        reading.context = context;
    }
    let (Some(CapContext { provider, model, .. }), Some(cap)) = (reading.context, cap) else { return Ok(false) };
    // A user Stop or real provider refusal continues to take precedence in the UI.
    // Nevertheless a normal steer cannot slip past the configured cap.
    if saved.is_paused() { return Ok(true); }
    let entries = inbox(engine, target, session).await.map_err(io::Error::other)?;
    let ids: Vec<_> = entries.iter().filter(|item| item.is_message() && !item.send_now).map(|item| item.id.clone()).collect();
    let stop = cap_stop(provider, model, named(engine, cap).await, disk::now());
    engine.queues.put(session, move |state| {
        state.hold.wait = super::Wait::Limit(stop);
        let send_now = state.waiting.iter().filter(|row| row.send_now).map(|row| row.id.clone()).collect::<Vec<_>>();
        state.keep_held(ids, &entries, HeldBy::Limit);
        for row in &mut state.waiting {
            if send_now.contains(&row.id) { row.send_now = true; }
        }
        state.held.retain(|id| !send_now.contains(id) && !entries.iter().any(|item| item.id == *id && item.send_now));
    }).await?;
    Ok(true)
}

/// Called before ordinary message admission. When caps are enabled, do not leave
/// a message for the native agent to auto-start after the current turn; the box
/// checks the next turn against the account's latest reading first. Not a steer in a held queue,
/// which wouldn't go at that turn's end: it goes to the agent's line, as without a cap, and that
/// asks before it starts it.
pub(crate) async fn admit(engine: &Engine, target: super::Target<'_>, session: &str, delivery: super::Delivery) -> io::Result<bool> {
    if hold_at_cap(engine, target, session).await? {
        return Ok(true);
    }
    let queue = engine.queues.get(session).await?;
    if queue.ordered { return Ok(true); }
    if delivery == super::Delivery::Steer && queue.is_paused() {
        return Ok(false);
    }
    let Some(models) = engine.agent_models.as_ref().filter(|models| models.has_plan_caps()) else {
        return Ok(false);
    };
    if !target.is_running(engine, session).await.map_err(io::Error::other)? {
        return Ok(false);
    }
    Ok(cap_reading(engine, session, CAP_READ).await.context
        .is_some_and(|context| models.plan_caps_enabled(&context.provider, &context.conversations)))
}

impl Engine {
    /// Direct prompts from released clients also wait at provider limits and plan caps.
    /// Returns true only after the message has been durably held by the box.
    pub async fn keep_agent_prompt_at_cap(
        &self,
        session: &str,
        prompt: crate::AgentLinePrompt,
    ) -> Result<bool, Refusal> {
        let _turn = self.turn(session).await;
        let _admitted = crate::session_move::admit(self, session, None).await?;
        let Some(source) = self.agent_source() else { return Ok(false); };
        let target = super::Target(source.as_ref());
        let delivery = if prompt.queue { super::Delivery::Queue } else { super::Delivery::Steer };
        let force = admit(self, target, session, delivery).await.map_err(super::target::refusal)?;
        let waiting = super::Prompt {
            id: prompt.id, text: prompt.text, files: prompt.files, send_now: false,
            delivery,
            metadata: prompt.metadata.map(Value::Object),
        };
        if !force && !self.queues.get(session).await.map_err(super::target::refusal)?.has_limit_stop() {
            return Ok(false);
        }
        if source.has_message(session, &waiting.id).await.map_err(super::target::refusal)? {
            return Ok(true);
        }
        self.queues.keep(session, &waiting, None, None, None, force)
            .await.map_err(super::target::refusal)
    }
}

/// The initial task of a new conversation (also used by recovery of a remote start).
pub(crate) async fn keep_first(engine: &Engine, source: &dyn crate::AgentSessionSource, session: &str, prompt: &crate::AgentPrompt) -> io::Result<bool> {
    let _turn = engine.turn(session).await;
    let _admitted = crate::session_move::admit(engine, session, None).await.map_err(|_| io::Error::other("Conversation is moving"))?;
    if !hold_at_cap(engine, super::Target(source), session).await? {
        return Ok(false);
    }
    if source.has_message(session, &prompt.id).await? { return Ok(true); }
    let waiting = super::Prompt {
        id: prompt.id.clone(), text: prompt.text.clone(), files: vec![], send_now: false,
        delivery: super::Delivery::Queue, metadata: prompt.metadata.clone().map(serde_json::Value::Object),
    };
    engine.queues.keep(session, &waiting, None, None, None, true).await
}

/// Whether the oldest of what waits in the box waited longer than `OLD`: it isn't sent by itself.
pub(super) fn waited_too_long(saved: &super::Queue, now: u64) -> bool {
    saved.waiting.iter().map(|row| row.at).filter(|at| *at > 0).min().is_some_and(|at| now.saturating_sub(at) > OLD)
}

/// Why what waits shouldn't go by itself now: its conversation's folder is gone, or the oldest
/// waited too long.
pub(super) async fn held_back(engine: &Engine, session: &str, saved: &super::Queue) -> Option<super::WaitReason> {
    if waited_too_long(saved, disk::now()) {
        return Some(super::WaitReason::Old);
    }
    let folder = match engine.agent_models.as_ref() {
        Some(models) => tokio::time::timeout(Duration::from_secs(2), models.session_folder(session)).await.ok()?.ok()??,
        None => return None,
    };
    match tokio::fs::metadata(&folder).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Some(super::WaitReason::Folder),
        _ => None,
    }
}

pub(super) fn line(home: &Path, stop: &LimitStop) -> String {
    if stop.cap.is_some() && stop.resets_at.is_some_and(|reset| reset <= disk::now()) {
        return format!("{} Kuvo is checking the reset.", stop.message);
    }
    if stop.due(disk::now()) {
        return "The limit’s reset time has passed.".into();
    }
    let message = if stop.resets_at.is_some() {
        stop.message
            .split_once(" · resets ")
            .map_or(stop.message.as_str(), |(reason, _)| reason)
    } else {
        stop.message.as_str()
    };
    match stop.resets_at.and_then(|at| reset_time(home, at)) {
        Some(time) => format!("{message} It resets at {time}."),
        None if stop.cap.is_some() => format!("{} Kuvo will check the next usage reading.", stop.message),
        None if stop.message.contains(" · resets ") => stop.message.clone(),
        None => format!("{} The provider didn't say when it resets.", stop.message),
    }
}

/// The reset (or next try) itself, its countdown's next minute, and the date boundary before it,
/// each of which changes its words.
pub(super) fn next_display_change(home: &Path, stop: &LimitStop) -> Option<u64> {
    let zone = display_zone(home);
    // The reset calculation needs the current instant in the selected calendar zone.
    let now = Timestamp::now().to_zoned(zone.clone());
    let deadline = stop.resets_at.or(stop.check_at())?;
    let ms = disk::now();
    if deadline <= ms {
        return None;
    }
    // (The countdown's words change when the box's rule says they do.)
    let minute = kuvo_protocol::display_words::countdown(deadline as f64, ms as f64)
        .and_then(|time| time.changes_at)
        .and_then(|at| u64::try_from(at).ok())
        .unwrap_or(deadline);
    let reset = Timestamp::from_millisecond(i64::try_from(deadline).ok()?)
        .ok()?
        .to_zoned(zone.clone());
    let date = if now.date() < reset.date() {
        reset.date()
    } else if now.date() == reset.date() {
        reset.date().checked_add(jiff::Span::new().days(1)).ok()?
    } else {
        return None;
    };
    u64::try_from(
        date.at(0, 0, 0, 0)
            .to_zoned(zone)
            .ok()?
            .timestamp()
            .as_millisecond(),
    )
    .ok()
    .map(|midnight| deadline.min(midnight).min(minute))
}

pub(super) fn watch(engine: Engine, stop: CancellationToken) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        stop.run_until_cancelled(async {
            let mut changes = engine.queues.changes.subscribe();
            let mut plans = engine.agent_models.as_ref().and_then(|source| source.plan_limit_changes());
            let mut files = kuvo_os::watch::FileSet::new(kuvo_os::watch::WatchHub::default());
            let run = engine.home.join("run");
            files.set_targets(vec![run.join("fleet-engine-hold.json")], vec![(run.join("moves"), false)]);
            loop {
                changes.borrow_and_update();
                if let Some(plans) = &mut plans { plans.borrow_and_update(); }
                let mut next = None;
                let mut due = Vec::new();
                let mut caps = Vec::new();
                let now = disk::now();
                if let Ok(index) = engine.queues.index().await {
                    for (session, queue) in index {
                        if queue.held_for_sign_in() || queue.draining_ordered() {
                            if queue.unread_sign_in {
                                let retry = now.saturating_add(30_000);
                                next = Some(next.map_or(retry, |at: u64| at.min(retry)));
                            }
                            caps.push(session);
                            continue;
                        }
                        let Some(stop) = queue.hold.limit().cloned() else { continue; };
                        if stop.cap.is_some() {
                            // A reset may uncover another capped window. Recheck accepted readings,
                            // also when settings change (a periodic look covers shared settings).
                            caps.push(session);
                            let check = now.saturating_add(60_000);
                            let deadline = stop.resets_at.filter(|at| *at > now).unwrap_or(check).min(check);
                            next = Some(next.map_or(deadline, |at: u64| at.min(deadline)));
                            continue;
                        }
                        if let Some(reset) = stop.resets_at.or(stop.check_at()) {
                            if reset > now { next = Some(next.map_or(reset, |at: u64| at.min(reset))); }
                        }
                        // (What Usage says is looked at again once the floor passes, as nothing else
                        // may change then.)
                        let floor = stop.floor().unwrap_or(0);
                        if floor > now && !stop.releasing {
                            next = Some(next.map_or(floor, |at: u64| at.min(floor)));
                        }
                        if stop.due(now) || stop.check_at().is_some_and(|at| at <= now) {
                            due.push(session);
                        } else if stop.resets_at.is_none()
                            && !stop.releasing
                            && let Some(reset) = plan_reset(&engine, &session, &stop).await
                            && reset > disk::now()
                        {
                            // (A reset its account names, still ahead: it goes on then, and says so
                            // from now; one gone by is believed only from the floor on, below.)
                            let _ = engine.queues.put(&session, move |state| {
                                if let Some(kept) = state.hold.limit_mut().filter(|kept| kept.resets_at.is_none()) {
                                    kept.resets_at = Some(reset);
                                    kept.settle();
                                }
                            }).await;
                        } else if floor <= now
                            && let Some(reset) = plan_reset(&engine, &session, &stop).await
                            && (reset <= disk::now() || stop.resets_at.is_none()) {
                            due.push(session);
                        }
                    }
                }
                let attempts = futures_util::stream::iter(caps)
                    .map(|session| {
                        let engine = &engine;
                        async move { release(engine, &session).await }
                    })
                    .buffer_unordered(8);
                if attempts.fold(false, |retry, result| async move { retry || result.is_err() }).await {
                    let retry = disk::now().saturating_add(1000);
                    next = Some(next.map_or(retry, |at| at.min(retry)));
                }
                if !due.is_empty() {
                    futures_util::stream::iter(due)
                        .for_each_concurrent(8, |session| {
                            let engine = &engine;
                            async move { let _ = release(engine, &session).await; }
                        }).await;
                    // A refused prompt or unfinished removal remains actual work to retry.
                    let retry = disk::now().saturating_add(1000);
                    next = Some(next.map_or(retry, |at| at.min(retry)));
                }
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return; },
                    _ = files.changed() => {},
                    changed = async {
                        match &mut plans {
                            Some(plans) => plans.changed().await,
                            None => std::future::pending().await,
                        }
                    } => if changed.is_err() { plans = None; },
                    _ = async { match next {
                        Some(at) => timer_fires::sleep(Timer::EngineQueueLimit, Duration::from_millis(at.saturating_sub(disk::now()).max(1))).await,
                        None => std::future::pending().await,
                    } } => {},
                }
            }
        }).await;
    })
}

/// Called with the conversation's turn lock and move admission held.
pub(crate) async fn release_ready(
    engine: &Engine,
    target: super::Target<'_>,
    session: &str,
    saved: &super::Queue,
) -> io::Result<bool> {
    let Some(stop) = saved.hold.limit() else {
        return Ok(false);
    };
    if let Some(held) = &stop.cap {
        if !stop.releasing {
            let CapReading { context: Some(context), late: false } = cap_reading(engine, session, CAP_READ).await else {
                return Ok(false); // Saved context not available yet.
            };
            let CapContext { provider, model, conversations, .. } = context;
            let Some(models) = engine.agent_models.as_ref() else { return Ok(false); };
            let reset = stop.resets_at.is_some_and(|at| at <= disk::now());
            let changed = stop.provider.as_deref() != Some(provider.as_str())
                || stop.model.as_deref() != Some(model.as_str());
            let cleared = reset || changed || models.plan_cap_cleared(&provider, &model, &conversations, held);
            if let Some(cap) = models.plan_cap(&provider, &model, &conversations) {
                // Don't forget a still-unconfirmed stop just because some other meter was read.
                if cleared || held.window_key == cap.window_key && held.account_key == cap.account_key {
                    let replacement = cap_stop(provider, model, named(engine, cap).await, stop.stopped_at.unwrap_or_else(disk::now));
                    if *stop != replacement {
                        engine.queues.put(session, move |state| state.hold.wait = super::Wait::Limit(replacement)).await?;
                    }
                }
                return Ok(false);
            }
            if !cleared {
                return Ok(false);
            }
        }
        return release_now(engine, target, session, saved, Resume::CapCleared).await;
    }
    if !stop.due(disk::now()) {
        let checked = stop.check_at().is_some_and(|at| at <= disk::now());
        // (Usage saying it's over is believed only from the floor on: what failed at a limit isn't
        // sent again at once, #5749.)
        if !checked && stop.floor().is_some_and(|floor| floor > disk::now()) {
            return Ok(false);
        }
        let evidence = plan_reset(engine, session, stop).await;
        // The advertised reset may have passed while the optional reading was being checked.
        if !stop.due(disk::now()) {
            match evidence {
                Some(reset) if reset > disk::now() => {
                    if stop.resets_at.is_none() {
                        engine
                            .queues
                            .put(session, move |state| {
                                if let Some(stop) = state.hold.limit_mut() {
                                    stop.resets_at = Some(reset);
                                }
                            })
                            .await?;
                    }
                    return Ok(false);
                }
                Some(_) => {}
                None if checked => {}
                None => return Ok(false),
            }
        }
    }
    // (A try Kuvo makes by itself, at a reset or without one: counted, so one that ends at the
    // limit again waits longer for the next.)
    release_now(engine, target, session, saved, Resume::Automatic(stop.tries.saturating_add(1))).await
}

enum Resume {
    CapCleared,
    ModelChanged,
    Automatic(u32),
}

/// With nothing queued to continue the turn, send a hidden note.
async fn go_on_note(engine: &Engine, target: super::Target<'_>, session: &str, text: &str) -> io::Result<()> {
    let prompt = continuation(engine, text)?;
    if hold_at_cap(engine, target, session).await? {
        engine.queues.keep(session, &prompt, None, None, None, true).await?;
        return Ok(());
    }
    // Stop may have covered this reset while we read the inbox, cap or model.
    let _sending = target.prepare(engine, session, &prompt.id).await.map_err(io::Error::other)?;
    if engine.queues.get(session).await?.is_paused() {
        return Ok(());
    }
    target.prompt(session, &prompt).await.map(drop).map_err(io::Error::other)
}

pub(super) fn continuation(engine: &Engine, text: &str) -> io::Result<super::Prompt> {
    let id = crate::send::new_id(engine).map_err(|_| io::Error::other("No message ID"))?;
    Ok(super::Prompt {
        id,
        text: text.to_owned(),
        delivery: super::Delivery::Queue,
        send_now: false,
        files: Vec::new(),
        metadata: Some(serde_json::json!({ "kuvo": { "note": { "from": "Kuvo", "line": "" }, "goesOn": true } })),
    })
}

/// Called with the conversation's turn lock and move admission held: the limit is over (its reset,
/// a try, another account or model), so what waited goes, in order, unless its folder is gone or
/// it waited too long, when it waits for the person instead.
async fn release_now(
    engine: &Engine,
    target: super::Target<'_>,
    session: &str,
    saved: &super::Queue,
    resume: Resume,
) -> io::Result<bool> {
    if saved.hold.limit().is_some_and(|stop| !stop.releasing)
        && let Some(reason) = held_back(engine, session, saved).await
    {
        let now = disk::now();
        engine
            .queues
            .put(session, move |state| {
                if state.hold.limit().is_some_and(|stop| !stop.releasing)
                    && let super::Wait::Limit(stop) = std::mem::take(&mut state.hold.wait) {
                    state.hold.pause = Some(HeldBy::Limit);
                    state.waits_for_you = Some(super::WaitsForYou { reason, since: now, account: stop.account });
                }
            })
            .await?;
        return Ok(true);
    }
    let now = disk::now();
    let tries = if let Resume::Automatic(tries) = resume { tries } else { 0 };
    let saved = engine
        .queues
        .put(session, move |state| {
            // An explicit pause keeps the reset covered until Resume.
            if let Some(stop) = state.hold.limit_mut() {
                if !stop.releasing {
                    state.resumed = Some(now);
                    state.resumed_limit_at = Some(now);
                    state.probes = tries;
                }
                stop.resets_at = Some(now.min(stop.resets_at.unwrap_or(now)));
                stop.releasing = true;
            }
        })
        .await?;
    if !saved.hold.limit().is_some_and(|stop| stop.releasing) {
        return Ok(false);
    }
    let rows = inbox(engine, target, session)
        .await
        .map_err(io::Error::other)?;
    // (Nothing waits: the agent, stopped at its limit, is told to go on, as its row promised.)
    if saved.order(&rows).is_empty() {
        let note = match resume {
            Resume::CapCleared => None,
            Resume::ModelChanged => Some("[Model changed] Go on with what you were doing before the usage limit."),
            Resume::Automatic(_) => Some("[Limit reset] Your usage limit reset. Go on with what you were doing."),
        };
        if let Some(text) = note {
            go_on_note(engine, target, session, text).await?;
        }
    }
    let current = engine.queues.get(session).await?;
    if drain(engine, target, session, &current, &rows).await? {
        engine
            .queues
            .put(session, move |state| {
                if state.hold.limit().is_some_and(|stop| stop.releasing) {
                    state.hold.wait = super::Wait::None;
                }
            })
            .await?;
    }
    Ok(true)
}

/// A different model can have a separate allowance even on the same account.
/// A variant change alone leaves the wait in place.
pub(super) async fn model_changed(
    engine: &Engine,
    target: super::Target<'_>,
    session: &str,
    provider: &str,
    model: &str,
) -> io::Result<()> {
    let mut saved = engine.queues.get(session).await?;
    if saved.refusals.as_ref().is_some_and(|r| r.provider != provider) {
        saved = engine.queues.put(session, super::Queue::clear_refusal).await?;
    }
    if saved.held_for_sign_in() {
        return super::sign_in::release(engine, target, session, &saved).await;
    }
    // Selecting another model can satisfy a covered limit, never the Stop.
    if saved.hold.pause.is_some()
        && let super::Wait::Limit(stop) = &saved.hold.wait
        && (Selected { provider: provider.to_owned(), model: model.to_owned() }).leaves(stop)
    {
        engine.queues.put(session, |queue| queue.hold.wait = super::Wait::None).await?;
        return Ok(());
    }
    let Some(stop) = saved.hold.limit().filter(|stop| !stop.releasing) else {
        return Ok(());
    };
    if stop.cap.is_some() {
        release_ready(engine, target, session, &saved).await?;
        return Ok(());
    }
    let selected = Selected { provider: provider.to_owned(), model: model.to_owned() };
    if selected.leaves(stop) {
        release_now(engine, target, session, &saved, Resume::ModelChanged).await?;
    }
    Ok(())
}

/// Its turn ended at `stop` on a model it had left by then: it goes on at once on the one it's on,
/// as one switched while it waits there does. Never kept as waiting at that limit.
pub(super) async fn go_on_elsewhere(engine: &Engine, target: super::Target<'_>, session: &str, mut stop: LimitStop) -> io::Result<()> {
    let now = disk::now();
    stop.releasing = true;
    let saved = engine
        .queues
        .put(session, move |state| {
            state.hold.pause = None;
            state.probes = 0;
            state.waits_for_you = None;
            state.resumed = Some(now);
            state.resumed_limit_at = Some(now);
            state.hold.wait = super::Wait::Limit(stop);
        })
        .await?;
    release_now(engine, target, session, &saved, Resume::ModelChanged).await.map(drop)
}

async fn plan_reset(engine: &Engine, session: &str, stop: &LimitStop) -> Option<u64> {
    if engine.agent_models.is_none() && !stop.message.contains(" · resets ") {
        return None;
    }
    // This evidence is optional, and must not delay a known deadline or a letter that is waiting.
    let source = engine.agent_source()?;
    let context = tokio::time::timeout(Duration::from_secs(1), source.plan_limit_context(session))
        .await
        .ok()?
        .ok()??;
    let at = stop.stopped_at.or(context.ended_at)?;
    let printed = kuvo_store::time_labels::printed_claude_reset(
        &stop.message,
        at,
        jiff::tz::TimeZone::system(),
    );
    if printed.is_some_and(|reset| reset <= disk::now()) {
        return printed;
    }
    // The selected provider must name the account. Virtual model selections don't establish
    // which plan the failed attempt ran on, but their explicitly named reset still works.
    let reading = engine.agent_models.as_ref().and_then(|source| {
        source.plan_limit_reset(&context.provider, &context.model, at, stop.model_scoped)
    });
    if reading.is_some_and(|reset| reset <= disk::now()) {
        return reading;
    }
    printed.or(reading)
}

pub(super) async fn release(engine: &Engine, session: &str) -> io::Result<()> {
    let _turn = engine.turn(session).await;
    let saved = engine.queues.get(session).await?;
    if saved.hold.limit().is_none() && !saved.held_for_sign_in() && !saved.draining_ordered() {
        return Ok(());
    }
    let Ok(_admitted) = crate::session_move::admit(engine, session, None).await else {
        return Ok(());
    };
    let Ok(place) = super::command_target(engine, session).await else {
        return Ok(());
    };
    if saved.held_for_sign_in() {
        return super::sign_in::release(engine, place.target(), session, &saved).await;
    }
    if saved.draining_ordered() {
        let rows = inbox(engine, place.target(), session).await.map_err(io::Error::other)?;
        return super::sign_in::drain_after_sign_in(engine, place.target(), session, &saved, &rows).await;
    }
    release_ready(engine, place.target(), session, &saved).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::LimitStop;

    fn stop(resets_at: Option<u64>, pays: bool, tries: u32) -> LimitStop {
        LimitStop {
            message: "Usage limit reached.".into(),
            cap: None,
            resets_at,
            stopped_at: Some(1_000),
            model_scoped: false,
            releasing: false,
            provider: Some("claude-code".into()),
            model: Some("opus".into()),
            account: Some("Claude Code · Max".into()),
            pays,
            tries,
        }
    }

    /// A home whose person is in Istanbul (UTC+3).
    fn home() -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        std::fs::write(home.path().join("box/time-zone.json"), r#"{"zone":"Europe/Istanbul"}"#).unwrap();
        home
    }

    // Without a known reset, a try goes by itself after a quarter of an hour, then less often with
    // each that ends at the limit again, up to every four hours; never on an account that may cost
    // money, which waits for the person (#5631).
    #[test]
    fn a_limit_without_a_reset_is_tried_again_less_and_less_often_and_never_on_a_paid_account() {
        let home = home();
        let minutes = |tries| stop(None, false, tries).check_at().map(|at| (at - 1_000) / 60_000);
        assert_eq!([0, 1, 2, 3, 4, 9].map(minutes), [Some(15), Some(30), Some(60), Some(120), Some(240), Some(240)]);
        assert_eq!(stop(None, true, 0).check_at(), None);
        assert_eq!(stop(Some(5_000), false, 0).check_at(), None);
        let shown = super::shown(home.path(), &stop(None, false, 1));
        assert_eq!((&shown["goesOn"], &shown["checkAt"], &shown["account"]), (&json!("check"), &json!(1_000 + 30 * 60_000), &json!("Claude Code · Max")));
        assert_eq!(super::shown(home.path(), &stop(None, true, 0))["goesOn"], "you");
        assert_eq!(super::shown(home.path(), &stop(Some(5_000), true, 0))["goesOn"], "reset");
    }

    // Its words say "goes on" only where it does: at its reset, with the day where it isn't today,
    // in the person's time zone, and how long until then by the minute; "tries again" without a
    // known reset; and what to do where it waits for the person (#5631).
    #[test]
    fn a_limit_says_when_it_goes_on_in_the_persons_time_and_what_waits_for_them() {
        let home = home();
        // 2026-12-08 12:00 in Istanbul.
        let now = 1_796_720_400_000;
        let minute = 60_000;
        let at = |minutes: u64| now + minutes * minute;
        let said = |status| super::said(home.path(), Some("Claude Code · Max"), status, now);
        use super::Status::{At, You};
        assert_eq!(said(At { at: at(138), tries: false }), json!({ "title": "Usage limit", "account": "Claude Code · Max",
            "row": "goes on at 14:18", "status": "Goes on at 14:18", "countdown": "in 2h 18m" }));
        assert_eq!(said(At { at: at(17 * 60 + 26), tries: false })["row"], "goes on tomorrow at 05:26");
        assert_eq!(said(At { at: at(3 * 24 * 60), tries: false })["row"], "goes on Friday at 12:00");
        assert_eq!(said(At { at: at(9 * 24 * 60), tries: false })["row"], "goes on Dec 17 at 12:00");
        assert_eq!(said(At { at: at(14), tries: true })["status"], "Tries again at 12:14");
        assert_eq!(said(At { at: now + 30_000, tries: true })["countdown"], "in 1m");
        let you = said(You(None));
        assert_eq!((&you["row"], &you["status"]), (&json!("waits for you"), &json!("Waits for you")));
        assert!(you["countdown"].is_null());
        assert_eq!(you["note"], "Kuvo doesn't know when this limit resets, and trying again could cost money. Send them when you're ready.");
        assert_eq!(said(You(Some(super::super::WaitReason::Folder)))["note"], "The limit reset, but this conversation’s folder is gone, so nothing was sent. Send or remove them.");
    }
}
