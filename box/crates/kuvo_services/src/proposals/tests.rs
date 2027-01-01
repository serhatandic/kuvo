use super::*;
use kuvo_server::Caller;

/// A shelf of notes agents propose to write on: a kind as small as one can be.
#[derive(Default)]
struct Shelf {
    note: Mutex<String>,
    refuses: Mutex<Option<&'static str>>,
    /// What the shelf is called now, where that has changed.
    called: Mutex<Option<&'static str>>,
    /// How many more steps what was said yes to takes (`Then::GoesOn`).
    steps: Mutex<u32>,
    interrupt_after_write: std::sync::atomic::AtomicBool,
}

impl ProposalKind for Shelf {
    fn view<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<View, String>> {
        Box::pin(async move {
            let was = self.note.lock().unwrap().clone();
            Ok(View {
                named: self.called.lock().unwrap().map(|name| Named {
                    title: format!("Save on {name}?"), declined: format!("Not saved on {name}."), declined_words: "Not saved".into(),
                }),
                line: Some("A note".into()),
                verb: Some("Save".into()),
                changes: vec![Change {
                    key: "note".into(),
                    title: "Note".into(),
                    was: Some(was.clone()),
                    now: payload["note"].as_str().map(str::to_owned),
                    editable: true,
                    ..Change::default()
                }],
                base: was,
                ..View::default()
            })
        })
    }

    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            let text = answer.edited.get("note").map_or_else(|| payload["note"].as_str().unwrap(), String::as_str);
            answer.keep.payload(json!({ "note": text }))?;
            if let Some(why) = *self.refuses.lock().unwrap() {
                return Err(Refusal::new(StatusCode::CONFLICT, why));
            }
            *self.note.lock().unwrap() = text.to_owned();
            if self.interrupt_after_write.load(std::sync::atomic::Ordering::Relaxed) {
                panic!("lost the worker before recording completion");
            }
            Ok(Done { line: "You saved the note.".into(), words: "Saved.".into(), told: "Saved.".into(), ..Done::default() })
        })
    }

    fn offered<'a>(&'a self, _payload: &'a Value, action: ProposalPress) -> Later<'a, Result<Offered, Refusal>> {
        Box::pin(async move {
            Ok(if action == ProposalPress::Show { Offered::Card(Desk::draft("Milk")) } else { Offered::Stays(json!({ "no": action == ProposalPress::Undo })) })
        })
    }

    fn go_on<'a>(&'a self, payload: &'a Value) -> Later<'a, Option<Value>> {
        Box::pin(async move {
            let mut steps = self.steps.lock().unwrap();
            *steps = steps.checked_sub(1)?;
            Some(json!({ "note": payload["note"], "at": *steps }))
        })
    }

    fn past(&self, payload: &Value) -> Option<String> {
        (payload["no"] == true).then(|| "Not again".into())
    }

    fn undo<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            if let Some(why) = *self.refuses.lock().unwrap() {
                return Err(Refusal::new(StatusCode::CONFLICT, why));
            }
            *self.note.lock().unwrap() = payload["was"].as_str().unwrap().to_owned();
            Ok(Done { line: "You undid the note.".into(), words: "Undone.".into(), told: "Undone.".into(), ..Done::default() })
        })
    }
}

struct Desk {
    _home: tempfile::TempDir,
    shelf: Arc<Shelf>,
    proposals: Proposals,
}

