//! The queue's sign-in stop. Admission, account changes and model changes
//! all take the same conversation turn and move admission as a limit.
use super::{HeldBy, Queue, Target, Wait, limit};
use crate::{
    Engine, disk,
    models::{
        ModelRef,
        signed::{First, Need, Reading, Side, Why},
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io;

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Stop {
    #[serde(flatten)]
    pub need: Need,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failed: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    told: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bot: Option<String>,
}

#[derive(Clone, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    pub provider: String,
    pub before: Value,
    pub began: u64,
}

/// A login page fences the conversation only for its lifetime. Nothing on
/// disk depends on closing the page, cancelling it or surviving a crash.
pub struct PlanAttempt {
    engine: Engine,
    session: String,
    plan: Plan,
}

impl Drop for PlanAttempt {
    fn drop(&mut self) {
        self.engine.queues.end_choice(&self.session);
    }
}

impl PlanAttempt {
    pub async fn complete(self) -> io::Result<()> {
        let engine = &self.engine;
        let id = &self.session;
        let _turn = engine.turn(id).await;
        // A late read is safe: the chooser rechecks the model before
        // applying this plan. A deletion or an explicit switch wins.
        if let Ok(now) = engine.work_engine().session_here(id).await
            && now.is_none_or(|header| header["model"] != self.plan.before)
        {
            return Ok(());
        }
        let choice = self.plan.clone();
        engine.queues.put(id, move |queue| {
            queue.refusals = None;
            queue.hold.wait = Wait::Plan(choice);
            queue.cancel_send_now();
        }).await?;
        Ok(())
    }
}

impl Queue {
    pub(super) fn plan(&self) -> Option<&Plan> {
        match &self.hold.wait {
            Wait::Plan(choice) => Some(choice),
            _ => None,
        }
    }

    pub(super) fn hold_first(&mut self) {
        if self.hold.wait == Wait::None {
            self.hold.wait = Wait::First;
            self.cancel_send_now();
        }
    }

    pub(crate) fn check_move(&self, accepts_waits: bool) -> Result<(), crate::MoveEngineError> {
        if !accepts_waits
            && (self.plan().is_some()
                || self.ordered
                || self.hold.account()
                    && (self.has_waiting()
                        || !self.held.is_empty()
                        || !self.order.is_empty()
                        || self.interrupted_at.is_some()))
        {
            return Err(crate::MoveEngineError::NeedsWaits);
        }
        Ok(())
    }
}

impl Engine {
    /// Chief on 105 could already have messages before its first model.
    /// Restore their order before any chooser or sender can run.
    pub async fn restore_model_wait(&self, session: &str) -> io::Result<()> {
        if !self.waits_for_model(session) {
            self.wait_for_model(session, None);
        }
        self.queues.put(session, |queue| {
            if queue.has_waiting() { queue.hold_first(); }
        }).await.map(drop)
    }

    /// Reserve the conversation before opening a login. No reading of the
    /// previous account can release it during the login or model discovery.
    pub async fn reserve_plan(
        &self,
        session: &str,
        provider: &str,
        before: Value,
        began: u64,
    ) -> io::Result<PlanAttempt> {
        let _turn = self.turn(session).await;
        let _move = crate::session_move::admit(self, session, None)
            .await
            .map_err(|_| io::Error::other("Conversation moving"))?;
        let now = self
            .work_engine()
            .session_data(session)
            .await
            .map_err(|_| io::Error::other("Missing conversation"))?;
        if now["model"] != before || !self.queues.begin_choice(session) {
            return Err(io::Error::other("Changed model"));
        }
        Ok(PlanAttempt {
            engine: self.clone(),
            session: session.to_owned(),
            plan: Plan { provider: provider.into(), before, began },
        })
    }

    pub async fn pending_plans(&self) -> io::Result<Vec<(String, Plan)>> {
        Ok(self.queues.index().await?.into_iter()
            .filter_map(|(id, q)| q.plan().cloned().map(|plan| (id, plan)))
            .collect())
    }

    /// Recheck the choice after discovery, with the same turn and move
    /// admission for a bot's settings and for the session header.
    pub async fn choosing_model(
        &self,
        session: &str,
        before: &Value,
        plan: Option<u64>,
    ) -> Option<impl Send + use<>> {
        let turn = self.turn(session).await;
        let movement = crate::session_move::admit(self, session, None).await.ok()?;
        let queue = self.queues.get(session).await.ok()?;
        if self.queues.choosing(session) || queue.plan().map(|p| p.began) != plan {
            return None;
        }
        let header = self.work_engine().session_data(session).await.ok()?;
        if header["model"] != *before {
            return None;
        }
        Some((turn, movement))
    }
}

fn mark(identity: Option<&str>) -> String {
    hex::encode(Sha256::digest(identity.unwrap_or_default()))
}

impl Queue {
    pub(super) fn held_for_sign_in(&self) -> bool {
        self.hold.owner() == Some(HeldBy::SignIn)
    }

    pub(super) fn sign_in(&self) -> Option<&Stop> {
        match &self.hold.wait {
            Wait::SignIn(stop) if self.held_for_sign_in() => Some(stop),
            _ => None,
        }
    }
}

/// A refusal outlives the pause during the retry. Keep only the first and
/// most recent failed turns so a late success can separate two streaks.
#[derive(Clone, Deserialize, PartialEq, Serialize)]
pub(super) struct Refusals {
    pub(super) provider: String,
    identity: Option<String>,
    first: u64,
    last: u64,
}

impl Refusals {
    fn another(&self, identity: Option<&str>) -> bool {
        matches!((self.identity.as_deref(), identity), (Some(a), Some(b)) if a != b)
    }

    pub(super) fn ended_by_success(&mut self, at: u64) -> bool {
        if self.first < at {
            self.first = self.last;
        }
        self.last < at
    }
}

async fn account(engine: &Engine, provider: &str, credential: Option<&str>) -> Option<String> {
    if !crate::models::agent_provider(provider) {
        // OpenCode gives us the connection ID, never the rotating token.
        return credential.filter(|id| !id.is_empty()).map(|id| mark(Some(id)));
    }
    let identity = engine.agent_models.as_ref()?.login_identity(provider).await.ok()??;
    Some(mark(Some(&identity)))
}

impl Queue {
    fn refused(&mut self, provider: String, identity: Option<String>, at: u64) {
        if let Some(streak) = &mut self.refusals
            && streak.provider == provider && !streak.another(identity.as_deref())
        {
            streak.last = streak.last.max(at);
            if identity.is_some() { streak.identity = identity; }
        } else {
            self.refusals = Some(Refusals { provider, identity, first: at, last: at });
        }
    }

    fn retried(&self, provider: &str) -> Option<&Refusals> {
        self.refusals.as_ref().filter(|r| r.provider == provider && r.last > r.first)
    }

    async fn refuses(&self, engine: &Engine, model: &ModelRef, login: Option<&str>) -> bool {
        let Some(failed) = self.sign_in().filter(|s| s.need.account.id == model.provider)
            .and_then(|s| s.failed.as_deref()) else { return false };
        if login.is_none() || failed == mark(login) { return true; }
        let Some(streak) = self.retried(&model.provider) else { return false };
        // A terminal sign-in to the same account looks like a refresh here. Use Resume or Sign In.
        !streak.another(account(engine, &model.provider, login).await.as_deref())
    }

    fn refused_before(&self, provider: &str, began: u64) -> bool {
        match &self.refusals {
            Some(r) => r.provider == provider && r.last <= began,
            None => matches!(&self.hold.wait, Wait::SignIn(stop)
                if stop.need.account.id == provider && stop.since <= began && stop.failed.is_some()),
        }
    }

    pub(super) fn clear_refusal(&mut self) {
        self.refusals = None;
        if let Wait::SignIn(stop) = &mut self.hold.wait {
            stop.failed = None;
        }
    }
}

/// Re-read the selected slot. A missing reading never releases a saved wait.
/// A failure while still apparently signed in needs a different reading or a
/// completed new sign-in, even across a restart.
pub(crate) async fn check(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    saved: &Queue,
    failure: Option<(u64, &Value)>,
) -> io::Result<bool> {
    if saved.plan().is_some() || saved.hold.pause.is_some() && saved.hold.account() {
        return Ok(true);
    }
    let prior = saved.sign_in();
    if engine.agent_models.is_none()
        || failure.is_some() && saved.is_paused() && !saved.held_for_sign_in()
    {
        return Ok(saved.held_for_sign_in());
    }
    // A slow read must not own the conversation turn. The cap reader
    // already finishes such reads outside the turn, then retries admission.
    // A rejection names the model that actually ran, even after a switch.
    let failed_at = failure.map(|(at, _)| at);
    let rejected =
        failure.and_then(|(_, ran_on)| serde_json::from_value::<ModelRef>(ran_on.clone()).ok());
    let read = target.0.plan_limit_context(session);
    let saved_model = match tokio::time::timeout(limit::RECORD_WAIT, read).await {
        Ok(context) => context?,
        Err(_) if rejected.is_some() => None,
        Err(_) => {
            if saved.held_for_sign_in() {
                engine.queues.checked(session, None);
            } else if !saved.is_paused() {
                limit::check_later(engine, session);
            }
            return Ok(true);
        }
    };
    let bot = saved_model.as_ref().and_then(|now| now.bot.clone());
    let Some(model) = rejected.or_else(|| {
        saved_model.map(|now| ModelRef {
            provider: now.provider,
            id: now.model,
            variant: None,
        })
    }) else {
        // The header travels even for a conversation with no messages.
        // Restore its first-model registration before any default lookup.
        if let Some(header) = target.0.session(session).await?
            && header
                .get("metadata")
                .is_some_and(|m| m["kuvo"]["waitsForModel"] == true)
            && header
                .get("model")
                .is_none_or(|m| !m["providerID"].is_string())
        {
            engine.restore_model_wait(session).await?;
            return Ok(true);
        }
        if prior.is_some() {
            engine.queues.checked(session, None);
        }
        return Ok(saved.held_for_sign_in());
    };
    let rejected_mark = async {
        engine
            .agent_models
            .as_ref()?
            .login_mark(&model.provider)
            .await
            .ok()?
    };
    // An earlier check (including the move preflight) cannot release work.
    // Ask the selected slot again as each waiting message reaches the head.
    let refresh = saved.ordered || saved.held_for_sign_in();
    let mut reading = engine.sign_in_reading(&model, Some(session), refresh).await;
    // A killed version check can hide an intact program. Give it the same
    // second look as opening a turn, before a hold can prevent that turn.
    if matches!(&reading, Some(Reading::Missing(Need { first: First::Install, side: Side::Agents, .. })))
        && !saved.held_for_sign_in() && failed_at.is_none()
        && let Some(source) = &engine.agent_models
        && source.recheck_program(&model.provider).await?
    {
        reading = engine.sign_in_reading(&model, Some(session), true).await;
    }
    let identity = if failed_at.is_some() {
        let credential = match &reading {
            Some(Reading::Ready(_, login)) => login.as_deref(),
            _ => None,
        };
        account(engine, &model.provider, credential).await
    } else {
        None
    };
    let side = if crate::models::agent_provider(&model.provider) {
        Side::Agents
    } else {
        Side::Engine
    };
    let (need, failed) = match reading {
        Some(Reading::Checking(account)) if failed_at.is_none() => {
            // Let the selected agent try. An inconclusive probe can neither
            // create a sign-in stop nor overturn a confirmed one.
            let stop = prior.filter(|s| s.need.account.id == account.id);
            if let Some(stop) = stop {
                engine.queues.checked(session, stop.failed.as_ref().map(|_| saved.retried(&account.id).is_some()));
            }
            return Ok(stop.is_some());
        }
        None if !refresh || failed_at.is_some() => {
            if prior.is_some() {
                engine.queues.checked(session, None);
            }
            return Ok(saved.held_for_sign_in());
        }
        None | Some(Reading::NoSlot) => {
            // No handler for this account, or no reader to release a saved
            // wait. Never try a different slot.
            engine.queues.checked(session, None);
            if !saved.is_paused() {
                engine
                    .queues
                    .put(session, |queue| {
                        if !queue.is_paused() {
                            queue.hold.wait = Wait::Checking;
                            queue.cancel_send_now();
                        }
                    })
                    .await?;
            }
            return Ok(true);
        }
        Some(Reading::Checking(account)) => (
            Need {
                account,
                first: First::SignIn,
                side,
                why: Why::Ended,
            },
            Some(mark(rejected_mark.await.as_deref())),
        ),
        Some(Reading::Ready(account, identity)) => {
            if failed_at.is_none() {
                let refused = saved.refuses(engine, &model, identity.as_deref()).await;
                if refused {
                    engine.queues.checked(session, Some(saved.retried(&model.provider).is_some()));
                }
                return Ok(refused);
            }
            (
                Need {
                    account,
                    first: First::SignIn,
                    side,
                    why: Why::Ended,
                },
                Some(mark(identity.as_deref())),
            )
        }
        Some(Reading::Missing(mut need)) => {
            if failed_at.is_some()
                || prior.is_some_and(|stop| {
                    stop.need.why == Why::Ended && stop.need.account.id == model.provider
                })
            {
                need.why = Why::Ended;
            }
            let failed = if failed_at.is_some() {
                Some(mark(rejected_mark.await.as_deref()))
            } else {
                prior
                    .filter(|stop| stop.need.account.id == model.provider)
                    .and_then(|stop| stop.failed.clone())
            };
            (need, failed)
        }
    };
    // A user's pause owns the queue, including a steer while signed out.
    if saved.is_paused() && !saved.held_for_sign_in() {
        return Ok(true);
    }
    let bot = match bot {
        Some(id) => limit::bot_name(engine, &id).await,
        None => None,
    };
    let prior = prior.filter(|stop| stop.need.account.id == need.account.id);
    let stop = Stop {
        need,
        told: prior.is_some_and(|stop| stop.told),
        bot,
        failed,
        since: prior
            .map(|stop| stop.since)
            .or(failed_at)
            .unwrap_or_else(disk::now),
    };
    if prior != Some(&stop) || failed_at.is_some() {
        let saved = engine
            .queues
            .put(session, move |state| {
                if !state.is_paused() || state.held_for_sign_in() {
                    if let Some(at) = failed_at {
                        state.refused(stop.need.account.id.clone(), identity, at);
                        state.interrupted_at = Some(at);
                    }
                    state.hold.wait = Wait::SignIn(stop);
                    state.cancel_send_now();
                }
            })
            .await?;
        if !saved.held_for_sign_in() {
            return Ok(false);
        }
    }
    engine.queues.checked(session, Some(false));
    Ok(true)
}

impl Queue {
    /// A later turn can have started on a version that preserved this
    /// field without knowing it. The transcript decides who took over.
    pub(super) async fn interruption(&self, target: Target<'_>, session: &str) -> io::Result<Option<u64>> {
        let Some(at) = self.interrupted_at else { return Ok(None) };
        let mut page = target.0.recent(session, 6).await?;
        loop {
            if super::ran_since_failed(&page) { return Ok(None); }
            if let Some(end) = super::failed_end(&page) {
                return Ok((end["time"]["created"] == at).then_some(at));
            }
            // A model switch can leave notes after the failure.
            let Some(id) = page.last().and_then(|row| row["id"].as_str()) else { return Ok(None) };
            page = target.0.before(session, id, 32).await?.unwrap_or_default();
        }
    }

    fn wake_name(&self) -> Option<String> {
        self.waiting.iter().find_map(|row| {
            let metadata = row.prompt.metadata.as_ref()?;
            metadata.pointer("/kuvo/wake/occurrence")?;
            super::wake_summary(&row.prompt.text, Some(metadata))
        })
    }

    pub(super) fn need_words(&self, stop: &Stop) -> Value {
        stop.need
            .shown(true, stop.bot.as_deref(), self.wake_name().as_deref())
    }
}

pub struct SignInNotice {
    pub provider: String,
    others: Vec<(String, u64)>,
    pub session: String,
    pub since: u64,
    pub name: String,
    pub detail: String,
}

impl Engine {
    /// The repeating wake keeps its existing message ID and position. It
    /// cannot cross a handoff, removal, Stop or move.
    pub(crate) async fn update_waiting_wake(
        &self,
        session: &str,
        id: String,
        note: String,
        summary: Option<String>,
    ) -> io::Result<bool> {
        let _turn = self.turn(session).await;
        let _admitted = crate::session_move::admit(self, session, None)
            .await
            .map_err(|_| io::Error::other("Conversation is moving"))?;
        let (_, replaced) = self
            .queues
            .change(session, false, move |queue, _| {
                if !queue.held_for_sign_in() {
                    return Ok(false);
                }
                let Some(row) = queue
                    .waiting
                    .iter_mut()
                    .find(|row| row.id == id && !row.edit_hold)
                else {
                    return Ok(false);
                };
                let prompt = std::sync::Arc::make_mut(&mut row.prompt);
                let Some(wake) = prompt
                    .metadata
                    .as_mut()
                    .and_then(|m| m.pointer_mut("/kuvo/wake"))
                    .and_then(Value::as_object_mut)
                else {
                    return Ok(false);
                };
                wake.remove("summary");
                if let Some(summary) = summary {
                    wake.insert("summary".into(), summary.into());
                }
                prompt.text = format!("{}{note}", crate::wake_port::WAKE_MARKER);
                row.text = note;
                Ok(true)
            })
            .await?;
        Ok(replaced)
    }

    pub fn waits_for_sign_in(&self, session: &str) -> bool {
        self.queues.sign_in_waiting(session)
    }

    /// Only unattended arrivals have bell news. A person's own messages use
    /// the conversation bar, even when several arrive together.
    pub async fn sign_in_notices(&self) -> io::Result<(std::collections::BTreeSet<String>, Vec<SignInNotice>)> {
        let index = self.queues.index().await?;
        let waiting = index.values().filter_map(|q| q.sign_in())
            .map(|s| s.need.account.id.clone()).collect();
        // One receipt per local account while any of its unattended queues still
        // waits. Include saved receipts even before a restart finishes rechecking.
        let told: std::collections::BTreeSet<_> = index.values()
            .filter_map(|q| q.sign_in().filter(|s| s.told))
            .map(|s| s.need.account.id.clone()).collect();
        let mut pending = std::collections::BTreeMap::<String, SignInNotice>::new();
        for (session, queue) in index {
            let Some(stop) = queue
                .sign_in()
                .filter(|stop| !stop.told && !queue.unread_sign_in)
            else {
                continue;
            };
            let wake = queue.wake_name();
            if queue.interrupted_at.is_none()
                && wake.is_none()
                // A sender label alone could be Kuvo introducing a new bot.
                && !queue.waiting.iter().any(|row| {
                    let prompt = &row.prompt;
                    !kuvo_store::message_origin::from_person(&prompt.text, prompt.metadata.as_ref())
                        && super::sender(&prompt.text, prompt.metadata.as_ref()).is_some()
                })
            {
                continue;
            }
            let provider = &stop.need.account.id;
            if told.contains(provider) {
                self.mark_sign_in_told(&session, stop.since, provider).await;
                continue;
            }
            if let Some(first) = pending.get_mut(provider) {
                first.others.push((session, stop.since));
                continue;
            }
            let name = match &stop.bot {
                Some(name) => name.clone(),
                None => self
                    .work_engine()
                    .session_data(&session)
                    .await
                    .ok()
                    .and_then(|header| header["title"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| "A conversation".to_owned()),
            };
            let detail = wake
                .map(|wake| format!("{wake} waits for it."))
                .unwrap_or_else(|| format!("Sign in to {} to go on.", stop.need.account.name));
            pending.insert(provider.clone(), SignInNotice {
                provider: provider.clone(),
                others: Vec::new(),
                session,
                since: stop.since,
                name,
                detail,
            });
        }
        Ok((waiting, pending.into_values().collect()))
    }

    pub async fn sign_in_notice_kept(&self, notice: SignInNotice) {
        self.mark_sign_in_told(&notice.session, notice.since, &notice.provider).await;
        for (session, since) in notice.others {
            self.mark_sign_in_told(&session, since, &notice.provider).await;
        }
    }

    async fn mark_sign_in_told(&self, session: &str, since: u64, provider: &str) {
        let provider = provider.to_owned();
        let _ = self
            .queues
            .put(session, move |queue| {
                if let Wait::SignIn(stop) = &mut queue.hold.wait
                    && stop.since == since && stop.need.account.id == provider
                {
                    stop.told = true;
                }
            })
            .await;
    }

    /// Completing a sign-in here also counts when the agent reused the same key.
    /// Never clear a refusal that came after this attempt started.
    pub async fn signed_in_again(&self, provider: &str, began: u64) {
        let Ok(queues) = self.queues.index().await else {
            return;
        };
        for (session, saved) in queues {
            if !saved.refused_before(provider, began) { continue; }
            let _turn = self.turn(&session).await;
            let Ok(_move) = crate::session_move::admit(self, &session, None).await else {
                continue;
            };
            let provider = provider.to_owned();
            let _ = self.queues.put(&session, move |q| {
                if q.refused_before(&provider, began) {
                    q.clear_refusal();
                }
            }).await;
        }
        self.sign_ins_read();
    }

    pub fn sign_ins_read(&self) {
        self.queues.notify();
    }

    pub(crate) async fn sign_in_words(&self, session: &str, model: &Value) -> Option<Value> {
        let saved = self.queues.get(session).await.ok()?;
        if saved.plan().is_some() {
            return None;
        }
        if let Some(stop) = saved
            .sign_in()
            .filter(|stop| model["providerID"] == stop.need.account.id)
        {
            let model: ModelRef = serde_json::from_value(model.clone()).ok()?;
            return match self.sign_in_reading(&model, Some(session), false).await? {
                Reading::Missing(_) => Some(saved.need_words(stop)),
                Reading::Checking(_) if stop.failed.is_some() => Some(saved.need_words(stop)),
                Reading::Ready(_, identity) if saved.refuses(self, &model, identity.as_deref()).await => {
                    Some(saved.need_words(stop))
                }
                _ => None,
            };
        }
        self.needs_here(model, Some(session)).await
    }
}

/// Release and, for a stopped turn only, enqueue the continuation in one
/// transaction. A crash before handoff leaves exactly one queued prompt.
pub(super) async fn release(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    saved: &Queue,
) -> io::Result<()> {
    if !saved.held_for_sign_in() || engine.queues.choosing(session) {
        return Ok(());
    }
    let current;
    let saved = if matches!(saved.hold.wait, Wait::First | Wait::Plan(_)) {
        let Some(header) = target.0.session(session).await? else {
            return Ok(());
        };
        let model = header.get("model").unwrap_or(&Value::Null);
        if let Some(plan) = saved.plan()
            && *model == plan.before
        {
            return Ok(());
        }
        // The chooser owns the first-model registration and its current
        // description. A recheck can only release it once the model exists.
        if !model["providerID"].is_string() {
            return Ok(());
        }
        engine.has_model(session);
        current = engine
            .queues
            .put(session, |q| q.hold.wait = Wait::Checking)
            .await?;
        &current
    } else {
        saved
    };
    let stop = saved.sign_in();
    if check(engine, target, session, saved, None).await? {
        return Ok(());
    }
    let old = saved.interrupted_at.or_else(|| stop.map(|s| s.since))
        .is_some_and(|at| disk::now().saturating_sub(at) > limit::OLD);
    let held = old || limit::held_back(engine, session, saved).await.is_some();
    let rows = super::inbox(engine, target, session)
        .await
        .map_err(io::Error::other)?;
    let note =
        if !held && saved.order(&rows).is_empty()
            && saved.interruption(target, session).await?.is_some() {
            Some(limit::continuation(
                engine,
                "The account is signed in again. Go on with what you were doing.",
            )?)
        } else {
            None
        };
    let current = engine
        .queues
        .put(session, move |queue| {
            if !queue.held_for_sign_in() {
                return;
            }
            queue.release();
            queue.ordered = true;
            if held {
                queue.hold.pause = Some(HeldBy::Age);
            } else if let Some(prompt) = note {
                queue.take_in(
                    super::Waiting {
                        id: prompt.id.clone(),
                        text: prompt.text.clone(),
                        from: Some("Kuvo".into()),
                        at: disk::now(),
                        prompt: std::sync::Arc::new(prompt),
                        ..Default::default()
                    },
                    false,
                    None,
                );
            }
        })
        .await?;
    drain_after_sign_in(engine, target, session, &current, &rows).await
}

pub(super) async fn drain_after_sign_in(
    engine: &Engine,
    target: Target<'_>,
    session: &str,
    current: &Queue,
    rows: &[super::Inbox],
) -> io::Result<()> {
    if !super::drain(engine, target, session, current, rows).await? {
        return Err(io::Error::other(
            "Waiting for the next message to be accepted",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[tokio::test]
async fn only_a_later_success_or_completed_sign_in_renews_the_retry() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let session = "ses_retry";
    let rejected = |q: &mut Queue| {
        q.refused("slot".into(), Some("account".into()), 10);
        q.refused("slot".into(), Some("account".into()), 20);
    };
    engine.queues.put(session, rejected).await.unwrap();
    engine.signed_in_again("elsewhere", 30).await;
    engine.signed_in_again("slot", 15).await;
    assert!(engine.queues.get(session).await.unwrap().retried("slot").is_some());
    // The success was reported after the next refusal.
    super::went_through(&engine, session, 15).await.unwrap();
    let saved = engine.queues.get(session).await.unwrap();
    assert!(saved.retried("slot").is_none());
    assert!(saved.refused_before("slot", 20));
    super::went_through(&engine, session, 30).await.unwrap();
    assert!(engine.queues.get(session).await.unwrap().refusals.is_none());

    engine.queues.put(session, rejected).await.unwrap();
    engine.signed_in_again("slot", 30).await;
    assert!(engine.queues.get(session).await.unwrap().refusals.is_none());
}

#[cfg(test)]
#[tokio::test]
async fn no_account_reader_cannot_release_a_saved_sign_in_wait() {
    struct Inventory;
    impl crate::AgentSessionSource for Inventory {
        fn inventory(&self) -> crate::AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }

        fn session<'a>(&'a self, _: &'a str) -> crate::AgentCall<'a, Option<serde_json::Map<String, Value>>> {
            Box::pin(async { Ok(Some(Default::default())) })
        }
    }

    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let session = "ses_waiting";
    let saved = engine
        .queues
        .put(session, |queue| {
            queue.hold.wait = Wait::Checking;
        })
        .await
        .unwrap();
    release(&engine, Target(&Inventory), session, &saved)
        .await
        .unwrap();
    assert!(engine.queues.get(session).await.unwrap().held_for_sign_in());

    // A recheck can run after the installer has said what the model wait is for.
    let saved = engine.queues.put(session, |q| q.hold.wait = Wait::First).await.unwrap();
    let coming = Some("Waiting for the chosen model".to_owned());
    engine.wait_for_model(session, coming.clone());
    release(&engine, Target(&Inventory), session, &saved).await.unwrap();
    assert_eq!(engine.model_awaited(session), Some(coming));
}
