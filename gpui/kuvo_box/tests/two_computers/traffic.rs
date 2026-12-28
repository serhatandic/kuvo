// The Activity feed opened beside a conversation on another computer, on the app's paired
// connection. Both residents and the app's client are real. See harness.rs for the relay.
use super::*;
use kuvo_box::transport::{Closer, Request, Response, Stream, Transport};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

/// Count topic data separately from the line heartbeat, device probes and
/// other traffic sharing the paired connection. Leave every byte in place.
#[derive(Default)]
struct Counts {
    bytes: AtomicU64,
    results: AtomicU64,
    progress: AtomicU64,
    unmarked: AtomicU64,
    reads: AtomicU64,
}
struct CountLine(Arc<dyn Transport>, Arc<Counts>, Option<std::sync::mpsc::Sender<Closer>>);
struct Bytes {
    inner: Box<dyn std::io::BufRead + Send>,
    pending: Vec<u8>,
    total: Arc<Counts>,
}
impl std::io::Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        for part in buf[..n].split_inclusive(|b| *b == b'\n') {
            self.pending.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let frame: serde_json::Value = serde_json::from_slice(&self.pending)?;
                if frame.get("d").is_some() {
                    self.total.bytes.fetch_add(self.pending.len() as u64, Ordering::Relaxed);
                    if matches!(frame["d"]["type"].as_str(), Some("session.tool.called" | "session.tool.success" | "session.tool.failed"))
                        && !frame["d"]["data"]["tool"].is_object()
                    {
                        self.total.unmarked.fetch_add(1, Ordering::SeqCst);
                    }
                    if frame["d"]["type"] == "session.tool.progress" {
                        self.total.progress.fetch_add(1, Ordering::SeqCst);
                    }
                    if frame["d"]["type"] == "session.tool.success" {
                        self.total.results.fetch_add(1, Ordering::SeqCst);
                    }
                }
                self.pending.clear();
            }
        }
        Ok(n)
    }
}
impl Transport for CountLine {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        if !request.route().ends_with("/open") { return self.0.send(request); }
        self.1.reads.fetch_add(1, Ordering::SeqCst);
        let reply = self.0.send(request);
        self.1.reads.fetch_sub(1, Ordering::SeqCst);
        reply
    }
    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        let mut opening = request.clone();
        if self.2.is_some() {
            // Simulate an expired line. The same box still holds the page,
            // but can't resume by replaying frames on the old line.
            if let Some(at) = opening.path.find("&line=") {
                opening.path.truncate(at);
            }
        }
        let mut stream = self.0.open(&opening, hold)?;
        if let Some(opened) = &self.2 {
            let _ = opened.send(stream.closer.clone());
        }
        stream.reader = Box::new(std::io::BufReader::new(Bytes {
            inner: stream.reader,
            pending: Vec::new(),
            total: self.1.clone(),
        }));
        Ok(stream)
    }
    fn streams(&self) -> bool {
        self.0.streams()
    }
    fn describe(&self) -> String {
        self.0.describe()
    }
}

use kuvo_box::follow::Followed;
use std::time::{SystemTime, UNIX_EPOCH};

const WITHIN: Duration = Duration::from_secs(40);

// An initial page can arrive before the owner's subscription. Start the
// measured turn only after that subscription has sent its first event.
fn watching(app: &BoxClient, session: &str) -> (kuvo_box::Follow<ConversationUpdate>, Arc<Counts>) {
    let counts = Arc::new(Counts::default());
    let app = BoxClient::new(CountLine(app.transport(), counts.clone(), None));
    let follow = app.follow_conversation(session, FollowTiming::default());
    until("the owner's live conversation feed", WITHIN, || (counts.bytes.load(Ordering::Relaxed) > 0).then_some(()));
    (follow, counts)
}

fn past_work(two: &TwoComputers, count: usize, name: &str, minute: bool) -> String {
    let bot = format!("bot_{name}");
    let session = format!("ses_{name}");
    a_bot_on_b(two, &bot, &session);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    for n in 0..count {
        let id = format!("ses_{name}task{n:019}");
        let ended = now
            - if minute {
                120_000 + n as u64 * 1007
            } else {
                8 * 86_400_000
            };
        two.agents("B", "agents.seed", json!([id, {
            "title": format!("Review the release changes in the shared workspace, part {n}"),
            "created": ended-600_000, "updated": ended,
            "metadata": {"kuvo": {"startedBy":session,"by":{"bot":bot,"name":"Helper"},"line":[session],"depth":1}}
        }]));
        let header = two
            .b
            .home
            .join("agents/sessions")
            .join(id)
            .join("session.json");
        let mut row: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&header).unwrap()).unwrap();
        row["time"]["idle"] = ended.into();
        row["outcome"] = "succeeded".into();
        std::fs::write(header, row.to_string()).unwrap();
    }
    session
}

