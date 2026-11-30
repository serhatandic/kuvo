//! A start request naming this Mac by its key. A Mac's link file holds neither its key nor its
//! name (Kuvo Helper has them), so the start goes by what its setup knows.

use std::{sync::Arc, time::Duration};

use http::{HeaderMap, Method, StatusCode};
use http_body_util::BodyExt;
use kuvo_server::{Caller, DispatchRequest, LineTiming, LocalOrigin, Refusal, Registry, Transport};
use kuvo_wire::keys;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::{
    ComputerKey, DeviceAccess, Engine, OwnedRequest, OwnerScope, PeerReply, SessionOwner,
    SessionOwnership,
};

/// A Mac's setup: this computer's key and name, from Kuvo Helper.
struct MacSetup(ComputerKey);

impl SessionOwnership for MacSetup {
    fn scope(&self, _: &str, _: Option<ComputerKey>) -> Result<OwnerScope, Refusal> {
        Ok(OwnerScope { setup: Some("set_one".into()), here: Some(self.0), owner: None, receipt_issuer: None, held: false })
    }
    fn here(&self) -> Option<SessionOwner> {
        Some(SessionOwner { key: Some(self.0), name: "Studio".into(), local: true, reachable: true, features: vec![] })
    }
    fn current_pairing(&self, _: &ComputerKey, _: &str) -> DeviceAccess {
        DeviceAccess::Revoked
    }
    fn request(&self, _: ComputerKey, _: OwnedRequest, _: Duration) -> PeerReply<'_> {
        Box::pin(async { Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "No other computers here.").into()) })
    }
}

#[tokio::test]
async fn a_start_naming_this_mac_by_its_key_is_taken_here_and_says_its_name() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("box")).unwrap();
    std::fs::create_dir_all(home.path().join("run")).unwrap();
    std::fs::write(home.path().join("box/kind"), "mac\n").unwrap();
    // (As the Mac's box leaves it: its keys and name are never in the file.)
    std::fs::write(home.path().join("run/link.json"), r#"{"version":1,"setup":{"id":"set_one"}}"#).unwrap();
    let here = [5; 32];
    let engine = Engine::new(home.path().to_owned(), Default::default())
        .unwrap()
        .with_session_ownership(Arc::new(MacSetup(here)));
    let mut routes = Registry::new();
    engine.register(&mut routes);
    let dispatcher = routes.build(LineTiming::default());
    let body = json!({ "task": "Look at the tests", "project": "Nowhere", "computer": keys::encode(&here) });
    let answer = dispatcher
        .dispatch(
            DispatchRequest {
                method: Method::POST,
                path: "kuvo/sessions".into(),
                headers: HeaderMap::new(),
                body: body.to_string().into(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            },
            CancellationToken::new(),
        )
        .await;
    let status = answer.status;
    let bytes = answer.body.collect().await.unwrap().to_bytes();
    let said: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    // Not sent elsewhere: this is the computer it names. Its project isn't there, said by its name.
    assert_eq!(status, StatusCode::BAD_REQUEST, "{said}");
    assert_eq!(said["message"], "There's no project called Nowhere on Studio.", "{said}");
}
