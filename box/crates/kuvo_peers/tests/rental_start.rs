// Two real call journals, a rented recipient and a stand-in for the agent.
use kuvo_os::rental::{self, Gate};
use kuvo_peers::{calls::*, outbox::Id};
use serde_json::json;
use std::{
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

struct Agent(AtomicUsize);
impl RemoteWork for Agent {
    fn inspect<'a>(&'a self, _: [u8; 32], _: &'a MailedCall) -> WorkFuture<'a, Admission> {
        Box::pin(async { Ok(Admission::Ready) })
    }
    fn apply<'a>(&'a self, _: [u8; 32], _: &'a MailedCall) -> WorkFuture<'a, Answer> {
        Box::pin(async {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok(Answer {
                text: String::new(),
                refused: false,
                started_session: None,
                answered_session: None,
            })
        })
    }
    fn deliver<'a>(&'a self, _: &'a Id, _: &'a str, _: &'a Answer) -> WorkFuture<'a, ()> {
        unreachable!()
    }
}

/// A call to the rented computer, done there if it may be: what goes back.
async fn receive(rental: &mut Calls, call: serde_json::Value, now: i64, agent: &Agent) -> Vec<kuvo_wire::mail::Envelope> {
    let home = |_: &str| Home::Peer([1; 32]);
    match rental.take([1; 32], call, now, "Sandbox", home).await {
        Received::Answered(replies) => replies,
        Received::Do(taken) => {
            let came = taken.run(agent).await;
            rental.done(taken, came, now, "Sandbox", home).await.unwrap()
        }
    }
}

#[tokio::test]
async fn a_reachable_rental_waits_for_authorization_and_starts_once() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let mut caller = Calls::open(&a.path().join("run"));
    let mut rental = Calls::open(&b.path().join("run"));
    let agent = Agent(AtomicUsize::new(0));
    let gate = Gate::new();
    assert!(rental::activate(gate.clone()));
    let request = serde_json::from_value(
        json!({"tool":"start_session","as":{"name":"Lead","rules":[],"free":true},
        "args":{"task":"Check this project"}}),
    )
    .unwrap();
    let id = caller
        .enqueue([2; 32], "ses_lead".into(), request, true, false, 1000)
        .unwrap();
    let send = |caller: &mut Calls, now| {
        let (mut sends, _) = caller
            .round(now, true, |_| PeerState::Online, |_| Home::Local)
            .unwrap();
        let Outgoing::Mail { envelope, .. } = sends.pop().unwrap() else {
            panic!()
        };
        assert_eq!(envelope.0["call"]["id"], id.as_str());
        envelope.0["call"].clone()
    };
    let lease = Duration::from_secs(600);
    for now in [1000, 6000] {
        let call = send(&mut caller, now);
        let replies = receive(&mut rental, call, now, &agent).await;
        assert_eq!(agent.0.load(Ordering::Relaxed), 0);
        let receipt: kuvo_peers::outbox::Delivered =
            serde_json::from_value(replies[0].0["delivered"].clone()).unwrap();
        assert_eq!(receipt.retry, Some(true));
        caller.receipt([3; 32], &receipt).unwrap();
        assert!(
            caller
                .round(now + 5000, true, |_| PeerState::Online, |_| Home::Local)
                .unwrap()
                .0
                .is_empty()
        );
        caller.receipt([2; 32], &receipt).unwrap();
        gate.keep_fenced(lease);
    }
    gate.authorize(lease, 1);
    let call = send(&mut caller, 11000);
    for _ in 0..2 {
        let replies = receive(&mut rental, call.clone(), 11000, &agent).await;
        assert_eq!(replies.last().unwrap().0["delivered"]["ok"], true);
    }
    assert_eq!(agent.0.load(Ordering::Relaxed), 1);
}
