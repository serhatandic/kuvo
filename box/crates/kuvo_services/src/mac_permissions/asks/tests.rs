use super::*;
use kuvo_engine::ExternalCard;

#[test]
fn the_rest_of_an_answer_survives_a_restart_and_not_now_has_an_end() {
    let home = tempfile::tempdir().unwrap();
    let key = Permission::FullDiskAccess;
    let other = Permission::Accessibility;
    let mut book = Book::read(home.path());
    for session in ["ses_first", "ses_second"] {
        book.add(key, session, None, "Check the sample.".into(), 100).unwrap();
    }
    book.add(other, "ses_first", None, "Click the button.".into(), 101).unwrap();
    assert_eq!(book.waiting().len(), 2);
    let mut book = Book::read(home.path());
    let first = book.get(key).owner().unwrap().clone();
    assert_eq!(first.session, "ses_first");
    let second = book.get(key).waiters[1].id.clone();
    book.decide(key, false, 200).unwrap();
    book.forget(key, &first.id).unwrap();
    let mut book = Book::read(home.path());
    assert_eq!(book.waiting().len(), 1, "only the unrelated switch is open");
    assert_eq!(
        book.get(key).waiters[0].id,
        second,
        "same answer message id after restart"
    );
    let decision = book.get(key).decision.unwrap();
    assert!(!decision.allowed);
    // The second agent never comes back. It cannot extend Not Now for anyone else.
    book.clear_settled(key, false, 199 + 86_400_000).unwrap();
    assert!(book.get(key).decision.is_some());
    assert_eq!(book.get(key).waiters[0].id, second);
    book.clear_settled(key, false, 200 + 86_400_000).unwrap();
    let book = Book::read(home.path());
    assert!(book.get(key).decision.is_none());
    assert!(book.get(key).waiters.is_empty());
    assert_eq!(book.get(other).owner().unwrap().session, "ses_first");
}

fn viewer() -> DispatchRequest {
    DispatchRequest {
        method: http::Method::GET,
        path: "kuvo/sessions/ses_first/asks".into(),
        body: Default::default(),
        headers: Default::default(),
        caller: Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            internal: false,
        }),
    }
}

#[test]
fn a_long_wait_uses_the_settings_rows_help_and_the_released_permission_shape() {
    let home = tempfile::tempdir().unwrap();
    let mut book = Book::read(home.path());
    for key in Permission::ALL {
        book.add(key, "ses_first", None, "Check one thing.".into(), 123).unwrap();
        let owner = book.get(key).owner().unwrap();
        let mut view = View::default();
        let draw = |view: &View| {
            let card = view.card(owner, 1, "Studio", &viewer()).ok().unwrap();
            let ExternalCard::Mac(card) = card.card else {
                panic!("wrong kind")
            };
            json!(card)
        };
        for at in [
            None,
            Some(AtScreen::Someone),
            Some(AtScreen::Nobody),
            Some(AtScreen::You),
        ] {
            view.at = at;
            assert_eq!(
                draw(&view)["choices"].as_array().unwrap().len(),
                1,
                "unknown is never off"
            );
            view.allowed = Some(false);
            let card = draw(&view);
            assert_eq!(card["posted"], true);
            assert_eq!(card["shown"]["title"], key.question("Studio"));
            assert_eq!(card["shown"]["why"], "Check one thing.");
            assert_eq!(
                card["choices"][0]["answer"],
                if at == Some(AtScreen::You) { "once" } else { "reject" }
            );
            view.allowed = None;
        }
        let row = key.row(Some(false), true, true, Some(Duration::from_secs(21)));
        let view = View::from_row(&row, Some(AtScreen::You), true);
        let card = draw(&view);
        assert_eq!(card["kind"], "permission");
        assert_eq!(card["choices"][0]["title"], "Open Again");
        assert_eq!(card["choices"][1]["item"], "finder");
        assert_eq!(
            card["message"].as_str().unwrap().contains("Quit & Reopen"),
            key.reopens()
        );
        assert!(card["message"].as_str().unwrap().contains('−'));
    }
}

