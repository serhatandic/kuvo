//! The app on one of your computers, using what's on another: two real Rust boxes joined as a real
//! setup joins, the app's client on A, the thing on B (`harness.rs`). What's real: both boxes, the
//! join, the relay's protocol (its stand-in carries it), the app's client end to end. Stand-ins: the
//! relay server and its leases, and each computer's coding agent (the scripted Antigravity, `acp.mjs`).

mod harness;
mod browser_zoom;
mod pictures;
mod traffic;

use std::sync::Arc;
use std::time::{Duration, Instant};

use harness::{TwoComputers, a_bot_on_b, until};
use kuvo_box::approval::Approval;
use kuvo_box::bots::Outcome;
use kuvo_box::browser_view::{BrowserViewError, ViewMessage};
use kuvo_box::follow::{ConversationUpdate, Timing as FollowTiming};
use kuvo_box::messages::{Content, Conversation, Message};
use kuvo_box::pty::PtyOutput;
use kuvo_box::queue::DeliveryBox;
use kuvo_box::settings_pages::Changed;
use kuvo_box::{BoxClient, Draft, Sent};
use serde_json::json;

// MARK: Sockets across computers (#5240)

/// A terminal on B, opened in the app on A: its socket crosses the relay both ways.
#[test]
fn a_terminal_on_b_opened_in_the_app_on_a_takes_what_is_typed_and_shows_what_it_prints() {
    let two = TwoComputers::start();
    let b = two.b_from_a();
    let terminal = b.create_pty(None).expect("a terminal on B");
    let connection = b.connect_pty(&terminal.id, None).expect("its socket, opened from A");
    connection.write("echo made-on-$((6*7))\r").expect("typed");
    let mut printed = String::new();
    until("B's shell to print what was typed on A", Duration::from_secs(20), || {
        while let Some(output) = connection.try_next() {
            match output {
                PtyOutput::Bytes(bytes) => printed.push_str(&String::from_utf8_lossy(&bytes)),
                PtyOutput::Ended(why) => panic!("the terminal's socket ended: {why:?}; it printed {printed:?}"),
            }
        }
        printed.contains("made-on-42").then_some(())
    });
    connection.close();
    // Opened again, what it printed comes first, then its note of where its output had got to: a
    // binary message, marked so across the relay.
    let again = b.connect_pty(&terminal.id, None).expect("its socket, opened again from A");
    until("the terminal's note, a binary message, on A", Duration::from_secs(20), || {
        while again.try_next().is_some() {}
        (again.cursor() > 0).then_some(())
    });
    again.close();
    b.remove_pty(&terminal.id, None).expect("ended");
}

/// The side panel's browser for a conversation on B, in the app on A: B's box takes the socket and
/// answers on it. (A test home has no browser of its own: B says so on the socket, in its words.)
#[test]
fn bs_browser_opened_in_the_app_on_a_is_answered_on_its_socket() {
    let two = TwoComputers::start();
    let view = match two.b_from_a().open_browser_view() {
        Ok(view) => view,
        Err(BrowserViewError::Failed(why)) => panic!("B's browser view didn't open from A: {why}"),
        Err(other) => panic!("B's browser view didn't open from A: {other:?}"),
    };
    let mut said = Vec::new();
    until("B's box to answer on the browser's socket", Duration::from_secs(20), || {
        while let Some(messages) = view.try_next() {
            said.extend(messages);
        }
        said.iter().any(|message| matches!(message, ViewMessage::Ended(_))).then_some(())
    });
    let error = said.iter().find_map(|message| match message {
        ViewMessage::Other { method, params } if method == "Kuvo.error" => Some(params.clone()),
        _ => None,
    });
    let error = error.unwrap_or_else(|| panic!("B's box said no error on the socket: {said:?}"));
    assert_eq!(error["kind"], "failed", "{error}");
}

// MARK: A test that stalls ends, and takes its two computers with it

/// Reads a terminal on B that says nothing more, from A: B is there and answers the link's checks,
/// so this comes back only once the link or B is gone, as a request B never answers does.
fn read_until_the_link_goes(two: &TwoComputers) {
    let b = two.b_from_a();
    let terminal = b.create_pty(None).expect("a terminal on B");
    let connection = b.connect_pty(&terminal.id, None).expect("its socket, opened from A");
    while let Some(PtyOutput::Bytes(_)) = connection.next_blocking() {}
}

/// What `test` failed with, once it has: its two computers (whose homes it leaves in `homes`) are
/// stopped by then, their boxes gone and their folders removed.
fn fails_and_leaves_nothing(test: impl FnOnce(&mut Vec<(std::path::PathBuf, String)>)) -> String {
    let mut computers = Vec::new();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(&mut computers))).expect_err("a stalled test never passes");
    assert_eq!(computers.len(), 2);
    for (home, pid) in computers {
        assert!(!home.exists(), "{} is still there", home.display());
        #[cfg(unix)]
        assert!(!std::process::Command::new("ps").args(["-p", &pid]).output().unwrap().status.success(), "its box ({pid}) still runs");
        #[cfg(not(unix))]
        let _ = pid;
    }
    failed.downcast_ref::<String>().expect("what it failed with").clone()
}

/// Both computers' homes, and their boxes' pids.
fn computers(two: &TwoComputers) -> Vec<(std::path::PathBuf, String)> {
    [&two.a, &two.b].map(|side| {
        let record: serde_json::Value = serde_json::from_slice(&std::fs::read(side.home.join("run/serve.json")).unwrap()).unwrap();
        (side.home.clone(), record["pid"].as_u64().expect("its pid").to_string())
    }).to_vec()
}

/// A wait is over at its time even when what it asks never comes back: it once held the desktop
/// build's one slot for 26 minutes on a wait of 2.
#[test]
fn a_wait_whose_request_is_never_answered_fails_and_stops_its_two_computers() {
    let failed = fails_and_leaves_nothing(|kept| {
        let two = TwoComputers::start();
        *kept = computers(&two);
        until("B to say more", Duration::from_secs(2), || -> Option<()> {
            read_until_the_link_goes(&two);
            None
        });
    });
    assert!(failed.contains("B to say more"), "{failed}");
}

/// One outside any wait ends too, and fails a test that took no notice of it.
#[test]
fn a_request_never_answered_outside_a_wait_fails_the_test_that_ignores_it() {
    let failed = fails_and_leaves_nothing(|kept| {
        let two = TwoComputers::start();
        *kept = computers(&two);
        two.between(Duration::from_secs(2));
        read_until_the_link_goes(&two);
    });
    assert!(failed.contains("the two computers were stopped"), "{failed}");
}

// MARK: A conversation on B, streaming into the app on A (#5221)

const FIRST: &str = "Hello ";
const REST: &str = "from B, still writing.";

/// The words of the conversation's last step, as the app on A shows them.
fn last_words(conversation: &Conversation) -> Option<String> {
    conversation.messages.iter().rev().find_map(|message| match message {
        Message::Assistant(step) => Some(step.content.iter().filter_map(|content| match content {
            Content::Text(text) => Some(text.as_str()),
            _ => None,
        }).collect()),
        _ => None,
    })
}