#[test]
fn changing_one_title_in_a_bots_activity_sends_only_that_change_to_another_computer() {
    let two = TwoComputers::start();
    two.stop_box("B");
    let small = past_work(&two, 6, "smallhelper", false);
    let large = past_work(&two, 60, "largehelper", false);
    two.start_box("B");
    let mut bills = Vec::new();
    let on_b = two.on_b();
    for (session, count) in [(small, 6), (large, 60)] {
        let id = format!("{session}task{:019}", 0);
        until("B to list the completed work", WITHIN, || {
            on_b.session_background(&session)
                .ok()
                .filter(|page| page.finished.len() == count)
        });
        let counts = Arc::new(Counts::default());
        let (opened, lines) = std::sync::mpsc::channel();
        let b = BoxClient::new(CountLine(two.b_from_a().transport(), counts.clone(), Some(opened)));
        let feed = b.follow_session_background(&session);
        let read = |title: &str| {
            until("the app to show the work and the title", WITHIN, || {
                let Followed::Now(page) = feed.updates().try_recv().ok()? else {
                    return None;
                };
                (page.finished.len() == count
                    && page
                        .finished
                        .iter()
                        .any(|row| row.session == id && row.title.as_deref() == Some(title)))
                .then_some(page)
            })
        };
        let mut expected = read("Review the release changes in the shared workspace, part 0");
        let before = two.relayed();
        on_b.rename_session(&id, "Title changed on B").unwrap();
        let after = read("Title changed on B");
        let sent = two.relayed() - before;
        expected
            .finished
            .iter_mut()
            .find(|row| row.session == id)
            .unwrap()
            .title = Some("Title changed on B".into());
        assert_eq!(after.finished, expected.finished);
        eprintln!("Activity, one title in {count} rows: {sent} B");
        bills.push(sent);
        counts.bytes.store(0, Ordering::Relaxed);
        lines.recv_timeout(WITHIN).unwrap().close();
        let _new_line = lines.recv_timeout(WITHIN).expect("a new line");
        let resumed = until("the revision with no changes", WITHIN, || {
            let n = counts.bytes.load(Ordering::Relaxed);
            (n > 0).then_some(n)
        });
        eprintln!("Unchanged Activity on a new line, {count} rows: {resumed} B");
        assert!(resumed < 500, "an unchanged page was sent");
        on_b.rename_session(&id, "After the line dropped").unwrap();
        read("After the line dropped");
    }
    assert!(
        bills[1] < 2500 && bills[1] < bills[0] + 1000,
        "Activity sent {bills:?} bytes for one title"
    );
}

/// A row crosses its next minute about every second. Two visible readers even
/// while the person is away, so this also holds if visibility never changes.
#[test]
fn a_minute_of_activity_with_four_agents_working_uses_only_the_heartbeat() {
    let two = TwoComputers::start();
    two.stop_box("B");
    let session = past_work(&two, 60, "busyhelper", true);
    two.start_box("B");
    let app = two.app();
    let lists = app.follow_sessions(FollowTiming::default());
    let bots = app.follow_bots();
    let usage = app.follow_usage();
    let on_b = two.on_b();
    for n in 0..4 {
        let id = format!("ses_busy{n}");
        two.agents("B", "agents.seed", json!([id, {}]));
        two.agents(
            "B",
            "agents.script",
            json!([id, [words("Ready"), {"until":"finish"}, words("Done")]]),
        );
        until("agent", WITHIN, || on_b.where_is(&id).ok());
        on_b.send_draft(&id, &Draft::new(BoxClient::new_id(), &id), None)
            .unwrap();
    }
    until("usage and sessions", WITHIN, || {
        (!lists.updates().is_empty() && !usage.updates().is_empty() && !bots.updates().is_empty())
            .then_some(())
    });
    let topic = Arc::new(Counts::default());
    let b = BoxClient::new(CountLine(two.b_from_a().transport(), topic.clone(), None));
    let feed = b.follow_session_background(&session);
    let next = || {
        until("the sixty rows", WITHIN, || {
            match feed.updates().try_recv().ok()? {
                Followed::Now(page) if page.finished.len() == 60 => Some(page),
                _ => None,
            }
        })
    };
    let first = next();
    assert!(topic.bytes.swap(0, Ordering::Relaxed) > 0);
    let before = two.relayed();
    let second = b.follow_session_background(&session);
    until("the same feed", WITHIN, || second.updates().try_recv().ok());
    let started = std::time::Instant::now();
    let mut ticks = 0;
    loop {
        let page = next();
        ticks += 1;
        if started.elapsed() >= Duration::from_secs(60) {
            assert!(
                first
                    .finished
                    .iter()
                    .zip(&page.finished)
                    .any(|(a, b)| a.ended_short != b.ended_short)
            );
            break;
        }
    }
    let sent = two.relayed() - before;
    eprintln!(
        "Activity over {:?}, {ticks} local ticks and a second reader: {sent} B",
        started.elapsed()
    );
    let activity = topic.bytes.load(Ordering::Relaxed);
    eprintln!("Activity topic data over the minute: {activity} B");
    assert_eq!(activity, 0);
    assert!(sent < 12_000, "including probes and heartbeats: {sent} B");
    drop(second);
    drop(feed);
    let before = two.relayed();
    let id = format!("{session}task{:019}", 0);
    on_b.rename_session(&id, "While hidden").unwrap();
    let resumed = b.follow_session_background(&session);
    until("caught up by title", WITHIN, || {
        let Followed::Now(page) = resumed.updates().try_recv().ok()? else {
            return None;
        };
        page.finished
            .iter()
            .any(|row| row.session == id && row.title.as_deref() == Some("While hidden"))
            .then_some(())
    });
    let sent = two.relayed() - before;
    eprintln!("Activity on return, one title changed: {sent} B");
    assert!(sent < 4500);
    two.agents("B", "agents.go", json!(["finish"]));
}

