//! Local totals per hour and extra detail for a busy minute. Count encrypted data frames, including
//! the relay address header. Never keep a peer, an arbitrary field name or a body.
use super::{Duration, Envelope, Instant};
use crate::parts::{PART_KIND, PEER_MAIL, PEER_MAIL_PART};
use std::{collections::BTreeMap, fmt};

const HOUR: Duration = Duration::from_secs(3600);
const LIMIT: u64 = 5_000_000;
const MINUTE: Duration = Duration::from_secs(60);

/// What peer mail can be about: only these names are logged, never one another computer made up.
const ABOUT: [&str; 15] = [
    "insights", "usage", "reset", "turn", "state", "result", "stop", "settled", "work", "held",
    "report", "memory", "posted", "note", "drop",
];

/// What a message in `workQueue` says, the first of these it has: the ones about the queue itself.
const QUEUE: [&str; 16] = [
    "custodyCheck", "ownerRequest", "ownerReply",
    "part", "steps", "queue", "check", "ask", "held", "copyState", "copyHas", "copyGive", "copyGiven",
    "copyMerge", "copyMerged", "copyDeletes",
];
/// What an `act` in it asks for: `work-queue-main` is the queue, the others only travel the same way.
const AREAS: [&str; 5] = ["work-queue-main", "ownership", "computers", "marketplace", "library"];

/// A frame's name in the line: its field, and for peer mail what it's about, whole or in parts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Kind(&'static str, Option<&'static str>);

impl Kind {
    pub(super) const SESSION: Self = Self("session", None);
    pub(super) const INSTALLER: Self = Self("installer", None);
    pub(super) const REMOVAL: Self = Self("removal", None);
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)?;
        self.1.map_or(Ok(()), |about| write!(f, ".{about}"))
    }
}

pub(super) fn kind(mail: &Envelope) -> Kind {
    let field = field(mail);
    if field == "workQueue" {
        let said = &mail.0[field];
        // Immediate file reads share this envelope with unrelated calls,
        // including during handover. Only ever report fixed names.
        if said["memory"] == true {
            if said["act"]["action"] == "file" {
                return Kind(field, Some("fileRequest"));
            }
            let value = &said["acted"]["value"];
            if value["from"].is_u64() && value["data"].is_string() {
                return Kind(field, Some("fileReply"));
            }
        }
        let area = said["act"]["area"].as_str();
        let about = QUEUE.into_iter().find(|name| said.get(name).is_some())
            .or_else(|| AREAS.into_iter().find(|known| Some(*known) == area));
        return Kind(field, about);
    }
    let about = match field {
        PEER_MAIL => mail.0[field].get("kind"),
        PEER_MAIL_PART => mail.0[field].get(PART_KIND),
        _ => None,
    };
    let about = about.and_then(|about| about.as_str());
    Kind(field, ABOUT.into_iter().find(|known| Some(*known) == about))
}

fn field(mail: &Envelope) -> &'static str {
    [
        "setupLists",
        "setupListsDelta",
        "setupListsAck",
        "setupListsCheck",
        "setupListsHas",
        "accountCall",
        "accountAnswer",
        "accountProbe",
        "accountProbed",
        "planHint",
        "sessionFollows",
        "custodyHeld",
        "models",
        "agents",
        "agentsDelta",
        "activity",
        "still",
        "agentsAt",
        "archiveCopy",
        "archiveAt",
        "noticeCopy",
        "noticeMarks",
        "libraryCopy",
        "outputCopy",
        "workQueue",
        "docs",
        "limits",
        "atComputer",
        PEER_MAIL_PART,
        PEER_MAIL,
        "groupChats",
        "groupChatsPart",
        "sessionFollow",
        "move",
        "moving",
        "letter",
        "letterPart",
        "vaultCopies",
        "authority",
        "rows",
        "ask",
    ]
    .into_iter()
    .find(|key| mail.0.contains_key(*key))
    .unwrap_or("other")
}