#[test]
fn a_conversation_on_b_streams_its_reply_into_the_app_on_a_as_its_written() {
    let two = TwoComputers::start();
    let session = "ses_streamsFromB";
    let words = |text: &str| json!({ "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } } });
    two.agents("B", "agents.seed", json!([session, { "directory": two.b.home }]));
    two.agents("B", "agents.script", json!(["write slowly from B", [words(FIRST), { "until": "b-rest" }, words(REST)]]));
    // The conversation opened in the app on A, once it's listed: read from B as the app reaches it,
    // sent through A.
    let b = two.b_from_a();
    until("B to list the conversation", Duration::from_secs(30), || b.where_is(session).ok());
    let follow = b.follow_conversation(session, FollowTiming::default());
    let mut shown: Option<Conversation> = None;
    let take = |shown: &mut Option<Conversation>| {
        while let Ok(update) = follow.updates().try_recv() {
            match update {
                ConversationUpdate::Conversation(conversation) => *shown = Some(conversation),
                ConversationUpdate::Gone(refusal) => panic!("the conversation on B is gone from A: {refusal:?}"),
                ConversationUpdate::Failed(_) | ConversationUpdate::EarlierFailed(_) => {}
            }
        }
    };
    until("the conversation on B to open in the app on A", Duration::from_secs(30), || {
        take(&mut shown);
        shown.is_some().then_some(())
    });
    let delivery = DeliveryBox::new(two.app(), Some(two.b.key.clone()));
    let sent = delivery.send(session, &Draft::new(BoxClient::new_id(), "write slowly from B"), None).expect("sent from A");
    assert!(matches!(sent, Sent::Pending { .. } | Sent::Message { .. }), "{sent:?}");

    // Its first words show on A while B's agent is still writing.
    until("B's first words in the app on A, while it writes", Duration::from_secs(30), || {
        take(&mut shown);
        shown.as_ref().and_then(last_words).filter(|words| words == FIRST).map(|_| ())
    });
    assert!(shown.as_ref().is_some_and(|conversation| conversation.running), "the turn is still going on B");
    two.agents("B", "agents.go", json!(["b-rest"]));
    until("the rest of B's words in the app on A", Duration::from_secs(30), || {
        take(&mut shown);
        shown.as_ref().and_then(last_words).filter(|words| *words == format!("{FIRST}{REST}")).map(|_| ())
    });
}

// MARK: What following a busy conversation on B costs the relay

/// A long conversation on B at work, followed in the app on A: through A's box, as the app opens
/// it, and straight from B's. Each of its commands shows on A as it runs and once it's done, and
/// B sends about what's new, not the page again each time. (On the Mini that was 11 MB a minute.)
#[test]
fn following_a_busy_conversation_on_b_costs_about_what_is_new_in_it() {
    const COMMANDS: usize = 30;
    // Words that pack as real ones do, no two alike.
    let prose = |seed: usize, words: usize| {
        let mut at = seed as u64 * 7919 + 17;
        (0..words).map(|_| {
            at = at.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            format!("{:x} ", at >> 44)
        }).collect::<String>()
    };
    let two = TwoComputers::start();
    let app = two.app();
    let b = two.b_from_a();
    let on_b = two.on_b();
    let mut costs = Vec::new();
    for (way, client, session) in [("through A's box", &app, "ses_busyThroughA"), ("straight from B's", &b, "ses_busyFromB")] {
        let mut history = Vec::new();
        for n in 0..45 {
            history.push(json!({"type": "user", "text": format!("Do part {n}.")}));
            history.push(json!({"type": "assistant", "content": [
                {"type": "text", "text": prose(n, 40)},
                {"type": "tool", "id": format!("old_{n}"), "name": "bash", "state": {"status": "completed",
                    "input": {"command": format!("part {n}")}, "content": [{"type": "text", "text": prose(1000 + n, 600)}]}},
            ]}));
        }
        two.agents("B", "agents.seed", json!([session, { "directory": two.b.home, "messages": history }]));
        let asked = format!("keep busy {session}");
        let (mut steps, mut new) = (Vec::new(), 0);
        for n in 0..COMMANDS {
            let (said, printed) = (prose(5000 + n, 24), prose(9000 + n, 120));
            new += said.len() + printed.len();
            for piece in said.split_inclusive(' ').collect::<Vec<_>>().chunks(3) {
                steps.push(words(&piece.concat()));
                steps.push(json!({"wait": 15}));
            }
            let call = format!("call_{n}");
            steps.push(json!({"update": {"sessionUpdate": "tool_call", "toolCallId": call, "kind": "execute", "title": format!("run {n}"), "status": "in_progress", "rawInput": {"command": format!("run {n}")}}}));
            steps.push(json!({"until": format!("{session}-{n}")}));
            steps.push(json!({"update": {"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": printed}}]}}));
        }
        two.agents("B", "agents.script", json!([asked, steps]));
        until("the conversation on B to be listed", Duration::from_secs(30), || client.where_is(session).ok());
        let follow = client.follow_conversation(session, FollowTiming::default());
        let mut shown: Option<Conversation> = None;
        let take = |shown: &mut Option<Conversation>| {
            while let Ok(update) = follow.updates().try_recv() {
                match update {
                    ConversationUpdate::Conversation(conversation) => *shown = Some(conversation),
                    ConversationUpdate::Gone(refusal) => panic!("the conversation on B is gone from A: {refusal:?}"),
                    ConversationUpdate::Failed(_) | ConversationUpdate::EarlierFailed(_) => {}
                }
            }
        };
        until("its messages from before, on A", Duration::from_secs(30), || {
            take(&mut shown);
            shown.as_ref().filter(|shown| shown.messages.len() >= 90 && !shown.cached).map(|_| ())
        });
        let before = two.carried("B");
        on_b.send_draft(session, &Draft::new(BoxClient::new_id(), asked), None).expect("sent on B");
        // How each of its commands stands, as A shows it.
        let commands = |shown: &Option<Conversation>| -> Vec<String> {
            shown.iter().flat_map(|shown| &shown.messages).filter_map(|message| match message {
                Message::Assistant(step) => Some(&step.content),
                _ => None,
            }).flatten().filter_map(|content| match content {
                Content::Tool { id, state, .. } if !id.starts_with("old_") => state["status"].as_str().map(str::to_owned),
                _ => None,
            }).collect()
        };
        for n in 0..COMMANDS {
            until("the command to show running on A", Duration::from_secs(30), || {
                take(&mut shown);
                commands(&shown).get(n).filter(|status| *status == "running").map(|_| ())
            });
            two.agents("B", "agents.go", json!([format!("{session}-{n}")]));
            until("the command to show done on A", Duration::from_secs(30), || {
                take(&mut shown);
                commands(&shown).get(n).filter(|status| *status == "completed").map(|_| ())
            });
        }
        // The turn over, A shows exactly what B has.
        until("the turn to be over on both", Duration::from_secs(30), || {
            take(&mut shown);
            on_b.open_conversation(session, 100).ok().filter(|opened| opened.running() == Some(false))?;
            shown.as_ref().filter(|shown| !shown.running).map(|_| ())
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        loop {
            take(&mut shown);
            let mut theirs = on_b.open_conversation(session, 100).expect("the conversation, on B").page.data;
            theirs.reverse();
            // (Your messages' parts are read apart from the page, and kept with what's shown.)
            let mut ours = shown.as_ref().map(|shown| shown.messages.clone()).unwrap_or_default();
            for message in &mut ours {
                if let Message::User(user) = message {
                    assert!(user.read_parts.is_some() || !user.text.starts_with("Do part"), "{:?} lost its parts", user.text);
                    std::sync::Arc::make_mut(user).read_parts = None;
                }
            }
            if ours.ends_with(&theirs) {
                break;
            }
            let from = ours.len().saturating_sub(theirs.len());
            let differs = ours[from..].iter().zip(&theirs).find(|(ours, theirs)| ours != theirs);
            assert!(std::time::Instant::now() < deadline, "A shows {} messages and B has {}; the first apart: {differs:#?}", ours.len(), theirs.len());
            std::thread::sleep(Duration::from_millis(50));
        }
        drop(follow);
        let sent = two.carried("B") - before;
        eprintln!("{way}: {sent} bytes for {new} new ({:.1} times)", sent as f64 / new as f64);
        costs.push((way, sent, new as u64));
    }
    // (With one of the two on an earlier release, only that it looks the same.)
    if std::env::var_os("KUVO_TEST_BOX_A").is_none() && std::env::var_os("KUVO_TEST_BOX_B").is_none() {
        for (way, sent, new) in costs {
            // (Said three words at a time, most of it is each message's own wrapping: 12 to 16 times
            // the new text, by how fast the computer is. It was 235 at least when every step sent
            // the page again.)
            assert!(sent < new * 50, "{way}, B sent {sent} bytes for {new} new");
        }
    }
}

// MARK: Opening a conversation on B in one answer (#5300)

/// A conversation on B, opened in the app on A, comes in one answer from A's box: where it is (B),
/// the runtime it's in there, whether it runs, and its newest page as B has it, asked of B at once.
#[test]
fn a_conversation_on_b_opens_in_the_app_on_a_in_one_answer_from_as_box() {
    let two = TwoComputers::start();
    let session = "ses_opensInOneOnB";
    two.agents("B", "agents.seed", json!([session, { "directory": two.b.home }]));
    two.agents("B", "agents.script", json!(["say hello from B", [words("Hello from B.")]]));
    let app = two.app();
    until("A to list the conversation on B", Duration::from_secs(30), || app.where_is(session).ok().filter(|location| matches!(location, kuvo_box::messages::Location::Peer { .. })));
    let delivery = DeliveryBox::new(app.clone(), Some(two.b.key.clone()));
    delivery.send(session, &Draft::new(BoxClient::new_id(), "say hello from B"), None).expect("sent from A");
    let on_b = two.on_b();
    until("B's reply, on B", Duration::from_secs(60), || {
        let opened = on_b.open_conversation(session, 100).ok()?;
        opened.page.data.iter().any(|message| matches!(message, Message::Assistant(_))).then_some(())
    });

    let opened = until("B's conversation, opened through A once its turn has ended", Duration::from_secs(30), || {
        app.open_conversation(session, 100).ok().filter(|opened| opened.running() == Some(false) && opened.page.data.len() >= 2)
    });
    assert!(app.advertises(kuvo_box::messages::OPEN), "A's box says it opens a conversation in one answer");
    let (location, place) = opened.found().expect("where it is");
    let kuvo_box::messages::Location::Peer { on } = location else { panic!("on B: {location:?}") };
    assert_eq!((on.id.as_str(), place), (two.b.key.as_str(), kuvo_box::Where::Agents));
    assert!(opened.page.away.is_none());
    // Its page, newest first, as B has it.
    assert!(matches!(opened.page.data.first(), Some(Message::Idle { .. }) | Some(Message::Assistant(_))), "{:?}", opened.page.data);
    assert!(opened.page.data.iter().any(|message| matches!(message, Message::User(user) if user.text.contains("say hello from B"))), "{:?}", opened.page.data);
}

// MARK: What a bot on B is doing, live in the app on A without opening it (#5296)

/// How soon what B's bot does shows on A once B itself says it: about 2 s, with room for a busy
/// test machine (while its turn is held nothing else changes on B, so a lag shows however long).
const SHOWS_WITHIN: Duration = Duration::from_secs(5);

/// A bot's state on A's list of B's bots, and on A's list of sessions whether its conversation's
/// turn runs: the app on A follows both, as its sidebar does, and never opens the conversation.
struct Watched {
    bots: kuvo_box::Follow<kuvo_box::follow::Followed<kuvo_box::bots::BotsSaid>>,
    sessions: kuvo_box::Follow<kuvo_box::follow::ListUpdate>,
    bot: Option<kuvo_box::areas::BotNow>,
    running: Option<bool>,
    /// The conversation's row, as A's list says it.
    facts: Option<kuvo_box::sessions::Facts>,
}

impl Watched {
    fn take(&mut self, id: &str, session: &str) {
        while let Ok(update) = self.bots.updates().try_recv() {
            if let kuvo_box::follow::Followed::Now(said) = update {
                self.bot = said.elsewhere.into_iter().find(|bot| bot.id == id).and_then(|bot| bot.now);
            }
        }
        while let Ok(update) = self.sessions.updates().try_recv() {
            if let kuvo_box::follow::ListUpdate::Listing(listing) = update {
                self.running = listing.facts(session).map(|facts| facts.is_running());
                self.facts = listing.facts(session).cloned();
            }
        }
    }

    fn working(&self) -> bool {
        self.bot.as_ref().is_some_and(|now| now.state == kuvo_box::areas::BotState::Working && now.working > 0)
    }
}

/// A scripted agent's words.
fn words(text: &str) -> serde_json::Value {
    json!({ "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } } })
}

/// The app on A follows its bots and sessions, as its sidebar does, until it lists B's bot `id`
/// and the conversation `session`, the bot not at work.
fn watched_on_a(two: &TwoComputers, id: &str, session: &str) -> Watched {
    let app = two.app();
    let mut watched = Watched { bots: app.follow_bots(), sessions: app.follow_sessions(FollowTiming::default()), bot: None, running: None, facts: None };
    until("A to list B's bot, and the conversation", Duration::from_secs(60), || {
        watched.take(id, session);
        (watched.bot.is_some() && watched.running.is_some()).then_some(())
    });
    assert!(!watched.working(), "it isn't at work yet: {:?}", watched.bot);
    watched
}

/// A turn started on `client`'s own computer in `session`, as a wake-up or an app there starts one.
fn start_turn(client: &BoxClient, session: &str, text: &str) {
    client.connect().expect("its kuvo/info");
    let delivery = DeliveryBox::new(client.clone(), None);
    delivery.send(session, &Draft::new(BoxClient::new_id(), text), None).expect("sent");
}

/// B's bot, as B itself says it.
fn state_on_b(on_b: &BoxClient, id: &str) -> Option<kuvo_box::areas::BotState> {
    on_b.bots_said().ok()?.bots.into_iter().find(|bot| bot.id == id).map(|bot| bot.now.state)
}

#[test]
fn a_bots_notes_on_b_are_read_from_a_and_a_save_never_replaces_what_b_wrote_since() {
    use kuvo_box::bot_memory::{NoteSave, NoteSaved, NoteWords, Texts};
    let two = TwoComputers::start();
    let id = "bot_vpsmanager1";
    a_bot_on_b(&two, id, "ses_botvpsmanager1");
    let memory = two.b.home.join("bots").join(id).join("MEMORY.md");
    let head = "---\nname: main\n---\n\n";
    std::fs::write(&memory, format!("{head}One\nTwo\nThree\n")).unwrap();
    let remote = two.b_from_a();
    assert!(remote.bot_page(id).unwrap().sections.iter().all(|section| section.id != "memory"));
    let read = remote.bot_notes(id, None, Texts::All).unwrap();
    let (note, text) = (&read.notes.as_ref().unwrap()[0], &read.texts[0].text);
    assert_eq!((note.file.as_str(), note.always, text.as_str()), ("MEMORY.md", true, "One\nTwo\nThree\n"));
    // Nothing changed: nothing is sent again.
    let again = remote.bot_notes(id, Some(&read.revision), Texts::None).unwrap();
    assert!(again.notes.is_none() && again.texts.is_empty());

    let words = |text: &str| NoteWords { text: text.into(), summary: None };
    let save = |client: &BoxClient, text: &str| client.save_note(id, &NoteSave { file: note.file.clone(), revision: note.revision.clone(), words: words(text), base: Some(words("One\nTwo\nThree\n")) }).unwrap();
    let on_disk = || std::fs::read_to_string(&memory).unwrap();
    assert!(matches!(save(&two.on_b(), "One\nTwo\nThree on B\n"), NoteSaved::Done { .. }));
    // Elsewhere in it: both. The same line: asked, and what B has stays.
    assert!(matches!(save(&remote, "One on A\nTwo\nThree\n"), NoteSaved::Done { ref text, .. } if text == "One on A\nTwo\nThree on B\n"));
    assert_eq!(on_disk(), format!("{head}One on A\nTwo\nThree on B\n"));
    let NoteSaved::Changed(changed) = save(&remote, "One\nTwo\nThree on A\n") else { panic!("B's words were replaced") };
    assert_eq!((changed.theirs.contains("Three on B"), changed.yours.contains("Three on A")), (true, true));
    assert_eq!(on_disk(), format!("{head}One on A\nTwo\nThree on B\n"));
}

/// What B says of bots, as an install has it.
fn bot_words_on_b(two: &TwoComputers) {
    let words = concat!(env!("CARGO_MANIFEST_DIR"), "/../../box/resources/shared/bot-words.json");
    std::fs::create_dir_all(two.b.home.join("bin")).unwrap();
    std::fs::copy(words, two.b.home.join("bin/bot-words.json")).unwrap();
}

/// B's own app changes the bot's job while it's being edited on A.
#[test]
fn a_bots_job_on_b_saved_from_a_never_replaces_what_changed_there_since() {
    use kuvo_box::bots::{JobSaved, Outcome};
    let two = TwoComputers::start();
    let id = "bot_vpsmanager1";
    a_bot_on_b(&two, id, "ses_botvpsmanager1");
    bot_words_on_b(&two);
    let (remote, there) = (two.b_from_a(), two.on_b());
    let job = || there.bots_said().unwrap().bots.into_iter().find(|bot| bot.id == id).unwrap().job_details;
    let save = |client: &BoxClient, text: &str, base: &str| client.change_job(id, text, Some(base)).unwrap();
    let start = job();
    let base = "Ship on Friday.\n\nAsk first.\n\nTell Sam.";
    assert!(matches!(save(&remote, base, &start), JobSaved::Done(Outcome::Done(Some(ref bot))) if bot.job_details == base));

    // Elsewhere in it: both. The same line: asked, and what B has stays.
    assert!(matches!(save(&there, "Ship on Friday.\n\nAsk first.\n\nTell Lena.", base), JobSaved::Done(_)));
    let both = "Ship on Monday.\n\nAsk first.\n\nTell Lena.";
    let mine = "Ship on Monday.\n\nAsk first.\n\nTell Sam.";
    assert!(matches!(save(&remote, mine, base), JobSaved::Done(_)));
    assert_eq!(job(), both);
    let JobSaved::Changed(changed) = save(&remote, "Ship on Monday.\n\nAsk first.\n\nTell Kim.", mine) else { panic!("B's words were replaced") };
    assert_eq!((changed.text.as_str(), changed.theirs.contains("Tell Lena."), changed.yours.contains("Tell Kim.")), (both, true, true));
    assert_eq!(job(), both);
    assert!(matches!(save(&remote, "Tell Kim.", &changed.text), JobSaved::Done(_)));
    assert_eq!(job(), "Tell Kim.");
}

/// B's bot changed its job twice in one turn. The app on A has both with their marks, and is told of
/// each that the job was changed again since, also when that was by hand.
#[test]
fn each_change_of_a_bots_job_on_b_keeps_its_marks_on_a_and_says_when_its_changed_since() {
    use kuvo_box::follow::Followed;
    let two = TwoComputers::start();
    let (id, session) = ("bot_vpsmanager1", "ses_botvpsmanager1");
    a_bot_on_b(&two, id, session);
    bot_words_on_b(&two);
    let (remote, there) = (two.b_from_a(), two.on_b());
    let texts = ["At most three sessions.", "At most one session.", "One session, on Fridays."];
    // As its two calls left them: each on its own step, with its way back kept.
    let (mut content, mut results) = (Vec::new(), serde_json::Map::new());
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    for (at, tail) in ["one", "two"].into_iter().enumerate() {
        let change = format!("prp_{tail}");
        content.push(json!({ "type": "tool", "id": tail, "name": "kuvo_set_job", "state": { "status": "completed", "input": {}, "content": [{ "type": "text", "text": "Changed." }] } }));
        results.insert(tail.into(), json!({ "changed": [{ "id": change, "kind": "bot", "title": "VPS Manager", "words": "Job changed", "undo": "Undo", "at": now, "open": format!("bot:{id}"),
            "changes": [{ "key": "job", "title": "Job", "style": "diff", "marked": [{ "kind": "changed", "runs": [{ "t": "-", "text": texts[at] }, { "t": "+", "text": texts[at + 1] }] }] }] }] }));
    }
    content.push(json!({ "type": "text", "text": "Both are in." }));
    two.agents("B", "agents.seed", json!([session, { "title": "VPS Manager", "directory": two.b.home.join("bots").join(id), "metadata": { "kuvo": { "bot": id } }, "messages": [
        { "type": "user", "text": "One session at a time, on Fridays." },
        { "type": "assistant", "content": content, "metadata": { "kuvo": { "toolResults": results } } },
        { "type": "idle", "outcome": "succeeded" },
    ] }]));
    there.change_job(id, texts[2], None).expect("its job on B");
    let line = there.bots_said().unwrap().bots.into_iter().find(|bot| bot.id == id).unwrap().job;
    let job = |at: usize| json!({ "job": { "line": line, "details": texts[at] } });
    let kept = two.b.home.join("run/proposals");
    std::fs::create_dir_all(&kept).unwrap();
    for (at, tail) in ["one", "two"].into_iter().enumerate() {
        std::fs::write(kept.join(format!("und_{tail}.json")), json!({
            "version": 1, "id": format!("prp_{tail}"), "revision": tail, "session": session, "at": now, "kind": "bot", "key": "", "title": "VPS Manager", "declined": "", "declinedWords": "",
            "quiet": true, "payload": { "bot": id, "name": "VPS Manager", "session": session, "was": job(at), "now": job(at + 1) },
        }).to_string()).unwrap();
    }

    let page = until("B's conversation, read from A", Duration::from_secs(30), || remote.open_conversation(session, 100).ok().filter(|opened| opened.page.data.len() >= 2)).page;
    let marked: Vec<(String, Vec<(kuvo_box::asks::Mark, String)>)> = page.data.iter().filter_map(|message| match message { Message::Assistant(step) => Some(step), _ => None })
        .flat_map(|step| &step.content).filter_map(|content| match content { Content::Tool { changed, .. } => Some(changed), _ => None }).flatten().map(|record| (record.id.clone(), record.job().expect("its job").marked.iter().flat_map(|line| line.runs()).map(|(mark, text)| (mark, text.to_owned())).collect())).collect();
    use kuvo_box::asks::Mark::{Added, Removed};
    let change = |of: &str, at: usize| (of.to_owned(), vec![(Removed, texts[at].to_owned()), (Added, texts[at + 1].to_owned())]);
    assert_eq!(marked, [change("prp_one", 0), change("prp_two", 1)]);

    let follow = remote.follow_asks(session);
    let mut said = Vec::new();
    let mut takes_back = |what: &str, wanted: [bool; 2]| until(what, SHOWS_WITHIN, || {
        while let Ok(update) = follow.updates().try_recv() {
            if let Followed::Now(asks) = update {
                said = asks.undos;
                said.sort_by(|a, b| a.id.cmp(&b.id));
            }
        }
        (said.iter().map(|undo| undo.past.is_some()).collect::<Vec<_>>() == wanted).then_some(())
    });
    takes_back("A to hear that only the first was changed again", [true, false]);
    there.change_job(id, "Only the backups.", None).expect("changed by hand on B");
    takes_back("A to hear that the job was changed by hand since", [true, true]);
}

/// The relay carries less for a bot's page than it did when each note's words came with the page
/// again, and next to nothing for one that hasn't changed.
#[test]
fn a_bots_page_on_b_costs_the_relay_less_and_notes_that_didnt_change_arent_sent_again() {
    use kuvo_box::bot_memory::Texts;
    let two = TwoComputers::start();
    let id = "bot_vpsmanager1";
    a_bot_on_b(&two, id, "ses_botvpsmanager1");
    let folder = two.b.home.join("bots").join(id);
    std::fs::create_dir_all(folder.join("memory")).unwrap();
    let notes = concat!(env!("CARGO_MANIFEST_DIR"), "/../kuvo/src/stand_in/shop-notes.json");
    let notes: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(notes).unwrap()).unwrap();
    for note in &notes {
        std::fs::write(folder.join(note["file"].as_str().unwrap()), note["text"].as_str().unwrap()).unwrap();
    }
    bot_words_on_b(&two);
    let remote = two.b_from_a();
    // (Counted as the app's own link carries it; whatever else goes over it meanwhile counts too.)
    let costs = |what: &str, ask: &dyn Fn()| {
        let before = two.relayed();
        ask();
        let bytes = two.relayed() - before;
        eprintln!("{what}: {bytes} bytes");
        bytes
    };
    let page = |query: &str| drop(remote.get::<serde_json::Value>(&format!("kuvo/bots/{id}/page{query}")).unwrap());
    let offers = || {
        costs("  what a bot can be", &|| drop(remote.bot_templates().unwrap()));
        remote.offered_models(None, None).unwrap();
    };
    costs("the first answer from B", &|| page("?memory=apart"));
    costs("the page alone", &|| page("?memory=apart"));
    let before = costs("the page as it was, with what Settings offers", &|| { page(""); offers() });
    let opened = costs("and one note opened", &|| page("?memoryFile=memory/blog-move.md"));
    let list = std::cell::RefCell::new(String::new());
    let now = costs("the page as it is, with the notes' list", &|| {
        page("?memory=apart");
        *list.borrow_mut() = remote.bot_notes(id, None, Texts::None).unwrap().revision;
    });
    let texts = costs("every note's words, as Memory opens", &|| assert_eq!(remote.bot_notes(id, Some(&list.borrow()), Texts::All).unwrap().texts.len(), notes.len()));
    let again = costs("the notes again", &|| assert!(remote.bot_notes(id, Some(&list.borrow()), Texts::None).unwrap().notes.is_none()));
    let idle = costs("five seconds of an open page", &|| std::thread::sleep(Duration::from_secs(5)));
    // As the page opens, and with Memory read through: each note opened used to bring the page.
    assert!(now < before, "{now}, against {before}");
    assert!(now + texts < before + 2 * opened, "{now} and {texts}, against {before} and {opened}");
    assert!(again < 1500, "{again}");
    assert!(idle < 3000, "{idle}");
}

#[test]
fn a_bot_on_b_shows_working_in_the_app_on_a_while_its_turn_runs_and_idle_after_without_being_opened() {
    use kuvo_box::areas::BotState as State;
    let two = TwoComputers::start();
    let (id, session) = ("bot_vpsmanager1", "ses_botvpsmanager1");
    a_bot_on_b(&two, id, session);
    // (Held until told to go, so nothing else on B's list changes meanwhile.)
    two.agents("B", "agents.script", json!(["harden the server", [{ "until": "b-hardened" }, words("Hardened.")]]));
    let mut watched = watched_on_a(&two, id, session);

    // A turn starts on B: nothing on A opens it.
    let on_b = two.on_b();
    start_turn(&on_b, session, "harden the server");
    until("B to say its bot is at work", Duration::from_secs(30), || (state_on_b(&on_b, id) == Some(State::Working)).then_some(()));
    until("A's list of bots and of sessions to show B's bot at work", SHOWS_WITHIN, || {
        watched.take(id, session);
        (watched.working() && watched.running == Some(true)).then_some(())
    });

    // The turn ends on B: idle (or done, as a finished turn you haven't seen is) on A too.
    two.agents("B", "agents.go", json!(["b-hardened"]));
    until("B to say its bot's turn ended", Duration::from_secs(30), || state_on_b(&on_b, id).filter(|state| !matches!(state, State::Working | State::Thinking)));
    until("A's lists to show B's bot no longer at work", SHOWS_WITHIN, || {
        watched.take(id, session);
        let still = watched.bot.as_ref().is_some_and(|now| matches!(now.state, State::Idle | State::Done) && now.working == 0);
        (still && watched.running == Some(false)).then_some(())
    });
}

/// A session of B's bot at work on A (one it started there): B counts it, and tells your other
/// computers so, though nothing on B's own list changed. The bot itself does nothing: it rests.
#[test]
fn a_bot_on_b_with_a_session_at_work_on_a_shows_one_at_work_in_the_app_on_a_and_rests() {
    use kuvo_box::areas::BotState as State;
    let two = TwoComputers::start();
    let (id, session, there) = ("bot_vpsmanager2", "ses_botvpsmanager2", "ses_hardenonA");
    a_bot_on_b(&two, id, session);
    two.agents("A", "agents.seed", json!([there, { "title": "Hardening", "directory": two.a.home, "metadata": { "kuvo": { "bot": id } } }]));
    two.agents("A", "agents.script", json!(["harden this one", [{ "until": "a-hardened" }, words("Hardened.")]]));
    let mut watched = watched_on_a(&two, id, there);

    let on_b = two.on_b();
    let working_on_b = || on_b.bots_said().ok()?.bots.into_iter().find(|bot| bot.id == id).map(|bot| bot.now.working);
    start_turn(&two.app(), there, "harden this one");
    until("B to count its bot's session at work", Duration::from_secs(30), || (working_on_b() == Some(1)).then_some(()));
    until("A's list of bots to show one of B's bot's at work", SHOWS_WITHIN, || {
        watched.take(id, there);
        watched.bot.as_ref().is_some_and(|now| now.working == 1).then_some(())
    });
    assert_eq!(watched.bot.as_ref().map(|now| now.state), Some(State::Idle), "the bot itself rests");
    assert_eq!(state_on_b(&on_b, id), Some(State::Idle));

    two.agents("A", "agents.go", json!(["a-hardened"]));
    until("B to say its bot's work ended", Duration::from_secs(30), || (working_on_b() == Some(0)).then_some(()));
    until("A's list of bots to show B's bot no longer at work", SHOWS_WITHIN, || {
        watched.take(id, there);
        watched.bot.as_ref().is_some_and(|now| matches!(now.state, State::Idle | State::Done) && now.working == 0).then_some(())
    });
}

// MARK: @ lists bots on every computer (#943)

/// A conversation on A offers B's bot in its @ list beside its own sessions, with B's name, the
/// same bot A's sidebar lists; the suggestion names B's bot session so sending resolves there.
#[test]
fn at_in_a_conversation_on_a_lists_a_bot_on_b() {
    let two = TwoComputers::start();
    let (id, session) = ("bot_vpsmanager3", "ses_botvpsmanager3");
    a_bot_on_b(&two, id, session);
    let app = two.app();
    until("A's bots to list B's bot", Duration::from_secs(60), || {
        app.bots_said().ok()?.elsewhere.into_iter().any(|bot| bot.id == id).then_some(())
    });
    let here = "ses_hereOnA";
    let mut local = vec![here.to_owned()];
    for n in 0..8 {
        local.push(format!("ses_local{n}"));
    }
    for (n, one) in local.iter().enumerate() {
        two.agents("A", "agents.seed", json!([one, { "title": format!("Conversation {n}"), "directory": two.a.home }]));
    }
    until("A to list its conversations", Duration::from_secs(30), || {
        local.iter().all(|one| app.where_is(one).is_ok()).then_some(())
    });
    let mentions = app.mentions(Some(here), "").expect("A's @ list");
    let listed: Vec<_> = mentions.iter().map(|m| (m.session.as_deref(), m.bot.as_ref().map(|b| b.id.as_str()))).collect();
    let bot = mentions.iter().find(|m| m.session.as_deref() == Some(session)).unwrap_or_else(|| {
        panic!("A's @ list doesn't include B's bot {session} ({id}): {listed:?}")
    });
    assert_eq!(bot.bot.as_ref().map(|b| b.id.as_str()), Some(id));
    let link: serde_json::Value = serde_json::from_slice(&std::fs::read(two.b.home.join("run/link.json")).unwrap()).unwrap();
    let computer = link["name"].as_str().expect("B's name");
    assert!(bot.detail.as_deref().is_some_and(|detail| detail.ends_with(&format!("on {computer}"))), "{:?}", bot.detail);
    let sessions: Vec<_> = mentions.iter().filter(|m| m.kind == "session").filter_map(|m| m.session.as_deref()).collect();
    assert_eq!(mentions.len(), 8, "{listed:?}");
    assert_eq!(sessions.len(), 7, "{listed:?}");
    assert!(sessions.iter().all(|one| local.iter().any(|seeded| seeded == one)), "only A's sessions: {sessions:?}");
}

// MARK: A bot's row says only what's true (#5749, #5751)

/// Every state B's bot `id` was said to be in, as the app on A follows its bots (`a`) and as an app
/// on B does (`b`): each change, not only the last, so a moment's wrong state shows.
struct States {
    a: kuvo_box::Follow<kuvo_box::follow::Followed<kuvo_box::bots::BotsSaid>>,
    b: kuvo_box::Follow<kuvo_box::follow::Followed<kuvo_box::bots::BotsSaid>>,
    on_a: Vec<kuvo_box::areas::BotNow>,
    on_b: Vec<kuvo_box::areas::BotNow>,
}

impl States {
    fn follow(two: &TwoComputers) -> States {
        States { a: two.app().follow_bots(), b: two.on_b().follow_bots(), on_a: Vec::new(), on_b: Vec::new() }
    }

    fn take(&mut self, id: &str) {
        while let Ok(update) = self.a.updates().try_recv() {
            if let kuvo_box::follow::Followed::Now(said) = update
                && let Some(now) = said.elsewhere.into_iter().find(|bot| bot.id == id).and_then(|bot| bot.now)
            {
                self.on_a.push(now);
            }
        }
        while let Ok(update) = self.b.updates().try_recv() {
            if let kuvo_box::follow::Followed::Now(said) = update
                && let Some(bot) = said.bots.into_iter().find(|bot| bot.id == id)
            {
                self.on_b.push(bot.now);
            }
        }
    }

    fn last_on_a(&self) -> Option<&kuvo_box::areas::BotNow> {
        self.on_a.last()
    }

    fn ever(&self, state: kuvo_box::areas::BotState) -> bool {
        self.on_a.iter().chain(&self.on_b).any(|now| now.state == state)
    }
}

/// A session on B its bot started: it fails at its plan's limit, and the person sends to it again
/// at the limit, which fails the same way. Nothing it finished is new: its bot is never Done, on B
/// or in the app on A (so nothing plays the finished animation, and nothing says it's seen over
/// and over), the session's row says it's stopped at its limit, and you're told of the failure once.
#[test]
fn a_bots_session_on_b_failing_at_its_limit_again_never_makes_the_bot_done_on_a_nor_tells_you_again() {
    use kuvo_box::areas::BotState as State;
    let two = TwoComputers::start();
    let (id, session, work) = ("bot_limits1", "ses_botlimits1", "ses_limitwork1");
    a_bot_on_b(&two, id, session);
    two.agents("B", "agents.seed", json!([work, { "title": "Exports", "directory": two.b.home, "metadata": { "kuvo": { "bot": id } } }]));
    two.agents("B", "agents.script", json!(["write the exports", [{ "end": "rate_limit" }]]));
    two.agents("B", "agents.script", json!(["try the exports again", [{ "end": "rate_limit" }]]));
    let mut watched = watched_on_a(&two, id, work);
    let mut states = States::follow(&two);
    let on_b = two.on_b();
    let failed = |on_b: &kuvo_box::BoxClient| on_b.open_conversation(work, 100).ok().map(|opened| {
        opened.page.data.iter().filter(|message| matches!(message, Message::Idle { outcome, .. } if outcome == "failed")).count()
    });

    start_turn(&on_b, work, "write the exports");
    until("B to hold it at its limit", Duration::from_secs(30), || on_b.queue(work).ok().filter(|queue| queue.limit.is_some()));
    // The person sends to it again: it waits at the limit, and they send it now.
    start_turn(&on_b, work, "try the exports again");
    let item = until("the message to wait at the limit", Duration::from_secs(30), || {
        on_b.queue(work).ok()?.items?.into_iter().find(|item| item.words == "try the exports again")
    });
    on_b.send_queued_now(work, &item.id).expect("Send Now, on B");
    until("its second try to fail at the limit", Duration::from_secs(30), || (failed(&on_b)? == 2).then_some(()));
    until("B to hold it at its limit again", Duration::from_secs(30), || on_b.queue(work).ok().filter(|queue| queue.limit.is_some()));
    // (B's list of sessions on A says the session stopped at its limit: what changed shows.)
    until("A's list of sessions to say it stopped at its limit", Duration::from_secs(30), || {
        watched.take(id, work);
        (watched.facts.as_ref()?.blocked.as_deref() == Some("limit")).then_some(())
    });
    // Given B's bots' state time to reach A as it would (about 2 s).
    let settled = std::time::Instant::now() + SHOWS_WITHIN;
    until("A to have heard B's bot since", SHOWS_WITHIN + Duration::from_secs(5), || {
        states.take(id);
        (std::time::Instant::now() >= settled && states.last_on_a().is_some()).then_some(())
    });
    assert!(!states.ever(State::Done), "its bot was Done for a failure: on A {:?}, on B {:?}", states.on_a, states.on_b);
    // Told once that it failed, not again for the same limit.
    let told = on_b.notices().expect("B's notices");
    let failures = told.notices.iter().filter(|told| told.notice.category == "failed" && told.notice.session() == Some(work)).count();
    assert_eq!(failures, 1, "{:#?}", told.notices);
}

fn sampler(two: &TwoComputers) {
    let said = |id: &str, part: serde_json::Value| json!({ "type": "assistant", "parent_tool_use_id": null, "session_id": "$SESSION",
        "message": { "id": id, "role": "assistant", "model": "opus", "content": [part] } });
    let system = |subtype: &str, more: serde_json::Value| {
        let mut line = json!({ "type": "system", "subtype": subtype, "session_id": "$SESSION" });
        line.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        line
    };
    let ended = json!({ "type": "result", "subtype": "success", "is_error": false, "result": "", "session_id": "$SESSION", "user_message_uuids": ["$UUID"] });
    two.agents("B", "agents.script", json!(["start the sampler", [
        said("m_sampler", json!({ "type": "tool_use", "id": "tool_sampler", "name": "Bash", "input": { "command": "sleep 600", "run_in_background": true } })),
        system("task_started", json!({ "task_id": "bg1", "task_type": "local_bash", "description": "Samples", "tool_use_id": "tool_sampler", "is_backgrounded": true })),
        system("background_tasks_changed", json!({ "tasks": [{ "task_id": "bg1", "task_type": "local_bash", "description": "Samples" }] })),
        said("m_started", json!({ "type": "text", "text": "Started the sampler." })), ended,
        { "background": [
            system("task_notification", json!({ "task_id": "bg1", "status": "completed", "tool_use_id": "tool_sampler", "summary": "exit code 0" })),
            system("background_tasks_changed", json!({ "tasks": [] })),
        ], "afterFile": "b-sampled" },
    ]]));
    two.agents("B", "agents.script", json!(["Claude Code reported these background task notifications:", [
        said("m_ended", json!({ "type": "text", "text": "The sampler finished; reading it." })), { "until": "b-read" },
        said("m_read", json!({ "type": "text", "text": "Read it." })), ended,
    ]]));
}

#[test]
fn a_session_on_b_waits_for_its_command_on_both_computers_until_it_answers() {
    let two = TwoComputers::with_claude_on_b();
    let (id, bot, lead, work) = ("bot_sampler1", "ses_samplerbot", "ses_leadsample", "ses_makesample");
    a_bot_on_b(&two, id, bot);
    two.agents("A", "agents.seed", json!([lead, { "directory": two.a.home }]));
    two.agents("B", "agents.seed", json!([work, { "directory": two.b.home, "title": "Sample",
        "metadata": { "kuvo": { "startedBy": bot, "by": { "bot": id, "name": "Sampler" }, "line": [lead, bot] } }
    }]));
    sampler(&two);
    let (a, b) = (two.app(), two.on_b());
    let card = |client: &BoxClient, root: &str| {
        client.get::<serde_json::Value>(&format!("kuvo/work/background/{root}")).expect("session activity")
    };
    start_turn(&b, work, "start the sampler");
    for (client, root) in [(&b, bot), (&a, lead)] {
        until("the session to wait for its own command", Duration::from_secs(45), || {
            let page = card(client, root);
            let activity = &page["activity"];
            (activity["sessions"][0]["session"] == work
                && activity["sessions"][0]["sinceShort"] == "waiting for a command"
                && activity["line"]["words"][0]["text"] == "1 waiting for a command"
                && activity["asking"] == 0 && activity["lastFinished"].is_null()
                && page["finished"][0].is_null()).then_some(())
        });
    }
    two.agents("B", "agents.go", json!(["b-sampled"]));
    until("a continuation without an early finish", Duration::from_secs(30), || {
        let page = card(&b, bot);
        assert!(page["finished"][0].is_null(), "{page}");
        let row = &page["activity"]["sessions"][0];
        (row["session"] == work && row["state"] == "working" && row["sinceShort"] != "waiting for a command").then_some(())
    });
    two.agents("B", "agents.go", json!(["b-read"]));
    until("the answer to finish the session", Duration::from_secs(30), || {
        let page = card(&b, bot);
        (page["finished"][0]["session"] == work && page["finished"][0]["state"] == "finished"
            && card(&a, lead)["activity"]["sessions"][0].is_null()).then_some(())
    });
}

/// B's bot's turn ends, leaving a command running in the background: it isn't at work, on B or in
/// the app on A (row, face, dot, count), and its conversation's row doesn't say so either; the
/// command is still among its Processes. When the command ends and its agent goes on, it's at work
/// again, and idle once that turn ends.
#[test]
fn a_bot_on_b_with_only_a_command_left_running_is_not_at_work_on_a_and_is_again_when_the_command_wakes_it() {
    use kuvo_box::areas::BotState as State;
    let two = TwoComputers::with_claude_on_b();
    let (id, session) = ("bot_sampler1", "ses_botsampler1");
    a_bot_on_b(&two, id, session);
    sampler(&two);
    let mut watched = watched_on_a(&two, id, session);
    let on_b = two.on_b();
    let at_work_on_a = |watched: &mut Watched| {
        watched.take(id, session);
        watched.bot.as_ref().is_some_and(|now| matches!(now.state, State::Working | State::Thinking) || now.working > 0)
    };

    // (What it left running, as B lists it.)
    let left = |on_b: &kuvo_box::BoxClient| on_b.get::<serde_json::Value>("kuvo/work/background").ok()
        .and_then(|work| work["sessions"][session]["commands"].as_u64()).unwrap_or(0);
    start_turn(&on_b, session, "start the sampler");
    until("B to list the command it left running", Duration::from_secs(30), || (left(&on_b) == 1).then_some(()));
    until("B to say its bot's turn ended", Duration::from_secs(30), || state_on_b(&on_b, id).filter(|state| !matches!(state, State::Working | State::Thinking)));
    // As long as A takes to hear B, and then some: still not at work, on either.
    let settled = std::time::Instant::now() + SHOWS_WITHIN;
    until("B's bot not at work in the app on A", SHOWS_WITHIN + Duration::from_secs(5), || {
        let working = at_work_on_a(&mut watched);
        assert!(!working || std::time::Instant::now() < settled, "B's bot is shown at work on A for a command it left running: {:?}", watched.bot);
        (std::time::Instant::now() >= settled && !working).then_some(())
    });
    assert!(!matches!(state_on_b(&on_b, id), Some(State::Working | State::Thinking)), "B says its bot is at work");
    let facts = watched.facts.clone().expect("its conversation on A's list");
    assert!(!facts.is_at_work() && facts.is_running(), "its row: at work {:?}, running {:?}", facts.at_work, facts.running);
    assert_eq!(left(&on_b), 1, "the command is still left running, as B lists it");

    // The command ends and wakes it: at work again, then idle once that turn ends.
    two.agents("B", "agents.go", json!(["b-sampled"]));
    until("B's bot at work again in the app on A", Duration::from_secs(30), || at_work_on_a(&mut watched).then_some(()));
    two.agents("B", "agents.go", json!(["b-read"]));
    until("B's bot no longer at work in the app on A", Duration::from_secs(30), || (!at_work_on_a(&mut watched)).then_some(()));
}

// MARK: A half-made bot on B, deleted from the app on A (#5227)

#[test]
fn a_half_made_bot_on_b_is_listed_unfinished_on_a_and_delete_takes_it_whole() {
    let two = TwoComputers::start();
    let (id, session) = ("bot_1gsvs4vlas", "ses_15a1becbc001YqNDhk8yGy5IYu");
    // What a making cut short leaves on B: the bot's folder and conversation, no `bot.json`.
    let folder = two.b.home.join("bots").join(id);
    let workspace = folder.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(folder.join("MEMORY.md"), "# testbot's memory\n").unwrap();
    std::fs::write(folder.join("directory"), workspace.to_string_lossy().as_bytes()).unwrap();
    std::fs::write(folder.join("session"), session).unwrap();
    std::fs::write(folder.join("timezone"), "Europe/Istanbul").unwrap();
    let conversation = two.b.home.join("agents/sessions").join(session);
    std::fs::create_dir_all(&conversation).unwrap();
    std::fs::write(conversation.join("session.json"), json!({
        "id": session, "title": "testbot", "projectID": "fixture", "agent": "build",
        "location": { "directory": workspace }, "model": { "providerID": "antigravity", "id": "acp-test" },
        "metadata": { "kuvo": { "bot": id } }, "time": { "created": 1, "updated": 2 }, "cost": 0,
        "tokens": { "input": 0, "output": 0, "reasoning": 0, "cache": { "read": 0, "write": 0 } },
    }).to_string()).unwrap();

    let app = two.app();
    let listed = until("A to list B's half-made bot", Duration::from_secs(30), || {
        app.bots_said().ok()?.elsewhere.into_iter().find(|bot| bot.id == id)
    });
    assert!(listed.unfinished, "listed as unfinished: {listed:?}");
    assert_eq!((listed.computer.as_str(), listed.computer_key.as_str()), ("B", two.b.key.as_str()));

    match app.delete_bot(id).expect("Delete Bot, in the app on A") {
        Outcome::Held(held) => assert_eq!(held.bot, id),
        done => panic!("A doesn't keep B's bots: it holds the delete for B, said {done:?}"),
    }
    until("B to take the delete", Duration::from_secs(30), || (!folder.exists()).then_some(()));
    let trashed = std::fs::read_dir(two.b.home.join("trash")).unwrap().flatten().any(|when| when.path().join(id).is_dir());
    assert!(trashed, "its folder is in Kuvo's trash on B");
    until("A to stop listing it", Duration::from_secs(30), || {
        let said = app.bots_said().ok()?;
        (!said.elsewhere.iter().any(|bot| bot.id == id) && !said.held.iter().any(|held| held.bot == id)).then_some(())
    });
    assert!(two.on_b().bots_said().unwrap().bots.iter().all(|bot| bot.id != id), "B lists it no more");
}

// MARK: B's Settings, read and changed from the app on A (#5210)

#[test]
fn bs_settings_are_read_and_changed_from_the_app_on_a() {
    let two = TwoComputers::start();
    let b = two.b_from_a();
    // As Settings opens another computer's: what it is first, then its sections.
    b.connect().expect("B's kuvo/info, from A");
    let sections = b.settings_sections().expect("B's sections, from A");
    assert!(sections.iter().any(|section| section.id == "storage"), "{sections:?}");
    let place = |of: &BoxClient, whose: &str| until(whose, Duration::from_secs(30), || of.settings_page("storage").ok()?.row("worktrees-folder").filter(|row| row.busy.is_none()).cloned());
    let row = place(&b, "B's Storage, from A");
    let folder = two.b.home.join("trees-elsewhere");

    let changed = b.change_setting("storage", &row, json!(folder)).expect("changed from A");
    assert!(matches!(changed, Changed::Done(_)), "B refused the change: {changed:?}");
    // It's B's: B has it, as an app on B reads it, and A's own is as it was.
    assert_eq!(place(&two.on_b(), "B's page, on B").value, Some(json!(folder)));
    assert_ne!(place(&two.app(), "A's own page").value, Some(json!(folder)));
}

/// How sessions start is chosen on A for both, and for B alone from there: B's own page and what
/// B starts a session in go by it.
#[test]
fn how_sessions_start_is_chosen_on_a_for_both_and_for_b_alone() {
    let two = TwoComputers::start();
    let (a, b) = (two.app(), two.on_b());
    let of_b = format!("start:{}", two.b.key);
    let row = |of: &BoxClient, id: &str| of.settings_page("permissions").ok()?.row(id).cloned();
    let is = |of: &BoxClient, id: &str, mode: &str| row(of, id).is_some_and(|row| row.value == Some(json!(mode)));
    let starts = |of: &BoxClient, mode: Approval| of.approval_here().is_ok_and(|here| here.default == mode);
    // (Offered once both have the choices every computer has.)
    let different = until("A to offer B a start of its own", Duration::from_secs(60), || row(&a, "different").filter(|row| row.actions.iter().flat_map(|action| &action.menu).any(|each| each.id == format!("on-{}", two.b.key))));

    let start = row(&a, "start").expect("how sessions start");
    assert!(matches!(a.change_setting("permissions", &start, json!("acceptEdits")), Ok(Changed::Done(_))));
    until("B to start them so too", Duration::from_secs(60), || (is(&b, "start", "acceptEdits") && starts(&b, Approval::AcceptEdits)).then_some(()));

    let different = row(&a, "different").unwrap_or(different);
    a.setting_action_at("permissions", "different", &different.revision, &format!("on-{}", two.b.key)).expect("B different");
    let own = until("B's own row on A", Duration::from_secs(30), || row(&a, &of_b));
    assert_eq!(own.value, Some(json!("acceptEdits")), "as the others until it's changed");
    assert!(matches!(a.change_setting("permissions", &own, json!("askFirst")), Ok(Changed::Done(_))));
    until("only B to ask first", Duration::from_secs(60), || (is(&b, &of_b, "askFirst") && starts(&b, Approval::AskFirst)).then_some(()));
    assert!(is(&a, "start", "acceptEdits") && starts(&a, Approval::AcceptEdits));

    let own = row(&a, &of_b).expect("B's own row");
    a.change_setting("permissions", &own, json!("same")).expect("B as the others");
    until("B to start them as the others again", Duration::from_secs(60), || (row(&a, &of_b).is_none() && starts(&b, Approval::AcceptEdits)).then_some(()));
}

// MARK: A server added to B from the app on A signs in (#5310)

/// The stand-in server on the web that you sign in to (`oauth-mcp.mjs`), its sign-in page named at
/// another address, as a real one's is: stopped with the test.
struct SignInServer {
    child: std::process::Child,
    url: String,
    origin: String,
    page: String,
}

impl SignInServer {
    fn start() -> SignInServer {
        use std::io::BufRead;
        let script = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../protocol/conformance/oauth-mcp.mjs");
        let mut child = std::process::Command::new("node")
            .arg(script)
            .args(["--page", "https://sign-in.example.test/authorize"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("node runs the stand-in server");
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().expect("its output")).read_line(&mut line).expect("its address");
        let said: serde_json::Value = serde_json::from_str(&line).unwrap_or_else(|_| panic!("the stand-in server said {line:?}"));
        let text = |key: &str| said[key].as_str().expect(key).to_owned();
        SignInServer { url: text("url"), origin: text("origin"), page: text("page"), child }
    }

    /// The browser on A, on the sign-in page `opened`: it signs in, and is sent back to the address
    /// the page returns to (on B, where it can't load from A).
    fn sign_in(&self, opened: &str) -> String {
        let query = opened.strip_prefix(&format!("{}?", self.page)).unwrap_or_else(|| panic!("not its sign-in page: {opened}"));
        let (head, _) = get(&format!("{}/authorize?{query}", self.origin));
        assert!(head.lines().next().is_some_and(|status| status.contains(" 302 ")), "its sign-in page answered {head}");
        head.lines().find_map(|line| line.strip_prefix("location: ").or_else(|| line.strip_prefix("Location: "))).expect("where it sends the browser").trim().to_owned()
    }

    /// Its MCP calls, each with the sign-in it came with.
    fn calls(&self) -> Vec<serde_json::Value> {
        let (_, body) = get(&format!("{}/calls", self.origin));
        serde_json::from_str(&body).expect("its calls")
    }
}

impl Drop for SignInServer {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A GET on 127.0.0.1, as a browser would (no redirect followed; HTTP/1.0, so its body is whole):
/// its head and its body.
fn get(url: &str) -> (String, String) {
    use std::io::{Read, Write};
    let rest = url.strip_prefix("http://").expect("an http address");
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let mut stream = std::net::TcpStream::connect(host).expect("reached");
    stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(stream, "GET {path} HTTP/1.0\r\nHost: {host}\r\n\r\n").expect("asked");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("its answer");
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
    (head.to_owned(), body.to_owned())
}

/// The program an agent was given for an MCP server, started with only what it was given.
struct GivenProgram {
    child: std::process::Child,
    said: std::sync::mpsc::Receiver<serde_json::Value>,
}

impl GivenProgram {
    fn start(given: &serde_json::Value) -> Self {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        let text = |value: &serde_json::Value| value.as_str().expect("text").to_owned();
        let mut command = Command::new(given["command"].as_str().expect("the program that reaches it"));
        command.args(given["args"].as_array().into_iter().flatten().map(text)).env_clear()
            .envs(given["env"].as_array().into_iter().flatten().map(|each| (text(&each["name"]), text(&each["value"]))));
        let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the program starts");
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let (say, said) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                if say.send(serde_json::from_str(&line).expect("one message a line")).is_err() { return; }
            }
        });
        Self { child, said }
    }

    /// Its answer to this request.
    fn ask(&mut self, id: u64, method: &str, params: serde_json::Value) -> serde_json::Value {
        use std::io::Write;
        writeln!(self.child.stdin.as_mut().unwrap(), "{}", json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})).expect("asked");
        loop {
            let said = self.said.recv_timeout(Duration::from_secs(60)).unwrap_or_else(|error| panic!("no answer to {method}: {error}"));
            if said["id"] == id { return said; }
        }
    }
}