impl Desk {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let shelf = Arc::new(Shelf::default());
        let proposals = Proposals::new(home.path());
        proposals.register("note", shelf.clone());
        Self { _home: home, shelf, proposals }
    }

    fn asker() -> Asker {
        Asker { session: "ses_a".into(), ..Asker::default() }
    }

    fn draft(note: &str) -> Draft {
        Draft {
            kind: "note",
            key: "note:desk".into(),
            title: "Save the note?".into(),
            declined: "The note wasn't saved.".into(),
            declined_words: "Not saved".into(),
            quiet: false,
            reason: None,
            payload: json!({ "note": note }),
        }
    }

    async fn propose(&self, note: &str) -> Proposed {
        self.proposals.propose(Self::asker(), Self::draft(note)).await.unwrap()
    }

    /// The open one, as an agent reads it before it makes another from it.
    fn open(&self) -> Open {
        self.proposals.open_with("ses_a", "note").remove(0)
    }

    async fn instead(&self, note: &str, of: &Open) -> Result<Proposed, String> {
        self.proposals.propose_instead(Self::asker(), Self::draft(note), of).await
    }

    async fn cards(&self) -> Vec<Value> {
        self.proposals.cards(&["ses_a".to_owned()]).await.iter().map(|ask| match &ask.card {
            ExternalCard::Proposal(card) => json!(card),
            _ => unreachable!(),
        }).collect()
    }

    async fn answer(&self, card: &Value, decision: ExternalDecision, given: Value) -> Result<(), StatusCode> {
        let request = DispatchRequest {
            method: http::Method::POST,
            path: String::new(),
            headers: http::HeaderMap::new(),
            body: Default::default(),
            caller: Caller::Paired {
                transport: kuvo_server::Transport::Relay,
                pairing: kuvo_server::Pairing::verified([1; 32], "paired".into(), "test".into(), true, || true),
            },
        };
        self.proposals.reply("ses_a", card["id"].as_str().unwrap(), decision, &given, &request).await
            .map_err(|refusal| refusal.status())
    }

    fn note(&self) -> String {
        self.shelf.note.lock().unwrap().clone()
    }
}

fn saw(card: &Value) -> Value {
    json!({ "version": card["proposal"]["version"] })
}

#[tokio::test]
async fn withdrawal_cannot_reopen_apply_or_take_a_replacement() {
    for answer_first in [false, true] {
        let desk = Desk::new();
        desk.propose("Milk").await;
        let token = || desk.proposals.open_for("ses_a").remove(0).0;
        let old = token();
        desk.propose("Bread").await;
        let card = desk.cards().await.remove(0);
        let current = token();
        assert!(!desk.proposals.withdraw("ses_a", &old).unwrap());
        assert!(!desk.proposals.withdraw("ses_b", &current).unwrap());
        let withdraw = || desk.proposals.withdraw("ses_a", &current).unwrap();
        let allow = desk.answer(&card, ExternalDecision::Once, saw(&card));
        tokio::pin!(allow);
        if answer_first {
            // Let reply acquire its claim and spawn the application. Without
            // the claim a withdrawal here could win and the action still run.
            assert!(futures_util::poll!(&mut allow).is_pending());
            assert!(!withdraw());
            allow.await.unwrap();
            assert!(!withdraw());
            assert_eq!(desk.note(), "Bread");
        } else {
            assert!(withdraw());
            assert_eq!(allow.await, Err(StatusCode::NOT_FOUND));
            assert!(desk.proposals.reopen("ses_a", card["id"].as_str().unwrap()).is_err());
            assert_eq!(desk.note(), "");
        }
        assert!(desk.cards().await.is_empty());
    }
}

#[tokio::test]
async fn withdrawal_cannot_take_back_a_write_interrupted_after_apply() {
    let desk = Desk::new();
    desk.propose("Bread").await;
    let card = desk.cards().await.remove(0);
    let token = desk.proposals.open_for("ses_a").remove(0).0;
    desk.shelf.interrupt_after_write.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(desk.answer(&card, ExternalDecision::Once, saw(&card)).await.is_err());
    assert_eq!(desk.note(), "Bread");
    let again = Proposals::new(desk._home.path());
    assert!(!again.withdraw("ses_a", &token).unwrap());
    assert!(again.open_for("ses_a").is_empty());
}

#[tokio::test]
async fn my_asks_never_offers_the_persons_own_skill_editor() {
    let desk = Desk::new();
    desk.proposals.propose(Desk::asker(), Draft { quiet: true, ..Desk::draft("Text") }).await.unwrap();
    let record = desk.proposals.open().remove(0);
    assert!(desk.proposals.open_for("ses_a").is_empty());
    assert!(!desk.proposals.withdraw("ses_a", &format!("{}.{}", record.id, record.revision)).unwrap());
    assert_eq!(desk.cards().await.len(), 1);
}

