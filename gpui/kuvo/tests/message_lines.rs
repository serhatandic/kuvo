//! Every message to or from another session, bot or group chat, in a conversation, as one faint
//! line naming the direction and the party, its time and › (opening that party), collapsed to its
//! line and a muted preview until it's clicked open. A question of a session still waiting on it
//! stays open until it's answered. Words to you stay a plain reply. Against the stand-in box.

use gpui::{Bounds, Entity, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::BoxClient;
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

const NOW: f64 = 1_794_650_000_000.0;

fn idle(id: &str, at: f64) -> Value {
    json!({ "type": "idle", "id": id, "time": { "created": at }, "outcome": "succeeded" })
}

fn news(id: &str, at: f64, session: &str, title: &str, status: &str, said: &str) -> Value {
    json!({ "type": "user", "id": id, "time": { "created": at }, "text": format!("[Session {status}] \"{title}\" (address {session}):\n{said}"),
        "metadata": { "kuvo": { "note": { "from": "Its sessions", "line": "x" }, "news": [{ "session": session, "title": title, "status": status, "said": said }] } } })
}

/// A bot's conversation with every kind of message line, beside your message and its replies.
fn stage() -> StandIn {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Mira"));
    let t = |minutes: f64| NOW - minutes * 60_000.0;
    let add = |row: Value| stand_in.add_message("ses_dark", row);
    add(json!({ "type": "user", "id": "you", "time": { "created": t(40.0) }, "text": "How's the plan going?" }));
    add(json!({ "type": "assistant", "id": "a_reply", "time": { "created": t(39.5), "completed": t(39.0) }, "agent": "build", "finish": "stop", "content": [
        { "type": "text", "text": "I took it to the Launch crew chat." }] }));
    add(idle("i0", t(39.0)));
    // A group's new lines, and the answer posted there.
    let said = "User: Can we ship on Friday?\n\nRelease Captain: Friday works for me.";
    add(json!({ "type": "user", "id": "u_group", "time": { "created": t(31.0) }, "text": format!("[Group chat \"Launch crew\"]\n\n{said}"),
        "metadata": { "kuvo": { "news": [{ "title": "Launch crew", "said": said, "group": "grp_launch" }] } } }));
    add(json!({ "type": "assistant", "id": "a_post", "time": { "created": t(30.5), "completed": t(30.0) }, "agent": "build", "finish": "stop",
        "metadata": { "kuvo": { "posted": { "group": "grp_launch", "title": "Launch crew" } } },
        "content": [{ "type": "text", "text": "Friday works.\n\nWhat I need from you: the go for the release notes." }] }));
    add(idle("i1", t(30.0)));
    // A message from another session.
    add(json!({ "type": "user", "id": "u_mail", "time": { "created": t(24.0) }, "text": "[From &Check the other forms] Same bug.",
        "metadata": { "kuvo": { "parts": { "words": "The profile form has the same bug.\n\nI left it alone.", "mail": { "name": "Check the other forms", "session": "ses_sub" } } } } }));
    // Its message to a session, waiting for the answer; a session it started with a task; its reply.
    add(json!({ "type": "assistant", "id": "a_out", "time": { "created": t(23.5), "completed": t(22.0) }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": "c_send", "name": "kuvo-browser_send_message", "title": "Sent a message",
            "sendResult": { "outcome": "sent", "target": "Release helper", "words": "Sent." },
            "sendReply": { "from": "Release helper", "text": "Both builds are green." },
            "state": { "status": "completed",
            "input": { "to": "&Release helper (ses_rel)", "wait": true, "text": "Is beta.55 green?" },
            "content": [{ "type": "text", "text": "Release helper answered:\n\nBoth builds are green." }] } },
        { "type": "tool", "id": "c_start", "name": "kuvo-browser_start_session", "title": "Started a session",
            "startedSession": { "session": "ses_signup", "title": "Profile form fix", "computer": { "id": "here", "name": "Studio" } },
            "state": { "status": "completed", "input": { "task": "Fix the profile form the same way." },
            "content": [{ "type": "text", "text": "Started a session. It's on it now." }] } },
        { "type": "text", "text": "Both forms are covered now." }
    ] }));
    add(idle("i2", t(22.0)));
    // A session's news, a question still waiting, and a wake-up.
    add(news("u_done", t(12.0), "ses_signup", "Profile form fix", "finished", "The profile form keeps what was typed."));
    add(news("u_ask", t(8.0), "ses_cms", "CMS move", "asks", "Run the migration on staging now, or wait?"));
    // Its answer to another session's question: the session as its box names it on the step.
    add(json!({ "type": "assistant", "id": "a_answer", "time": { "created": t(7.0), "completed": t(6.5) }, "agent": "build", "finish": "stop", "content": [
        { "type": "tool", "id": "c_answer", "name": "kuvo-browser_answer_ask", "title": "Answered a session",
            "answeredSession": { "session": "ses_copy", "title": "Pricing copy", "computer": { "id": "here", "name": "Studio" } },
            "state": { "status": "completed", "input": { "session": "Pricing copy", "ask": "ask_1", "answer": "Keep the yearly price first.", "reason": "As the brief says." },
            "content": [{ "type": "text", "text": "Answered." }] } }
    ] }));
    add(json!({ "type": "user", "id": "u_wake", "time": { "created": t(5.0) }, "text": "[Wake-up] Check the chat.",
        "metadata": { "kuvo": { "wake": { "summary": "Check the chat", "note": "Check the chat: if the go came, start step 1." } } } }));
    add(json!({ "type": "assistant", "id": "a_last", "time": { "created": t(4.5), "completed": t(4.0) }, "agent": "build", "finish": "stop", "content": [
        { "type": "text", "text": "No go yet. I'll look again after lunch." }] }));
    add(idle("i3", t(4.0)));
    stand_in
}