fn prose(seed: usize, words: usize) -> String {
    let mut at = seed as u64 * 7919 + 17;
    (0..words).map(|_| {
        at = at.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        format!("{:x} ", at >> 44)
    }).collect::<String>()
}

fn tool(n: usize, finished: bool) -> serde_json::Value {
    let call = format!("call_{n}");
    if finished {
        json!({"update": {"sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed", "content": [{"type": "content", "content": {"type": "text", "text": prose(9000 + n, 1300)}}]}})
    } else {
        json!({"update": {"sessionUpdate": "tool_call", "toolCallId": call, "kind": "execute", "title": format!("run {n}"), "status": "in_progress", "rawInput": {"command": format!("run {n}")}}})
    }
}

/// One word and then a command after a long passage. Starting the command must not send
/// all the words that A has already drawn. Hold it there until A actually shows it running.
#[test]
fn starting_a_step_after_a_long_answer_only_sends_the_new_step() {
    let two = TwoComputers::start();
    let (app, on_b) = (two.app(), two.on_b());
    let mut bills = Vec::new();
    for count in [12, 120] {
        let id = format!("ses_command{count}steps");
        let mut history = Vec::new();
        for n in 0..3 * count {
            history.push(json!({"type": "user", "text": format!("Check part {n}.")}));
            history.push(json!({"type": "assistant", "content": [
                {"type": "text", "text": prose(n, 400)},
                {"type": "tool", "id": format!("old_{n}"), "name": "bash", "state": {
                    "status": "completed", "input": {"command": format!("part {n}")},
                    "content": [{"type": "text", "text": prose(1000 + n, 1300)}]
                }},
            ]}));
        }
        two.agents("B", "agents.seed", json!([id, {"messages": history}]));
        let mut script = Vec::new();
        for n in 0..count {
            script.extend([words(&prose(5000 + n, 400)), tool(n, false), tool(n, true)]);
        }
        let text = prose(50000, count * 30);
        let step = format!("call_{count}");
        let gate = |name: &str| json!({"until": format!("{id}-{name}")});
        let go = |name: &str| two.agents("B", "agents.go", json!([format!("{id}-{name}")]));
        script.extend([gate("passage"), words(&text), gate("word"), words("tail "), gate("step"), tool(count, false), gate("result"), tool(count, true), gate("end"), words("Done.")]);
        two.agents("B", "agents.script", json!([id, script]));
        until("the session on B", WITHIN, || app.where_is(&id).ok());
        let has = |messages: &[Message], find: &dyn Fn(&Content) -> bool| messages.iter().any(|message| {
            matches!(message, Message::Assistant(row) if row.content.iter().any(find))
        });
        let (follow, _) = watching(&app, &id);
        let shown = |what: &str, find: &dyn Fn(&Content) -> bool| until(what, Duration::from_secs(120), || {
            let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
            (!c.cached && has(&c.messages, find)).then_some(c)
        });
        shown("the history on A", &|part| matches!(part, Content::Tool { id, .. } if id.starts_with("old_")));
        let start = two.carried("B");
        on_b.send_draft(&id, &Draft::new(BoxClient::new_id(), &id), None).unwrap();
        let previous = format!("call_{}", count - 1);
        shown("the preceding commands on A", &|part| matches!(part, Content::Tool { id, state, .. } if id == &previous && state["status"] == "completed"));
        eprintln!("prefix with {count} commands: {} B", two.carried("B") - start);
        go("passage");
        shown("the passage on A", &|part| matches!(part, Content::Text(s) if s == &text));
        go("word");
        let whole = format!("{text}tail ");
        shown("the last word on A", &|part| matches!(part, Content::Text(s) if s == &whole));
        let before = two.carried("B");
        go("step");
        let command = |status: &str| shown(status, &|part| matches!(part, Content::Tool { id, state, .. } if id == &step && state["status"] == status));
        let running = command("running");
        let sent = two.carried("B") - before;
        assert!(has(&running.messages, &|part| matches!(part, Content::Text(s) if s == &whole)));
        eprintln!("command after {count} steps and {} bytes of text: {sent} B", whole.len());
        bills.push(sent);
        let before = two.carried("B");
        go("result");
        let completed = command("completed");
        let result = prose(9000 + count, 1300);
        assert!(has(&completed.messages, &|part| matches!(part, Content::Tool { id, state, .. }
            if id == &step && state["content"][0]["text"] == result)));
        let cost = two.carried("B") - before;
        eprintln!("result after {count} steps, {} new bytes: {cost} B", result.len());
        assert!(cost < result.len() as u64 + 3000, "one result cost {cost} bytes");

        let before = two.carried("B");
        go("end");
        until("the turn's final page", WITHIN, || {
            let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
            (!c.running && matches!(c.messages.last(), Some(Message::Idle { .. }))).then_some(())
        });
        let end = two.carried("B") - before;
        eprintln!("end of the turn with {count} commands: {end} B");
        assert!(end < 32_000, "finishing {count} commands sent {end} bytes");
    }
    assert!(bills[1] < 10_000 && bills[1] < bills[0] + 5_000, "starting one command sent {bills:?} bytes");
}