impl Drop for GivenProgram {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// B's stand-in native agent listens on IPv6, and A's connection layer on IPv4, at the
/// same port (these two boxes run on the same test host). The browser explicitly reaches A;
/// when A forwards the return, it closes its listener first, leaving only B to answer localhost.
#[test]
fn signing_in_to_codex_on_b_from_a_finishes_without_a_paste() {
    use kuvo_box::accounts::Side;
    let two = TwoComputers::start();
    two.agents("B", "agents.browserSignIn", json!([]));
    let b = two.b_from_a();
    let attempt = b.start_sign_in(Side::Agents, "codex-cli", "chatgpt", None, None).expect("native sign-in on B");
    let callback = attempt.return_to_box.as_deref().expect("B names its pending return");
    let local = callback.replace("http://localhost:", "http://127.0.0.1:");
    assert_ne!(local, callback, "the stand-in uses localhost");
    assert!(attempt.paste_address, "the paste fallback remains available");
    let (wrong, _) = get(&format!("{local}?state=wrong&code=fixture-code"));
    assert!(wrong.starts_with("HTTP/1.1 400"));
    let (head, _) = get(&format!("{local}?state=fixture-state&code=fixture-code"));
    assert!(head.starts_with("HTTP/1.1 200"), "A's return page did not load: {head}");
    until("B to finish the sign-in", Duration::from_secs(20), || {
        let status = b.sign_in_status(Side::Agents, "codex-cli", &attempt.id, None).ok()?;
        status.is_complete().then_some(())
    });
}

/// While the person is on Codex's page, the two say little to each other: B answers once there's
/// news, and that A's own wait for the page came to nothing is said on A at once.
#[test]
fn signing_in_to_codex_on_b_from_a_asks_b_only_for_news() {
    use kuvo_box::accounts::{BrowserReturn, Side};
    // (Longer to measure what goes between them.)
    let person = std::env::var("KUVO_TEST_CODEX_PERSON").ok().and_then(|seconds| seconds.parse().ok()).unwrap_or(12);
    let earlier = std::env::var_os("KUVO_TEST_BOX_B").is_some();
    let two = TwoComputers::start();
    two.agents("B", "agents.browserSignIn", json!([]));
    let b = two.b_from_a();
    let follow = |attempt: &str, sent: Arc<std::sync::Mutex<Option<Instant>>>| {
        let (b, attempt) = (b.clone(), attempt.to_owned());
        std::thread::spawn(move || {
            let (mut heard, mut polls) = (None, 0);
            loop {
                std::thread::sleep(Duration::from_secs(1));
                polls += 1;
                let status = b.sign_in_status(Side::Agents, "codex-cli", &attempt, heard.as_ref()).expect("its status");
                if !status.is_pending() || status.browser_return != Some(BrowserReturn::Waiting) {
                    let sent = sent.lock().unwrap().expect("it ended with nothing sent");
                    return (status, polls, sent.elapsed());
                }
                heard = Some(status);
            }
        })
    };
    let back = |callback: &str, code: &str| get(&format!("{}?state=fixture-state&code={code}", callback.replace("http://localhost:", "http://127.0.0.1:"))).0;

    let attempt = b.start_sign_in(Side::Agents, "codex-cli", "chatgpt", None, None).expect("native sign-in on B");
    let sent = Arc::default();
    let followed = follow(&attempt.id, Arc::clone(&sent));
    std::thread::sleep(Duration::from_secs(4));
    *sent.lock().unwrap() = Some(Instant::now());
    assert!(back(attempt.return_to_box.as_deref().unwrap(), "refused").starts_with("HTTP/1.1 400"));
    let (status, _, after) = followed.join().unwrap();
    assert_eq!((status.is_pending(), status.browser_return), (true, Some(BrowserReturn::NotTaken)));
    assert!(status.paste_address, "The rest of what it said last stays.");
    assert!(after < Duration::from_secs(3), "said after {after:?}");
    // Also where it came to nothing between two asks.
    let heard = kuvo_box::accounts::Status { browser_return: Some(BrowserReturn::Waiting), ..status.clone() };
    let asked = Instant::now();
    assert_eq!(b.sign_in_status(Side::Agents, "codex-cli", &attempt.id, Some(&heard)).expect("its status"), status);
    assert!(asked.elapsed() < Duration::from_secs(1), "said after {:?}", asked.elapsed());
    b.cancel_sign_in(Side::Agents, "codex-cli", &attempt.id).expect("given up");

    let mut before = 0;
    until("the two to fall quiet", Duration::from_secs(60), || {
        let now = two.carried_messages("B");
        std::thread::sleep(Duration::from_secs(3));
        before = now;
        (two.carried_messages("B") == now).then_some(())
    });
    let attempt = b.start_sign_in(Side::Agents, "codex-cli", "chatgpt", None, None).expect("started again");
    let sent = Arc::default();
    let followed = follow(&attempt.id, Arc::clone(&sent));
    std::thread::sleep(Duration::from_secs(person));
    *sent.lock().unwrap() = Some(Instant::now());
    assert!(back(attempt.return_to_box.as_deref().unwrap(), "fixture-code").starts_with("HTTP/1.1 200"));
    let (status, polls, after) = followed.join().unwrap();
    assert!(status.is_complete(), "{status:?}");
    let messages = two.carried_messages("B") - before;
    eprintln!("Codex's sign-in on B, {person} s on its page: {polls} status reads, {messages} messages from B, done {after:?} after the page came back");
    assert!(after < Duration::from_secs(4), "said after {after:?}");
    if !earlier {
        assert!(polls <= 3 + person / 20, "{polls} status reads");
    }
}

/// Grok Build on B, never used there: what it needs first takes longer than an answer may. The
/// sign-in is there at once, says what it waits for and opens its page when that comes, with few
/// messages between the computers. Either may be on the release before, whose app polls instead.
#[test]
fn signing_in_to_grok_build_on_b_from_a_while_what_it_needs_still_downloads() {
    use kuvo_box::accounts::Side;
    // (Longer ones to measure what goes between them.)
    let seconds = |name: &str, usual: u64| std::env::var(name).ok().and_then(|seconds| seconds.parse().ok()).unwrap_or(usual);
    let (lasts, person) = (seconds("KUVO_TEST_GROK_LASTS", 10), seconds("KUVO_TEST_GROK_PERSON", 3));
    let earlier = std::env::var_os("KUVO_TEST_BOX_A").is_some() || std::env::var_os("KUVO_TEST_BOX_B").is_some();
    let two = TwoComputers::start();
    two.agents("B", "agents.grokBuild", json!([lasts, person]));
    two.stop_box("B");
    two.start_box("B");
    let b = two.b_from_a();
    until("B to answer again", Duration::from_secs(60), || b.sign_in_accounts().ok());
    // (Until what the two say to each other as they meet is over.)
    let mut before = 0;
    until("the two to fall quiet", Duration::from_secs(60), || {
        let now = two.carried_messages("B");
        std::thread::sleep(Duration::from_secs(3));
        let quiet = two.carried_messages("B") == now;
        before = now;
        quiet.then_some(())
    });
    let asked = std::time::Instant::now();
    let attempt = b.start_sign_in(Side::Agents, "cursor", "browser", None, None).expect("started on B");
    let answered = asked.elapsed();
    let (mut said, mut page, mut polls) = (Vec::new(), attempt.url.clone(), 0);
    let done = until("B to finish the sign-in", Duration::from_secs(lasts + person + 60), || {
        std::thread::sleep(Duration::from_secs(1));
        polls += 1;
        let status = b.sign_in_status(Side::Agents, "cursor", &attempt.id, None).expect("its status");
        if let Some(message) = status.message.clone().filter(|message| said.last() != Some(message)) {
            said.push(message);
        }
        if page.is_empty() && let Some(url) = status.url.clone().filter(|url| !url.is_empty()) {
            page = url;
        }
        (!status.is_pending()).then_some(status)
    });
    assert!(done.is_complete(), "{done:?}");
    assert_eq!(page, "https://cursor.example.test/login?kuvo=1");
    let messages = two.carried_messages("B") - before;
    eprintln!("Grok Build's sign-in on B, {lasts} s of download and {person} s on its page: answered after {answered:?}, {polls} status reads, {messages} messages from B; said {said:?}");
    if !earlier {
        assert!(answered < Duration::from_secs(8), "answered after {answered:?}");
        assert_eq!(said.first().map(String::as_str), Some("Downloading what Grok Build needs…"));
        assert!(polls <= 6, "{polls} status reads");
    }
}

/// #991: B has no OpenCode (the fixture installs none). The server's sign-in is B's box's own: its page opens on A, the address
/// it ends on is pasted back, and B keeps the sign-in; B's agent then reaches the server through
/// B's tools relay, which adds it.
#[test]
fn a_server_added_to_b_from_the_app_on_a_signs_in_on_a_and_an_agent_on_b_uses_it_without_opencode() {
    let two = TwoComputers::start();
    let server = SignInServer::start();
    let b = two.b_from_a();
    let page = b.settings_page("mcp").expect("B's Your Servers, from A");
    let add = page.row("servers").and_then(|row| row.add.clone()).expect("Add Server");
    let was = add.form.as_ref().and_then(|form| form.revision.clone()).expect("its form's revision");
    let values = json!({ "name": "Cloudflare MCP", "runs": "remote", "url": server.url, "oauth": true, "codemode": true });
    let sent = b.setting_form_at("mcp", "servers", &was, "add", values.as_object().unwrap()).expect("added from A");
    let kuvo_box::settings_pages::Sent::Changed(Changed::Done(page)) = sent else { panic!("B refused the server: {sent:?}") };
    // Its sign-in started on B as it was added: its page is for A's browser, and what it returns to
    // (on B) is pasted back.
    let row = page.row("server-Cloudflare-MCP").expect("the server, on B");
    let flow = row.flow.clone().unwrap_or_else(|| panic!("its sign-in didn't start as it was added: {:?}", row.badge));
    assert_eq!(page.started_flow.as_deref(), Some(flow.id.as_str()));
    assert_eq!(flow.state, kuvo_box::settings_pages::FlowState::Waiting);
    assert_eq!(flow.line, "Finish signing in in your browser. If the last page can’t load, copy its address and paste it here.");
    let opens = flow.opens.clone().expect("the page A opens");
    assert!(opens.starts_with(&format!("{}?", server.page)), "{opens}");
    let code = flow.code.clone().expect("a field for the address the page ended on");
    assert_eq!((code.title.as_str(), code.action.as_str()), ("Or paste the address the page ended on", "finish"));

    let back = server.sign_in(&opens);
    assert!(back.starts_with("http://127.0.0.1:") && back.contains("code="), "{back}");
    // Both boxes share one loopback port space in this fixture: B has it, so A's forwarding
    // listener cannot bind it. Paste remains available, but an automatic finish must name the
    // actual flow and the return must have that flow's state.
    let wrong = json!({"code": back, "flowId": "earlier-flow"});
    let refused = b.setting_form_at("mcp", &row.id, &row.revision, "finish", wrong.as_object().unwrap()).expect("wrong flow refused");
    assert!(matches!(refused, kuvo_box::settings_pages::Sent::Refused { .. }));
    let wrong = json!({"code": format!("{back}&state=wrong-state"), "flowId": flow.id});
    let refused = b.setting_form_at("mcp", &row.id, &row.revision, "finish", wrong.as_object().unwrap()).expect("wrong state refused");
    assert!(matches!(refused, kuvo_box::settings_pages::Sent::Refused { .. }));
    let mut pasted = serde_json::Map::new();
    pasted.insert("code".into(), json!(back));
    let sent = b.setting_form_at("mcp", &row.id, &row.revision, "finish", &pasted).expect("pasted on A");
    assert!(matches!(sent, kuvo_box::settings_pages::Sent::Changed(Changed::Done(_))), "B didn't take the address: {sent:?}");
    // Signed in on B: its tools listed there with the sign-in.
    let done = until("B to sign in to the server", Duration::from_secs(60), || {
        let page = two.on_b().settings_page("mcp").ok()?;
        let row = page.row("server-Cloudflare-MCP")?.clone();
        (row.flow.as_ref().is_some_and(|flow| flow.state == kuvo_box::settings_pages::FlowState::Done) && row.badge.as_ref().is_some_and(|badge| badge.words == "Connected")).then_some(row)
    });
    assert_eq!(done.flow.expect("its flow").line, "Signed in. The agent can use its tools now.");
    let signed = server.calls().iter().find(|call| call["method"] == "tools/list").and_then(|call| call["authorization"].as_str().map(str::to_owned)).expect("its tools, listed with the sign-in");
    assert!(signed.starts_with("Bearer "), "{signed}");

    // A conversation on B: its agent is given the server through B's relay, and reaches it there.
    let session = "ses_mcpSignedIn";
    two.agents("B", "agents.seed", json!([session, { "directory": two.b.home }]));
    two.agents("B", "agents.script", json!(["Look at my zones", [{ "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Looking" } } }]]));
    until("B to list the conversation", Duration::from_secs(30), || b.where_is(session).ok());
    let delivery = DeliveryBox::new(two.app(), Some(two.b.key.clone()));
    delivery.send(session, &Draft::new(BoxClient::new_id(), "Look at my zones"), None).expect("sent from A");
    let given = until("B's agent to be given the server", Duration::from_secs(60), || {
        let heard = two.agents("B", "agents.heard", json!([]));
        heard.as_array()?.iter().rev().find_map(|line| {
            line["message"]["params"]["mcpServers"].as_array()?.iter().find(|server| server["name"] == "Cloudflare-MCP").cloned()
        })
    });
    // A program of B's Kuvo, which reaches it by B's private socket: no address, and not the sign-in.
    let told = given.to_string();
    assert!(given["url"].is_null() && !told.contains(&server.origin), "it was given the server's address");
    assert!(!told.contains(signed.trim_start_matches("Bearer ")), "the agent is never given the sign-in itself");
    let mut program = GivenProgram::start(&given);
    let listed_before = server.calls().iter().filter(|call| call["method"] == "tools/list").count();
    let started = program.ask(0, "initialize", json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"agent","version":"1"}}));
    assert!(started["result"].is_object(), "{started}");
    let listed = program.ask(1, "tools/list", json!({}));
    assert!(listed["result"]["tools"].as_array().is_some_and(|tools| tools.iter().any(|tool| tool["name"] == "list_zones")), "{listed}");
    let calls = server.calls();
    let through = calls.iter().filter(|call| call["method"] == "tools/list").collect::<Vec<_>>();
    assert_eq!(through.len(), listed_before + 1, "{calls:?}");
    assert!(through.last().unwrap()["authorization"].as_str().is_some_and(|said| said.starts_with("Bearer ")), "{calls:?}");
}