/// What its Activity says of its sessions: `asking`, those that wait on it, each with the message
/// that tells of its question where its box names it.
fn activity(stand_in: &StandIn, asking: &[(&str, Option<&str>)]) {
    let sessions: Vec<Value> = asking
        .iter()
        .map(|(session, message)| {
            let mut row = json!({ "session": session, "title": "CMS move", "state": "asking" });
            if let Some(message) = message {
                row["asking"] = json!({ "messageID": message });
            }
            row
        })
        .collect();
    stand_in.set_background("ses_dark", json!({ "activity": { "working": 0, "asking": sessions.len(), "sessions": sessions } }), &[]);
}

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1080.), px(2000.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

/// Its Activity read again, as its follow would hand it.
fn hear_activity(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let bars = workspace.read_with(cx, |workspace, cx| workspace.conversation().unwrap().read(cx).bars().clone());
    bars.update(cx, |bars, cx| bars.read_at_once(cx));
    cx.run_until_parked();
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't shown"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Whether message line `letter` is collapsed: its line and a preview, none of its text whole.
fn collapsed(cx: &mut VisualTestContext, letter: &str) -> bool {
    assert!(bounds(cx, &format!("letter-{letter}-line")).is_some(), "{letter} has no line");
    bounds(cx, &format!("letter-{letter}-preview")).is_some() && bounds(cx, &format!("letter-{letter}-said")).is_none()
}

fn opened(cx: &mut VisualTestContext, letter: &str) -> bool {
    bounds(cx, &format!("letter-{letter}-said")).is_some() && bounds(cx, &format!("letter-{letter}-preview")).is_none()
}

const EVERY: [&str; 10] = [
    "u_group-0",   // a group's lines
    "a_post-0",    // the answer posted to it
    "u_mail-0",    // from a session
    "a_out-0",     // to a session
    "a_out-1",     // its waited answer
    "a_out#1-0",   // a session started with a task
    "u_done-0",    // a session's news
    "u_ask-0",     // a session's question
    "a_answer-0",  // its answer to another session's question
    "u_wake-0",    // a wake-up
];

#[gpui::test]
fn every_kind_is_one_line_collapsed_with_a_preview_and_replies_stay_plain(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, stage());
    for letter in EVERY {
        assert!(collapsed(cx, letter), "{letter} isn't collapsed to its line and a preview");
        let line = bounds(cx, &format!("letter-{letter}-line")).unwrap();
        let preview = bounds(cx, &format!("letter-{letter}-preview")).unwrap();
        assert!(line.size.height < px(64.), "{letter}: one line and one preview line, {line:?}");
        assert!(preview.size.height < px(32.), "{letter}: the preview is one line, {preview:?}");
    }
    // One line each, in order: the waited answer under what was sent, the start after them.
    let top = |cx: &mut VisualTestContext, letter: &str| bounds(cx, &format!("letter-{letter}")).unwrap().top();
    for pair in EVERY.windows(2) {
        assert!(top(cx, pair[0]) < top(cx, pair[1]), "{} comes before {}", pair[0], pair[1]);
    }
    // Words to you: plain replies, no line; and no "Posted to" mark under the posted answer.
    for reply in ["a_reply", "a_out#2", "a_last"] {
        assert!(bounds(cx, &format!("entry-{reply}")).is_some(), "the reply {reply} shows");
        assert!(bounds(cx, &format!("letter-{reply}-0")).is_none(), "the reply {reply} is no message line");
    }
    assert!(bounds(cx, "posted-a_post").is_none());
    // The answer posted to the group is no reply to you: no time, Copy or Quote of a reply's.
    assert!(bounds(cx, "message-actions-a_post").is_none());
}

/// An answer posted to a group whose step failed still says how it failed, under its line.
#[gpui::test]
fn a_posted_answer_that_failed_still_says_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Mira"));
    stand_in.add_message("ses_dark", json!({ "type": "assistant", "id": "a_post", "time": { "created": NOW - 60_000.0, "completed": NOW - 59_000.0 }, "agent": "build",
        "metadata": { "kuvo": { "posted": { "group": "grp_launch", "title": "Launch crew" } } },
        "error": { "name": "APIError", "data": { "message": "The provider stopped answering." } },
        "content": [{ "type": "text", "text": "Friday works." }] }));
    stand_in.add_message("ses_dark", json!({ "type": "idle", "id": "i1", "time": { "created": NOW - 58_000.0 }, "outcome": "failed" }));
    let (_, cx) = open(cx, stand_in);
    assert!(collapsed(cx, "a_post-0"));
    let line = bounds(cx, "letter-a_post-0").unwrap();
    let failed = bounds(cx, "stopped-a_post").expect("how it failed");
    assert!(line.bottom() <= failed.top());
}

