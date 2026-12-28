//! Cut the resident at each durable boundary and open a new one on
//! exactly what was on disk. Only the five native agents are scripted.
use super::*;
use kuvo_agents::inbox::SavedReceipt;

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
    // Each message has its own homes. Run the three paths together, keeping
    // the disk writes from all five adapters in each path in order.
    std::thread::scope(|scope| {
        for message in [Message::Start, Message::Steer, Message::Carried] {
            scope.spawn(move || delivery_for(message));
        }
    });
}

fn delivery_for(message: Message) {
    let paste = "the entire request, including this last sentence. ".repeat(500);
    for kind in AgentKind::ALL {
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
            Cut::AwaitingReceipt => line
                .iter()
                .any(|m| m.steer_receipt.as_ref().is_some_and(|r| !r.under_way)),
        })
        .await;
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
    let mut case = restart(home, kind, None).await;
    check(&mut case, id, paste, cut, at).await;
}

async fn restart(home: tempfile::TempDir, kind: AgentKind, answer: Option<bool>) -> Case {
    let root = home.path().to_owned();
    let store = SessionStore::new(root.join("agents/sessions"));
    let script = script();
    {
        let mut native = script.lock().unwrap();
        native.continuity = true;
        native.receipts = answer.is_some();
        native.resolve = answer;
    }
    let runs = start_on(&root, &store, &script, kind).await;
    Case {
        _scratch: home,
        root,
        store,
        events: runs.events(),
        runs,
        script,
        sent: 100,
    }
}

async fn check(case: &mut Case, id: &str, paste: &str, cut: Cut, at: &str) {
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

#[test]
fn receipt_cut_native_refusal_releases_the_continuations_requests() {
    let kind = AgentKind::Claude;
    let words = ["Keep the signed original.", "Give Pat the copy."];
    let home = resident().block_on(async {
        let mut case = Case::new_on(kind).await;
        case.create_on(CHAT, provider_for(kind));
        case.works(CHAT, None).await;
        let first = case.taken(CHAT, words[0]).await;
        let second = case.taken(CHAT, words[1]).await;
        case.with(|s| {
            s.missed = vec![first, second];
            s.mode = Mode::NeverStarts;
        });
        case.release(Outcome::AgentExited(None));
        until("continuation with both requests", || case.runs().len() == 2).await;
        assert!(words.iter().all(|text| case.runs()[1].contains(text)));
        case._scratch
    });
    resident().block_on(async {
        let mut case = restart(home, kind, Some(false)).await;
        line_until(&case, CHAT, "one refusal released both requests", |line| line.is_empty()).await;
        case.send(CHAT, "Go on", Delivery::Steer).await;
        until("next prompt", || !case.runs().is_empty()).await;
        let sent = &case.runs()[0];
        for text in words {
            assert_eq!(sent.matches(text).count(), 1, "{sent}");
        }
        assert!(sent.find(words[0]) < sent.find(words[1]));
    });
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum ReceiptCut {
    BeforeRow,
    RowSaved,
    Removed,
}

#[test]
fn receipt_cut_matrix() {
    for kind in [AgentKind::OpenCode, AgentKind::Cursor] {
        let receipts = kind == AgentKind::OpenCode;
        for message in [Message::Steer, Message::Start, Message::Carried] {
            for cut in [ReceiptCut::BeforeRow, ReceiptCut::RowSaved, ReceiptCut::Removed] {
                let at = format!("{kind:?} {message:?} {cut:?}");
                eprintln!("{at}");
                let words = "Keep the signed copy in the archive.";
                let (home, id) = resident().block_on(confirmed(message, kind, cut, words, receipts));
                resident().block_on(async {
                    let mut case = restart(home, kind, receipts.then_some(true)).await;
                    // It took the steer, and can't say whether it read it: that's for the person.
                    if !receipts && message == Message::Steer && cut == ReceiptCut::BeforeRow {
                        line_until(&case, CHAT, &at, |line| {
                            line.iter().any(|m| m.id == id && m.steer_receipt.as_ref().is_some_and(SavedReceipt::left_unconfirmed))
                        }).await;
                        check(&mut case, &id, words, Cut::AwaitingReceipt, &at).await;
                        return;
                    }
                    line_until(&case, CHAT, &at, |line| !line.iter().any(|m| m.id == id)).await;
                    check(&mut case, &id, words, Cut::Received, &at).await;
                    assert_eq!(
                        case.rows(CHAT).await.iter().filter(|row| row["id"] == id).count(),
                        1,
                        "{at}"
                    );
                });
            }
        }
    }
}

async fn confirmed(
    message: Message,
    kind: AgentKind,
    cut: ReceiptCut,
    words: &str,
    receipts: bool,
) -> (tempfile::TempDir, String) {
    let mut case = Case::new_on(kind).await;
    case.create_on(CHAT, provider_for(kind));
    case.with(|s| {
        s.continuity = true;
        s.receipts = receipts;
    });
    case.send(CHAT, "Establish the native thread", Delivery::Steer).await;
    case.settled(CHAT, 1).await;
    if message != Message::Start {
        case.works(CHAT, None).await;
    }
    let id = match message {
        Message::Steer => case.taken(CHAT, words).await,
        Message::Start => {
            case.with(|s| s.mode = Mode::NeverStarts);
            let mut input = Input::new("msg_now".into(), words.into(), vec![], Delivery::Steer);
            input.send_now = true;
            case.runs.prompt(CHAT.into(), input, None).await.unwrap();
            until("native prompt", || case.runs().len() == 2).await;
            "msg_now".to_owned()
        }
        Message::Carried => {
            let id = case.taken(CHAT, words).await;
            case.with(|s| {
                s.missed = vec![id.clone()];
                s.mode = Mode::NeverStarts;
            });
            case.release(Outcome::AgentExited(None));
            until("native continuation", || case.runs().len() == 3).await;
            id
        }
    };
    let waiting = case
        .store
        .line(CHAT)
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .find(|m| m.id == id)
        .unwrap();
    // Starts and carried requests already have staged user rows. The
    // receipt here is for this attempt and precedes its first answer.
    if message != Message::Steer {
        case.says([TurnEvent::PromptStarted]).await;
    }
    if cut != ReceiptCut::BeforeRow {
        if message == Message::Steer {
            case.says([reads::read(&id, MessageRead::Now)]).await;
        } else {
            case.says([reads::step(), reads::text("Done."), reads::tool("save", false)])
                .await;
        }
        line_until(&case, CHAT, "receipt removed", |line| line.is_empty()).await;
        // Recreate the interrupted commit by putting back only the
        // pre-removal queue record. The real transcript remains intact.
        if cut == ReceiptCut::RowSaved {
            case.store
                .edit_line(CHAT, |line| (line.inputs.push(waiting), true))
                .await
                .unwrap();
        }
    }
    (case._scratch, id)
}
