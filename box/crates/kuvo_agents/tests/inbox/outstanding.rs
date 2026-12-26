//! Cut the resident at each durable boundary and open a new one on
//! exactly what was on disk. Only the five native agents are scripted.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Message {
    Start,
    Steer,
    Carried,
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum Cut {
    BeforeWrite,
    AwaitingReceipt,
    Received,
}
#[derive(Debug, Clone, Copy, PartialEq)]
enum End {
    Stop,
    Crash,
    LostAnswer,
}

const CHAT: &str = "ses_outstanding";

fn resident() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn outstanding_delivery_matrix() {
    let paste = "the entire request, including this last sentence. ".repeat(500);
    for kind in AgentKind::ALL {
        for message in [Message::Start, Message::Steer, Message::Carried] {
            for cut in [Cut::BeforeWrite, Cut::AwaitingReceipt, Cut::Received] {
                for end in [End::Stop, End::Crash, End::LostAnswer] {
                    let at = format!("{kind:?} {message:?} {cut:?} {end:?}");
                    eprintln!("{at}");
                    // Drop the runtime, including any blocked native calls.
                    // In particular, Crash writes neither a reply nor an end.
                    let (home, id) = resident().block_on(leave(kind, message, cut, end, &paste));
                    resident().block_on(reopen(home, kind, &id, &paste, cut, &at));
                }
            }
        }
    }
}

async fn leave(kind: AgentKind, message: Message, cut: Cut, end: End, paste: &str) -> (tempfile::TempDir, String) {
    let mut case = Case::new_on(kind).await;
    let chat = case.create_on(CHAT, provider_for(kind));
    case.with(|s| s.continuity = true);
    // A receipt from an earlier turn must not settle this one.
    case.send(CHAT, "Establish the native thread", Delivery::Steer).await;
    case.settled(CHAT, 1).await;
    if message != Message::Start {
        case.works(CHAT, None).await;
    }
    let id = if message == Message::Steer {
        case.with(|s| {
            s.steering = match cut {
                Cut::BeforeWrite => Steering::TurnsAway,
                Cut::AwaitingReceipt => Steering::InDoubt,
                Cut::Received => Steering::Takes,
            };
            s.reads = Some(MessageRead::Now);
        });
        let id = case.send(CHAT, paste, Delivery::Steer).await;
        until("steer reached the adapter", || case.with(|s| s.asked == 1)).await;
        line_until(&case, CHAT, "steer outcome", |line| match cut {
            Cut::BeforeWrite => line.iter().any(|m| m.id == id && m.steer_receipt.is_none()),
            Cut::Received => line.is_empty(),
            Cut::AwaitingReceipt => line.iter().any(|m| m.steer_receipt.as_ref().is_some_and(|r| !r.under_way)),
        }).await;
        id
    } else {
        let before = Arc::new(Notify::new());
        let carried = if message == Message::Carried {
            // The first attempt replied, but explicitly missed this steer.
            // Its continuation goes under a different native message ID.
            Some(case.taken(CHAT, paste).await)
        } else {
            None
        };
        let previous = case.with(|s| {
            s.mode = if cut == Cut::AwaitingReceipt {
                Mode::NeverStarts
            } else {
                Mode::Works
            };
            s.starting = (cut == Cut::BeforeWrite).then(|| before.clone());
            s.missed = carried.iter().cloned().collect();
            s.runs.len()
        });
        let id = if let Some(carried) = carried {
            case.release(Outcome::AgentExited(None));
            carried
        } else {
            case.send(CHAT, paste, Delivery::Steer).await
        };
        if cut == Cut::BeforeWrite {
            answered(before.notified()).await;
        } else {
            until("native attempt", || case.with(|s| s.runs.len() > previous)).await;
            assert_eq!(case.with(|s| s.runs[previous].matches(paste).count()), 1);
            if cut == Cut::Received {
                until("receipt", || case.with(|s| s.spoke > previous)).await;
            }
        }
        case.with(|s| s.missed.clear());
        id
    };
    match end {
        End::Crash => return (case._scratch, id),
        End::Stop => {
            case.runs.interrupt(chat).await.unwrap();
        }
        End::LostAnswer => case.release(Outcome::Failed(TurnError {
            kind: "agent-connection-lost".into(),
            message: "Connection lost".into(),
            status: None,
            limit: None,
        })),
    }
    turn_idle(&mut case.events, CHAT).await;
    (case._scratch, id)
}

async fn reopen(home: tempfile::TempDir, kind: AgentKind, id: &str, paste: &str, cut: Cut, at: &str) {
    let root = home.path().to_owned();
    let store = SessionStore::new(root.join("agents/sessions"));
    let script = script();
    script.lock().unwrap().continuity = true;
    let runs = start_on(&root, &store, &script, kind).await;
    let mut case = Case {
        _scratch: home,
        root,
        store,
        events: runs.events(),
        runs,
        script,
        sent: 100,
    };
    case.send(CHAT, "After the cut", Delivery::Steer).await;
    until("turn after restart", || {
        case.with(|s| s.runs.iter().any(|text| text.contains("After the cut")))
    })
    .await;
    let waiting = case.inbox(CHAT).await;
    let pending = waiting.iter().find(|m| m.id == id);
    let delivered = case.with(|s| s.runs.iter().map(|text| text.matches(paste).count()).sum::<usize>());
    match cut {
        // Stop may have kept an ordinary queue entry. Its entire text must survive.
        Cut::BeforeWrite => assert_eq!(
            delivered + usize::from(pending.is_some_and(|m| m.text == paste)),
            1,
            "{at}"
        ),
        Cut::AwaitingReceipt => {
            assert_eq!(delivered, 0, "{at}");
            assert!(
                pending.is_some_and(|m| m.text == paste && m.listed(CHAT)["unconfirmed"] == true),
                "{at}"
            );
        }
        Cut::Received => assert!(delivered == 0 && pending.is_none(), "{at}"),
    }
}