#[gpui::test]
fn a_click_opens_a_message_whole_and_another_collapses_it_again(cx: &mut TestAppContext) {
    let (_, cx) = open(cx, stage());
    let folded = bounds(cx, "letter-u_mail-0").unwrap();
    click(cx, "letter-u_mail-0-line");
    assert!(opened(cx, "u_mail-0"));
    assert!(bounds(cx, "letter-u_mail-0").unwrap().size.height > folded.size.height + px(10.), "its whole text, both paragraphs");
    // Only that one: the rest stay as they were.
    for letter in EVERY.iter().filter(|letter| **letter != "u_mail-0") {
        assert!(collapsed(cx, letter), "{letter} opened with it");
    }
    // A click on the preview opens too; and on the line again, collapses.
    click(cx, "letter-a_post-0-preview");
    assert!(opened(cx, "a_post-0") && opened(cx, "u_mail-0"));
    click(cx, "letter-u_mail-0-line");
    assert!(collapsed(cx, "u_mail-0") && opened(cx, "a_post-0"));
}

#[gpui::test]
fn a_question_still_waiting_stays_open_and_collapses_once_answered(cx: &mut TestAppContext) {
    let stand_in = stage();
    activity(&stand_in, &[("ses_cms", Some("u_ask"))]);
    let (workspace, cx) = open(cx, stand_in.clone());
    hear_activity(&workspace, cx);
    assert!(opened(cx, "u_ask-0"), "the session still waits on it");
    assert!(collapsed(cx, "u_done-0") && collapsed(cx, "u_mail-0"));
    // Collapsed by hand, it stays so as its Activity is heard again; and opens by a click.
    click(cx, "letter-u_ask-0-line");
    assert!(collapsed(cx, "u_ask-0"));
    hear_activity(&workspace, cx);
    assert!(collapsed(cx, "u_ask-0"), "still waiting, but you collapsed it");
    click(cx, "letter-u_ask-0-line");
    assert!(opened(cx, "u_ask-0"));
    // Answered: its box no longer says it asks.
    activity(&stand_in, &[]);
    hear_activity(&workspace, cx);
    assert!(collapsed(cx, "u_ask-0"), "answered, it collapses like the rest");
    // It opens again only by a click, as any other.
    click(cx, "letter-u_ask-0-line");
    assert!(opened(cx, "u_ask-0"));
}

