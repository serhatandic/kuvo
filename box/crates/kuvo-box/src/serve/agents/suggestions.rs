//! The next prompt suggested in a conversation, told to who has it open, and the plans it's made
//! on: their limits, and Usage.

use http::StatusCode;
use kuvo_agents::{
    session::{ModelRef, Usage},
    session_store::SessionStore,
    suggestions::{Held, Plans, Suggestion, Suggestions},
};
use kuvo_protocol::routes::get_kuvo_sessions_id_suggestion_events as events;
use kuvo_server::{Access, JsonLine, Refusal, Registry, RouteReply};
use kuvo_services::usage::{insights, limits};
use serde_json::json;
use std::{
    io,
    sync::{Arc, OnceLock},
};

/// What the box knows of the plans suggestions are made on. Usage history opens after the agents
/// do, so it's given later (`count_in`).
#[derive(Clone)]
pub(crate) struct PlanBook {
    limits: limits::Service,
    usage: Arc<OnceLock<insights::Service>>,
}

impl PlanBook {
    pub(crate) fn new(limits: limits::Service) -> Self {
        Self { limits, usage: Arc::default() }
    }

    pub(crate) fn count_in(&self, usage: insights::Service) {
        let _ = self.usage.set(usage);
    }
}

impl Plans for PlanBook {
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