#[derive(Default)]
struct Counts {
    bytes: u64,
    kinds: BTreeMap<(&'static str, Kind), (u64, u64)>,
}

impl Counts {
    fn add(&mut self, direction: &'static str, kind: Kind, frames: u64, bytes: u64) {
        self.bytes += bytes;
        let entry = self.kinds.entry((direction, kind)).or_default();
        entry.0 += frames;
        entry.1 += bytes;
    }

    fn line(&self, period: &str) -> String {
        let mut line = format!("Relay {period} (frames/bytes) total={}", self.bytes);
        for ((direction, kind), (frames, bytes)) in &self.kinds {
            use std::fmt::Write;
            let _ = write!(line, " {direction}.{kind}={frames}/{bytes}");
        }
        line
    }
}

pub(super) struct Traffic {
    minute: Counts,
    hour: Counts,
    next: Instant,
    hour_end: Instant,
}

impl Traffic {
    pub(super) fn new() -> Self {
        let now = Instant::now();
        Self {
            minute: Counts::default(),
            hour: Counts::default(),
            next: now + MINUTE,
            hour_end: now + HOUR,
        }
    }

    pub(super) fn record(&mut self, direction: &'static str, kind: Kind, payload: usize) {
        self.flush();
        let bytes = payload as u64 + 17;
        #[cfg(debug_assertions)]
        if direction == "out" && std::env::var_os("KUVO_TEST_RELAY_TRAFFIC").is_some() {
            eprintln!("relay-frame {kind} {bytes}");
        }
        self.minute.add(direction, kind, 1, bytes);
    }

    pub(super) fn flush(&mut self) {
        self.report(|line| eprintln!("{line}"));
    }