/// A running tool's state includes its output so far. The same five bytes added to it
/// should cost about the same at either length, on both paths a transcript can take.
#[test]
fn a_running_commands_next_word_costs_only_what_it_added() {
    let two = TwoComputers::start();
    let (app, direct, on_b) = (two.app(), two.b_from_a(), two.on_b());
    let mut bills = Vec::new();
    for (path, client) in [("nearest", &app), ("direct", &direct)] {
        for n in [500, 5000] {
            let id = format!("ses_output{path}{n}words");
            two.agents("B", "agents.seed", json!([id, {}]));
            let start = prose(27, n);
            let end = format!("{start}more ");
            let output = |state: &str, text: &str| json!({"update": {
                "sessionUpdate": "tool_call_update", "toolCallId": "call_0", "status": state,
                "content": [{"type": "content", "content": {"type": "text", "text": text}}]
            }});
            let gate = |name: &str| json!({"until": format!("{id}-{name}")});
            let go = |name: &str| two.agents("B", "agents.go", json!([format!("{id}-{name}")]));
            two.agents("B", "agents.script", json!([id, [
                tool(0, false), gate("output"), output("in_progress", &start),
                gate("more"), output("in_progress", &end), gate("done"), output("completed", &end), gate("finish")
            ]]));
            until("B's session", WITHIN, || client.where_is(&id).ok());
            let follow = client.follow_conversation(&id, FollowTiming::default());
            let shown = |what: &str, status: &str, text: Option<&str>| until(what, WITHIN, || {
                let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
                c.messages.iter().find_map(|message| {
                    let Message::Assistant(row) = message else { return None };
                    row.content.iter().find(|part| matches!(part, Content::Tool { id, state, .. }
                        if id == "call_0" && state["status"] == status && text.is_none_or(|text| state["metadata"]["output"] == text))).cloned()
                })
            });
            until("the session open on A", WITHIN, || match follow.updates().try_recv().ok()? {
                ConversationUpdate::Conversation(c) if !c.cached => Some(()),
                _ => None,
            });
            on_b.send_draft(&id, &Draft::new(BoxClient::new_id(), &id), None).unwrap();
            let started = shown("command started", "running", None);
            let page = || on_b.messages(&id, kuvo_box::messages::Where::Agents, 5).unwrap();
            let includes = |tool| page().iter().any(|message| matches!(message, Message::Assistant(step) if step.content.contains(&tool)));
            assert!(includes(started), "the command starts with its page's label");
            go("output");
            shown("the first output", "running", Some(&start));
            let before = two.carried("B");
            go("more");
            shown("the new output", "running", Some(&end));
            let sent = two.carried("B") - before;
            eprintln!("output via {path}, five bytes after {} B: {sent} B", start.len());
            bills.push(sent);
            let before = two.carried("B");
            go("done");
            let done = shown("command finished", "completed", None);
            let sent = two.carried("B") - before;
            eprintln!("completion via {path} after {} B: {sent} B", end.len());
            bills.push(sent);
            assert!(includes(done), "the completed command agrees with the owner's page");
            go("finish");
        }
    }
    assert!(bills.iter().all(|&sent| sent < 2500), "next word and completion sent {bills:?} bytes");
}

#[test]
fn finishing_claude_commands() {
    finish_commands("claude");
}

#[test]
fn finishing_codex_commands() {
    finish_commands("codex");
}

#[test]
#[cfg(unix)]
fn finishing_opencode_commands() {
    finish_commands("opencode");
}

// Wait for A to draw the last command before allowing B to end the turn.
// Count through the arrival of the authoritative page (including its idle mark).
fn finish_commands(agent: &str) {
    let two = TwoComputers::with_turns_on_b(agent);
    for (route, app) in [("nearest", two.app()), ("direct", two.b_from_a())] {
        finish_on(&two, agent, route, app);
    }
}