#[tokio::test]
async fn withdrawal_covers_every_proposal_kind_after_restart() {
    let desk = Desk::new();
    let kinds = ["bot", "setting", "service", "skill", "move", "report"];
    for kind in kinds {
        let asker = Asker { child: Some("ses_child".into()), ..Desk::asker() };
        desk.proposals.propose(asker, Draft { kind, ..Desk::draft("Hi") }).await.unwrap();
    }
    let again = Proposals::new(desk._home.path());
    let open = again.open_for("ses_a");
    assert_eq!(open.len(), kinds.len());
    assert_eq!(open, again.open_for("ses_child"));
    assert!(again.open_for("ses_sibling").is_empty());
    for (index, (id, _)) in open.into_iter().enumerate() {
        assert!(!again.withdraw("ses_sibling", &id).unwrap());
        assert!(again.withdraw(if index == 0 { "ses_a" } else { "ses_child" }, &id).unwrap());
    }
    assert!(again.waiting().borrow().is_empty());
    assert!(desk.cards().await.is_empty());
}

#[tokio::test]
async fn a_proposals_reason_is_only_for_the_person_and_kept_short() {
    let desk = Desk::new();
    let mut draft = Desk::draft("Bread");
    draft.reason = Some(format!("  Pick\n up  {}", "é".repeat(5000)));
    desk.proposals.propose(Desk::asker(), draft).await.unwrap();
    let card = desk.cards().await.remove(0);
    let why = card["shown"]["why"].as_str().unwrap();
    assert_eq!(why.chars().count(), 200);
    assert!(why.starts_with("Pick up ") && why.ends_with('…'));
    assert_eq!(card["proposal"]["reason"], why);
    assert_eq!(card["shown"]["line"], "A note");
    assert_eq!(desk.open().payload, json!({"note":"Bread"}));
    desk.propose("Milk").await;
    assert!(desk.cards().await[0]["shown"].get("why").is_none());
}

/// Nothing is saved until the person says so, and what's saved is the text as they left it.
#[tokio::test]
async fn saved_as_the_person_left_it() {
    let desk = Desk::new();
    desk.propose("Milk").await;
    assert_eq!(desk.note(), "");
    let card = desk.cards().await.remove(0);
    assert_eq!((card["kind"].as_str(), card["dismiss"].as_bool()), (Some("other"), Some(true)));
    let mut given = saw(&card);
    given["edited"] = json!({ "shelf": "Oats" });
    assert_eq!(desk.answer(&card, ExternalDecision::Once, given.clone()).await, Err(StatusCode::BAD_REQUEST));
    given["edited"] = json!({ "note": "Milk and oats" });
    desk.answer(&card, ExternalDecision::Once, given.clone()).await.unwrap();
    assert_eq!(desk.note(), "Milk and oats");
    assert!(desk.cards().await.is_empty());
    assert_eq!(desk.answer(&card, ExternalDecision::Once, given).await, Err(StatusCode::NOT_FOUND));
}

/// Proposed again, the open card is replaced, and an answer to what it was before isn't taken.
#[tokio::test]
async fn proposed_again_replaces_the_open_one() {
    let desk = Desk::new();
    let first = desk.propose("Milk").await;
    let old = desk.cards().await.remove(0);
    let second = desk.propose("Bread").await;
    assert_eq!(second, Proposed { id: first.id, replaced: true });
    let cards = desk.cards().await;
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["proposal"]["changes"][0]["now"], "Bread");
    for decision in [ExternalDecision::Once, ExternalDecision::Reject] {
        assert_eq!(desk.answer(&old, decision, saw(&old)).await, Err(StatusCode::CONFLICT));
    }
    assert_eq!(desk.note(), "");
}

/// What it's about changed after the card was read: the answer isn't taken, and the card says how
/// things are now.
#[tokio::test]
async fn an_answer_to_older_values_is_not_taken() {
    let desk = Desk::new();
    desk.propose("Milk").await;
    let card = desk.cards().await.remove(0);
    *desk.shelf.note.lock().unwrap() = "Eggs".into();
    assert_eq!(desk.answer(&card, ExternalDecision::Once, saw(&card)).await, Err(StatusCode::CONFLICT));
    assert_eq!(desk.note(), "Eggs");
    let card = desk.cards().await.remove(0);
    assert_eq!(card["proposal"]["changes"][0]["was"], "Eggs");
    desk.answer(&card, ExternalDecision::Once, saw(&card)).await.unwrap();
    assert_eq!(desk.note(), "Milk");
}