/// Settings' search (#5285): each computer's box finds what's on its own settings, and B's is
/// asked from A as Settings reaches it.
#[test]
fn bs_settings_are_searched_by_b_from_the_app_on_a() {
    let two = TwoComputers::start();
    // Only B's new worktrees go in a folder of that name.
    let app = two.app();
    let b = two.b_from_a();
    b.connect().expect("B's kuvo/info, from A");
    two.trees_of_b();
    let searched = until("B to find its folder", Duration::from_secs(30), || b.settings_search("TREES-of-b").ok().filter(|searched| searched.found.iter().any(|found| found.section == "storage" && found.row.as_deref() == Some("worktrees-folder"))));
    let found = searched.found;
    let place = found.iter().find(|found| found.row.as_deref() == Some("worktrees-folder")).unwrap();
    assert!(place.line.as_deref().is_some_and(|line| line.ends_with("trees-of-b")), "{place:?}");
    // A's own box finds nothing of B's, and a section by its own words.
    let here = app.settings_search("trees-of-b").expect("A's search");
    assert_eq!(here.found, Vec::new());
    let mode = two.app().settings_search("full access").expect("A's search");
    assert!(mode.found.iter().any(|found| found.section == "permissions" && found.row.is_none()));
}

// MARK: B switched off and on, with its conversation open in the app on A (#5325)

/// How long A's list of computers may take to say B is away: about 40 s, with room for a busy
/// test machine.
const AWAY_WITHIN: Duration = Duration::from_secs(75);
/// How much later than the list the open conversation may say it: one read on its timer, with
/// room for a busy test machine.
const AS_THE_LIST: Duration = Duration::from_secs(10);

#[test]
fn a_conversation_on_b_open_in_the_app_on_a_says_b_is_away_as_the_list_does_and_goes_on_once_its_back() {
    let two = TwoComputers::start();
    let session = "ses_awayAndBackOnB";
    two.agents("B", "agents.seed", json!([session, { "directory": two.b.home }]));
    two.agents("B", "agents.script", json!(["sent while B was off", [words("Back on B.")]]));
    // Opened as the app on A opens another computer's conversation: through A's box, which keeps
    // its last copy for while B is away.
    let app = two.app();
    until("A to list the conversation on B", Duration::from_secs(30), || app.where_is(session).ok().filter(|location| matches!(location, kuvo_box::messages::Location::Peer { .. })));
    let follow = app.follow_conversation(session, FollowTiming::default());
    let mut shown: Option<Conversation> = None;
    let take = |shown: &mut Option<Conversation>| {
        while let Ok(update) = follow.updates().try_recv() {
            match update {
                ConversationUpdate::Conversation(conversation) => *shown = Some(conversation),
                ConversationUpdate::Gone(refusal) => panic!("the conversation on B is gone from A: {refusal:?}"),
                ConversationUpdate::Failed(_) | ConversationUpdate::EarlierFailed(_) => {}
            }
        }
    };
    until("the conversation on B to open in the app on A", Duration::from_secs(30), || {
        take(&mut shown);
        shown.as_ref().filter(|conversation| conversation.away.is_none()).map(|_| ())
    });

    // B switched off: the open conversation says so, as A's list of computers does.
    two.stop_box("B");
    let listed_away = || app.computers().ok()?.into_iter().find(|row| row.key == two.b.key && row.reach == "away");
    let (mut listed, mut said) = (None, None);
    until("A's list and the open conversation to say B isn't answering", AWAY_WITHIN, || {
        take(&mut shown);
        let now = std::time::Instant::now();
        if listed.is_none() {
            listed = listed_away().map(|row| (now, row.name));
        }
        said = said.or_else(|| shown.as_ref().and_then(|conversation| conversation.away.as_ref()).map(|_| now));
        listed.as_ref().zip(said).map(|_| ())
    });
    let ((listed, name), said) = (listed.unwrap(), said.unwrap());
    assert!(said <= listed + AS_THE_LIST, "the conversation said B is away {:?} after the list did", said - listed);
    let away = shown.as_ref().and_then(|conversation| conversation.away.clone()).unwrap();
    // The mixed-version setup names B "Lab". The chat must match the list.
    assert_eq!(away.computer.id, two.b.key, "{away:?}");
    assert_eq!(away.computer.name, name, "{away:?}");

    // Sent meanwhile: it waits on A, said not sent yet (#5281).
    let delivery = DeliveryBox::new(app.clone(), Some(two.b.key.clone()));
    let sent = delivery.send(session, &Draft::new(BoxClient::new_id(), "sent while B was off"), None).expect("kept on A");
    assert!(matches!(sent, Sent::Pending { .. }), "it can't reach B yet: {sent:?}");
    let line = until("the queue to say it's not sent yet", Duration::from_secs(30), || delivery.queue(session).ok()?.delivery_line);
    assert!(line.starts_with("Not sent yet"), "{line}");
    take(&mut shown);
    assert!(shown.as_ref().is_some_and(|conversation| conversation.away.is_some()), "still away");

    // B switched on again: the line goes, the message reaches it, and its reply streams in on A.
    two.start_box("B");
    until("the open conversation to say B is back", AWAY_WITHIN, || {
        take(&mut shown);
        shown.as_ref().filter(|conversation| conversation.away.is_none()).map(|_| ())
    });
    until("B's reply to the message sent while it was off, in the app on A", Duration::from_secs(60), || {
        take(&mut shown);
        shown.as_ref().and_then(last_words).filter(|words| words == "Back on B.").map(|_| ())
    });
    until("nothing to wait on A any more", Duration::from_secs(30), || delivery.queue(session).ok().filter(|queue| queue.delivery_line.is_none()).map(|_| ()));
}