fn finish_on(two: &TwoComputers, agent: &str, route: &str, app: BoxClient) {
    let b = two.on_b();
    let mut costs = Vec::new();
    for count in [1, 20, 120] {
        let id = format!("ses_{agent}{count}commands{route}");
        let commands: Vec<_> = (0..count).map(|n| json!({
            "id": format!("cmd_{n}"), "command": format!("run {n}"),
            "text": prose(5000+n, 400), "output": prose(9000+n, 1300)
        })).collect();
        two.agents("B", "agents.seed", json!([id, {}]));
        two.agents("B", "agents.commands", json!([id, commands]));
        until("the agent's conversation", WITHIN, || app.where_is(&id).ok());
        let (follow, counts) = watching(&app, &id);
        until("the empty conversation", WITHIN, || {
            let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
            (!c.cached).then_some(())
        });
        let start = two.carried("B");
        b.send_draft(&id, &Draft::new(BoxClient::new_id(), &id), None).unwrap();
        let finished = |rows: &[Message]| rows.iter().filter_map(|msg| match msg {
            Message::Assistant(row) => Some(&row.content),
            _ => None,
        }).flatten().filter(|part| matches!(part, Content::Tool { state, .. } if state["status"] == "completed")).count();
        until("all completed commands on A", Duration::from_secs(150), || {
            let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
            (finished(&c.messages) == count && c.running).then_some(())
        });
        // A repair read under load can draw a later step before that
        // step's event gets here. Count the tail of the stream with the
        // stream, before letting the owner finish.
        until("the last result on the line", WITHIN, || {
            (counts.results.load(Ordering::SeqCst) >= count as u64 && counts.reads.load(Ordering::SeqCst) == 0).then_some(())
        });
        let before = two.carried("B");
        two.agents("B", "agents.go", json!([id]));
        let shown = until("the final page on A", WITHIN, || {
            let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
            (!c.running && matches!(c.messages.last(), Some(Message::Idle { .. }))).then_some(c)
        });
        let end = two.carried("B") - before;
        let streaming = before - start;
        let unmarked = counts.unmarked.load(Ordering::SeqCst);
        eprintln!("turn {agent} {count} commands via {route}: {streaming} B streaming, {end} B end, {unmarked} unmarked");
        assert_eq!(unmarked, 0, "{agent} via {route} lost a tool label");
        // About 10,094 new bytes per command. A's resident compresses events,
        // while a direct connection carries the JSON and frame headers as well.
        let per_command = if route == "nearest" { 9_800 } else { 15_500 };
        assert!(streaming < 12_000 + count as u64 * per_command, "{agent} via {route} sent {streaming} bytes for {count} commands");
        costs.push(end);
        let page = b.open_conversation(&id, 100).unwrap().page.data;
        let mut ours = shown.messages.into_iter().rev().take(page.len()).collect::<Vec<_>>();
        for msg in &mut ours {
            if let Message::User(user) = msg { std::sync::Arc::make_mut(user).read_parts = None; }
        }
        assert_eq!(ours.len(), page.len());
        for (mine, theirs) in ours.iter().zip(page) {
            assert!(mine == &theirs, "different final row {}", mine.id());
        }
    }
    assert!(costs.iter().all(|&n| n < 32_000), "{agent} via {route} ended by sending {costs:?} bytes");
}

fn archive(two: &TwoComputers, id: &str, bot: &str, others: usize) {
    let size = two.command("B", "agents.archive", json!([id, bot, others]), Duration::from_secs(150));
    // The generator fills whole log lines and stops at the requested row count.
    // Allow one turn (15 messages averaging 2,400 bytes) of rounding.
    assert!(size.as_u64().unwrap().abs_diff(240_000_000) <= 15 * 2400, "{size}");
}

#[test]
fn a_minute_of_noisy_output_in_a_closed_step() {
    printing_minute(false);
}

#[test]
fn a_model_listener_does_not_carry_a_minutes_output_from_another_session() {
    printing_minute(true);
}