/// A card stays when it can't be saved, and across a restart; turned down, nothing is saved.
/// #6621: a proposal never outlives who made it.
#[tokio::test]
async fn gone_with_its_conversation_or_bot() {
    let desk = Desk::new();
    desk.propose("Milk").await;
    let bots = Asker { session: "ses_a".into(), bot: Some("bot_a".into()), ..Asker::default() };
    let draft = Draft {
        kind: "note", key: "note:bot".into(), title: "Save the bot's note?".into(), declined: "Not saved.".into(),
        declined_words: "Not saved".into(), quiet: false, reason: None, payload: json!({ "note": "Bread" }),
    };
    desk.proposals.propose(bots, draft).await.unwrap();
    desk.proposals.forget_session("ses_b");
    assert_eq!(desk.cards().await.len(), 2);
    desk.proposals.forget_session("ses_a");
    assert_eq!(desk.cards().await.iter().map(|card| &card["title"]).collect::<Vec<_>>(), ["Save the bot's note?"], "a bot's conversation may be moving");
    desk.proposals.forget_bot("bot_a");
    assert!(desk.cards().await.is_empty() && desk.proposals.waiting().borrow().is_empty());
    assert!(Proposals::new(desk._home.path()).waiting().borrow().is_empty());
}

/// Nobody's work depends on one, so it ends by itself, and Show Again starts its time over.
#[tokio::test]
async fn left_for_three_days_it_ends_and_can_be_shown_again() {
    let desk = Desk::new();
    let id = desk.propose("Milk").await.id;
    assert_eq!(desk.proposals.offers()[0]["id"], id.as_str());
    assert_eq!(desk.proposals.asks(&id).await.as_deref(), Some("Save the note?"));
    let left = now_ms() + LIFE;
    desk.proposals.end_left(left - 60_000).await;
    assert_eq!(desk.cards().await.len(), 1);
    desk.proposals.end_left(left).await;
    assert!(desk.cards().await.is_empty() && desk.proposals.offers().is_empty() && desk.proposals.next_end().is_none());
    let kept = desk.proposals.kept().remove(0).answered.unwrap();
    assert!(kept.left && !kept.accepted);
    assert_eq!(kept.line, "Save the note?: not saved, no answer in 3 days.");
    assert_eq!((&kept.card["words"], &kept.card["again"]), (&json!("Not saved: no answer in 3 days"), &json!("Show Again")));

    desk.proposals.reopen("ses_a", &id).unwrap_or_else(|_| panic!("it opens again"));
    desk.proposals.end_left(left - 60_000).await;
    let card = desk.cards().await.remove(0);
    desk.answer(&card, ExternalDecision::Once, saw(&card)).await.unwrap();
    assert_eq!(desk.note(), "Milk");
}

#[tokio::test]
async fn kept_until_answered() {
    let desk = Desk::new();
    desk.propose("Milk").await;
    *desk.shelf.refuses.lock().unwrap() = Some("The shelf is full.");
    let card = desk.cards().await.remove(0);
    assert_eq!(desk.answer(&card, ExternalDecision::Once, saw(&card)).await, Err(StatusCode::CONFLICT));
    assert_eq!(desk.cards().await, vec![card.clone()]);

    let again = Proposals::new(desk._home.path());
    assert_eq!(again.waiting().borrow().len(), 1);
    assert_eq!(again.open_for("ses_a").len(), 1, "a refusal released the claim");
    // (Before its kind is there it says so, and offers no yes.)
    let desk = Desk { proposals: again, ..desk };
    let early = desk.cards().await.remove(0);
    assert!(early["proposal"]["accept"].is_null() && early["proposal"]["note"].is_string());
    desk.proposals.register("note", desk.shelf.clone());
    assert_eq!(desk.cards().await, vec![card.clone()]);
    desk.answer(&card, ExternalDecision::Reject, json!({})).await.unwrap();
    assert_eq!(desk.note(), "");
    assert!(desk.cards().await.is_empty());

    // Opened again, it's the same proposal, and takes a yes.
    let id = card["id"].as_str().unwrap();
    assert!(desk.proposals.reopen("ses_a", id).is_ok());
    let card = desk.cards().await.remove(0);
    *desk.shelf.refuses.lock().unwrap() = None;
    desk.answer(&card, ExternalDecision::Once, saw(&card)).await.unwrap();
    assert_eq!(desk.note(), "Milk");
    assert_eq!(desk.proposals.reopen("ses_a", id).unwrap_err().status(), StatusCode::NOT_FOUND);
}