// MARK: A message written while B is away says it isn't sent yet (#5281)

/// A message for a conversation on B, written on A while B is off: A's box keeps it and the app on
/// A reads, with it, the box's words for where it is ("Not sent yet · waiting to reach B"), the
/// line the app draws under it. B back, it goes, and the line with it.
#[test]
fn a_message_written_while_b_is_away_says_not_sent_yet_until_b_is_back() {
    let two = TwoComputers::start();
    let session = "ses_notSentYet";
    let words = |text: &str| json!({ "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } } });
    two.agents("B", "agents.seed", json!([session, { "directory": two.b.home }]));
    two.agents("B", "agents.script", json!(["Before B went", [words("On it")]]));
    let b = two.b_from_a();
    until("B to list the conversation", Duration::from_secs(30), || b.where_is(session).ok());
    let delivery = DeliveryBox::new(two.app(), Some(two.b.key.clone()));
    // (One sent while B answers, so A knows where the conversation is.)
    delivery.send(session, &Draft::new(BoxClient::new_id(), "Before B went"), None).expect("sent from A");
    until("the first message to reach B", Duration::from_secs(30), || {
        delivery.queue(session).ok().filter(|queue| queue.items.as_ref().is_some_and(|items| items.is_empty())).map(|_| ())
    });

    two.stop_box("B");
    let id = BoxClient::new_id();
    delivery.send(session, &Draft::new(id.clone(), "Written while B is away"), None).expect("A takes it at once");
    // (While a try is on its way the box says it waits for B to confirm it; between tries, that
    // it isn't sent yet.)
    let mut last = None;
    until("A's box to say the message isn't sent yet", Duration::from_secs(90), || {
        let queue = delivery.queue(session).ok()?;
        last = queue.items?.into_iter().find(|item| item.id == id)?.delivery_line;
        last.as_deref().filter(|line| line.starts_with("Not sent yet · waiting to reach ")).map(|_| ())
    });

    two.start_box("B");
    until("the line to go once B is back", Duration::from_secs(120), || {
        let queue = delivery.queue(session).ok()?;
        queue.items?.iter().all(|item| item.id != id || item.delivery_line.is_none()).then_some(())
    });
}

// MARK: A late Stop

/// Stop pressed in the app on A as a turn on B ended, and reaching B once the message that waited
/// has a turn of its own: that turn goes on to its end, what still waits is held as after any
/// Stop until Resume, and each message reaches B's agent once.
#[test]
fn a_stop_from_a_reaching_b_after_the_next_turn_began_leaves_that_turn_running() {
    let two = TwoComputers::start();
    let session = "ses_lateStopOnB";
    two.agents("B", "agents.seed", json!([session, { "directory": two.b.home }]));
    two.agents("B", "agents.script", json!(["the first", [words("One."), { "until": "end-first" }]]));
    two.agents("B", "agents.script", json!(["the second", [words("Two."), { "until": "end-second" }, words(" And done.")]]));
    two.agents("B", "agents.script", json!(["the third", [words("Three.")]]));
    let b = two.b_from_a();
    until("B to list the conversation", Duration::from_secs(30), || b.where_is(session).ok());
    let follow = b.follow_conversation(session, FollowTiming::default());
    let mut shown: Option<Conversation> = None;
    let take = |shown: &mut Option<Conversation>| {
        while let Ok(update) = follow.updates().try_recv() {
            if let ConversationUpdate::Conversation(conversation) = update {
                *shown = Some(conversation);
            }
        }
    };
    let says = |shown: &Option<Conversation>, text: &str| shown.as_ref().is_some_and(|now| now.running && last_words(now).as_deref() == Some(text));
    let delivery = DeliveryBox::new(two.app(), Some(two.b.key.clone()));
    let first = BoxClient::new_id();
    delivery.send(session, &Draft::new(first.clone(), "the first"), None).expect("sent from A");
    until("the first turn in the app on A", Duration::from_secs(30), || {
        take(&mut shown);
        says(&shown, "One.").then_some(())
    });
    // What the app's Stop names: the turn on screen.
    let on_screen = shown.as_ref().and_then(|now| now.turn.clone());
    for text in ["the second", "the third"] {
        let mut draft = Draft::new(BoxClient::new_id(), text);
        draft.delivery = kuvo_box::Delivery::Queue;
        delivery.send(session, &draft, None).expect("sent from A");
    }
    until("both to wait on B", Duration::from_secs(30), || b.queue(session).ok()?.items.filter(|items| items.len() == 2));
    until("A's outbox to clear", Duration::from_secs(30), || delivery.queue(session).ok()?.items.filter(Vec::is_empty));
    // Reopening while B's reply is still in flight must not say the queue is empty.
    two.pause_b_to_a(true);
    let queue = delivery.follow_queue(session);
    let outbox = until("A's first local reading", Duration::from_secs(30), || queue.updates().try_recv().ok());
    two.pause_b_to_a(false);
    let kuvo_box::follow::Followed::Now(local) = outbox else { panic!("{outbox:?}") };
    assert!(local.items.is_none(), "A doesn't know what waits at B yet: {local:?}");
    until("both messages in the resumed queue", Duration::from_secs(30), || {
        let kuvo_box::follow::Followed::Now(read) = queue.updates().try_recv().ok()? else { return None };
        read.items.filter(|items| items.len() == 2)
    });
    drop(queue);
    two.agents("B", "agents.go", json!(["end-first"]));
    until("the second turn in the app on A", Duration::from_secs(30), || {
        take(&mut shown);
        says(&shown, "Two.").then_some(())
    });

    b.stop_session(session, on_screen.as_deref(), &[]).expect("Stop is taken");
    two.agents("B", "agents.go", json!(["end-second"]));
    until("the second turn to end by itself", Duration::from_secs(30), || {
        take(&mut shown);
        shown.as_ref().filter(|now| !now.running && last_words(now).as_deref() == Some("Two. And done.")).map(|_| ())
    });
    assert_eq!(on_screen.as_deref(), Some(first.as_str()), "a turn goes by the message that began it");
    // (A read of the queue answers what its last one saw, and looks again.)
    until("only the third to wait", Duration::from_secs(30), || b.queue(session).ok()?.items.filter(|items| items.len() == 1));
    assert!(b.queue(session).expect("B's queue").paused, "Stop holds what waits");

    b.resume_queue(session).expect("Resume is taken");
    until("the third turn, once resumed", Duration::from_secs(30), || {
        take(&mut shown);
        shown.as_ref().filter(|now| !now.running && last_words(now).as_deref() == Some("Three.")).map(|_| ())
    });
    let prompts = two.agents("B", "agents.prompts", json!([]));
    for text in ["the first", "the second", "the third"] {
        let told = prompts.as_array().unwrap().iter().filter(|prompt| prompt.as_str().unwrap().contains(text)).count();
        assert_eq!(told, 1, "{text}: {prompts}");
    }
}

// MARK: A letter from a starter or Chief on another computer says so (#5589)

/// What the box in `home` last heard of the agents of the computer `key`: the whole file, and what
/// changed since.
fn announced(home: &std::path::Path, key: &str) -> Option<serde_json::Value> {
    let whole: serde_json::Value = serde_json::from_slice(&std::fs::read(home.join("run/peer-agents.json")).ok()?).ok()?;
    let mut entry = whole[key].to_string().into_bytes();
    let changes = std::fs::read_to_string(home.join("run/peer-agents-changes.jsonl")).unwrap_or_default();
    for line in changes.lines().filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok()).filter(|line| line["key"] == key) {
        entry = match line["delta"]["pieces"].as_array() {
            None => line["whole"].to_string().into_bytes(),
            Some(pieces) => {
                let mut now = vec![];
                for piece in pieces {
                    match piece.as_str() {
                        Some(text) => now.extend_from_slice(text.as_bytes()),
                        None => now.extend_from_slice(entry.get(piece[0].as_u64()? as usize..piece[1].as_u64()? as usize)?),
                    }
                }
                now
            }
        };
    }
    serde_json::from_slice(&entry).ok()
}

/// Letters from A, left in A's outbox as send_message leaves them, reach conversations on B with
/// the header marks one written on B would have: its starter's, told from the recipient's own marks
/// (it reports to its starter by itself), and Chief's, told from the bots A announces. One from
/// anyone else is only named.
#[test]
fn a_letter_from_a_starter_or_chief_on_a_is_marked_so_on_b() {
    let two = TwoComputers::start();
    let (lead, chief, someone) = ("ses_leadOnA", "ses_chiefOnA", "ses_someoneOnA");
    let (started, plain) = ("ses_startedFromA", "ses_plainOnB");
    for (session, title) in [(lead, "Lead"), (someone, "Someone")] {
        two.agents("A", "agents.seed", json!([session, { "title": title, "directory": two.a.home }]));
    }
    // Chief of this setup, on A, as a fresh setup makes it.
    let setup = two.app().setup_view().expect("A's setup").setup.expect("A is in a setup");
    let id = "bot_primary0123456789abcdef0123";
    let folder = two.a.home.join("bots").join(id);
    std::fs::create_dir_all(&folder).unwrap();
    let at = "2026-10-01T09:00:00Z";
    let look = json!({ "color": "sky", "shape": "gem", "face": "wink" });
    std::fs::write(folder.join("bot.json"), json!({ "kuvo": 1, "id": id, "name": "Chief", "job": "Your main bot", "look": look, "created": at, "updated": at, "primarySetup": setup }).to_string()).unwrap();
    std::fs::write(folder.join("session"), chief).unwrap();
    std::fs::write(folder.join("MEMORY.md"), "# Chief's memory\n").unwrap();
    std::fs::write(folder.join("via"), "bridge").unwrap();
    two.agents("A", "agents.seed", json!([chief, { "title": "Chief", "directory": folder, "metadata": { "kuvo": { "bot": id } } }]));
    let marks = json!({ "kuvo": { "startedBy": lead, "wake": ["finished"] } });
    two.agents("B", "agents.seed", json!([started, { "title": "Started", "directory": two.b.home, "metadata": marks }]));
    two.agents("B", "agents.seed", json!([plain, { "title": "Plain", "directory": two.b.home }]));
    let b = two.b_from_a();
    for session in [started, plain] {
        until("B to list its conversations", Duration::from_secs(30), || b.where_is(session).ok());
    }
    // (B tells who wrote a letter from what A announced: all three, Chief as Chief of the setup.)
    until("B to hear A's agents", Duration::from_secs(60), || {
        let said = announced(&two.b.home, &two.a.key)?;
        let list = said["list"].as_array()?;
        let row = |session: &str| list.iter().find(|row| row["session"] == session);
        (row(lead).is_some() && row(someone).is_some() && row(chief)?["primarySetup"] == setup.as_str()).then_some(())
    });
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let sending = two.a.home.join("run/outbox/sending");
    std::fs::create_dir_all(&sending).unwrap();
    for (id, from, to, text) in [
        ("ltr_fromItsStarter", lead, started, "From your starter."),
        ("ltr_fromChief", chief, plain, "From Chief."),
        ("ltr_fromSomeone", someone, plain, "From someone."),
    ] {
        let letter = json!({ "from": from, "to": to, "text": text, "peer": two.b.key, "wait": false, "delivery": "now", "at": at });
        std::fs::write(sending.join(format!("{id}.json")), letter.to_string()).unwrap();
    }
    let expected = [
        format!("[Message from Lead · {lead}] (Your starter: your last reply reaches them.)\n\nFrom your starter."),
        format!("[Message from Chief · {chief}] (Chief, the user's main bot. To answer, use send_message to {chief}.)\n\nFrom Chief."),
        format!("[Message from Someone · {someone}] (To answer, use send_message to {someone}.)\n\nFrom someone."),
    ];
    let mut prompts = Vec::new();
    until("the three letters to reach B's conversations", Duration::from_secs(90), || {
        prompts = two.agents("B", "agents.prompts", json!([])).as_array().cloned().unwrap_or_default();
        let has = |text: &str| prompts.iter().any(|prompt| prompt.as_str().is_some_and(|prompt| prompt.contains(text)));
        ["From your starter.", "From Chief.", "From someone."].iter().all(|text| has(text)).then_some(())
    });
    for header in &expected {
        assert!(
            prompts.iter().any(|prompt| prompt.as_str().is_some_and(|prompt| prompt.contains(header.as_str()))),
            "B's agent never read {header:?}: {prompts:?}"
        );
    }
}

#[test]
fn a_chat_on_a_reads_only_the_named_item_on_b() {
    use kuvo_box::work_queue::{ItemChange, NewItem};
    let two = TwoComputers::start();
    let b = two.on_b();
    let add = |title: &str| b.add_work_item(&NewItem { title: title.into(), ..Default::default() }).unwrap();
    let item = add("Read the draft");
    add("Unrelated");
    let remote = two.b_from_a();
    let read = || remote.work_queue_items("usr_you", &[item.number.unwrap()]).unwrap().items;
    let first = read();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].id, item.id);
    assert_eq!(first[0].status, "todo");
    b.change_work_item(&item.id, &ItemChange { status: Some("done".into()), ..Default::default() }).unwrap();
    until("B to show the changed status on A", Duration::from_secs(30), || {
        read().iter().any(|row| row.id == item.id && row.status == "done").then_some(())
    });
}

// MARK: Nothing in another computer's Work Queue is cut (#5334)

/// B kept 300 Done items labelled X and 2,000 open ones before the update. Once B has sent them to
/// A, the main (#5340), the app on A lists every one of the Done ones in X's list, a page at a time
/// as it's scrolled, never cut (#5334), and its counts are the real ones: 300 Done, 2,000 open.
#[test]
fn every_done_item_on_b_is_listed_on_a_page_by_page_with_its_real_counts() {
    use std::collections::HashSet;
    use kuvo_box::work_queue::{Narrow, PAGE};
    let two = TwoComputers::start();
    let on_b = two.on_b();
    let (_, made) = on_b.add_label("X", None).expect("a label made on B");
    let label = made.expect("B names the label it made").id;
    until("B to list label X", Duration::from_secs(30), || on_b.work_queue_view().ok()?.labels.iter().any(|each| each.id == label).then_some(()));

    two.stop_box("B");
    let stamp = |at: u64| json!({ "at": 1_760_000_000_000u64 + at, "by": { "user": true } });
    let items: Vec<_> = (0..2_300u64).map(|at| {
        let done = at < 300;
        let mut item = json!({
            "id": format!("wqi_{at:020}"), "owner": "usr_you", "number": 5_001 + at,
            "title": format!("{} item {at} {}", if done { "Done" } else { "Open" }, "of a long list ".repeat(11)),
            "status": if done { "done" } else { "todo" }, "priority": "normal", "order": at,
            "labels": if done { json!([label]) } else { json!([]) },
            "created": stamp(at), "updated": stamp(at),
        });
        if done {
            item["doneAt"] = json!(1_760_000_000_000u64 + at);
        }
        item
    }).collect();
    two.saved_queue("B", "queue.saveItems", json!(["usr_you", items]));
    two.start_box("B");

    let app = two.app();
    // (B's items, sent to A and kept there.)
    let from_b = |items: &[kuvo_box::work_queue::Item]| items.iter().filter(|item| item.id.starts_with("wqi_000") && item.computer.is_none()).count();
    // The whole queue on A: B's open items counted whole, though the first page lists 100.
    let mut last = None;
    let whole = until("A to count B's queue", Duration::from_secs(120), || {
        let said = app.work_queue_view().ok()?;
        last = Some((said.counts.open, said.counts.statuses.get("done").copied()));
        (from_b(&said.items) > 0 && said.counts.open == 2_000).then_some(said)
    });
    assert_eq!(whole.counts.statuses.get("todo"), Some(&2_000), "B's open items, counted on A (last {last:?})");
    assert_eq!(whole.counts.statuses.get("done"), Some(&300), "B's Done items, counted on A");
    assert_eq!(whole.counts.labels.get(&label), Some(&300), "X's count on A");
    assert_eq!(whole.items.iter().filter(|item| item.status == "todo").count(), PAGE, "a page of what's open");
    assert_eq!(whole.more.get("todo"), Some(&(2_000 - PAGE)), "the rest of what's open, said");

    // X's list on A: every Done item, a page at a time.
    let mut by = Narrow { labels: vec![label.clone()], ..Narrow::default() };
    let mut said = app.work_queue_narrowed(&by).expect("X's list on A");
    assert_eq!(said.counts.statuses.get("done"), Some(&300), "X's Done count on A");
    let mut seen = HashSet::new();
    loop {
        let done: Vec<_> = said.items.iter().filter(|item| item.status == "done").collect();
        assert!(done.iter().all(|item| item.labels.contains(&label)), "only X's items");
        seen.extend(done.iter().map(|item| item.id.clone()));
        let Some(more) = said.more.get("done").copied().filter(|more| *more > 0) else { break };
        assert_eq!(done.len() + more, 300, "what's listed and what's said to be more are all of it");
        by.more.insert("done".into(), done.len() + PAGE);
        said = app.work_queue_narrowed(&by).expect("X's list further down");
    }
    assert_eq!(seen.len(), 300, "every Done item of X's, listed on A");
}

// MARK: The Work Queue on the main (#5340)