fn printing_minute(models: bool) {
    let two = TwoComputers::start();
    let id = "ses_noisy";
    two.stop_box("B");
    archive(&two, id, "bot_noisy", 0);
    two.start_box("B");
    let on_b = two.on_b();
    let start = "building files\n".repeat(2000);
    two.agents("B", "agents.script", json!([id, [
        tool(0, false), {"until":"print"}, {"noisy":{"start":start, "lines":3000}},
        tool(0, true), {"until":"finish"}
    ]]));
    let direct = two.b_from_a();
    until("the session", WITHIN, || direct.where_is(id).ok());
    let counts = Arc::new(Counts::default());
    let app = BoxClient::new(CountLine(direct.transport(), counts.clone(), None)).folded_commands();
    let _models = models.then(|| app.follow_model_changes());
    let follow = if models { &on_b } else { &app }.follow_conversation(id, FollowTiming::default());
    let activity = Arc::new(Counts::default());
    let bars = BoxClient::new(CountLine(direct.transport(), activity.clone(), None));
    let _activity = bars.follow_session_background(id);
    until("the first page", WITHIN, || match follow.updates().try_recv().ok()? {
        ConversationUpdate::Conversation(c) if !c.cached => Some(()),
        _ => None,
    });
    on_b.send_draft(id, &Draft::new(BoxClient::new_id(), id), None).unwrap();
    let status = |wanted: &str| until(wanted, Duration::from_secs(110), || {
        let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
        c.messages.iter().find_map(|message| {
            let Message::Assistant(row) = message else { return None };
            row.content.iter().find(|part| matches!(part, Content::Tool { id, state, .. }
                if id == "call_0" && state["status"] == wanted)).cloned()
        })
    });
    status("running");
    until("live subscription", WITHIN, || (counts.bytes.load(Ordering::Relaxed) != 0).then_some(()));
    let before = two.carried("B");
    let frames = two.carried_messages("B");
    let started = Instant::now();
    let _ = counts.bytes.swap(0, Ordering::Relaxed);
    let _ = activity.bytes.swap(0, Ordering::Relaxed);
    two.agents("B", "agents.go", json!(["print"]));
    status("completed");
    let sent = two.carried("B") - before;
    let events = counts.bytes.load(Ordering::Relaxed);
    eprintln!("model listener={models}, 3000 progress updates in {:.2?}: {} frames, {sent} B, conversation {events} B, Activity {} B",
        started.elapsed(), two.carried_messages("B") - frames, activity.bytes.load(Ordering::Relaxed));
    two.agents("B", "agents.go", json!(["finish"]));
    // One progress marker for an expandable step, the command result
    // and up to five heartbeat events. Other conversations get no marker.
    assert!(counts.progress.load(Ordering::SeqCst) <= u64::from(!models));
    assert!(events < 2048 + 5 * 256, "only the short command line and its end should cross");
}

/// A sees the command through its own box. Opening just this step subscribes
/// to its owner, as the desktop does. Closing it stops all further output.
#[test]
fn opening_a_printing_step_reads_one_tail_then_only_new_words() {
    let two = TwoComputers::start();
    let id = "ses_rolling";
    let on_b = two.on_b();
    let app = two.app().folded_commands();
    two.agents("B", "agents.seed", json!([id, {}]));
    let start = "building files\n".repeat(2000);
    let update = |text: &str| json!({"update":{"sessionUpdate":"tool_call_update", "toolCallId":"call_0",
        "status":"in_progress","content":[{"type":"content","content":{"type":"text","text":text}}]}});
    two.agents("B", "agents.script", json!([id, [
        tool(0,false), update(&start), {"until":"more"}, {"noisy":{"start":start,"lines":100}},
        {"until":"done"}, tool(0,true), {"until":"finish"}
    ]]));
    until("ownership", WITHIN, || app.where_is(id).ok());
    let follow = app.follow_conversation(id, FollowTiming::default());
    until("the latest page", WITHIN, || match follow.updates().try_recv().ok()? {
        ConversationUpdate::Conversation(c) if !c.cached => Some(()),
        _ => None,
    });
    on_b.send_draft(id, &Draft::new(BoxClient::new_id(), id), None).unwrap();
    let shown = |status: &str| until(status, WITHIN, || {
        let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
        c.messages.iter().find_map(|message| {
            let Message::Assistant(row) = message else { return None };
            row.content.iter().find_map(|part| {
                let Content::Tool { id, state, .. } = part else { return None };
                if id != "call_0" || state["status"] != status || state["metadata"]["outputDeferred"] != true { return None; }
                assert!(state["metadata"].get("output").is_none());
                assert!(state.to_string().len() < 512);
                Some(row.id.clone())
            })
        })
    });
    let step = shown("running");
    let counts = Arc::new(Counts::default());
    let direct = BoxClient::new(CountLine(two.b_from_a().transport(), counts.clone(), None));
    let open = || direct.follow_step_output(id, &step, "call_0");
    let output = open();
    let first = until("first tail", WITHIN, || output.updates().try_recv().ok());
    assert!(matches!(first, Followed::Now((text,false)) if text == start));
    let first = counts.bytes.swap(0, Ordering::Relaxed);
    assert!(first <= start.len() as u64 + 2000 + 512); // Escaped line ends and one event.
    let opened = Instant::now();
    two.agents("B", "agents.go", json!(["more"]));
    let mut updates = 0;
    until("the hundredth new line", WITHIN, || {
        let Followed::Now((text,false)) = output.updates().try_recv().ok()? else { panic!("output lost") };
        updates += 1;
        assert_eq!(text.len(), 30_000);
        text.ends_with("00000000000099\n").then_some(())
    });
    let sent = counts.bytes.swap(0, Ordering::Relaxed);
    eprintln!("open {first} B, 100 more lines: {updates} updates / {sent} B");
    // 100 escaped lines. One update may straddle the measurement
    // boundary and then at most one framed patch every quarter second.
    let most = 1 + opened.elapsed().as_millis() as u64 / 250;
    assert!(updates <= most && sent <= 100 * 16 + updates * 512);
    drop(output);
    two.agents("B", "agents.go", json!(["done"]));
    shown("completed");
    let done = open();
    let last = until("the completed step", WITHIN, || done.updates().try_recv().ok());
    assert!(matches!(last, Followed::Now((text,true)) if text == prose(9000,1300)));
    two.agents("B", "agents.go", json!(["finish"]));
}