/// Cut short, what the person said yes to is what the card is from then on, also after a restart.
#[tokio::test]
async fn cut_short_it_stays_what_was_said_yes_to() {
    let desk = Desk::new();
    desk.propose("Milk").await;
    let card = desk.cards().await.remove(0);
    *desk.shelf.refuses.lock().unwrap() = Some("Cut short.");
    let mut given = saw(&card);
    given["edited"] = json!({ "note": "Oats" });
    assert_eq!(desk.answer(&card, ExternalDecision::Once, given).await, Err(StatusCode::CONFLICT));
    let desk = Desk { proposals: Proposals::new(desk._home.path()), ..desk };
    desk.proposals.register("note", desk.shelf.clone());
    let card = desk.cards().await.remove(0);
    assert_eq!(card["proposal"]["changes"][0]["now"], "Oats");
    *desk.shelf.refuses.lock().unwrap() = None;
    desk.answer(&card, ExternalDecision::Once, saw(&card)).await.unwrap();
    assert_eq!(desk.note(), "Oats");
}

/// Made from an open one, another takes its place only while the person hasn't answered: not over
/// a yes that was cut short, not over a newer one, and not once it's done.
#[tokio::test]
async fn made_from_one_answered_meanwhile_it_is_not_put_in_its_place() {
    let desk = Desk::new();
    desk.propose("Milk").await;
    let read = desk.open();
    assert!(desk.instead("Bread", &read).await.unwrap().replaced);
    desk.instead("Late", &read).await.unwrap_err();

    let read = desk.open();
    let card = desk.cards().await.remove(0);
    *desk.shelf.refuses.lock().unwrap() = Some("Cut short.");
    let mut given = saw(&card);
    given["edited"] = json!({ "note": "Oats" });
    assert_eq!(desk.answer(&card, ExternalDecision::Once, given).await, Err(StatusCode::CONFLICT));
    desk.instead("Late", &read).await.unwrap_err();
    let cards = desk.cards().await;
    assert_eq!((cards.len(), cards[0]["proposal"]["changes"][0]["now"].as_str()), (1, Some("Oats")));

    let read = desk.open();
    *desk.shelf.refuses.lock().unwrap() = None;
    desk.answer(&card, ExternalDecision::Once, saw(&card)).await.unwrap();
    desk.instead("Late", &read).await.unwrap_err();
    assert!(desk.cards().await.is_empty());
}

/// The card, its notice and what's said once it's turned down all use the name it has now.
#[tokio::test]
async fn named_as_it_is_now() {
    let desk = Desk::new();
    let id = desk.propose("Milk").await.id;
    *desk.shelf.called.lock().unwrap() = Some("the door");
    let card = desk.cards().await.remove(0);
    assert_eq!((&card["title"], &card["shown"]["title"]), (&json!("Save on the door?"), &json!("Save on the door?")));
    assert_eq!(desk.proposals.asks(&id).await.as_deref(), Some("Save on the door?"));
    desk.answer(&card, ExternalDecision::Reject, saw(&card)).await.unwrap();
    let kept = desk.proposals.kept().remove(0).answered.unwrap();
    assert_eq!((kept.line.as_str(), &kept.card["title"]), ("Not saved on the door.", &json!("Save on the door?")));
}