/// The question its box names is the one kept open: never an earlier one of the same session, and
/// none it hasn't named yet.
#[gpui::test]
fn the_question_its_box_names_stays_open_and_a_second_opens_in_its_place(cx: &mut TestAppContext) {
    let stand_in = stage();
    // The session asked before, and that one was answered; its new question isn't here yet.
    stand_in.add_message("ses_dark", news("u_ask_new", NOW - 3.0 * 60_000.0, "ses_cms", "CMS move", "asks", "Staging is migrated. Production now?"));
    activity(&stand_in, &[("ses_cms", Some("u_ask"))]);
    let (workspace, cx) = open(cx, stand_in.clone());
    hear_activity(&workspace, cx);
    assert!(opened(cx, "u_ask-0"), "the one its box names");
    assert!(collapsed(cx, "u_ask_new-0"), "not the latest of that session: its box didn't name it");
    // Answered, and asking again before its box names the new one: nothing is guessed open.
    activity(&stand_in, &[("ses_cms", None)]);
    hear_activity(&workspace, cx);
    assert!(collapsed(cx, "u_ask-0"), "answered: it collapses");
    assert!(collapsed(cx, "u_ask_new-0"), "not named yet: no guess");
    // Its box names the second question: it opens, the first stays collapsed.
    activity(&stand_in, &[("ses_cms", Some("u_ask_new"))]);
    hear_activity(&workspace, cx);
    assert!(opened(cx, "u_ask_new-0"));
    assert!(collapsed(cx, "u_ask-0"));
    // Named while its message is still on the way: it opens once the message is here.
    activity(&stand_in, &[("ses_cms", Some("u_ask_late"))]);
    hear_activity(&workspace, cx);
    assert!(collapsed(cx, "u_ask_new-0"));
    stand_in.add_message("ses_dark", news("u_ask_late", NOW - 60_000.0, "ses_cms", "CMS move", "asks", "Production is migrated. Close the ticket?"));
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_dark", window, cx));
    cx.run_until_parked();
    hear_activity(&workspace, cx);
    assert!(opened(cx, "u_ask_late-0"), "named, and here now");
}

/// An answer to another session's question is a "To <its title>" line with the answer, and its ›
/// opens the session its box named on the step.
#[gpui::test]
fn an_answered_question_is_a_to_line_whose_arrow_opens_that_session(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, stage());
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    assert!(collapsed(cx, "a_answer-0"));
    click(cx, "letter-a_answer-0-line");
    assert!(opened(cx, "a_answer-0"));
    let ix = view.read_with(cx, |view, _| view.entries().iter().position(|entry| entry.key() == "a_answer").unwrap());
    assert_eq!(view.read_with(cx, |view, _| view.message_text(ix)), "Keep the yearly price first.");
    click(cx, "open-a_answer-0");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_copy"));
}

#[gpui::test]
fn the_arrow_opens_the_other_party_session_group_or_started_session(cx: &mut TestAppContext) {
    // From a session: its conversation.
    let (workspace, cx) = open(cx, stage());
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    click(cx, "open-u_mail-0");
    let text = view.read_with(cx, |view, _| view.message_text(view.entries().iter().position(|entry| entry.key() == "u_mail").unwrap()));
    assert!(text.is_empty(), "the › opened the session, not the text: {text:?}");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_sub"));
    // A session started with a task: the session its box named on the step.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_dark", window, cx));
    cx.run_until_parked();
    click(cx, "open-a_out#1-0");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).as_deref(), Some("ses_signup"));
    // A group's lines, and the answer posted there: the chat, by the id its box named.
    for letter in ["u_group-0", "a_post-0"] {
        workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_dark", window, cx));
        cx.run_until_parked();
        click(cx, &format!("open-{letter}"));
        let (area, picked) = workspace.read_with(cx, |workspace, cx| {
            (workspace.area(), workspace.area_view(Area::Bots).and_then(|view| view.read(cx).selected().map(str::to_owned)))
        });
        assert_eq!((area, picked.as_deref()), (Area::Bots, Some("group:grp_launch")), "{letter}");
        let rail = bounds(cx, "rail-sessions").expect("the rail");
        cx.simulate_click(rail.center(), Modifiers::default());
        cx.run_until_parked();
    }
    // A wake-up has nothing to open.
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_dark", window, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "open-u_wake-0").is_none());
}