/// A is the main. An item added on B is made and numbered on A, and B lists it from its copy of A's
/// queue. With A off, B still lists A's items, and one added on B shows at once, waiting for A
/// without a number; once A is back it's made there and numbered.
#[test]
fn an_item_added_on_b_is_kept_on_the_main_and_one_added_while_the_main_is_off_waits_for_it() {
    use kuvo_box::work_queue::NewItem;
    let two = TwoComputers::start();
    let (on_b, app) = (two.on_b(), two.app());
    let made = on_b.add_work_item(&NewItem { title: "Made on B".into(), ..NewItem::default() }).expect("added on B");
    let on_a = until("A to keep the item made on B", Duration::from_secs(30), || {
        app.work_queue_view().ok()?.items.into_iter().find(|item| item.id == made.id)
    });
    assert!(on_a.computer.is_none(), "kept on A, the main, not on B: {:?}", on_a.computer);
    assert!(on_a.number.is_some(), "numbered on A");
    let copied = until("B to list it from its copy", Duration::from_secs(30), || {
        on_b.work_queue_view().ok()?.items.into_iter().find(|item| item.id == made.id && item.number.is_some())
    });
    assert!(copied.computer.is_none() && copied.waiting_for.is_none(), "B lists A's item as one of the queue's");
    assert!(two.saved_queue("B", "queue.savedItem", json!([made.id])).is_null(), "B keeps no item of its own for it");

    two.stop_box("A");
    let waiting = on_b.add_work_item(&NewItem { title: "Made while A is off".into(), ..NewItem::default() }).expect("added on B while A is off");
    assert!(waiting.waiting_for.is_some(), "it waits for A: {waiting:?}");
    assert!(waiting.number.is_none(), "its number comes from A");
    let said = on_b.work_queue_view().expect("B's list while A is off");
    assert!(said.items.iter().any(|item| item.id == made.id), "B still lists A's items");
    let listed = said.items.iter().find(|item| item.id == waiting.id).expect("the waiting item, listed on B");
    assert!(listed.waiting_for.is_some() && listed.number.is_none(), "listed as waiting for A");

    two.start_box("A");
    let landed = until("the waiting item to be made on A", Duration::from_secs(90), || {
        on_b.work_queue_view().ok()?.items.into_iter().find(|item| item.id == waiting.id && item.waiting_for.is_none() && item.number.is_some())
    });
    assert!(landed.number > on_a.number, "numbered after the first");
    until("A to keep it", Duration::from_secs(30), || {
        app.work_queue_view().ok()?.items.into_iter().find(|item| item.id == waiting.id && item.computer.is_none())
    });
}

/// Each computer has items of its own and their attachments, as one that kept its own list before it
/// joined: A, the main, starts while B is off; once B is back it sends its items to A. One list on
/// the main, numbers kept, the attachment there, the conversation link naming B, and the item both
/// had keeps its newer change. B lists everything from its copy.
#[test]
fn each_computers_own_items_end_up_in_one_list_on_the_main() {
    let two = TwoComputers::start();
    two.stop_box("B");
    two.stop_box("A");
    let item = |letter: &str| format!("wqi_{}", letter.repeat(20));
    let stamp = |at: u64| json!({"at": at, "by": {"user": true}});
    let row = |letter: &str, number: u64, title: &str, at: u64| {
        json!({"id": item(letter), "owner": "usr_you", "title": title, "body": "", "status": "todo",
            "order": number, "labels": [], "notes": [], "files": [], "links": [], "sessions": [],
            "number": number, "created": stamp(1_700_000_000_000), "updated": stamp(at)})
    };
    let plan = b"What B kept with its item.\n".to_vec();
    let mut on_b = row("b", 202, "Kept on B before the update", 1_700_000_100_000);
    on_b["files"] = json!([{"name": "plan.txt", "size": plan.len(), "type": "text/plain", "at": 1_700_000_100_000u64}]);
    on_b["sessions"] = json!([{"session": "ses_onbconversation1", "since": 1_700_000_100_000u64}]);
    // Each computer's own queue, no copy of the main's, nothing waiting.
    let lay_out = |on: &str, rows: Vec<serde_json::Value>| {
        for gone in ["copy", "main", "moved"] {
            two.saved_queue(on, "queue.saveState", json!([gone]));
        }
        two.saved_queue(on, "queue.saveItems", json!(["usr_you", [], "copy"]));
        two.saved_queue(on, "queue.saveItems", json!(["usr_you", rows]));
    };
    lay_out("A", vec![row("a", 201, "Kept on A before the update", 1_700_000_100_000), row("s", 203, "Older title on A", 1_700_000_100_000)]);
    lay_out("B", vec![on_b, row("s", 203, "Newer title from B", 1_700_000_200_000)]);
    let files = two.b.home.join("run/work-queue/files").join(item("b"));
    std::fs::create_dir_all(&files).unwrap();
    std::fs::write(files.join("plan.txt"), &plan).unwrap();

    two.start_box("A");
    let app = two.app();
    until("A to list its own items", Duration::from_secs(30), || {
        let said = app.work_queue_view().ok()?;
        said.items.iter().any(|listed| listed.id == item("a")).then_some(())
    });

    two.start_box("B");
    let said = until("A, the main, to list B's items once B is back", Duration::from_secs(90), || {
        let said = app.work_queue_view().ok()?;
        let shared = said.items.iter().find(|listed| listed.id == item("s"))?;
        (said.items.iter().any(|listed| listed.id == item("b") && listed.computer.is_none()) && shared.title == "Newer title from B").then_some(said)
    });
    let listed = |letter: &str| said.items.iter().filter(|listed| listed.id == item(letter)).collect::<Vec<_>>();
    for (letter, number) in [("a", 201), ("b", 202), ("s", 203)] {
        let rows = listed(letter);
        assert_eq!(rows.len(), 1, "{letter} is listed once on A: {rows:?}");
        assert_eq!(rows[0].number, Some(number), "{letter} keeps its number");
        assert!(rows[0].computer.is_none(), "{letter} is kept on A, the main");
    }
    assert_eq!(app.work_item_file(&item("b"), "plan.txt").expect("B's attachment, read on A"), plan);
    let moved = two.saved_queue("A", "queue.savedItem", json!([item("b")]));
    assert_eq!(moved["id"], item("b"), "B's item in A's queue");
    assert_eq!(moved["sessions"][0]["session"], "ses_onbconversation1", "its conversation link is kept");
    assert_eq!(moved["sessions"][0]["computer"], two.b.key.as_str(), "and names the computer the conversation is on");

    let on_b = two.on_b();
    until("B to list every item from its copy of the main's", Duration::from_secs(30), || {
        let said = on_b.work_queue_view().ok()?;
        ["a", "b", "s"].iter().all(|letter| said.items.iter().filter(|listed| listed.id == item(letter) && listed.number.is_some()).count() == 1).then_some(())
    });
    until("B to note its items went to the main", Duration::from_secs(30), || {
        (!two.saved_queue("B", "queue.savedState", json!(["moved"])).is_null()).then_some(())
    });
    assert_eq!(two.saved_queue("B", "queue.savedRows", json!([])), json!([]), "B keeps no items of its own then");

    // A's box starts again: B's item is still on the main, as it was, with its number and its file.
    two.stop_box("A");
    two.start_box("A");
    let said = until("A to list its items again once its box is back", Duration::from_secs(60), || {
        app.work_queue_view().ok().filter(|said| said.items.iter().any(|listed| listed.id == item("a")))
    });
    let rows: Vec<_> = said.items.iter().filter(|listed| listed.id == item("b")).collect();
    assert_eq!(rows.len(), 1, "B's item is still listed once on A after A's box restarted: {rows:?}");
    assert_eq!(rows[0].number, Some(202), "and keeps its number");
    let again = two.saved_queue("A", "queue.savedItem", json!([item("b")]));
    assert_eq!(again, moved, "B's item on A's disk as it was");
    assert_eq!(app.work_item_file(&item("b"), "plan.txt").expect("B's attachment, read on A after the restart"), plan);
}

// MARK: Another computer's outputs are asked for, never copied (#5206)

/// The processor time computer `home`'s box has had so far (seconds).
fn box_cpu_seconds(home: &std::path::Path) -> f64 {
    let record: serde_json::Value = serde_json::from_slice(&std::fs::read(home.join("run/serve.json")).unwrap()).unwrap();
    let pid = record["pid"].as_u64().expect("its pid").to_string();
    let out = std::process::Command::new("ps").args(["-o", "time=", "-p", &pid]).output().unwrap();
    String::from_utf8(out.stdout).unwrap().trim().split(':').fold(0.0, |total, part| total * 60.0 + part.parse::<f64>().unwrap())
}

/// Until the box in `home` has settled: two seconds in a row with under a tenth of a second of
/// processor time in each. Panics if it's still busy after `limit`.
fn box_settled(home: &std::path::Path, limit: Duration) {
    let deadline = std::time::Instant::now() + limit;
    let (mut last, mut quiet) = (box_cpu_seconds(home), 0);
    while quiet < 2 {
        std::thread::sleep(Duration::from_secs(1));
        let now = box_cpu_seconds(home);
        quiet = if now - last < 0.1 { quiet + 1 } else { 0 };
        assert!(quiet == 2 || std::time::Instant::now() < deadline, "the box was still busy after {limit:?}: {:.2}s of processor time in its last second", now - last);
        last = now;
    }
}

/// B's conversation made more outputs than fit in a whole copy. The app on A lists every one of them, a page at a time,
/// each page asked of B as it's shown (filtered and ordered there), never a copy of them all (too
/// large for any mail, so A showed none of them); and B stays quiet meanwhile. A search reaches
/// both computers, and names B when it's away (#5206).
#[test]
fn bs_outputs_are_paged_on_a_and_searched_on_both_with_b_named_when_away() {
    use std::collections::HashSet;
    // More than 50,000 outputs, including a partial last page.
    const MADE: usize = 50_001;
    let two = TwoComputers::start();
    let session = "ses_manyOutputsOnB";
    two.agents("B", "agents.seed", json!([session, { "directory": two.b.home }]));
    two.stop_box("B");
    two.stop_box("A");
    let mut on_b: Vec<(String, &str)> = (0..MADE).map(|n| (format!("/scratch/b/out/made-{n:05}.txt"), session)).collect();
    on_b.insert(MADE / 2, ("/scratch/b/notes/Quarterly Report on B.md".to_owned(), "ses_elsewhereOnB"));
    two.saved_outputs("B", &on_b);
    two.saved_outputs("A", &[("/scratch/a/notes/quarterly report on A.md".to_owned(), "ses_onA")]);
    two.start_box("A");
    two.start_box("B");

    let app = two.app();
    let from_b = |row: &kuvo_box::artifacts::Artifact| row.computer.as_ref().is_some_and(|computer| computer.id == two.b.key);
    // An unanswered computer has no rows or cursor. Wait for its answer to this
    // same page before treating a missing cursor as the end of the conversation.
    let read_page = |before: Option<&str>| {
        use kuvo_box::artifacts::OutputsState;
        until("B to answer the outputs page", Duration::from_secs(120), || {
            let page = match app.session_outputs(session, before) {
                Ok(page) => page,
                Err(_) if before.is_none() => return None, // A is restarting too.
                Err(error) => panic!("the next page of B's outputs: {error:?}"),
            };
            let b = page.computers.iter().find(|computer| computer.id == two.b.key)?;
            if b.state == OutputsState::Away { return None; }
            assert_eq!(b.state, OutputsState::There, "{b:?}");
            assert_eq!(page.total, Some(MADE), "{:?}", page.computers);
            Some(page)
        })
    };
    let first = read_page(None);
    assert_eq!(first.artifacts.len(), 200, "a page");

    // Every one, a page at a time, newest first.
    let started = std::time::Instant::now();
    let (mut seen, mut page, mut last) = (HashSet::new(), first, None::<String>);
    loop {
        for row in &page.artifacts {
            assert!(from_b(row), "{row:?}");
            assert!(last.as_deref().is_none_or(|before| row.path.as_str() < before), "newest first: {} after {last:?}", row.path);
            last = Some(row.path.clone());
            assert!(seen.insert(row.path.clone()), "{} twice", row.path);
        }
        let Some(next) = page.next.clone() else { break };
        two.went_on("a page of B's outputs");
        page = read_page(Some(&next));
    }
    eprintln!("{} outputs paged in {:?}", seen.len(), started.elapsed());
    assert_eq!(seen.len(), MADE, "every output of B's conversation, listed on A");
    let copy = two.a.home.join(format!("run/peers/{}/outputs-v1.json", two.b.key));
    assert!(!copy.exists(), "A keeps no copy of B's outputs");

    // B, asked nothing, stays quiet.
    box_settled(&two.b.home, Duration::from_secs(60));
    let quiet = box_cpu_seconds(&two.b.home);
    std::thread::sleep(Duration::from_secs(10));
    let quiet = box_cpu_seconds(&two.b.home) - quiet;
    eprintln!("B's processor time: {quiet:.2}s over 10 quiet seconds");
    assert!(quiet < 1.0, "{quiet:.2}s of processor time over 10 quiet seconds");

    // A search for "quarterly report": the match on each computer, each named.
    let search = |words: &str| app.get::<serde_json::Value>(&format!("kuvo/setup/outputs?q={}", words.replace(' ', "%20")));
    let found = until("both matches", Duration::from_secs(30), || search("quarterly report").ok().filter(|found| found["artifacts"].as_array().is_some_and(|rows| rows.len() == 2)));
    let mut names: Vec<_> = found["artifacts"].as_array().unwrap().iter().map(|row| (row["name"].as_str().unwrap().to_owned(), row["computer"]["id"].as_str().unwrap().to_owned())).collect();
    names.sort();
    assert_eq!(names, vec![
        ("Quarterly Report on B.md".to_owned(), two.b.key.clone()),
        ("quarterly report on A.md".to_owned(), two.a.key.clone()),
    ]);

    // B away: A's match, and B named as not answering.
    two.stop_box("B");
    let found = until("B to be named as away", Duration::from_secs(120), || {
        search("quarterly report").ok().filter(|found| found["computers"].as_array().is_some_and(|computers| computers.iter().any(|computer| computer["id"] == two.b.key && computer["state"] == "away")))
    });
    let rows = found["artifacts"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0]["computer"]["id"], two.a.key);
    let b = found["computers"].as_array().unwrap().iter().find(|computer| computer["id"] == two.b.key).unwrap().clone();
    assert_eq!(b["message"], "B didn’t answer, so its outputs aren’t included.", "{b}");
    // (And B's conversation's outputs say so too, rather than showing none as if it had none.)
    let away = until("B's conversation to name B", Duration::from_secs(30), || {
        app.get::<serde_json::Value>(&format!("kuvo/setup/outputs?session={session}")).ok()
            .filter(|page| page["computers"].as_array().is_some_and(|computers| computers.iter().any(|computer| computer["id"] == two.b.key && computer["state"] == "away")))
    });
    assert!(away["artifacts"].as_array().unwrap().is_empty(), "{away}");
}

// The app follows setup-wide notices, sees them through the computer serving the feed (as the
// bell does when it's opened: they stay listed), then reaches the computer named by the notice
// for Update. Both programs and the registry are stand-ins.
#[test]
fn an_agent_update_on_b_reaches_the_app_on_a_and_updates_only_b() {
    use kuvo_box::{accounts::ProgramUpdate, follow::Followed};

    let two = TwoComputers::with_agent_update();
    let app = two.app();
    let follow = app.follow_setup_notices();
    // Discover the update as Accounts would on B, without a bell following B. (The list a sign-in is
    // chosen from checks no versions. A computer too busy to say Codex's asks it again after a minute.)
    let heard = until("B's available update on A's notice line", Duration::from_secs(180), || {
        two.on_b().sign_in_agent_accounts().expect("B's Accounts");
        while let Ok(Followed::Now(frame)) = follow.updates().try_recv() {
            if !frame.origins.iter().any(|origin| origin.computer.id == two.b.key && origin.telling && !origin.away) {
                continue;
            }
            let updates: Vec<_> = frame.notices.into_iter()
                .filter(|row| row.told.notice.offers_update().is_some())
                .collect();
            if !updates.is_empty() {
                assert_eq!(updates.len(), 1, "{updates:?}");
                return updates.into_iter().next();
            }
        }
        None
    });
    assert_eq!(heard.computer.id, two.b.key);
    assert_eq!(heard.computer.name, "B");
    assert_eq!(heard.told.notice.computer_name(), Some("B"));
    assert_eq!(heard.told.notice.title.as_deref(), Some("Codex 2.0.0 is available"));
    assert!(heard.told.notice.pending());
    assert!(heard.told.notice.in_bell());
    let provider = heard.told.notice.offers_update().expect("Update action");
    let owner = app.peer(&heard.computer.id).expect("B reached from A");
    assert!(app.advertises(kuvo_box::notices::RETAINED), "A keeps the bell");
    app.notices_seen(std::slice::from_ref(&heard.told.id)).expect("seen through A");
    until("B's acknowledged notice still listed as seen on A", Duration::from_secs(30), || {
        while let Ok(Followed::Now(frame)) = follow.updates().try_recv() {
            if frame.origins.iter().any(|origin| origin.computer.id == two.b.key && origin.telling && !origin.away)
                && frame.notices.iter().any(|row| row.told.id == heard.told.id && row.told.notice.data.get("seen").is_some_and(|seen| seen == "1") && row.told.notice.offers_update().is_some())
            {
                return Some(());
            }
        }
        None
    });
    // A normal remote read uses B's paired link. With the app's network to the relay cut,
    // neither reads nor updates can go to B, even though B's resident is still running.
    assert!(!owner.transport().here());
    assert_eq!(owner.connect().unwrap().name, "B");
    two.relay_down();
    let unreachable = kuvo_box::Error::Unreachable("Couldn't reach B.".into());
    assert_eq!(owner.connect().unwrap_err(), unreachable);
    assert_eq!(owner.update_agent(provider).unwrap_err(), unreachable);
    // The local app's request and B's own local server still work while the app's relay is down.
    assert!(app.transport().here());
    assert_eq!(app.connect().unwrap().name, "A");
    assert_eq!(two.on_b().connect().unwrap().name, "B");
    let row = two.on_b().sign_in_agent_accounts().unwrap().agents.into_iter()
        .find(|row| row.integration.id == provider).unwrap();
    assert_eq!(row.program_version(), Some("1.0.0"));
    // Try Again uses the restored relay, even if the background connection is still backing off.
    two.relay_up();
    owner.update_agent(provider).expect("Try Again through the recovered relay");
    assert_eq!(owner.connect().unwrap().name, "B");
    until("B updated to 2.0.0", Duration::from_secs(60), || {
        let accounts = owner.sign_in_agent_accounts().expect("B's Accounts through A");
        let row = accounts.agents.iter().find(|row| row.integration.id == provider)?;
        match row.program_update() {
            Some(ProgramUpdate::Updated { version }) => {
                assert_eq!(version, "2.0.0");
                (row.program_version() == Some("2.0.0")).then_some(())
            }
            Some(ProgramUpdate::Failed { message, .. }) => panic!("B's update failed: {message}"),
            _ => None,
        }
    });
    until("B's update notice settled to Updated on A when the version arrived", Duration::from_secs(30), || {
        while let Ok(Followed::Now(frame)) = follow.updates().try_recv() {
            if !frame.origins.iter().any(|origin| origin.computer.id == two.b.key && origin.telling && !origin.away) {
                continue;
            }
            let updates: Vec<_> = frame.notices.iter()
                .filter(|row| row.told.notice.is_update() && row.told.notice.provider() == Some(provider))
                .collect();
            if let Some(settled) = updates.iter().find(|row| row.told.id == heard.told.id
                && row.told.notice.data.get("updateState").is_some_and(|state| state == "updated"))
            {
                assert_eq!(updates.len(), 1, "{updates:?}");
                assert_eq!(settled.computer.id, two.b.key);
                assert_eq!(settled.computer.name, "B");
                let notice = &settled.told.notice;
                assert_eq!(notice.computer_name(), Some("B"));
                assert_eq!(notice.update_kind(), Some("updated"));
                assert_eq!(notice.data.get("updateLabel").map(String::as_str), Some("Updated"));
                assert_eq!(notice.data.get("version").map(String::as_str), Some("2.0.0"));
                assert_eq!(notice.offers_update(), None);
                assert!(notice.in_bell());
                return Some(());
            }
        }
        None
    });
    until("A stayed on 1.0.0", Duration::from_secs(30), || {
        let accounts = app.sign_in_agent_accounts().expect("A's Accounts");
        let row = accounts.agents.iter().find(|row| row.integration.id == provider).expect("A's Codex");
        let version = row.program_version()?;
        assert_eq!(version, "1.0.0");
        Some(())
    });
}

// MARK: A sent message's files, by the addresses its box gives them (#5597)

