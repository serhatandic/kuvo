//! A message nobody can say any more whether its agent has: it waits for the person, who sends it
//! again or takes it out, and nothing else waits with it.
use super::*;

async fn at_rest(case: &Case) {
    for _ in 0..2_000 {
        if !case.runs.rental_busy().await.unwrap() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the computer never came to rest");
}

fn waits_for_the_person(input: &Input, id: &str) -> bool {
    let listed = input.listed(id);
    listed["unconfirmed"] == true && listed["handedOver"] != true
}

// The power goes while an agent that can't say what it has is handed a message, or starts on one.
#[tokio::test]
async fn one_cut_short_as_kuvo_goes_waits_for_the_person_and_the_queue_goes_on() {
    for starts in [false, true] {
        let mut case = Case::new().await;
        let id = case.create("ses_power");
        let gate = Arc::new(Notify::new());
        case.with(|script| {
            (script.mode, script.steering, script.continuity) = (Mode::Works, Steering::Takes, true);
            if starts { script.words = Some(gate.clone()) } else { script.gate = Some(gate.clone()) }
        });
        let first = case.send(&id, "first", Delivery::Steer).await;
        until("the first turn", || case.runs().len() == 1).await;
        if !starts {
            turn_started(&mut case.events, &id).await;
        }
        case.send(&id, "queued", Delivery::Queue).await;
        let cut = if starts {
            first
        } else {
            let steered = case.send(&id, "steered", Delivery::Steer).await;
            until("the handoff", || case.with(|script| script.asked) == 1).await;
            steered
        };
        case.with(|script| (script.mode, script.gate, script.words) = (Mode::Replies, None, None));
        case.restart().await;

        until("the queued one goes", || case.runs().len() == 2).await;
        let told = &case.runs()[1];
        assert!(told.ends_with("queued") && !told.contains(if starts { "first" } else { "steered" }), "{starts}: {told}");
        line_until(&case, &id, "only the uncertain one is left", |line| line.len() == 1).await;
        let line = case.inbox(&id).await;
        assert!(line[0].id == cut && waits_for_the_person(&line[0], &id), "{starts}: {line:?}");
        at_rest(&case).await;

        // The next start looks at it again, and leaves it there.
        case.restart().await;
        at_rest(&case).await;
        assert_eq!((case.runs().len(), case.inbox(&id).await.len()), (2, 1));
        assert!(case.runs.advance_line_retry(id.clone(), cut, true, true).await.unwrap());
        until("it goes again", || case.runs().len() == 3).await;
        line_until(&case, &id, "nothing waits", |line| line.is_empty()).await;
        at_rest(&case).await;
    }
}

// Its agent answers that it can't tell, with no restart: the turn's end is all it waits for.
#[tokio::test]
async fn one_in_doubt_leaves_the_computer_at_rest_once_its_turn_is_over() {
    let mut case = Case::new().await;
    case.with(|script| (script.mode, script.steering) = (Mode::Works, Steering::InDoubt));
    let id = case.create("ses_in_doubt");
    case.send(&id, "first", Delivery::Steer).await;
    turn_started(&mut case.events, &id).await;
    let steered = case.send(&id, "steered", Delivery::Steer).await;
    line_until(&case, &id, "it's unconfirmed", |line| line.first().is_some_and(|input| waits_for_the_person(input, &id))).await;
    assert!(case.runs.rental_busy().await.unwrap(), "at rest during a turn");
    case.release(Outcome::Succeeded);
    case.settled(&id, 1).await;
    at_rest(&case).await;
    assert_eq!(case.runs.cancel_input(id.clone(), steered, true).await.unwrap(), Cancelled::Removed);
    assert_eq!(case.runs(), ["first"]);
}

// An agent that can only say it has a message (OpenCode) is asked for a while, as a write can come
// late, and once more after each turn.
#[tokio::test]
async fn one_its_agent_has_no_sign_of_is_asked_about_for_a_while_only() {
    let mut case = Case::new().await;
    let id = case.create("ses_no_sign");
    let mut left = Input::new("msg_left".into(), "maybe".into(), vec![], Delivery::Steer);
    left.steer_receipt = Some(serde_json::from_value(json!({
        "provider": "codex-cli", "unconfirmed": true,
        "receipt": {"thread": "native", "turn": "", "message": "msg_left"},
    })).unwrap());
    case.store.edit_line(&id, move |line| {
        line.inputs = vec![left, Input::new("msg_next".into(), "next".into(), vec![], Delivery::Queue)];
        line.inputs[1].held = true;
        ((), true)
    }).await.unwrap().unwrap();
    case.restart().await;
    // (The one behind it waits for that, and goes.)
    at_rest(&case).await;
    assert_eq!(case.runs(), ["next"]);
    assert!(waits_for_the_person(&case.inbox(&id).await[0], &id));

    case.with(|script| script.resolve = Some(true));
    case.send(&id, "more", Delivery::Steer).await;
    line_until(&case, &id, "its agent has it after all", |line| line.is_empty()).await;
    assert_eq!(case.runs(), ["next", "more"]);
    at_rest(&case).await;
}