#[tokio::test]
async fn done_at_once_is_undone_once_and_only_from_its_conversation() {
    let desk = Desk::new();
    *desk.shelf.note.lock().unwrap() = "new".into();
    let changed = desk.proposals.done_at_once(Asker { session: "ses_a".into(), ..Asker::default() }, AtOnce {
        kind: "note",
        title: "The note".into(),
        words: "Changed.".into(),
        line: None, look: None,
        undo: "Undo",
        show: None,
        changes: Vec::new(),
        open: None,
        payload: json!({ "was": "old" }),
    }).unwrap();
    let id = changed["id"].as_str().unwrap();
    assert_eq!(changed["undo"], "Undo");
    assert!(desk.cards().await.is_empty(), "nothing waits for an answer");
    let undo = async |session: &str| desk.proposals.press(session, id, ProposalPress::Undo).await.map_err(|refusal| refusal.status());

    assert_eq!(undo("ses_b").await, Err(StatusCode::NOT_FOUND));
    *desk.shelf.refuses.lock().unwrap() = Some("Changed since.");
    assert_eq!(undo("ses_a").await, Err(StatusCode::CONFLICT));
    *desk.shelf.refuses.lock().unwrap() = None;
    assert_eq!(undo("ses_a").await, Ok(()), "a refusal leaves it to try again");
    assert_eq!(*desk.shelf.note.lock().unwrap(), "old");
    assert_eq!(undo("ses_a").await, Err(StatusCode::NOT_FOUND));

    // It goes with its conversation.
    desk.proposals.done_at_once(Asker { session: "ses_a".into(), ..Asker::default() }, AtOnce {
        kind: "note", title: "The note".into(), words: "Changed.".into(), line: None, look: None, undo: "Undo", show: None, changes: Vec::new(), open: None, payload: json!({ "was": "old" }),
    }).unwrap();
    assert_eq!(desk.proposals.undos().len(), 1);
    desk.proposals.forget_session("ses_a");
    assert!(desk.proposals.undos().is_empty());
}

/// What's only offered is a line: a no to it is said there and can be taken back, and it's asked on
/// a card once the person wants to see it.
#[tokio::test]
async fn an_offer_waits_for_no_answer_and_opens_a_card_once_its_wanted() {
    let desk = Desk::new();
    let offered = desk.proposals.done_at_once(Asker { session: "ses_a".into(), ..Asker::default() }, AtOnce {
        kind: "note", title: "A note".into(), words: "It could help.".into(), line: None, look: None, undo: "No, Thanks", show: Some("Show Me"), changes: Vec::new(), open: None, payload: json!({}),
    }).unwrap();
    assert_eq!((&offered["undo"], &offered["show"]), (&json!("No, Thanks"), &json!("Show Me")));
    let id = offered["id"].as_str().unwrap();
    assert!(desk.cards().await.is_empty());
    let says = || desk.proposals.takes_back("ses_a");
    assert_eq!(says(), [json!({ "id": id })]);
    assert!(desk.proposals.press("ses_a", id, ProposalPress::Undo).await.is_ok());
    assert_eq!(says(), [json!({ "id": id, "past": "Not again", "undo": "Undo" })]);
    assert!(desk.proposals.press("ses_a", id, ProposalPress::Undo).await.is_ok());
    assert_eq!(says(), [json!({ "id": id, "past": "Not again", "undo": "Undo" })]);
    assert!(desk.proposals.press("ses_a", id, ProposalPress::Restore).await.is_ok());
    assert_eq!(says(), [json!({ "id": id })]);
    assert_eq!(desk.proposals.press("ses_b", id, ProposalPress::Show).await.unwrap_err().status(), StatusCode::NOT_FOUND);
    assert!(desk.proposals.press("ses_a", id, ProposalPress::Show).await.is_ok());
    assert_eq!(desk.cards().await.len(), 1);
    assert!(says().is_empty(), "its line has nothing left to press");
    // What was done at once can't be put on a card.
    let done = desk.proposals.done_at_once(Asker { session: "ses_a".into(), ..Asker::default() }, AtOnce {
        kind: "note", title: "The note".into(), words: "Changed.".into(), line: None, look: None, undo: "Undo", show: None, changes: Vec::new(), open: None, payload: json!({ "was": "old" }),
    }).unwrap();
    assert!(desk.proposals.press("ses_a", done["id"].as_str().unwrap(), ProposalPress::Show).await.is_err());
}