#[cfg(feature = "agent-runtime-fixture")]
#[tokio::test]
async fn a_skipped_setup_and_duplicate_calls_still_need_just_one_real_answer() {
    let home = tempfile::tempdir().unwrap();
    let say = |allowed: bool| {
        fs::write(
            home.path().join("test-mac.json"),
            json!({
                "at":"you", "screenRecording":allowed, "accessibility":false,
            })
            .to_string(),
        )
        .unwrap()
    };
    say(false);
    let service = register(&mut Registry::new(), home.path(), true, || "Studio".into());
    let key = Permission::ScreenRecording;
    service
        .0
        .service
        .keep_later(&Later {
            later: BTreeSet::from([key.name().into()]),
        })
        .unwrap();
    let args = json!({"permission":"screen","why":"Check the warning."});
    let request = |id| service.request(id, args.as_object().unwrap());
    let mut changes = service.waiting();
    assert!(service.request_for("ses_first", Some("ses_child"), args.as_object().unwrap()).await.unwrap().contains("on a card"));
    let id = changes.borrow_and_update()[0].id.clone();
    assert!(request("ses_first").await.unwrap().contains("already waiting"));
    assert!(!changes.has_changed().unwrap());
    request("ses_other").await.unwrap();
    assert_eq!(changes.borrow().len(), 1);
    let other = service.open_for("ses_other").remove(0).0;
    assert!(!service.withdraw("ses_other", &id).await.unwrap());
    assert!(!service.withdraw("ses_first", &other).await.unwrap());
    assert_eq!(service.open_for("ses_child"), service.open_for("ses_first"));
    assert!(!service.withdraw("ses_sibling", &id).await.unwrap());
    assert!(service.withdraw("ses_child", &id).await.unwrap());
    assert_eq!(changes.borrow()[0].id, other);
    assert_ne!(changes.borrow()[0].id, id);
    say(true);
    assert!(request("ses_other").await.unwrap().contains("already allowed"));
    assert!(!service.withdraw("ses_other", &other).await.unwrap());
    assert!(changes.borrow().is_empty());
    let saved = Book::read(home.path());
    assert!(saved.get(key).decision.unwrap().allowed);
    assert_eq!(saved.get(key).waiters.len(), 1);
}

#[cfg(feature = "agent-runtime-fixture")]
#[tokio::test]
async fn only_a_live_card_needs_the_helper_and_only_a_change_reaches_the_stream() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let say = |at: &str, on: bool| {
        fs::write(
            home.path().join("test-mac.json"),
            json!({"at":at, "screenRecording":on, "accessibility":on}).to_string(),
        )
        .unwrap()
    };
    say("you", false);
    let service = register(&mut Registry::new(), home.path(), true, || "Studio".into());
    assert_eq!(service.round(&engine).await, None);
    for permission in ["screen", "accessibility"] {
        let args = json!({"permission":permission,"why":"Check the alert."});
        service.request("ses_first", args.as_object().unwrap()).await.unwrap();
    }
    let mut changes = service.waiting();
    assert_eq!(changes.borrow_and_update().len(), 2);
    assert_eq!(service.round(&engine).await, Some(Duration::from_secs(15)));
    assert!(!changes.has_changed().unwrap());
    say("nobody", false);
    assert_eq!(service.round(&engine).await, Some(Duration::from_secs(15)));
    assert!(changes.has_changed().unwrap());
    assert_eq!(changes.borrow_and_update().len(), 2);
    service.round(&engine).await;
    assert!(!changes.has_changed().unwrap());
    say("you", true);
    service.round(&engine).await;
    assert!(changes.borrow_and_update().is_empty());
    // The engine has no agent yet. Only delivery needs a retry, even at the screen.
    assert_eq!(service.round(&engine).await, Some(Duration::from_secs(15)));
    assert!(!changes.has_changed().unwrap());
    service.forget_session("ses_first").await;
    assert_eq!(service.round(&engine).await, None);
}

#[cfg(feature = "agent-runtime-fixture")]
#[tokio::test(start_paused = true)]
async fn only_a_recently_opened_pane_at_your_screen_needs_fast_checks() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let display = |at: &str, fail: bool| {
        fs::write(
            home.path().join("test-mac.json"),
            json!({"at":at,"screenRecording":false,"accessibility":false,"fail":fail}).to_string(),
        )
        .unwrap()
    };
    display("you", false);
    let service = register(&mut Registry::new(), home.path(), true, || "Studio".into());
    for (id, permission) in [("ses_first", "screen"), ("ses_other", "accessibility")] {
        let args = json!({"permission":permission,"why":"Check the alert."});
        service.request(id, args.as_object().unwrap()).await.unwrap();
    }
    let id = service
        .waiting()
        .borrow()
        .iter()
        .find(|a| a.session == "ses_first")
        .unwrap()
        .id
        .clone();
    let open = async || {
        service
            .reply(ExternalReply {
                kind: ExternalAskKind::Mac,
                session: "ses_first",
                id: &id,
                decision: ExternalDecision::Once,
                sign_in: None,
                item: None,
                folder: None,
                given: &json!({"answer":"once"}),
                request: &viewer(),
                cancel: &tokio_util::sync::CancellationToken::new(),
            })
            .await
    };
    let slow = Some(Duration::from_secs(15));
    let fast = Some(Duration::from_secs(1));
    assert_eq!(service.round(&engine).await, slow, "unopened");
    display("you", true);
    assert!(open().await.is_err());
    assert_eq!(service.round(&engine).await, slow, "failed to open");
    display("you", false);
    open().await.ok().unwrap();
    assert_eq!(service.round(&engine).await, fast);
    display("someone", false);
    assert_eq!(service.round(&engine).await, slow);
    display("you", false);
    tokio::time::advance(WAITED - Duration::from_secs(1)).await;
    assert_eq!(service.round(&engine).await, fast);
    tokio::time::advance(Duration::from_secs(1)).await;
    assert_eq!(service.round(&engine).await, slow, "ten minutes after opening");
    open().await.ok().unwrap();
    assert_eq!(service.round(&engine).await, fast, "Open Again");
    service.forget_session("ses_first").await;
    assert_eq!(service.round(&engine).await, slow, "the other card was never opened");
}