/// Replay the actions of an hour, skipping idle time between actions. The
/// separate minute tests above keep real clock and command cadence.
#[test]
fn an_hour_reading_a_large_remote_bot_counts_each_route() {
    use std::collections::BTreeMap;
    let two = TwoComputers::start();
    let wait = Duration::from_secs(150);
    two.between(wait);
    two.stop_box("B");
    let id = past_work(&two, 60, "archivist", false);
    let bot = "bot_archivist";
    archive(&two, &id, bot, 2000);
    let stamp = |n| json!({"at":1_760_000_000_000u64+n, "by":{"user":true}});
    let items: Vec<_> = (0..2000u64).map(|n| json!({
        "id":format!("wqi_{n:020}"),"owner":"usr_you","number":5001+n,
        "title":format!("Review the release on computer {n}"),"order":n,
        "priority":"normal","labels":[],"status":"todo","created":stamp(n),"updated":stamp(n)
    })).collect();
    two.saved_queue("B","queue.saveItems",json!(["usr_you",items]));
    two.command("B", "box.start", json!(["count"]), wait);
    let app = two.app().folded_commands();
    let direct = two.b_from_a();
    until("queue copied", wait, || (app.work_queue_view().ok()?.counts.open == 2000).then_some(()));
    let _sidebar = watched_on_a(&two, bot, &id);
    let _usage = app.follow_usage();
    let mut before = two.carried("B");
    let mut totals = BTreeMap::<String,u64>::new();
    let mut bill = |action: &str| {
        let bytes = two.carried("B");
        let routes = two.command("B", "relay.answers", json!([]), WITHIN);
        eprintln!("{action}: relay {} B, answers {routes}", bytes-before);
        before = bytes;
        for (route, n) in routes.as_object().unwrap() {
            *totals.entry(route.clone()).or_default() += n.as_u64().unwrap();
        }
    };
    bill("setup");
    let follow = app.follow_conversation_on(&id, Some(&two.b.key), FollowTiming::default());
    let bars = direct.follow_session_background(&id);
    until("activity",wait,|| bars.updates().try_recv().ok());
    let latest = |what: &str, accepts: &dyn Fn(&Conversation)->bool| until(what,wait,|| {
        let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
        (!c.cached && accepts(&c)).then_some(c)
    });
    let first = latest("newest", &|c| !c.messages.is_empty());
    let reader = follow.reader().unwrap();
    bill("open");
    follow.load_earlier();
    let earlier = latest("older page", &|c| c.messages.len() > first.messages.len());
    bill("scroll");
    let (row,call) = earlier.messages.iter().find_map(|m| {
        let Message::Assistant(step) = m else { return None };
        step.content.iter().find_map(|part| match part {
            Content::Tool { id, state, .. } if state["metadata"]["outputDeferred"] == true => Some((&step.id,id)),
            _ => None
        })
    }).expect("a closed step with no printed words in the page");
    let output = direct.follow_step_output(&id,row,call);
    until("one old step",wait,|| match output.updates().try_recv().ok()? {
        Followed::Now((text,true)) if !text.is_empty() => Some(()),
        _ => None
    });
    drop(output);
    bill("open step");
    let found = reader.find("Zanzibar lighthouse", "hour", 0).unwrap().unwrap();
    assert_eq!(found.matches,1);
    bill("find");
    assert!(reader.round(&found.places[0].id).unwrap().is_some());
    bill("jump");
    follow.set_visible(false);
    let other = app.follow_conversation_on("ses_previous1",Some(&two.b.key),FollowTiming::default());
    until("another conversation",wait,|| other.updates().try_recv().ok());
    drop(other);
    follow.set_visible(true);
    bill("switch");
    let _: serde_json::Value = app.get("kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC").unwrap();
    bill("Insights");
    assert_eq!(app.work_queue_view().unwrap().counts.open, 2000);
    bill("Work Queue");
    two.relay_down();
    two.relay_up();
    until("awake",wait,||direct.where_is(&id).ok());
    bill("wake");
    two.command("B","relay.restart",json!([]),WITHIN);
    until("relay back",wait,||direct.where_is(&id).ok());
    bill("relay restart");
    // One turn, a minute of work per progress line. The running commands
    // and the older activity page are still present while it writes.
    let mut turns = vec![words("Starting the review. ")];
    for n in 0..60 { turns.push(words(&format!("Checked part {n}. "))); }
    turns.push(words("Review complete."));
    two.agents("B","agents.script",json!(["Review today",turns]));
    direct.send_draft(&id,&Draft::new(BoxClient::new_id(),"Review today"),None).unwrap();
    latest("finished on A", &|c| !c.running && c.messages.iter().rev().take(10).any(|m| {
        matches!(m, Message::Assistant(step) if step.content.iter().any(|part| matches!(part, Content::Text(t) if t.contains("Review complete."))))
    }));
    bill("send, work and finish");
    // 100 displayed rows of up to 4 KiB per page for this fixture, three
    // distinct pages and the final turn. Reconnect reuses the latest page.
    let mut pages = 0;
    for (route,bytes) in totals {
        let max = if route.ends_with("/messages") || route.ends_with("/open") {
            pages += bytes;
            3*100*4096 + 64*1024
        } else if route.ends_with("/event.step") {
            30_000*4 + 512 // one tail plus its envelope
        } else if route.contains("/background/") {
            2*(60*1024 + 4096) // first and resumed 60-row pages
        } else if route.ends_with("/events") {
            60*1024 + 16*1024 // 60 short updates plus turn boundaries
        } else {
            16*4096 // location, presence and action receipts
        };
        assert!(bytes <= max, "{route} sent {bytes} bytes, budget {max}");
    }
    assert!(pages > 0, "no page was measured");

    // Check a caller asking for the whole archive outside the screen bill.
    // A cursor must step past the last row even when the byte cap cuts a page short.
    let route = format!("kuvo/agents/api/session/{id}/message?limit=100000&order=desc&outputs=folded");
    let read = |path: &str| direct.get::<serde_json::Value>(path).unwrap();
    let page = read(&route);
    let rows = page["data"].as_array().unwrap();
    assert!(!rows.is_empty() && rows.len() <= 500);
    assert!(page["data"].to_string().len() <= 100 * 4096 + 2);
    let next = page["cursor"]["next"].as_str().unwrap();
    let older = read(&format!("{route}&cursor={next}"));
    let older = older["data"].as_array().unwrap();
    assert!(!older.is_empty() && older.len() <= 500);
    assert!(older.iter().all(|old| rows.iter().all(|row| row["id"] != old["id"])));
    eprintln!("archive lookup: {} rows, {} B, next {} rows", rows.len(), page.to_string().len(), older.len());

    // Direct reads that predate the nearest computer's shared lists. Include
    // the largest views in the route audit, separate from normal usage above.
    for route in [
        "kuvo/sessions/list", "kuvo/agents/api/session/active",
        "kuvo/work-queue?owner=all&counts=1&rows=100",
        "kuvo/work/background", "kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC"
    ] {
        let answer = read(route);
        eprintln!("direct {route}: {} B", answer.to_string().len());
    }
    // Earlier clients could also ask for all statuses without a page. Size
    // that legacy projection locally so the test doesn't request it over the wire.
    let legacy: serde_json::Value = two.on_b().get("kuvo/work-queue?owner=all&counts=1").unwrap();
    eprintln!("unpaged Work Queue: {} rows, {} B", legacy["items"].as_array().unwrap().len(), legacy.to_string().len());
}

