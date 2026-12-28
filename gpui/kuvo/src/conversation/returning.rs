//! Real GPUI window, bot, composer and list. Drive the three subscriptions by
//! hand after the window has been covered so each answer gets its own frame.
use super::*;
use crate::{
    area::Area,
    stand_in::{Replies, StandIn},
    workspace::Workspace,
};
use gpui::{TestAppContext, VisualTestContext, size};
use kuvo_box::{Conversation, background::Background};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.;
const SESSION: &str = "ses_releases";

fn open(
    cx: &mut TestAppContext,
) -> (
    &mut VisualTestContext,
    Entity<ConversationView>,
    Conversation,
    Entity<Workspace>,
    StandIn,
) {
    let here = StandIn::at(Replies::Never, NOW);
    here.share_setup_lists();
    here.move_bot("bot_release", "devbox");
    here.set_elsewhere_session("bot_release", SESSION);
    let owner = here.peer_box("key_devbox").unwrap();
    let mut chat = read_now(&BoxClient::new(owner.clone()), SESSION).unwrap();
    cx.update(|cx| {
        Theme::init(Appearance::Dark, cx);
        crate::bind_keys(cx);
    });
    let window = cx.add_window(move |window, cx| Workspace::new(BoxClient::new(here), false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    let view = workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.show_area(Area::Bots, window, cx);
        workspace.open_bot_chat("bot_release", SESSION, None, window, cx);
        workspace.bot_chat().unwrap().1.clone()
    });
    let history = (0..20)
        .rev()
        .map(|i| {
            serde_json::from_value(json!({"type":"user",
        "id":format!("q{i}"), "time":{"created":NOW-60000. + i as f64}, "text":format!("Question {i}")}))
            .unwrap()
        })
        .collect();
    chat.catch_up(history, None, &[], Some(true));
    view.update(cx, |v, cx| {
        v.take(ConversationUpdate::Conversation(chat.clone()), cx);
        v.bars.update(cx, |b, cx| b.take_background(Background::default(), cx));
    });
    cx.run_until_parked();
    (cx, view, chat, workspace, owner)
}

fn queue(ids: &[&str]) -> Queue {
    let items = ids
        .iter()
        .map(|id| {
            json!({"id":id, "words":id, "files":[], "on":"engine",
        "delivery":"queue", "held":false, "shownIn":"composer"})
        })
        .collect::<Vec<_>>();
    serde_json::from_value(json!({"paused":false, "bar":{"idle":{}, "running":{}}, "complete":true, "items":items}))
        .unwrap()
}

fn resume(view: &Entity<ConversationView>, cx: &mut VisualTestContext) {
    // Advance GPUI's virtual clock through the real hidden-window pause.
    view.update(cx, |v, _| v.live = true);
    cx.simulate_visibility_change(gpui::WindowVisibility::Hidden);
    view.update(cx, |v, cx| v.set_visible(false, cx));
    cx.run_until_parked();
    cx.executor().advance_clock(HIDE_AFTER + Duration::from_secs(60));
    cx.run_until_parked();
    view.update(cx, |v, cx| {
        assert!(v.paused);
        v.set_visible(true, cx);
        // Replace the network readers before the executor runs their tasks.
        v.stop_details();
        v.bars.update(cx, |bars, _| bars.pause_background());
        v.live = false;
    });
    cx.simulate_visibility_change(gpui::WindowVisibility::Visible);
}

