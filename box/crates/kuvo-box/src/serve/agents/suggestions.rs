//! The next prompt suggested in a conversation, told to who has it open, and what it needs of the
//! box: which turns say something to the person, what a bot does, and the plans it's made on (their limits, Usage).

use http::StatusCode;
use kuvo_agents::{
    session::{ModelRef, Usage},
    session_store::SessionStore,
    suggestions::{Held, Plans, Suggestion, Suggestions},
};
use kuvo_store::{bot_note, bot_turns::{self, Says}};
use kuvo_protocol::routes::get_kuvo_sessions_id_suggestion_events as events;
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use kuvo_services::usage::{insights, limits};
use serde_json::{Value, json};
use std::{
    io,
    path::PathBuf,
    sync::{Arc, OnceLock},
};

/// What the box knows of the plans suggestions are made on. Usage history opens after the agents
/// do, so it's given later (`count_in`).
#[derive(Clone)]
pub(crate) struct PlanBook {
    limits: limits::Service,
    /// The bots' folder.
    bots: PathBuf,
    usage: Arc<OnceLock<insights::Service>>,
}

impl PlanBook {
    pub(crate) fn new(limits: limits::Service, bots: PathBuf) -> Self {
        Self { limits, bots, usage: Arc::default() }
    }

    pub(crate) fn count_in(&self, usage: insights::Service) {
        let _ = self.usage.set(usage);
    }
}

impl Plans for PlanBook {
    fn tells_person(&self, header: &Value, rows: &[Value], end: usize, whole: bool) -> bool {
        tells_person(header, rows, end, whole)
    }

    fn job(&self, header: &Value) -> Option<String> {
        kuvo_work::bots::list::job_shown(&self.bots, header["metadata"]["kuvo"]["bot"].as_str()?)
    }

    fn held(&self, provider: &str, model: &str, session: Option<&str>) -> Option<Held> {
        if let Some((window, until)) = self.limits.used_up(provider, model) {
            return Some(Held { window, cap: None, until });
        }
        let conversations: Vec<String> = session.map(str::to_owned).into_iter().collect();
        self.limits.plan_cap(provider, model, &conversations).map(|cap| Held {
            window: cap.window,
            cap: Some(cap.percent),
            until: cap.resets_at,
        })
    }

    fn spent(&self, session: &str, model: &ModelRef, usage: Usage) {
        let Some(book) = self.usage.get().cloned() else { return };
        let (session, model) = (session.to_owned(), model.clone());
        tokio::task::spawn_blocking(move || {
            let now = kuvo_store::now_ms();
            let used = insights::OneOff {
                input: usage.input,
                output: usage.output + usage.reasoning,
                cache_read: usage.cache_read,
                cache_write: usage.cache_write,
            };
            if let Err(error) = book.count_one_off(&session, &format!("suggestion-{now}"), &model.provider, &model.id, used, now) {
                eprintln!("Kuvo couldn't count a suggestion in Usage: {error}");
            }
        });
    }
}

/// Whether that turn says something to the person: not a bot's quiet work, a group chat's turn or
/// what another agent asked for.
fn tells_person(header: &Value, rows: &[Value], end: usize, whole: bool) -> bool {
    // (Only a bot has quiet work: everything a session of yours says is for you.)
    match bot_turns::says(rows, end, whole) {
        Says::Message => {}
        Says::Quiet if !bot_note::is_bot(header) => {}
        Says::Quiet | Says::Private => return false,
    }
    // (Another agent's work answers that agent, except where the person writes to it.)
    kuvo_engine::reports_to(header).is_none() || bot_turns::asked_for(rows, end)
}

pub(crate) fn register(suggestions: Suggestions, store: SessionStore, routes: &mut Registry) {
    routes.register::<events::Spec, _, _>(Access::Any, move |call| {
        let (suggestions, store) = (suggestions.clone(), store.clone());
        async move {
            let session = call.param("id").unwrap_or_default().to_owned();
            let known = store.read(&session).await
                .map_err(|error| Refusal::new(StatusCode::SERVICE_UNAVAILABLE, error.to_string()))?;
            if known.is_none() {
                return Err(Refusal::new(StatusCode::NOT_FOUND, "Conversation unavailable."));
            }
            // (Held for as long as it's followed: that's what says someone has it open.)
            let mut shown = suggestions.watch(&session);
            Ok(RouteReply::ndjson::<200>(async_stream::try_stream! {
                loop {
                    let now = shown.borrow_and_update().clone();
                    yield JsonLine::new(line(now)?)?;
                    tokio::select! {
                        _ = call.cancel.cancelled() => break,
                        changed = shown.changed() => if changed.is_err() { break; },
                    }
                }
            }))
        }
    });
}

fn line(suggestion: Option<Suggestion>) -> io::Result<events::Status200> {
    let line = suggestion.map_or_else(|| json!({}), |Suggestion { id, text }| json!({"suggestion": {"id": id, "text": text}}));
    serde_json::from_value(line).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turn_tells_the_person_something_whatever_began_it_but_a_note_a_group_chat_and_anothers_work() {
        let bot = json!({"metadata":{"kuvo":{"bot":"bot_ada"}}});
        let mine = json!({"metadata":{"kuvo":{}}});
        let started = json!({"metadata":{"kuvo":{"startedBy":"ses_lead","wake":["finished"]}}});
        let report = json!({"type":"user","id":"msg_1","text":"[Message from Mira] Done.","metadata":{"kuvo":{"person":false}}});
        let typed = json!({"type":"user","id":"msg_1","text":"Go on","metadata":{"kuvo":{"person":true}}});
        let group = json!({"type":"user","id":"msg_1","text":"[Group Chat] Reply","metadata":{"kuvo":{"person":false,"groupChatGrant":{}}}});
        let tells = |header: &Value, first: &Value, words: &str| {
            let mut rows = vec![
                json!({"type":"idle","id":"idl_1","outcome":"succeeded","time":{"created":3}}),
                json!({"type":"assistant","id":"msg_2","time":{"created":2,"completed":3},"finish":"stop","content":[{"type":"text","text":words}]}),
                first.clone(),
            ];
            if bot_note::is_bot(header) {
                bot_note::read(&mut rows);
            }
            tells_person(header, &rows, 0, true)
        };
        assert!(tells(&bot, &report, "Both are ready. Merge them?"));
        assert!(tells(&bot, &report, "[note] Both are ready. Merge them?"), "a note that asks is a message");
        assert!(tells(&bot, &report, "[for you] Both are ready."));
        assert!(!tells(&bot, &report, "Both are ready.") && !tells(&bot, &report, "[note] Both are ready."));
        assert!(tells(&bot, &typed, "[note] Done."), "what they wrote is answered");
        assert!(!tells(&bot, &group, "I'd merge both."));
        assert!(tells(&mine, &report, "Both are ready."));
        assert!(!tells(&started, &report, "Both are ready."));
        assert!(tells(&started, &typed, "Both are ready."));
    }
}
