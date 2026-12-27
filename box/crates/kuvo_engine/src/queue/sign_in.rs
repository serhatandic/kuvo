//! The queue's sign-in stop. Admission, account changes and model changes
//! all take the same conversation turn and move admission as a limit.
use super::{HeldBy, Queue, Target, limit};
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
    pub interrupted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    told: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bot: Option<String>,
}

fn mark(identity: Option<&str>) -> String {
    hex::encode(Sha256::digest(identity.unwrap_or_default()))
}

impl Queue {
    pub(super) fn held_for_sign_in(&self) -> bool {
        self.held_by == Some(HeldBy::SignIn)
    }

    pub(super) fn sign_in(&self) -> Option<&Stop> {
        self.sign_in_stop
            .as_ref()
            .filter(|_| self.held_by == Some(HeldBy::SignIn))
    }
}

impl Stop {
    fn refuses(&self, model: &ModelRef, identity: Option<&str>) -> bool {
        self.need.account.id == model.provider
            && self
                .failed
                .as_ref()
                .is_some_and(|failed| *failed == mark(identity))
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
                engine.queues.checked(session, false);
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
        if prior.is_some() {
            engine.queues.checked(session, false);
        }
        return Ok(saved.held_for_sign_in());
    };
    let revision = || {
        engine
            .agent_models
            .as_ref()?
            .sign_in_revision(&model.provider)
    };
    let reading = engine.sign_in_reading(&model, Some(session)).await;
    let checked = !matches!(reading, Some(Reading::Checking(_)));
    let (need, failed) = match reading {
        Some(Reading::Checking(_)) if failed_at.is_none() => {
            // Without a fresh reading a message waits, but there's no
            // diagnosis, sign-in action or account name to publish.
            engine.queues.checked(session, false);
            if !saved.is_paused() {
                engine
                    .queues
                    .put(session, |queue| {
                        if !queue.is_paused() {
                            queue.held_by = Some(HeldBy::SignIn);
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
                side: Side::Agents,
                why: Why::Ended,
            },
            Some(mark(revision().as_deref())),
        ),
        Some(Reading::Ready(account, identity)) => {
            let identity = if failed_at.is_some() || prior.is_some_and(|stop| stop.failed.is_some())
            {
                revision().or(identity)
            } else {
                identity
            };
            if failed_at.is_none() {
                let refused = prior.is_some_and(|stop| stop.refuses(&model, identity.as_deref()));
                if refused {
                    engine.queues.checked(session, true);
                }
                return Ok(refused);
            }
            let side = if crate::models::agent_provider(&model.provider) {
                Side::Agents
            } else {
                Side::Engine
            };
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
                revision().map(|stamp| mark(Some(&stamp)))
            } else {
                prior
                    .filter(|stop| stop.need.account.id == model.provider)
                    .and_then(|stop| stop.failed.clone())
            };
            (need, failed)
        }
        None => {
            if prior.is_some() {
                engine.queues.checked(session, false);
            }
            return Ok(saved.held_for_sign_in());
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
    let stop = Stop {
        need,
        told: prior.is_some_and(|stop| stop.told),
        bot,
        failed,
        since: prior
            .map(|stop| stop.since)
            .or(failed_at)
            .unwrap_or_else(disk::now),
        interrupted: failed_at.is_some() || prior.is_some_and(|stop| stop.interrupted),
    };
    if prior != Some(&stop) {
        let saved = engine
            .queues
            .put(session, move |state| {
                if !state.is_paused() || state.held_for_sign_in() {
                    state.held_by = Some(HeldBy::SignIn);
                    state.sign_in_stop = Some(stop);
                    state.cancel_send_now();
                }
            })
            .await?;
        if !saved.held_for_sign_in() {
            return Ok(false);
        }
    }
    engine.queues.checked(session, checked);
    Ok(true)
}

impl Queue {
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
    pub async fn sign_in_notices(&self) -> Vec<SignInNotice> {
        let Ok(index) = self.queues.index().await else {
            return vec![];
        };
        let mut pending = Vec::new();
        for (session, queue) in index {
            let Some(stop) = queue
                .sign_in()
                .filter(|stop| !stop.told && !queue.unread_sign_in)
            else {
                continue;
            };
            let wake = queue.wake_name();
            if !stop.interrupted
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
            pending.push(SignInNotice {
                session,
                since: stop.since,
                name,
                detail,
            });
        }
        pending
    }

    pub async fn sign_in_notice_kept(&self, session: &str, since: u64) {
        let _ = self
            .queues
            .put(session, move |queue| {
                if let Some(stop) = queue
                    .sign_in_stop
                    .as_mut()
                    .filter(|stop| stop.since == since)
                {
                    stop.told = true;
                }
            })
            .await;
    }

    /// The existing account observer calls this after reading the local
    /// sign-ins. No new timer, client subscription or peer publication.
    pub async fn signed_in_again(&self, provider: &str, began: u64) {
        let Ok(queues) = self.queues.index().await else {
            return;
        };
        for (session, saved) in queues {
            let Some(stop) = saved.sign_in().filter(|s| {
                s.need.account.id == provider && s.since <= began && s.failed.is_some()
            }) else {
                continue;
            };
            let _turn = self.turn(&session).await;
            let Ok(_move) = crate::session_move::admit(self, &session, None).await else {
                continue;
            };
            let stop = stop.clone();
            let _ = self
                .queues
                .put(&session, move |q| {
                    if q.sign_in() == Some(&stop) {
                        q.sign_in_stop.as_mut().unwrap().failed = None;
                    }
                })
                .await;
        }
        self.sign_ins_read();
    }

    pub fn sign_ins_read(&self) {
        self.queues.notify();
    }

    pub(crate) async fn sign_in_words(&self, session: &str, model: &Value) -> Option<Value> {
        if let Ok(saved) = self.queues.get(session).await
            && let Some(stop) = saved
                .sign_in()
                .filter(|stop| model["providerID"] == stop.need.account.id)
        {
            let model: ModelRef = serde_json::from_value(model.clone()).ok()?;
            return match self.sign_in_reading(&model, Some(session)).await? {
                Reading::Missing(_) => Some(saved.need_words(stop)),
                Reading::Ready(_, identity)
                    if stop.refuses(
                        &model,
                        self.agent_models
                            .as_ref()?
                            .sign_in_revision(&model.provider)
                            .or(identity.clone())
                            .as_deref(),
                    ) =>
                {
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
    if !saved.held_for_sign_in() {
        return Ok(());
    }
    let stop = saved.sign_in();
    if check(engine, target, session, saved, None).await? {
        return Ok(());
    }
    let old = stop.is_some_and(|stop| disk::now().saturating_sub(stop.since) > limit::OLD);
    let held = old || limit::held_back(engine, session, saved).await.is_some();
    let rows = super::inbox(engine, target, session)
        .await
        .map_err(io::Error::other)?;
    let note =
        if !held && stop.is_some_and(|stop| stop.interrupted) && saved.order(&rows).is_empty() {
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
            queue.after_sign_in = !held;
            if held {
                queue.held_by = Some(HeldBy::Age);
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
async fn no_account_reader_cannot_release_a_saved_sign_in_wait() {
    struct Inventory;
    impl crate::AgentSessionSource for Inventory {
        fn inventory(&self) -> crate::AgentSessionRead<'_> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let session = "ses_waiting";
    let saved = engine
        .queues
        .put(session, |queue| {
            queue.held_by = Some(HeldBy::SignIn);
        })
        .await
        .unwrap();
    release(&engine, Target(&Inventory), session, &saved)
        .await
        .unwrap();
    assert!(engine.queues.get(session).await.unwrap().held_for_sign_in());
}