/// What goes on after its answer is kept until it's over, also while Kuvo is still starting and
/// can't follow it yet, and only once its conversation has the answer.
#[tokio::test]
async fn what_goes_on_after_its_answer_is_kept_until_its_over() {
    let desk = Desk::new();
    desk.propose("Milk").await;
    let card = desk.cards().await.remove(0);
    desk.answer(&card, ExternalDecision::Once, saw(&card)).await.unwrap();
    let mut record = desk.proposals.kept().remove(0);
    record.answered.as_mut().unwrap().then = Then::GoesOn;
    desk.proposals.write(&record).unwrap();
    *desk.shelf.steps.lock().unwrap() = 1;
    assert_eq!(desk.proposals.go_on().await, None);
    assert_eq!(*desk.shelf.steps.lock().unwrap(), 1, "its conversation doesn't have the answer yet");

    record.answered.as_mut().unwrap().delivered = true;
    desk.proposals.write(&record).unwrap();
    let starting = Proposals::new(desk._home.path());
    assert!(starting.go_on().await.is_some());
    assert_eq!(starting.kept()[0].payload, json!({ "note": "Milk" }));

    assert!(desk.proposals.go_on().await.is_some());
    assert_eq!(desk.proposals.kept()[0].payload, json!({ "note": "Milk", "at": 0 }));
    assert_eq!(desk.proposals.go_on().await, None);
    assert!(desk.proposals.kept().is_empty());
}

#[test]
fn an_answer_without_picks_never_consents_to_optional_files() {
    let view = View {
        rows: vec![
            Row { id: "session".into(), picked: Some(true), ..Row::default() },
            Row { id: "env".into(), picked: Some(false), ..Row::default() },
        ],
        ..View::default()
    };
    assert_eq!(picked(&view, &Value::Null).ok(), Some(vec!["session".to_owned()]));
    assert_eq!(picked(&view, &json!(["session","env"])).ok().unwrap().len(), 2);
}

#[test]
fn a_plan_survives_a_stop_before_the_answer_and_stays_in_its_conversation() {
    let desk = Desk::new();
    let planned = |ids: [&str; 2]| AtOnce {
        kind: "note", title: "Team".into(), words: "Created".into(), line: None, look: None,
        undo: "Undo", show: None, changes: vec![], open: None, payload: json!({"ids":ids}),
    };
    let key = "msg_1:team";
    let first = desk.proposals.plan_once(Desk::asker(), planned(["a", "b"]), key).unwrap();
    let again = Proposals::new(desk._home.path());
    let retried = again.plan_once(Desk::asker(), planned(["c", "d"]), key).unwrap();
    assert_eq!(retried, first);
    assert_eq!(again.done_in("ses_a").len(), 1);
    let other = Asker { session: "ses_b".into(), ..Asker::default() };
    let separate = again.plan_once(other, planned(["e", "f"]), key).unwrap();
    assert_ne!(separate.0["id"], first.0["id"]);
    assert_eq!(separate.1, json!({"ids":["e","f"]}));
}

#[test]
fn the_owner_must_answer_before_a_plan_has_undo_or_counts_for_rewind() {
    let desk = Desk::new();
    let plan = |request: &str| AtOnce {
        kind: "note", title: "Scout".into(), words: "Created".into(), line: None, look: None,
        undo: "Undo", show: None, changes: vec![], open: None,
        payload: json!({"request":request,"retry":"same change"}),
    };
    let first = desk.proposals.plan_with_owner(Desk::asker(), plan("first"), "turn one").unwrap();
    let again = Proposals::new(desk._home.path());
    assert!(again.takes_back("ses_a").is_empty());
    assert!(again.done_in("ses_a").is_empty());
    let recovered = again.plan_with_owner(Desk::asker(), plan("second"), "turn two").unwrap();
    assert_eq!(first, recovered);
    let other = Asker { session: "ses_b".into(), ..Asker::default() };
    let separate = again.plan_with_owner(other, plan("other"), "turn one").unwrap();
    assert_ne!(separate.0["id"], first.0["id"]);
    again.owner_confirmed(&first.0["id"]).unwrap();
    again.owner_confirmed(&first.0["id"]).unwrap();
    assert_eq!(again.takes_back("ses_a")[0]["id"], first.0["id"]);
    assert_eq!(again.done_in("ses_a").len(), 1);
    assert_eq!(again.plan_with_owner(Desk::asker(), plan("same"), "turn one").unwrap(), first);
    let next = again.plan_with_owner(Desk::asker(), plan("third"), "turn three").unwrap();
    assert_ne!(first.0["id"], next.0["id"]);
}