#[gpui::test]
fn coming_back_changes_the_picture_once_in_every_order(cx: &mut TestAppContext) {
    let (cx, view, mut chat, workspace, _) = open(cx);
    let surrounding = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |workspace, cx| {
            let sidebar = workspace.area_view(Area::Bots).unwrap().read(cx);
            let row = sidebar
                .bots()
                .ready()
                .unwrap()
                .elsewhere
                .iter()
                .find(|bot| bot.id == "bot_release")
                .unwrap();
            (workspace.title(cx), row.clone(), sidebar.bot_seen(&row.id))
        })
    };
    let live = surrounding(cx);
    for (round, order) in [[0, 1, 2], [0, 2, 1], [1, 0, 2], [1, 2, 0], [2, 0, 1], [2, 1, 0]]
        .into_iter()
        .enumerate()
    {
        let id = format!("next{round}");
        let answer = format!("answer{round}");
        view.update(cx, |v, cx| v.take_queue(queue(&[&id, "waiting"]), cx));
        cx.run_until_parked();
        if round == 1 {
            view.update(cx, |v, cx| {
                v.list.scroll_by(px(-340.));
                cx.notify();
            });
            cx.run_until_parked();
        }
        let anchor = (round > 0).then(|| {
            [
                "entry-q10",
                "entry-q11",
                "entry-q12",
                "entry-q9",
                "entry-q8",
                "entry-q13",
            ]
            .into_iter()
            .find_map(|id| cx.debug_bounds(id).map(|b| (id, b.top())))
            .unwrap()
        });
        resume(&view, cx);
        chat.page_read = Some(Reading::start());
        let partial = serde_json::from_value(json!({"complete":false,"paused":false,
            "bar":{"idle":{}, "running":{}}, "items":null}))
        .unwrap();
        view.update(cx, |v, cx| v.take_queue(partial, cx));
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |v, cx| v.queue_shown(cx).len()), 2);
        chat.messages
            .push(serde_json::from_value(json!({"type":"user","id":id,"time":{"created":NOW},"text":id})).unwrap());
        chat.messages.push(
            serde_json::from_value(json!({"type":"assistant","id":answer,"time":{"created":NOW+1.},
            "content":[{"type":"text","text":"Here is the result."}]}))
            .unwrap(),
        );
        let at_work = round % 2 == 0;
        let mut last = (false, false, false);
        let mut changes = 0;
        for event in order {
            view.update(cx, |v, cx| match event {
                0 => v.take_queue(queue(&["waiting"]), cx),
                1 => v.take(ConversationUpdate::Conversation(chat.clone()), cx),
                _ => v.bars.update(cx, |b, cx| {
                    b.take_background(serde_json::from_value(json!({"atWork":at_work})).unwrap(), cx)
                }),
            });
            // Force a paint before any next-frame layout work can correct it.
            let watched = anchor.map_or("entry-q19", |(id, _)| id);
            cx.update(|window, cx| {
                window.refresh();
                window.draw(cx).clear(cx);
            });
            let first = cx.debug_bounds(watched).unwrap().top();
            cx.run_until_parked();
            assert_eq!(
                cx.debug_bounds(watched).unwrap().top(),
                first,
                "a second frame moved the chat"
            );
            assert_eq!(surrounding(cx), live, "the title, bot line and mark stayed current");
            let shown = view.read_with(cx, |v, cx| {
                assert_eq!(v.list.is_following(), anchor.is_none());
                let remaining = v.queue_shown(cx);
                let delivered = v.entries.iter().filter(|row| row.key() == id).count();
                assert_eq!(remaining.iter().filter(|row| row.id == id).count() + delivered, 1);
                assert_eq!(remaining.iter().filter(|row| row.id == "waiting").count(), 1);
                (
                    remaining.len() == 1,
                    v.entries.iter().any(|row| row.key() == answer),
                    v.bars.read(cx).background().at_work == at_work,
                )
            });
            if let Some((id, top)) = anchor {
                assert_eq!(cx.debug_bounds(id).unwrap().top(), top);
            }
            changes += usize::from(last != shown);
            last = shown;
        }
        assert_eq!(last, (true, true, true), "{order:?}");
        assert_eq!(changes, 1, "{order:?}");
    }
}

