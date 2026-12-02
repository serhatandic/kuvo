//! The queue's buttons (Resume, Send Now, Steer, Reorder) while this computer's coding agents
//! can't find the conversation yet: still starting, or too busy to answer in time. The client is
//! told so, and to try again, never that the conversation doesn't exist (#5228). Real routes and
//! queue store in a scratch home; the coding agents are a stand-in, and the clock is paused.

use std::{sync::Arc, time::Duration};

use http::{HeaderMap, Method, StatusCode};
use http_body_util::BodyExt;
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::{AgentCall, AgentSessionRead, AgentSessionSource, Engine};

const SESSION: &str = "ses_findingIt";

/// Coding agents too busy to say whether a conversation is theirs.
struct NeverAnswering;

impl AgentSessionSource for NeverAnswering {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn session<'a>(&'a self, _: &'a str) -> AgentCall<'a, Option<Map<String, Value>>> {
        Box::pin(std::future::pending())
    }
}

fn routes(engine: &Engine) -> Dispatcher {
    let mut routes = Registry::new();
    engine.register(&mut routes);
    routes.build(LineTiming::default())
}

async fn post(dispatcher: &Dispatcher, path: &str, body: Value) -> (StatusCode, Value) {
    let request = DispatchRequest {
        method: Method::POST,
        path: path.into(),
        headers: HeaderMap::new(),
        body: body.to_string().into(),
        caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
    };
    // (Well past any deadline of the box's: an answer that never comes fails, rather than hangs.)
    let answer = tokio::time::timeout(Duration::from_secs(60), dispatcher.dispatch(request, CancellationToken::new()))
        .await
        .unwrap_or_else(|_| panic!("{path}: no answer"));
    let bytes = answer.body.collect().await.unwrap().to_bytes();
    (answer.status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Each queue button, as the app presses it.
fn buttons() -> [(String, Value); 4] {
    let queue = format!("kuvo/sessions/{SESSION}/queue");
    [
        (format!("{queue}/resume"), json!({})),
        (format!("{queue}/msg_waiting/now"), json!({})),
        (format!("{queue}/msg_waiting/steer"), json!({})),
        (format!("{queue}/reorder"), json!({ "item": "msg_waiting", "anchor": "msg_first", "before": true })),
    ]
}

#[tokio::test(start_paused = true)]
async fn a_queue_button_pressed_while_the_coding_agents_are_too_busy_to_answer_says_so() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap().with_agent_sessions(Arc::new(NeverAnswering));
    let dispatcher = routes(&engine);
    let busy = json!({ "message": "This computer is busy: its coding agents didn't answer in time. Try again in a moment.", "busy": true });
    for (path, body) in buttons() {
        assert_eq!(post(&dispatcher, &path, body).await, (StatusCode::GATEWAY_TIMEOUT, busy.clone()), "{path}");
    }
}

#[tokio::test]
async fn a_queue_button_pressed_before_the_coding_agents_have_started_says_so() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let dispatcher = routes(&engine);
    let starting = json!({ "message": "The coding agents on this computer are still starting. Try again in a moment.", "busy": true });
    for (path, body) in buttons() {
        assert_eq!(post(&dispatcher, &path, body).await, (StatusCode::SERVICE_UNAVAILABLE, starting.clone()), "{path}");
    }
}
