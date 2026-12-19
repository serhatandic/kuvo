//! One local diagnostic for a busy minute. Count encrypted data frames, including
//! the relay address header. Never keep a peer, an arbitrary field name or a body.
use super::{Duration, Envelope, Instant};
use std::collections::BTreeMap;

const LIMIT: u64 = 5_000_000;
const MINUTE: Duration = Duration::from_secs(60);

pub(super) fn kind(mail: &Envelope) -> &'static str {
    [
        "setupLists",
        "setupListsDelta",
        "setupListsAck",
        "agents",
        "agentsAt",
        "activity",
        "archiveCopy",
        "archiveAt",
        "noticeCopy",
        "noticeMarks",
        "libraryCopy",
        "outputCopy",
        "workQueue",
        "docs",
        "limits",
        "seatPart",
        "seat",
        "sessionFollow",
        "move",
        "letter",
        "vaultCopies",
        "authority",
        "rows",
        "ask",
    ]
    .into_iter()
    .find(|key| mail.0.contains_key(*key))
    .unwrap_or("other")
}

pub(super) struct Traffic {
    start: Instant,
    bytes: u64,
    kinds: BTreeMap<(&'static str, &'static str), (u64, u64)>,
}

impl Traffic {
    pub(super) fn new() -> Self {
        Self {
            start: Instant::now(),
            bytes: 0,
            kinds: BTreeMap::new(),
        }
    }

    pub(super) fn record(&mut self, direction: &'static str, kind: &'static str, payload: usize) {
        self.flush();
        let bytes = payload as u64 + 17;
        #[cfg(debug_assertions)]
        if direction == "out" && std::env::var_os("KUVO_TEST_RELAY_TRAFFIC").is_some() {
            eprintln!("relay-frame {kind} {bytes}");
        }
        self.bytes += bytes;
        let entry = self.kinds.entry((direction, kind)).or_default();
        entry.0 += 1;
        entry.1 += bytes;
    }

    pub(super) fn flush(&mut self) {
        if let Some(line) = self.report() {
            eprintln!("{line}");
        }
    }

    fn report(&mut self) -> Option<String> {
        if self.start.elapsed() < MINUTE {
            return None;
        }
        let minute = std::mem::replace(self, Self::new());
        (minute.bytes > LIMIT).then(|| {
            let mut line = format!("Relay minute (frames/bytes) total={}", minute.bytes);
            for ((direction, kind), (frames, bytes)) in minute.kinds {
                use std::fmt::Write;
                let _ = write!(line, " {direction}.{kind}={frames}/{bytes}");
            }
            line
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test(start_paused = true)]
    async fn only_busy_minutes_report_counts_without_peer_fields() {
        let mail = |value: serde_json::Value| Envelope(value.as_object().unwrap().clone());
        let lists = mail(json!({"at":1, "setupLists":{"part":"private"}}));
        let unknown = mail(json!({"private":true}));
        let mut traffic = Traffic::new();
        traffic.record("out", kind(&lists), 1_000);
        tokio::time::advance(MINUTE).await;
        assert!(traffic.report().is_none());
        for _ in 0..100 {
            traffic.record("out", kind(&lists), 49_983);
        }
        tokio::time::advance(MINUTE).await;
        assert!(traffic.report().is_none());
        for _ in 0..100 {
            traffic.record("out", kind(&lists), 49_983);
        }
        traffic.record("in", kind(&unknown), 83);
        assert!(traffic.report().is_none());
        tokio::time::advance(MINUTE).await;
        let line = traffic.report().unwrap();
        assert!(line.contains("out.setupLists=100/5000000"));
        assert!(line.contains("in.other=1/100"));
        assert!(!line.contains("private"));
        assert!(traffic.report().is_none());
    }
}