    // The connection already calls this with each data frame and on its
    // heartbeat. Fold the minute once, with no second lookup per frame.
    fn report(&mut self, mut emit: impl FnMut(String)) {
        let now = Instant::now();
        if now < self.next {
            return;
        }
        let answers = kuvo_server::answers::take_minute();
        if self.minute.bytes > LIMIT {
            let mut line = self.minute.line("minute");
            for (route, (updates, bytes)) in answers {
                use std::fmt::Write;
                let _ = write!(line, " answer.{route}={updates}/{bytes}");
            }
            emit(line);
        }
        for ((direction, kind), (frames, bytes)) in std::mem::take(&mut self.minute).kinds {
            self.hour.add(direction, kind, frames, bytes);
        }
        if now >= self.hour_end {
            let hour = std::mem::take(&mut self.hour);
            if hour.bytes != 0 {
                emit(hour.line("hour"));
            }
            self.hour_end = now + HOUR;
        }
        self.next = (now + MINUTE).min(self.hour_end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Both clocks drain the server's process-wide answer counters.
    static ANSWERS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    impl Traffic {
        fn lines(&mut self) -> Vec<String> {
            let mut lines = Vec::new();
            self.report(|line| lines.push(line));
            lines
        }
    }

    #[test]
    fn queue_files_are_distinct_from_other_immediate_calls() {
        let name = |said| kind(&crate::parts::memory_work_queue_mails(said, 42).unwrap()[0]).to_string();
        assert_eq!(name(json!({"act":{"action":"file","name":"private"}})), "workQueue.fileRequest");
        assert_eq!(name(json!({"acted":{"value":{"from":0,"data":"private"}}})), "workQueue.fileReply");
        assert_eq!(name(json!({"act":{"action":"private"}})), "workQueue");
        assert_eq!(name(json!({"acted":{"value":{"from":0}}})), "workQueue");
    }

    #[tokio::test(start_paused = true)]
    async fn a_quiet_hour_accounts_for_each_direction_once() {
        let _guard = ANSWERS.lock().await;
        let mail = Envelope(json!({"sessionFollow":{"name":"private"}}).as_object().unwrap().clone());
        let other = Envelope(json!({"private":"private"}).as_object().unwrap().clone());
        let mut traffic = Traffic::new();
        traffic.record("out", kind(&mail), 83);
        tokio::time::advance(HOUR - Duration::from_secs(1)).await;
        assert!(traffic.lines().is_empty());
        traffic.record("out", kind(&mail), 183);
        traffic.record("in", kind(&mail), 383);
        traffic.record("in", kind(&other), 33);
        tokio::time::advance(Duration::from_secs(1)).await;
        assert_eq!(traffic.lines(), [
            "Relay hour (frames/bytes) total=750 in.other=1/50 in.sessionFollow=1/400 out.sessionFollow=2/300"
        ]);
        assert!(traffic.lines().is_empty());
        tokio::time::advance(HOUR).await;
        assert!(traffic.lines().is_empty(), "no mail, no log");
        traffic.record("in", Kind::SESSION, 23);
        tokio::time::advance(HOUR).await;
        assert_eq!(traffic.lines(), ["Relay hour (frames/bytes) total=40 in.session=1/40"]);
    }

    #[tokio::test(start_paused = true)]
    async fn only_busy_minutes_report_counts_without_peer_fields() {
        let _guard = ANSWERS.lock().await;
        let mail = |value: serde_json::Value| Envelope(value.as_object().unwrap().clone());
        let lists = mail(json!({"at":1, "setupLists":{"part":"private"}}));
        let unknown = mail(json!({"private":true}));
        let mut traffic = Traffic::new();
        traffic.record("out", kind(&lists), 1_000);
        tokio::time::advance(MINUTE).await;
        assert!(traffic.lines().is_empty());
        for _ in 0..100 {
            traffic.record("out", kind(&lists), 49_983);
        }
        tokio::time::advance(MINUTE).await;
        assert!(traffic.lines().is_empty());
        for _ in 0..100 {
            traffic.record("out", kind(&lists), 49_983);
        }
        traffic.record("in", kind(&unknown), 83);
        kuvo_server::answers::Answer::route("GET", "kuvo/sessions/private/open?find=private").update(321);
        assert!(traffic.lines().is_empty());
        tokio::time::advance(MINUTE).await;
        let line = traffic.lines().pop().unwrap();
        assert!(line.contains("out.setupLists=100/5000000"));
        assert!(line.contains("in.other=1/100"));
        assert!(line.contains("answer.kuvo/sessions/:session/open=1/321"));
        assert!(!line.contains("private"));
        assert!(traffic.lines().is_empty());
        // The busy minute appears in the hourly totals once. Even when
        // both lines are due, answer routes belong only to the minute.
        traffic.record("in", Kind::SESSION, 5_000_000);
        tokio::time::advance(HOUR - MINUTE * 3).await;
        let lines = traffic.lines();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("Relay minute "));
        assert_eq!(lines[1], "Relay hour (frames/bytes) total=15001134 in.other=1/100 in.session=1/5000017 out.setupLists=201/10001017");
        assert!(traffic.lines().is_empty());
    }

    #[test]
    fn a_message_in_parts_is_named_by_what_it_is_about() {
        let names = |body: serde_json::Value| {
            crate::peer_mails(body, 42, None)
                .unwrap()
                .iter()
                .map(|frame| kind(frame).to_string())
                .collect::<Vec<_>>()
        };
        let long = "word ".repeat(20_000);
        assert_eq!(names(json!({"kind":"insights"})), ["seat.insights"]);
        let parts = names(json!({"kind":"insights", "records":long}));
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|name| name == "seatPart.insights"), "{parts:?}");
        let queue = |said: serde_json::Value| kind(&crate::work_queue_mails(said, 42).unwrap()[0]).to_string();
        assert_eq!(queue(json!({"steps":[], "hold":true})), "workQueue.steps");
        assert_eq!(queue(json!({"act":{"area":"work-queue-main"}})), "workQueue.work-queue-main");
        assert_eq!(queue(json!({"act":{"area":"private"}})), "workQueue");
        // Another computer's own word is never logged, and an earlier release names no kind.
        assert!(names(json!({"kind":"private", "text":long})).iter().all(|name| name == "seatPart"));
        assert!(names(json!({"text":long})).iter().all(|name| name == "seatPart"));
    }
}