/// A missing row may require one confirmation. An unchanged chat should
/// cost just the acknowledgement even with earlier pages already open.
#[test]
fn confirming_a_take_back_reuses_the_large_bots_page() {
    use kuvo_box::queue::Reading;
    let two = TwoComputers::start();
    let wait = Duration::from_secs(150);
    two.between(wait);
    two.stop_box("B");
    let id = past_work(&two, 60, "returning", false);
    archive(&two, &id, "bot_returning", 2000);
    two.command("B", "box.start", json!(["count"]), wait);
    let direct = two.b_from_a();
    until("B's conversation", wait, || direct.where_is(&id).ok());
    let app = two.app().folded_commands();
    let follow = app.follow_conversation_on(&id, Some(&two.b.key), FollowTiming::default());
    let newest = |after: Option<Reading>, length| until("page", wait, || {
        let ConversationUpdate::Conversation(c) = follow.updates().try_recv().ok()? else { return None };
        (!c.cached && c.page_read > after && c.messages.len() > length).then_some(c)
    });
    let first = newest(None, 0);
    follow.load_earlier();
    let history = newest(None, first.messages.len());

    let answers = || two.command("B", "relay.answers", json!([]), WITHIN);
    let total = || two.carried("A") + two.carried("B");
    answers();
    let before = total();
    let missing = Reading::start();
    follow.confirm_after(missing);
    follow.confirm_after(missing);
    let checked = newest(Some(missing), first.messages.len());
    assert_eq!(checked.messages.len(), history.messages.len());
    let bytes = total() - before;
    let routes = answers();
    eprintln!("Confirmation: {bytes} B carried, answers {routes}");
    let pages: u64 = routes.as_object().unwrap().iter()
        .filter(|(path, _)| path.ends_with("/messages") || path.ends_with("/open"))
        .map(|(_, bytes)| bytes.as_u64().unwrap()).sum();
    assert!((1..=1024).contains(&pages), "a revision check should not resend the page: {routes}");
}
