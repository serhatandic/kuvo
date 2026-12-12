//! What the released raw routes may reach in the shared OpenCode store, with the conversations here
//! played by a list of the native IDs they hold.

use super::*;
use crate::agent_sessions::{AgentCall, AgentSessionRead, AgentSessionSource};
use kuvo_server::{Caller, LocalOrigin, Transport};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Holding {
    ids: BTreeSet<String>,
    whole: AtomicUsize,
    asked: AtomicUsize,
}

impl AgentSessionSource for Holding {
    fn inventory(&self) -> AgentSessionRead<'_> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn native_opencode_ids(&self) -> AgentCall<'_, BTreeSet<String>> {
        self.whole.fetch_add(1, Ordering::Relaxed);
        Box::pin(async { Ok(self.ids.clone()) })
    }

    fn owns_native_opencode<'a>(&'a self, id: &'a str) -> AgentCall<'a, bool> {
        self.asked.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move { Ok(self.ids.contains(id)) })
    }
}

fn journal() -> (tempfile::TempDir, kuvo_store::home::NativeOpenCode) {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("opencode-native-migration.json"), json!({
        "version": 1, "complete": true, "database": home.path().join("native.db"), "sessions": ["ses_listed"],
    }).to_string()).unwrap();
    kuvo_store::home::forget_native_opencode_session(home.path(), "ses_removed").unwrap();
    let native = kuvo_store::home::read_native_opencode(home.path()).unwrap().unwrap();
    (home, native)
}

fn request(method: Method, path: &str, body: &str) -> DispatchRequest {
    DispatchRequest {
        method,
        path: path.into(),
        headers: HeaderMap::new(),
        body: body.to_owned().into(),
        caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
    }
}

/// Whether the route is let through, as `forward` decides it, knowing `owned` beyond the journal.
fn allowed(request: &DispatchRequest, native: &kuvo_store::home::NativeOpenCode, owned: BTreeSet<String>) -> bool {
    let mut ids = native.sessions.clone();
    ids.extend(owned);
    ids.retain(|id| !native.removed.contains(id));
    native_route_allowed(request, &ids)
}

#[tokio::test]
async fn a_request_for_one_conversation_is_let_through_as_before_without_listing_every_one() {
    let (_home, native) = journal();
    // (One removed stays removed, even while a slot still names it.)
    let source = Holding {
        ids: ["ses_held", "ses_removed"].map(str::to_owned).into(),
        whole: AtomicUsize::new(0),
        asked: AtomicUsize::new(0),
    };
    let cases = [
        (Method::GET, "api/session/ses_listed", "", true),
        (Method::GET, "api/session/ses_held", "", true),
        (Method::GET, "api/session/ses%5Fheld/message?limit=5", "", true),
        (Method::GET, "api/session/ses_terminal", "", false),
        (Method::GET, "api/session/ses_removed", "", false),
        (Method::POST, "api/session/ses_held/prompt", "{}", true),
        (Method::POST, "api/session/ses_terminal/prompt", r#"{"parentID":"ses_held"}"#, false),
        (Method::PATCH, "api/session/ses_held", r#"{"parentID":"ses_listed"}"#, true),
        (Method::PATCH, "api/session/ses_listed", r#"{"parentID":"ses_held"}"#, true),
        (Method::PATCH, "api/session/ses_held", r#"{"parentID":"ses_terminal"}"#, false),
        (Method::POST, "api/session", r#"{"parentID":"ses_held"}"#, true),
        (Method::POST, "api/session", r#"{"parentID":"ses_terminal"}"#, false),
        (Method::POST, "api/session", "", true),
    ];
    for (method, path, body, expected) in cases {
        let request = request(method.clone(), path, body);
        let owned = native_owned(&source, &request, &native).await.unwrap();
        assert_eq!(allowed(&request, &native, owned), expected, "{method} {path} {body}");
        assert_eq!(allowed(&request, &native, source.ids.clone()), expected, "{method} {path} {body}, knowing every one");
    }
    assert_eq!(source.whole.load(Ordering::Relaxed), 0, "every conversation was read for one");
    // One the journal settles isn't asked about at all.
    let before = source.asked.load(Ordering::Relaxed);
    for path in ["api/session/ses_listed", "api/session/ses_removed"] {
        native_owned(&source, &request(Method::GET, path, ""), &native).await.unwrap();
    }
    assert_eq!(source.asked.load(Ordering::Relaxed), before);
}

#[tokio::test]
async fn a_list_and_the_events_still_know_every_conversation_held_here() {
    let (_home, native) = journal();
    let source = Holding {
        ids: ["ses_held".to_owned()].into(),
        whole: AtomicUsize::new(0),
        asked: AtomicUsize::new(0),
    };
    for path in ["api/session", "api/session?limit=5", "api/session/active", "api/event"] {
        let owned = native_owned(&source, &request(Method::GET, path, ""), &native).await.unwrap();
        assert_eq!(owned, source.ids, "{path}");
    }
}