/// A message sent from A to a conversation on B with a picture and a file, read on A: B's box says
/// where each is opened by (here both kept on B's disk: the file in its attachments folder, the
/// picture with the conversation's pictures), each opens from A to what was sent, and ↑ in the
/// composer brings back those same files by those addresses.
#[test]
fn a_message_sent_to_b_with_a_picture_and_a_file_says_where_each_opens_from_a() {
    use base64::Engine as _;
    let two = TwoComputers::start();
    let session = "ses_sentFilesOnB";
    two.agents("B", "agents.seed", json!([session, { "directory": two.b.home }]));
    let app = two.app();
    until("A to list the conversation on B", Duration::from_secs(30), || app.where_is(session).ok().filter(|location| matches!(location, kuvo_box::messages::Location::Peer { .. })));
    let picture: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";
    let bundle: &[u8] = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";
    let data = |mime: &str, bytes: &[u8]| format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes));
    let mut draft = Draft::new(BoxClient::new_id(), "[shot.png] [bundle.zip] keep these");
    // (As the app sends files to another computer: their bytes.)
    draft.files = vec![
        kuvo_box::parts::File { uri: data("image/png", picture), name: Some("shot.png".into()) },
        kuvo_box::parts::File { uri: data("application/zip", bundle), name: Some("bundle.zip".into()) },
    ];
    let delivery = DeliveryBox::new(app.clone(), Some(two.b.key.clone()));
    delivery.send(session, &draft, None).expect("sent from A");

    let user = until("the message on B, read through A", Duration::from_secs(60), || {
        app.open_conversation(session, 100).ok()?.page.data.into_iter().find_map(|message| match message {
            Message::User(user) if user.text.contains("keep these") => Some(user),
            _ => None,
        })
    });
    let said = user.attachments.clone().expect("B's box says the message's files");
    let b = two.b_from_a();
    // Each by the address B's box gives it, on B's disk, opening from A to what was sent.
    let sent = [("shot.png", picture), ("bundle.zip", bundle)];
    let addresses: Vec<String> = sent
        .iter()
        .map(|(name, bytes)| {
            let each = said.iter().find(|each| each.name == *name).unwrap_or_else(|| panic!("{name} in {said:?}"));
            let Some(Some(uri)) = &each.uri else { panic!("an address for {name}: {said:?}") };
            assert!(uri.starts_with("file://") && uri.contains(&format!("/attachments/{session}/")), "kept with the conversation on B: {uri}");
            assert_eq!(b.file_bytes(uri, 1 << 20).expect("opened from A").0, *bytes, "{name}");
            uri.clone()
        })
        .collect();

    // ↑ brings back those same files, by those addresses.
    let back = kuvo_box::recall::of_message(&user).expect("yours to bring back");
    let files: Vec<(Option<&str>, &str)> = back.files.iter().map(|file| (file.name.as_deref(), file.uri.as_str())).collect();
    assert_eq!(files, vec![(Some("shot.png"), addresses[0].as_str()), (Some("bundle.zip"), addresses[1].as_str())]);

    // The file's tile opens it from A by that same address, on B (#5608).
    let carried = kuvo_box::attachments::of_message(&user).carried;
    let tile = carried.iter().find(|each| each.name == "bundle.zip").expect("its tile");
    let kuvo_box::attachments::How::Path(path) = &tile.how else { panic!("on B's disk: {tile:?}") };
    let shown = kuvo_box::attachments::sent_file(path, tile.uri.as_deref()).in_conversation(session, Some(&two.b.key));
    assert_eq!((shown.uri.as_str(), shown.computer.as_deref()), (addresses[1].as_str(), Some(two.b.key.as_str())));
    assert_eq!(b.file_for_open(&shown.uri).expect("opened from A").0, bundle);
}

/// More than another computer takes at once is refused on A, before any of it goes. (B once dropped
/// it without a word, and the app waited for its answer as long as B was on.)
#[test]
fn a_work_item_with_files_too_large_for_b_says_so_at_once_and_smaller_ones_arrive() {
    use kuvo_box::work_queue::NewItem;
    let two = TwoComputers::start();
    let b = two.b_from_a();
    let item = |megabytes: usize| NewItem {
        title: format!("With {megabytes} MB"),
        files: vec![kuvo_box::parts::File { uri: format!("data:application/zip;base64,{}", "UEsD".repeat(megabytes * 1024 * 1024 / 3)), name: Some("project.zip".into()) }],
        ..NewItem::default()
    };
    let before = two.relayed();
    let started = std::time::Instant::now();
    let refused = b.add_work_item(&item(20)).expect_err("too much for one request");
    assert_eq!(refused.status(), Some(413), "{refused}");
    assert!(started.elapsed() < Duration::from_secs(5), "said at once, after {:?}", started.elapsed());
    assert!(two.relayed() - before < 1024 * 1024, "none of it was sent");
    let made = b.add_work_item(&item(3)).expect("a smaller one goes on the same connection");
    until("the item on the main", Duration::from_secs(60), || two.app().work_queue_view().ok()?.items.into_iter().find(|each| each.id == made.id));
}

// The side panel uses these same routes for text and pictures, even when the panel is on A.
#[test]
fn files_on_b_are_read_from_a_again_after_they_change() {
    let two = TwoComputers::start();
    let b = two.b_from_a();
    let path = two.b.home.join("guide.md");
    let picture = two.b.home.join("plot.svg");
    let plot = br#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="20"><rect width="30" height="20"/></svg>"#;
    std::fs::write(&path, "# Guide\n\n![Plot](plot.svg)\n").unwrap();
    std::fs::write(&picture, plot).unwrap();
    assert_eq!(b.read_text(path.to_str().unwrap()).unwrap().content, "# Guide\n\n![Plot](plot.svg)\n");
    let uri = kuvo_box::pictures::file_uri(picture.to_str().unwrap());
    assert_eq!(b.file_bytes(&uri, 1024).unwrap().0, plot);
    std::fs::write(&path, "# Updated\n").unwrap();
    assert_eq!(b.read_text(path.to_str().unwrap()).unwrap().content, "# Updated\n");
}

// MARK: Anonymous usage turned off while the main computer is away (#5603)

/// A capture server on this computer, standing in for the analytics ingest: it keeps every event
/// it's sent and answers 202.
struct Capture {
    url: String,
    events: std::sync::Arc<std::sync::Mutex<Vec<serde_json::Value>>>,
}

impl Capture {
    fn start() -> Capture {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a capture server");
        let url = format!("http://127.0.0.1:{}/analytics/v1/batch", listener.local_addr().unwrap().port());
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = events.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let mut reader = BufReader::new(stream);
                let mut length = 0;
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|read| read > 0) && line != "\r\n" {
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0; length];
                if reader.read_exact(&mut body).is_err() {
                    continue;
                }
                if let Ok(batch) = serde_json::from_slice::<serde_json::Value>(&body) {
                    kept.lock().unwrap().extend(batch["events"].as_array().cloned().unwrap_or_default());
                }
                let _ = reader.get_mut().write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}");
            }
        });
        Capture { url, events }
    }

    /// The events the computer with this install ID sent.
    fn from(&self, install: &str) -> Vec<serde_json::Value> {
        self.events.lock().unwrap().iter().filter(|event| event["properties"]["install_id"] == install).cloned().collect()
    }
}

/// A computer's own install ID, made when it first sends.
fn install_id(home: &std::path::Path) -> String {
    let identity: serde_json::Value = serde_json::from_slice(&std::fs::read(home.join("run/analytics/identity.json")).expect("its IDs"))
        .expect("readable IDs");
    identity["install"].as_str().expect("an install ID").to_owned()
}

/// `PUT kuvo/analytics` as the first-launch note's answers send it.
fn put_analytics(client: &BoxClient, body: serde_json::Value) -> serde_json::Value {
    let request = kuvo_box::transport::Request { method: "PUT".into(), path: "kuvo/analytics".into(), headers: Vec::new(), body: Some(body) };
    client.value(&request).expect("the switch taken")
}

/// One of the app's own events, sent through a computer's box (it keeps it only while sharing).
fn app_event(client: &BoxClient) {
    let request = kuvo_box::transport::Request::post("kuvo/analytics/events", json!({ "events": [{ "name": "update_now_shown", "properties": {} }] }));
    let _: serde_json::Value = client.value(&request).expect("the app's event taken");
}

/// While B's "off" is pending: B says it doesn't send, and nothing more arrives from it.
fn b_sends_nothing(b: &BoxClient, capture: &Capture, install: &str, sent: usize, for_how_long: Duration) {
    let until = std::time::Instant::now() + for_how_long;
    while std::time::Instant::now() < until {
        let status = b.analytics().expect("B's switch");
        assert!(!status.enabled && !status.sending, "B sends while its off is pending: {status:?}");
        app_event(b);
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(capture.from(install).len(), sent, "B sent while its off was pending");
}

/// Turned off on B while A, the main computer, is off: it holds on B and nothing goes from B; when
/// A is back it's off for the setup, everywhere. On again from B works once A has it.
#[test]
fn usage_turned_off_on_a_member_while_the_main_is_away_holds_and_reaches_the_main() {
    let capture = Capture::start();
    let two = TwoComputers::with_analytics(&capture.url);
    let (app, b) = (two.app(), two.on_b());
    // The note shown on A, sharing kept on: B sends too.
    put_analytics(&app, json!({ "noted": true }));
    until("B to send", Duration::from_secs(60), || b.analytics().ok().filter(|status| status.sending && status.setup_wide));
    app_event(&b);
    let install = install_id(&two.b.home);
    until("B's event to arrive", Duration::from_secs(30), || (!capture.from(&install).is_empty()).then_some(()));

    two.stop_box("A");
    let off = b.set_analytics(false).expect("turned off on B with A away");
    assert!(!off.enabled && !off.sending, "{off:?}");
    // (Its last word, that it was turned off, went before the switch answered.)
    let sent = capture.from(&install).len();
    b_sends_nothing(&b, &capture, &install, sent, Duration::from_secs(4));

    two.start_box("A");
    let app = two.app();
    until("A to keep the off for the setup", Duration::from_secs(90), || {
        app.analytics().ok().filter(|status| !status.enabled && status.setup_wide)
    });
    let on_b = until("B to hear it from A", Duration::from_secs(30), || b.analytics().ok().filter(|status| status.setup_wide && !status.enabled));
    assert!(!on_b.sending);
    b_sends_nothing(&b, &capture, &install, sent, Duration::from_secs(1));

    // On again from B: everywhere once A has it.
    b.set_analytics(true).expect("turned on again on B");
    until("A to keep it on", Duration::from_secs(30), || app.analytics().ok().filter(|status| status.enabled));
    until("B to send again", Duration::from_secs(30), || b.analytics().ok().filter(|status| status.sending));
}

/// Turned off in the note on B while A, the main computer, is off; then, with B off, A comes back
/// and Keep On is answered there, before A hears B's off. B sends nothing throughout once it's
/// back, and the setup ends up off; a newer "on", from A, then reaches B.
#[test]
fn usage_turned_off_on_a_member_holds_when_keep_on_is_answered_on_the_main_first() {
    let capture = Capture::start();
    let two = TwoComputers::with_analytics(&capture.url);
    let b = two.on_b();
    two.stop_box("A");
    let off = put_analytics(&b, json!({ "enabled": false, "noted": true }));
    assert_eq!((&off["enabled"], &off["sending"]), (&json!(false), &json!(false)), "{off}");
    two.stop_box("B");
    two.start_box("A");
    let app = two.app();
    let kept_on = put_analytics(&app, json!({ "noted": true }));
    assert_eq!((&kept_on["enabled"], &kept_on["setupWide"]), (&json!(true), &json!(true)), "Keep On, kept by A first: {kept_on}");
    two.start_box("B");
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        let status = b.analytics().expect("B's switch");
        assert!(!status.enabled && !status.sending, "B sends while its off is pending: {status:?}");
        app_event(&b);
        if app.analytics().is_ok_and(|status| !status.enabled && status.setup_wide) && status.setup_wide {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "the setup never took B's off");
        std::thread::sleep(Duration::from_millis(100));
    }
    // B never sent: it has no install ID yet, as it never started sending.
    assert!(!two.b.home.join("run/analytics/identity.json").exists(), "B started sending");

    // A newer "on", from A: B sends.
    app.set_analytics(true).expect("turned on on A");
    until("B to send", Duration::from_secs(30), || b.analytics().ok().filter(|status| status.sending));
    let install = install_id(&two.b.home);
    app_event(&b);
    until("B's event to arrive", Duration::from_secs(30), || (!capture.from(&install).is_empty()).then_some(()));
}

/// Turned off on A while B is away: B, back with a copy that still says on and with A away in turn,
/// keeps what it records, sends nothing and says so. Once A says it's off, that's deleted; on
/// again, what comes after goes.
#[test]
fn usage_turned_off_while_a_computer_is_away_reaches_it_before_anything_goes() {
    let capture = Capture::start();
    let two = TwoComputers::with_analytics(&capture.url);
    let (app, b) = (two.app(), two.on_b());
    put_analytics(&app, json!({ "noted": true }));
    until("B to send", Duration::from_secs(60), || b.analytics().ok().filter(|status| status.sending && status.setup_wide));
    app_event(&b);
    let install = install_id(&two.b.home);
    until("B's event to arrive", Duration::from_secs(30), || (!capture.from(&install).is_empty()).then_some(()));

    two.stop_box("B");
    let sent = capture.from(&install).len();
    assert!(!app.set_analytics(false).expect("turned off on A").enabled);
    two.stop_box("A");
    two.start_box("B");
    let ends = std::time::Instant::now() + Duration::from_secs(8);
    while std::time::Instant::now() < ends {
        let status = b.analytics().expect("B's switch");
        assert!(!status.sending, "B sends before A has said how the switch stands: {status:?}");
        assert_eq!((status.enabled, status.why.as_deref()), (true, Some("waiting")), "{status:?}");
        app_event(&b);
        std::thread::sleep(Duration::from_millis(250));
    }
    assert_eq!(capture.from(&install).len(), sent, "B sent what it kept, though it had been turned off");

    two.start_box("A");
    let app = two.app();
    until("B to hear it's off", Duration::from_secs(90), || b.analytics().ok().filter(|status| !status.enabled && status.setup_wide));
    b_sends_nothing(&b, &capture, &install, sent, Duration::from_secs(2));
    app.set_analytics(true).expect("turned on again on A");
    until("B to send again", Duration::from_secs(30), || b.analytics().ok().filter(|status| status.sending));
    app_event(&b);
    until("B's next event to arrive", Duration::from_secs(30), || (capture.from(&install).len() > sent).then_some(()));
}

/// Turned off on B while A, the main computer, is starting again: it holds and is A's too, whatever
/// B had on its way to A, and stays so. Nothing goes from B after it.
#[test]
fn usage_turned_off_on_a_member_while_the_main_restarts_holds_everywhere() {
    let capture = Capture::start();
    let two = TwoComputers::with_analytics(&capture.url);
    let (app, b) = (two.app(), two.on_b());
    put_analytics(&app, json!({ "noted": true }));
    until("B to send", Duration::from_secs(60), || b.analytics().ok().filter(|status| status.sending && status.setup_wide));
    let install = install_id(&two.b.home);
    app.set_analytics(false).expect("turned off on A");
    until("B to hear it", Duration::from_secs(30), || b.analytics().ok().filter(|status| !status.enabled));
    two.stop_box("A");
    // B's "on" can't reach A, and the "off" made after it is the one that counts.
    std::thread::scope(|both| {
        let on = both.spawn(|| b.set_analytics(true));
        until("B to take its on locally while A is away", Duration::from_secs(5), || {
            b.analytics().ok().filter(|status| status.enabled)
        });
        // A has published its new listener. The earlier change must still be in flight.
        two.start_box("A");
        assert!(!on.is_finished(), "B's on already finished before A restarted");
        let off = b.set_analytics(false).expect("turned off on B");
        assert!(!off.enabled && !off.sending, "{off:?}");
    });
    let sent = capture.from(&install).len();
    let app = two.app();
    until("A to have the off", Duration::from_secs(90), || app.analytics().ok().filter(|status| !status.enabled && status.setup_wide));
    // (Past every further try of the "on": 20 seconds.)
    b_sends_nothing(&b, &capture, &install, sent, Duration::from_secs(22));
    assert!(!app.analytics().expect("A's switch").enabled, "B's older on came after its off");
}

/// The switch set on either computer is both's, also with one of the two on an earlier release
/// (`KUVO_TEST_BOX_A`, `KUVO_TEST_BOX_B`): each off holds, also after a restart of either, and an
/// "on" from a computer that can't say what it had seen never undoes an off just made elsewhere.
#[test]
fn usage_set_on_either_computer_holds_on_both_with_one_on_an_earlier_release() {
    let capture = Capture::start();
    let two = TwoComputers::with_analytics(&capture.url);
    let (app, b) = (two.app(), two.on_b());
    let both = |what: &str, app: &BoxClient, on: bool| {
        for (name, client) in [("A", app), ("B", &b)] {
            // (Up to 100 seconds after a start: how often an older main computer's lease is told.)
            until(&format!("{name}: {what}"), Duration::from_secs(120), || {
                client.analytics().ok().filter(|status| status.enabled == on && status.setup_wide && status.why.as_deref() != Some("waiting"))
            });
        }
    };
    put_analytics(&app, json!({ "noted": true }));
    both("the first value", &app, true);
    b.set_analytics(false).expect("turned off on B");
    both("B's off", &app, false);
    b.set_analytics(true).expect("turned on again on B");
    both("B's on, after its own off", &app, true);
    app.set_analytics(false).expect("turned off on A");
    both("A's off", &app, false);
    if std::env::var_os("KUVO_TEST_BOX_B").is_some() && std::env::var_os("KUVO_TEST_BOX_A").is_none() {
        let _ = b.set_analytics(true);
        both("A's off, over an on B can't say it made after it", &app, false);
        app.set_analytics(true).expect("turned on again on A");
    } else {
        b.set_analytics(true).expect("turned on on B, with A's off in view");
    }
    both("on again", &app, true);
    two.stop_box("B");
    two.start_box("B");
    both("on, after B started again", &app, true);
    app.set_analytics(false).expect("turned off on A");
    both("A's second off", &app, false);
    two.stop_box("A");
    two.start_box("A");
    both("off, after A started again", &two.app(), false);
}

#[test]
fn show_logs_reads_only_b_from_a() {
    let two = TwoComputers::start();
    let b = two.b_from_a();
    let run = two.b.home.join("run");
    std::fs::write(two.a.home.join("run/serve.log"), "A only").unwrap();
    std::fs::write(run.join("serve.log"), "B only").unwrap();
    std::fs::write(run.join("keeper.log"), "B keeper").unwrap();
    std::fs::write(run.join("keeper-updates.log"), "B updates").unwrap();
    std::fs::write(run.join("unrelated.log"), "private").unwrap();
    std::fs::write(run.join("credentials.json"), "secret").unwrap();
    let page = b.settings_page("advanced").unwrap();
    assert!(page.diagnostic_logs.is_none());
    let (row, show) = page.action("logs-folder", "show").unwrap();
    assert_eq!(show.why_not(), None);
    assert!(show.opens.is_none());
    let read = || b.setting_action("advanced", row, show);
    let Changed::Done(reply) = read().unwrap() else { panic!("stale logs") };
    assert_eq!(reply.diagnostic_logs.as_deref(), Some("serve.log\nB only\n\nkeeper.log\nB keeper\n\nkeeper-updates.log\nB updates\n"));
    assert!(b.settings_page("advanced").unwrap().diagnostic_logs.is_none());

    // A caller without the app's origin or a pairing can't force the action.
    use kuvo_box::local::{LocalServer, Speaker};
    let other = BoxClient::new(LocalServer::recorded(two.b.home.clone(), Speaker::Mac, "other"));
    let denied = other.settings_page("advanced").unwrap();
    let (denied_row, denied_show) = denied.action("logs-folder", "show").unwrap();
    assert!(denied_show.why_not().is_some());
    assert_eq!(other.setting_action("advanced", denied_row, denied_show).unwrap_err().status(), Some(403));

    std::fs::remove_file(run.join("keeper.log")).unwrap();
    std::fs::hard_link(run.join("credentials.json"), run.join("keeper.log")).unwrap();
    assert_eq!(read().unwrap_err().status(), Some(403));
    std::fs::remove_file(run.join("keeper.log")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(run.join("credentials.json"), run.join("keeper.log")).unwrap();
        assert_eq!(read().unwrap_err().status(), Some(403));
        std::fs::remove_file(run.join("keeper.log")).unwrap();
    }
    std::fs::write(run.join("serve.log"), format!("old{}latest", "x".repeat(40_000))).unwrap();
    let Changed::Done(reply) = read().unwrap() else { panic!("stale logs") };
    let logs = reply.diagnostic_logs.unwrap();
    assert!(logs.contains("[Earlier text omitted]") && !logs.contains("old") && logs.contains("latest"));
    two.relay_down();
    assert!(read().is_err(), "no cached answer or fallback to A");
}