#[gpui::test]
fn another_computers_message_stays_until_a_later_read_confirms_removal(cx: &mut TestAppContext) {
    let (cx, view, mut chat, _, _) = open(cx);
    view.update(cx, |v, cx| v.take_queue(queue(&["other"]), cx));
    cx.run_until_parked();
    let mut in_flight = chat.clone();
    in_flight.page_read = Some(Reading::start());
    view.update(cx, |v, cx| v.take_queue(queue(&[]), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-other").is_some());
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(in_flight), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-other").is_some());
    let mut cached = chat.clone();
    cached.cached = true;
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(cached), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-other").is_some());
    chat.page_read = None;
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat.clone()), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-other").is_some());
    chat.page_read = Some(Reading::start());
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-other").is_none());
    assert!(cx.debug_bounds("entry-other").is_none());
}

#[gpui::test]
fn a_failed_read_releases_the_other_answers_and_keeps_typing(cx: &mut TestAppContext) {
    let (cx, view, _, _, _) = open(cx);
    view.update(cx, |v, cx| v.take_queue(queue(&["one"]), cx));
    cx.run_until_parked();
    resume(&view, cx);
    view.update(cx, |v, cx| v.take_queue(queue(&["one", "two"]), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-one").is_some());
    assert!(cx.debug_bounds("queued-two").is_none());
    let field = view.read_with(cx, |v, cx| v.composer.read(cx).field().clone());
    cx.update(|window, cx| window.focus(&field.focus_handle(cx), cx));
    cx.simulate_input("Still typing");
    cx.run_until_parked();
    assert_eq!(field.read_with(cx, |field, _| field.text().to_owned()), "Still typing");
    view.update(cx, |v, cx| {
        v.take(
            ConversationUpdate::Failed(kuvo_box::Error::Unreachable("offline".into())),
            cx,
        )
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-two").is_some());
    view.update(cx, |v, cx| v.take_queue(queue(&["one", "two", "three"]), cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-three").is_some());
}

#[gpui::test]
fn an_edit_or_steer_survives_an_outbox_read_and_an_unconfirmed_removal(cx: &mut TestAppContext) {
    let (cx, view, _, _, _) = open(cx);
    let mut edited = queue(&["other"]);
    let item = &mut edited.items.as_mut().unwrap()[0];
    item.revision = 1;
    item.words = "Revised".into();
    view.update(cx, |v, cx| v.take_queue(edited.clone(), cx));
    cx.run_until_parked();
    let partial = serde_json::from_value(json!({"complete":false,"paused":false,"items":[],
        "bar":{"idle":{}, "running":{}}}))
    .unwrap();
    view.update(cx, |v, cx| v.take_queue(partial, cx));
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |v, cx| v.queue_shown(cx)),
        edited.items.clone().unwrap()
    );
    let item = &mut edited.items.as_mut().unwrap()[0];
    item.delivery = ItemDelivery::Steer;
    item.shown_in = Some("conversation".into());
    view.update(cx, |v, cx| v.take_queue(edited, cx));
    cx.run_until_parked();
    for read in [Queue::default(), queue(&[])] {
        view.update(cx, |v, cx| v.take_queue(read, cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("queued-other").is_none());
        assert_eq!(
            view.read_with(cx, |v, _| v.entries.iter().filter(|row| row.key() == "other").count()),
            1
        );
    }
}

#[gpui::test]
fn the_open_activity_card_keeps_its_context_until_the_chat_is_ready(cx: &mut TestAppContext) {
    let (cx, view, mut chat, workspace, owner) = open(cx);
    owner.set_context(SESSION, json!({"used":12000,"window":1000000}));
    workspace.update(cx, |w, cx| {
        if w.activity().is_none() {
            w.toggle_activity(cx);
        }
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("activity-column").is_some());
    let before = "activity-context-percent-plain-12k of 1M";
    let after = "activity-context-percent-plain-196k of 1M";
    assert!(cx.debug_bounds(before).is_some());
    owner.set_context(SESSION, json!({"used":196000,"window":1000000}));
    let path = chat.place.session_route(SESSION, "");
    let start = owner.seen_at("GET", &path).len();
    chat.running = false;
    resume(&view, cx);
    chat.page_read = Some(Reading::start());
    cx.run_until_parked();
    let on_return = cx.debug_bounds(before).is_some();
    view.update(cx, |v, cx| v.take_queue(queue(&[]), cx));
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat), cx));
    cx.run_until_parked();
    let without_activity = cx.debug_bounds(before).is_some();
    view.update(cx, |v, cx| {
        v.bars.update(cx, |b, cx| b.take_background(Background::default(), cx))
    });
    cx.run_until_parked();
    let reads = owner.seen_at("GET", &path).len() - start;
    // Measure just the answer bodies on the stand-in, without relay framing.
    use kuvo_box::transport::{Request, Transport};
    let size = owner.send(&Request::get(path)).unwrap().body.len();
    eprintln!("Activity context on return: {reads} answers, {} B", reads * size);
    assert!(
        on_return && without_activity,
        "the card changed ahead of the conversation"
    );
    assert!(cx.debug_bounds(after).is_some());
    assert_eq!(reads, 1, "the returning chat already asked for context");
}

#[gpui::test]
fn a_gathered_turn_replaces_every_waiting_id_in_either_order(cx: &mut TestAppContext) {
    let (cx, view, mut chat, _, _) = open(cx);
    chat.page_read = Some(Reading::start());
    for queue_first in [false, true] {
        let first = format!("primary-{queue_first}");
        let alias = format!("edited-{queue_first}");
        let steer = format!("steer-{queue_first}");
        let mut waiting = queue(&[&first, &alias, &steer]);
        let items = waiting.items.as_mut().unwrap();
        items[1].revision = 1;
        items[1].words = "Edited".into();
        items[2].delivery = ItemDelivery::Steer;
        items[2].shown_in = Some("conversation".into());
        view.update(cx, |v, cx| v.take_queue(waiting.clone(), cx));
        cx.run_until_parked();
        if queue_first {
            view.update(cx, |v, cx| v.take_queue(queue(&[]), cx));
            cx.run_until_parked();
        }
        chat.messages.push(
            serde_json::from_value(json!({"type":"user","id":first,
            "time":{"created":NOW},"text":"Gathered",
            "metadata":{"kuvo":{"routineAliases":[alias,steer]}}}))
            .unwrap(),
        );
        view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat.clone()), cx));
        for late in [None, Some(waiting), Some(queue(&[]))] {
            if let Some(rows) = late {
                view.update(cx, |v, cx| v.take_queue(rows, cx));
            }
            cx.run_until_parked();
            view.read_with(cx, |v, cx| {
                assert!(v.queue_shown(cx).is_empty(), "part of the turn still waits");
                assert_eq!(v.entries.iter().filter(|e| e.key() == first).count(), 1);
                assert!(!v.entries.iter().any(|e| e.key() == alias || e.key() == steer));
            });
        }
    }
}

#[gpui::test]
fn a_silent_feed_cannot_hold_the_queue_or_running_words(cx: &mut TestAppContext) {
    let (cx, view, mut chat, _, _) = open(cx);
    for silent in ["activity", "page", "queue"] {
        let old = Reading::start();
        resume(&view, cx);
        chat.page_read = Some(if silent == "page" { old } else { Reading::start() });
        chat.running = true;
        chat.messages.push(
            serde_json::from_value(json!({"type":"assistant","id":silent,
            "time":{"created":NOW},"content":[{"type":"text","text":"Still writing."}]}))
            .unwrap(),
        );
        view.update(cx, |v, cx| {
            v.take(ConversationUpdate::Conversation(chat.clone()), cx);
            chat.apply(&json!({"type":"session.text.delta","data":{"sessionID":SESSION,
                "assistantMessageID":silent,"ordinal":0,"delta":" Next words."}}));
            v.take(ConversationUpdate::Conversation(chat.clone()), cx);
            if silent != "queue" {
                v.take_queue(queue(&[&format!("waiting-{silent}")]), cx);
            }
            if silent != "activity" {
                v.bars.update(cx, |b, cx| b.take_background(Background::default(), cx));
            }
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(150));
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert!(v.entries.iter().any(|e| e.key() == silent), "answer held by {silent}");
            let answer = v.entries.iter().find(|e| e.key() == silent).unwrap();
            assert!(answer.reference_text().iter().any(|text| text.ends_with("Next words.")));
            if silent != "queue" {
                assert!(
                    v.queue_shown(cx)
                        .iter()
                        .any(|row| row.id == format!("waiting-{silent}"))
                );
            }
        });
        view.update(cx, |v, cx| v.take_queue(queue(&["late"]), cx));
        cx.run_until_parked();
        assert!(cx.debug_bounds("queued-late").is_some());
    }
}

