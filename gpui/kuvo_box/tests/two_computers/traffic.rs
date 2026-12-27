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
struct CountLine(Arc<dyn Transport>, Arc<AtomicU64>);
struct Bytes {
    inner: Box<dyn std::io::BufRead + Send>,
    pending: Vec<u8>,
    total: Arc<AtomicU64>,
}
impl std::io::Read for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        for part in buf[..n].split_inclusive(|b| *b == b'\n') {
            self.pending.extend_from_slice(part);
            if part.ends_with(b"\n") {
                let frame: serde_json::Value = serde_json::from_slice(&self.pending)?;
                if frame.get("d").is_some() {
                    self.total
                        .fetch_add(self.pending.len() as u64, Ordering::Relaxed);
                }
                self.pending.clear();
            }
        }
        Ok(n)
    }
}
impl Transport for CountLine {
    fn send(&self, request: &Request) -> kuvo_box::Result<Response> {
        self.0.send(request)
    }
    fn open(&self, request: &Request, hold: &dyn Fn(Closer) -> bool) -> kuvo_box::Result<Stream> {
        let mut stream = self.0.open(request, hold)?;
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
        let b = two.b_from_a();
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
    let topic = Arc::new(AtomicU64::new(0));
    let b = BoxClient::new(CountLine(two.b_from_a().transport(), topic.clone()));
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
    assert!(topic.swap(0, Ordering::Relaxed) > 0);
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
    let activity = topic.load(Ordering::Relaxed);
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