/// Your bubble holds only what its box says is yours: anything else is a line from whoever sent it,
/// a kind this app doesn't know too, on its way, read, and once the conversation is opened again.
#[gpui::test]
fn only_what_you_wrote_is_drawn_as_yours(cx: &mut TestAppContext) {
    let launch = json!({ "host": "keyA", "id": "group_chat_launch" });
    // Each by who its queue says it's from, and what its box keeps with it.
    let kinds = [
        ("u_mine", None, json!({ "person": true })),
        ("u_answer", None, json!({ "person": true, "note": "askAnswer", "yourAnswer": { "title": "Which cache?", "words": "Redis" } })),
        ("u_wake", Some("Wake-up"), json!({ "person": false, "wake": { "summary": "Look at the build", "note": "Look at the build." } })),
        ("u_report", Some("Its sessions"), json!({ "person": false, "news": [{ "session": "ses_cms", "title": "CMS move", "status": "finished", "said": "Moved." }] })),
        ("u_ask", Some("Its sessions"), json!({ "person": false, "news": [{ "session": "ses_cms", "title": "CMS move", "status": "asks", "said": "Now?" }] })),
        ("u_mail", Some("Mira"), json!({ "person": false, "parts": { "words": "Hello", "mail": { "name": "Mira", "session": "ses_mira" } } })),
        ("u_turn", Some("Kuvo"), json!({ "person": false, "groupChatGrant": { "prompt": "msg_cpu" } })),
        ("u_result", Some("Group Chat"), json!({ "person": false, "informationOnly": true, "note": { "from": "Group Chat", "line": "Launch" }, "groupResult": { "groupChat": launch, "result": "r" } })),
        ("u_later", Some("Kuvo"), json!({ "person": false, "hologram": { "words": "Hello" } })),
    ];
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_facts("ses_dark", |facts| facts["title"] = json!("Mira"));
    let (workspace, cx) = open(cx, stand_in.clone());
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    let drawn = |cx: &mut VisualTestContext, when: &str| {
        for (id, from, _) in &kinds {
            assert!(bounds(cx, &format!("entry-{id}")).is_some(), "{id} isn't shown, {when}");
            assert_eq!(bounds(cx, &format!("letter-{id}-0-line")).is_some(), from.is_some(), "{id}, {when}");
        }
    };

    let items: Vec<_> = kinds.iter().map(|(id, from, _)| json!({ "id": id, "words": "Hello", "from": from, "delivery": "steer", "on": "engine", "shownIn": "conversation", "held": false })).collect();
    let queue = serde_json::from_value(json!({ "paused": false, "bar": { "idle": {}, "running": {} }, "items": items })).unwrap();
    view.update(cx, |view, cx| view.take_queue(queue, cx));
    cx.run_until_parked();
    drawn(cx, "on its way");

    for (n, (id, _, kuvo)) in kinds.iter().enumerate() {
        stand_in.add_message("ses_dark", json!({ "type": "user", "id": id, "time": { "created": NOW - 9_000.0 + n as f64 }, "text": "Hello", "metadata": { "kuvo": kuvo } }));
    }
    let conversation = kuvo::conversation::read_now(&BoxClient::new(stand_in.clone()), "ses_dark").expect("the conversation");
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    drawn(cx, "read");

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_read_at_once("ses_cms", window, cx);
        workspace.open_read_at_once("ses_dark", window, cx);
    });
    cx.run_until_parked();
    drawn(cx, "opened again");

    // A group chat's turn: from the group chat while it's on its way, then the group chat's line.
    let queue = serde_json::from_value(json!({ "paused": false, "bar": { "idle": {}, "running": {} }, "items": [{ "id": "u_group", "words": "Launch", "from": "Group Chat", "delivery": "steer", "on": "engine", "shownIn": "conversation", "held": false }] })).unwrap();
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.update(cx, |view, cx| view.take_queue(queue, cx));
    cx.run_until_parked();
    assert!(bounds(cx, "letter-u_group-0-line").is_some());
    stand_in.add_message("ses_dark", json!({ "type": "user", "id": "u_group", "time": { "created": NOW }, "text": "[Group Chat] As leader, frame the points.",
        "metadata": { "kuvo": { "person": false, "informationOnly": true, "note": { "from": "Group Chat", "line": "Launch" }, "groupTurn": { "groupChat": launch, "name": "Launch", "kind": "plan" } } } }));
    let conversation = kuvo::conversation::read_now(&BoxClient::new(stand_in.clone()), "ses_dark").expect("the conversation");
    view.update(cx, |view, cx| view.take(kuvo_box::follow::ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    assert!(bounds(cx, "entry-u_group").is_none() && bounds(cx, "group-group_chat_launch:keyA").is_some());
}