/// Read both catalog presentations through the desktop client, including the
/// optional fields a newly curated bot supplies to the editable New Bot form.
#[test]
fn new_bot_and_marketplace_read_one_catalog_on_the_selected_computer() {
    use std::fs;
    let two = TwoComputers::start();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |file: &str| serde_json::from_slice::<serde_json::Value>(&fs::read(root.join(file)).unwrap()).unwrap();
    let fixture = read("box/test/fixtures/marketplace/agent.json");

    two.stop_box("B");
    for home in [&two.a.home, &two.b.home] {
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::copy(root.join("box/resources/shared/bot-words.json"), home.join("bin/bot-words.json")).unwrap();
    }
    // B has a newer list with that bot, signed as the scenarios' lists are.
    let seeded = std::process::Command::new("node").arg("--input-type=module").arg("-e")
        .arg("const { seedCatalog } = await import(process.argv[1]); seedCatalog(process.argv[2]);")
        .arg(root.join("protocol/conformance/marketplace-fixture.mjs").canonicalize().unwrap()).arg(&two.b.home)
        .status().unwrap();
    assert!(seeded.success());

    let local = two.app();
    let market = local.marketplace(&Default::default()).unwrap();
    let bots = market.area("agents").unwrap();
    assert_eq!(bots.title, "Bots");
    assert!(bots.items.is_empty() && local.bot_templates().unwrap().templates.is_empty());
    assert_eq!(bots.empty, "No ready-made bots yet.");

    // Ask as soon as B restarts. Its relay can be connected before its routes are ready.
    let remote = two.b_from_a();
    two.start_box("B");
    let market = until("B’s catalog after restart", Duration::from_secs(30), || {
        match remote.marketplace(&Default::default()) {
            Ok(market) if market.area("agents").is_none() && market.read_again_in.is_some() => None,
            Ok(market) => Some(market),
            Err(kuvo_box::Error::Unreachable(_)) => None,
            Err(kuvo_box::Error::Refused(reply)) if reply.status == 503 => None,
            Err(error) => panic!("B's catalog: {error:?}"),
        }
    });
    let items = &market.area("agents").unwrap().items;
    let offered = remote.bot_templates().unwrap();
    assert_eq!((items.len(), offered.templates.len()), (1, 1));
    let template = &offered.templates[0];
    assert_eq!(template.id, fixture["id"]);
    assert_eq!(template.id, items[0].id);
    assert_eq!(template.name, items[0].title);
    assert_eq!(template.job, items[0].summary);
    assert_eq!(template.instructions, fixture["instructions"]);
    assert_eq!(template.look.as_ref().unwrap().color, fixture["look"]["color"]);
    assert_eq!(items[0].look, template.look);
    assert_eq!(remote.marketplace_agent(&template.id).unwrap().item.look, template.look);
    assert_eq!(template.personality.as_deref(), fixture["personality"].as_str());
}

/// Creation goes straight to B. A's merged list and ownership announcements are still behind
/// when the conversation opens and the first message goes through A's delivery queue.
#[test]
fn a_new_conversation_on_b_opens_before_a_lists_it() {
    use kuvo_box::models::{StartHow, StartIn};
    let two = TwoComputers::start();
    let app = two.app();
    let b = two.b_from_a();
    let project = |client: &BoxClient, home: &std::path::Path| {
        let folder = home.join("Kuvo project");
        std::fs::create_dir_all(&folder).unwrap();
        let directory = folder.to_str().unwrap();
        client.make_project(directory, None, &[]).unwrap();
        StartIn::Project(directory.to_owned())
    };
    project(&app, &two.a.home);
    let there = project(&b, &two.b.home);
    let model = kuvo_box::typed::ModelRef { provider_id: "antigravity".into(), id: "acp-test".into(), variant: None };
    b.models_offered(kuvo_box::models::OfferedFor { wanted: Some(&model), refresh: true, ..Default::default() }).unwrap();
    two.agents("B", "agents.script", json!(["Hello", [words("Hello from B.")]]));
    let how = StartHow { computer: Some(two.b.key.clone()), ..Default::default() };
    let delivery = DeliveryBox::new(app.clone(), how.computer.clone());
    two.pause_b_to_a(true);
    let session = b.start_session(&there, Some(&model), &how).unwrap().session;
    let owner = two.on_b();
    assert!(matches!(owner.where_is(&session).unwrap(), kuvo_box::messages::Location::Here(_)));
    assert_eq!(app.where_is(&session).unwrap_err().status(), Some(404));
    delivery.send(&session, &Draft::new(BoxClient::new_id(), "Hello"), None).unwrap();
    let open = || app.follow_conversation_on(&session, how.computer.as_deref(), FollowTiming::default());
    let first = open();
    until("the reply saved on B", Duration::from_secs(30), || {
        let page = owner.open_conversation(&session, 100).ok()?;
        page.page.data.iter().any(|m| matches!(m, Message::Assistant(_))).then_some(())
    });
    two.pause_b_to_a(false);
    let check = |follow: kuvo_box::Follow<ConversationUpdate>| {
        until("the completed reply on A", Duration::from_secs(30), || {
            while let Ok(update) = follow.updates().try_recv() {
                match update {
                    ConversationUpdate::Gone(why) => panic!("B still has the conversation: {why:?}"),
                    ConversationUpdate::Conversation(chat) if !chat.running && last_words(&chat).as_deref() == Some("Hello from B.") => {
                        assert_eq!(chat.messages.iter().filter(|m| matches!(m, Message::User(_))).count(), 1);
                        return Some(());
                    }
                    _ => {}
                }
            }
            None
        });
    };
    check(first);
    until("A to list B's conversation", Duration::from_secs(30), || app.where_is(&session).ok());
    // A new reader has no recently shown page to satisfy the assertion.
    let fresh = BoxClient::over(app.transport());
    check(fresh.follow_conversation_on(&session, how.computer.as_deref(), FollowTiming::default()));
    let page = owner.open_conversation(&session, 100).unwrap();
    let sent: Vec<_> = page.page.data.iter().filter_map(|m| match m {
        Message::User(user) => Some(user.parts().words),
        _ => None,
    }).collect();
    assert_eq!(sent, ["Hello"]);
    b.delete_session(&session, None).unwrap();
    until("A to hear the deletion", Duration::from_secs(30), || app.where_is(&session).err().filter(|e| e.status() == Some(404)));
    let deleted = open();
    until("the deletion on reopen", Duration::from_secs(30), || {
        matches!(deleted.updates().try_recv(), Ok(ConversationUpdate::Gone(_))).then_some(())
    });
}

// MARK: An integration's token in the Vault (#5961)

/// The files under `folder`, each read once (one that goes meanwhile, or a socket, is none).
fn files_with(folder: &std::path::Path, words: &[&str]) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else { return Vec::new() };
    entries.flatten().flat_map(|entry| {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => files_with(&path, words),
            Ok(kind) if kind.is_file() => {
                let bytes = std::fs::read(&path).unwrap_or_default();
                if words.iter().any(|word| bytes.windows(word.len()).any(|part| part == word.as_bytes())) { vec![path] } else { Vec::new() }
            }
            _ => Vec::new(),
        }
    }).collect()
}

/// Two computers, each with a token of its own for the same integration: the app on each is given
/// its own computer's to show, and the other's never: not on the page, not over the relay, not by
/// the other's item, and neither is in a page or a file of either box.
#[test]
fn an_integrations_token_is_shown_only_by_the_app_on_the_computer_that_keeps_it() {
    use kuvo_box::settings_pages::{Page, Shows};
    use kuvo_box::transport::Request;
    let two = TwoComputers::start();
    let tokens = ["dummy-a-5961-only-for-this-test", "dummy-b-5961-only-for-this-test"];
    let app = two.integration_tokens(tokens[0], tokens[1]);
    // What the row of `computer`'s token on `page` has to show, where it has anything.
    let shows = |page: &Page, computer: &str| -> Option<Option<Shows>> {
        let row = page.rows().find(|row| row.id == format!("integration-{app}-{computer}"))?;
        assert_eq!(row.actions.iter().map(|action| action.id.as_str()).collect::<Vec<_>>(), ["show"]);
        Some(row.actions[0].form.as_ref()?.fields[0].shows.clone())
    };
    let keys = [two.a.key.clone(), two.b.key.clone()];
    let clients = [two.app(), two.on_b()];
    let own: Vec<Shows> = (0..2).map(|at| {
        let page = until("both tokens, its own to show", Duration::from_secs(60), || {
            clients[at].settings_page("vault").ok().filter(|page| shows(page, &keys[1 - at]).is_some() && shows(page, &keys[at]).flatten().is_some())
        });
        assert!(shows(&page, &keys[1 - at]).unwrap().is_none(), "the other computer's has nothing to read");
        shows(&page, &keys[at]).flatten().unwrap()
    }).collect();
    assert_ne!(own[0].route, own[1].route);
    for at in [0, 1] {
        assert!(clients[at].shown_secret(&own[at]).expect("its own token") == tokens[at], "computer {at}'s own token, and no other");
        let refused = clients[at].shown_secret(&own[1 - at]).expect_err("the other's item isn't here").to_string();
        assert!(!tokens.iter().any(|token| refused.contains(token)));
    }
    // The app on A, on B's page and at B's item, over the relay: nothing to read, and refused.
    let b = two.b_from_a();
    let page = b.settings_page("vault").expect("B's Vault, from A");
    for key in &keys {
        assert!(shows(&page, key).is_none_or(|shows| shows.is_none()));
    }
    assert!(b.shown_secret(&own[1]).is_err(), "no value over the relay");
    for client in [&clients[0], &clients[1], &b] {
        for path in ["kuvo/settings/vault", "kuvo/marketplace/tokens", "kuvo/vault/activity"] {
            let body = String::from_utf8_lossy(&client.send(&Request::get(path)).expect("answered").body).into_owned();
            assert!(!tokens.iter().any(|token| body.contains(token)), "{path} has a token");
        }
    }
    for side in [&two.a, &two.b] {
        assert_eq!(files_with(&side.home, &tokens), Vec::<std::path::PathBuf>::new(), "a token in plain text");
    }
}

/// A side chat started from A beside B's conversation, as the side panel starts one, while A's lists
/// are still behind: it opens at once and never says it's gone, and its first message, sent through
/// A's delivery, reaches its agent once and never the conversation it's beside. Deleted, it says so.
#[test]
fn a_new_side_chat_on_b_opens_before_a_lists_it() {
    use kuvo_box::models::{StartHow, StartIn};
    let two = TwoComputers::start();
    let app = two.app();
    let b = two.b_from_a();
    let owner = two.on_b();
    let model = kuvo_box::typed::ModelRef { provider_id: "antigravity".into(), id: "acp-test".into(), variant: None };
    b.models_offered(kuvo_box::models::OfferedFor { wanted: Some(&model), refresh: true, ..Default::default() }).unwrap();
    let main = b.start_session(&StartIn::Chat, Some(&model), &StartHow::default()).unwrap().session;
    until("A to list B's conversation", Duration::from_secs(30), || app.where_is(&main).ok());
    two.agents("B", "agents.script", json!(["Why?", [words("Because of B.")]]));

    two.pause_b_to_a(true);
    let side = b.start_session(&StartIn::Side(main.clone()), Some(&model), &StartHow::default()).unwrap().session;
    assert_eq!(app.where_is(&side).unwrap_err().status(), Some(404), "A hasn't heard of it yet");
    let delivery = DeliveryBox::new(app.clone(), Some(two.b.key.clone()));
    let open = || app.follow_conversation_on(&side, Some(&two.b.key), FollowTiming::default());
    let follow = open();
    delivery.send(&side, &Draft::new(BoxClient::new_id(), "Why?"), None).unwrap();
    let asked = |session: &str| -> Vec<String> {
        owner.open_conversation(session, 100).unwrap().page.data.iter().filter_map(|message| match message {
            Message::User(user) => Some(user.parts().words),
            _ => None,
        }).collect()
    };
    until("the reply saved on B", Duration::from_secs(30), || {
        let page = owner.open_conversation(&side, 100).ok()?;
        page.page.data.iter().any(|message| matches!(message, Message::Assistant(_))).then_some(())
    });
    two.pause_b_to_a(false);
    until("the side chat's answer on A", Duration::from_secs(30), || {
        while let Ok(update) = follow.updates().try_recv() {
            match update {
                ConversationUpdate::Gone(why) => panic!("B still has the side chat: {why:?}"),
                ConversationUpdate::Conversation(chat) if !chat.running && last_words(&chat).as_deref() == Some("Because of B.") => return Some(()),
                _ => {}
            }
        }
        None
    });
    assert_eq!(asked(&side), ["Why?"], "once, in the side chat");
    assert!(asked(&main).is_empty(), "never in the conversation it's beside");

    b.delete_session(&side, None).unwrap();
    until("A to hear the deletion", Duration::from_secs(30), || app.where_is(&side).err().filter(|error| error.status() == Some(404)));
    let deleted = open();
    until("the deletion on reopen", Duration::from_secs(30), || {
        matches!(deleted.updates().try_recv(), Ok(ConversationUpdate::Gone(_))).then_some(())
    });
}

/// A comes back to a bot after a limit failure. Its saved copy can be
/// read at once, but must be distinguishable from a reply from B.
#[test]
fn a_remote_conversation_reopened_after_a_failed_turn_catches_up_and_stays_live() {
    let two = TwoComputers::start();
    let (id, session) = ("bot_watcher", "ses_watcher");
    a_bot_on_b(&two, id, session);
    let _watched = watched_on_a(&two, id, session);
    let (app, on_b) = (two.app(), two.on_b());
    two.agents("B", "agents.script", json!(["first check", [{"end":"rate_limit"}]]));
    two.agents("B", "agents.script", json!(["next check", [words("recovered")]]));
    two.agents("B", "agents.script", json!(["live check", [words("still live")]]));
    start_turn(&on_b, session, "first check");
    let wait = Duration::from_secs(30);
    until("a failed turn on B", wait, || on_b.queue(session).ok()?.limit);
    let open = || app.follow_conversation_on(session, Some(&two.b.key), FollowTiming::default());
    let first = open();
    let failed = until("A to show the failed turn", wait, || {
        let ConversationUpdate::Conversation(shown) = first.updates().try_recv().ok()? else { return None };
        matches!(shown.messages.last(), Some(Message::Idle { outcome, .. }) if outcome == "failed").then_some(shown)
    });
    first.stop();
    until("the first follow to end", wait, || first.updates().is_closed().then_some(()));

    start_turn(&on_b, session, "next check");
    let item = until("the next check queued on B", wait, || on_b.queue(session).ok()?.items?.into_iter().find(|item| item.words == "next check"));
    on_b.send_queued_now(session, &item.id).unwrap();
    let newest = until("the new turn finished on B", wait, || {
        let opened = on_b.open_conversation(session, 100).ok()?;
        matches!(opened.page.data.first(), Some(Message::Idle { outcome, .. }) if outcome == "succeeded")
            .then(|| opened.page.data.iter().rev().map(|message| message.id().to_owned()).collect::<Vec<_>>())
    });

    // The follow keeps the newest two updates. Hold B's replies until A sees
    // its saved copy, or the open and the read after subscribing can displace it.
    two.pause_b_to_a(true);
    let follow = open();
    let next = || until("a transcript update on A", wait, || match follow.updates().try_recv().ok()? {
        ConversationUpdate::Conversation(shown) => Some(shown),
        other => panic!("could not open B's conversation: {other:?}"),
    });
    let saved = next();
    assert!(saved.cached);
    assert_eq!(saved.messages, failed.messages);
    two.pause_b_to_a(false);
    let fresh = next();
    assert!(!fresh.cached);
    assert_eq!(fresh.messages.iter().map(Message::id).collect::<Vec<_>>(), newest);
    start_turn(&on_b, session, "live check");
    until("the next reply live on A", wait, || {
        let ConversationUpdate::Conversation(shown) = follow.updates().try_recv().ok()? else { return None };
        last_words(&shown).filter(|words| words == "still live")
    });
}

// MARK: Whether you're at one of them, as B's agents know it from A's app

/// You were away from A for twenty minutes, then come back: an agent on B is told so on a wake-up
/// that comes while you're away, and one that waited for you is woken once, after you're back.
#[test]
fn an_agent_on_b_knows_you_are_away_from_a_and_is_woken_once_you_are_back() {
    use kuvo_box::at_computer::Stands;
    use kuvo_box::transport::Request;
    let two = TwoComputers::start();
    let session = "ses_waitsOnB";
    two.agents("B", "agents.seed", json!([session, { "directory": two.b.home }]));
    let b = two.on_b();
    until("B to list the conversation", Duration::from_secs(30), || b.where_is(session).ok());
    let tool = |name: &str, arguments: serde_json::Value| {
        let reply: serde_json::Value = b.value(&Request::post("kuvo/agent-tools", json!({
            "session": session, "name": name, "arguments": arguments,
        }))).expect("B answered the agent");
        assert_eq!(reply["isError"], false, "{name}: {reply}");
    };
    let told = |note: &str| -> Vec<String> {
        let prompts = two.agents("B", "agents.prompts", json!([]));
        prompts.as_array().unwrap().iter().filter_map(|prompt| prompt.as_str()).filter(|prompt| prompt.contains(note)).map(str::to_owned).collect()
    };
    let now = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;

    let app = two.app();
    let (asks, asked) = std::sync::mpsc::channel();
    let _follows = app.follow_at_computer("test-app", move |after| drop(asks.send(after)));
    assert_eq!(asked.recv_timeout(Duration::from_secs(30)).expect("A asks its app"), Duration::from_secs(300));
    app.say_at_computer("test-app", Stands::Away { since: now() - 20 * 60_000, leaves: false }, 0).expect("said on A");

    tool("user_at_computer", json!({ "wake_when_back": "Ask which database to use" }));
    // Kuvo accepts a timed wake-up more than 30 seconds ahead.
    tool("schedule_wake_up", json!({ "when": (now() / 1000 + 40).to_string(), "note": "Check the deploy" }));
    assert_eq!(b.wake_schedule(session).unwrap().wakes.len(), 2);
    let timed = until("the timed wake-up on B", Duration::from_secs(60), || told("Check the deploy").pop());
    assert!(timed.contains("[The user has been away from their computers since "), "{timed}");
    assert!(told("Ask which database to use").is_empty(), "it waits while you're away");

    app.say_at_computer("test-app", Stands::Here, 0).expect("said on A");
    let back = until("the one that waited", Duration::from_secs(90), || told("Ask which database to use").pop());
    assert!(back.contains("[The user is back."), "{back}");
    until("B's schedule to be empty", Duration::from_secs(30), || b.wake_schedule(session).ok()?.wakes.is_empty().then_some(()));
    assert_eq!(told("Ask which database to use").len(), 1);
}