#[gpui::test]
fn a_late_activity_feed_cannot_delay_a_ready_chat_past_its_next_frame(cx: &mut TestAppContext) {
    let (cx, view, mut chat, _, _) = open(cx);
    resume(&view, cx);
    chat.page_read = Some(Reading::start());
    view.update(cx, |v, cx| {
        v.take_queue(queue(&["current"]), cx);
        v.take(ConversationUpdate::Conversation(chat), cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.simulate_next_frame(cx));
    cx.run_until_parked();
    assert!(cx.debug_bounds("queued-current").is_some());
    view.update(cx, |v, cx| {
        v.bars.update(cx, |b, cx| {
            b.take_background(serde_json::from_value(json!({"atWork":true})).unwrap(), cx)
        });
    });
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, cx| v.bars.read(cx).background().at_work));
}

#[gpui::test]
fn a_steer_delivered_into_an_existing_turn_has_no_second_bubble(cx: &mut TestAppContext) {
    let (cx, view, mut chat, _, _) = open(cx);
    chat.page_read = Some(Reading::start());
    let mut waiting = queue(&["steered"]);
    let item = &mut waiting.items.as_mut().unwrap()[0];
    item.delivery = ItemDelivery::Steer;
    item.shown_in = Some("conversation".into());
    view.update(cx, |v, cx| v.take_queue(waiting.clone(), cx));
    cx.run_until_parked();
    assert!(view.read_with(cx, |v, _| v.entries.iter().any(|e| e.key() == "steered")));
    chat.apply(&json!({"type":"session.inbox.delivered","data":{"sessionID":SESSION,
        "inboxID":"steered","message":{"type":"user","id":"q19","time":{"created":NOW},"text":"Question 19"}}}));
    for rows in [queue(&[]), waiting] {
        view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat.clone()), cx));
        cx.run_until_parked();
        view.read_with(cx, |v, _| {
            assert_eq!(v.entries.iter().filter(|e| e.key() == "q19").count(), 1);
            assert!(
                !v.entries.iter().any(|e| e.key() == "steered"),
                "a folded steer still has its own bubble"
            );
        });
        view.update(cx, |v, cx| v.take_queue(rows, cx));
        cx.run_until_parked();
        assert!(view.read_with(cx, |v, _| v.queued().is_empty()));
        let mut rows = chat.messages.clone();
        rows.reverse();
        chat.catch_up(rows, None, &[], Some(true));
        chat.page_read = Some(Reading::start());
    }
}
