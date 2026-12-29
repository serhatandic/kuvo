//! A saved conversation owns its address before the holder starts reading.
//! Only its reader can take this mailbox. It may outlive the process.
use std::sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

const OUTPUT: usize = 32 * 1024 * 1024;

struct Mail<P, E> {
    id: u64,
    process: Arc<P>,
    session: String,
    native: String,
    queue: Vec<E>,
    bytes: usize,
    missing: bool,
}

pub(crate) struct Mailboxes<P, E>(Mutex<Vec<Mail<P, E>>>, AtomicBool);

impl<P, E> Default for Mailboxes<P, E> {
    fn default() -> Self { Self(Mutex::default(), AtomicBool::new(false)) }
}

impl<P, E> Mailboxes<P, E> {
    fn boxes(&self) -> std::sync::MutexGuard<'_, Vec<Mail<P, E>>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn reserve(&self, id: u64, process: &Arc<P>, native: &str, session: &str) {
        let mut boxes = self.boxes();
        if boxes.iter().any(|m| m.id == id && m.session == session) { return; }
        self.1.store(true, Ordering::Release);
        boxes.push(Mail { id, process: process.clone(), session: session.into(), native: native.into(),
            queue: Vec::new(), bytes: 0, missing: false });
    }

    pub fn reserve_turns(&self, id: u64, process: &Arc<P>, turns: &Map<String, Value>) {
        for (native, note) in turns {
            if let Some(session) = note["session"].as_str() {
                self.reserve(id, process, native, session);
            }
        }
    }

    pub fn process(&self, session: &str) -> Option<Arc<P>> {
        self.boxes().iter().find(|m| m.session == session).map(|m| m.process.clone())
    }

    pub fn question(&self, id: u64, asked: impl Fn(&E) -> bool) -> Option<String> {
        if !self.1.load(Ordering::Acquire) { return None; }
        self.boxes().iter().find(|m| m.id == id && m.queue.iter().any(&asked)).map(|m| m.native.clone())
    }

    pub fn pending(&self, id: u64) -> bool {
        self.1.load(Ordering::Acquire) && self.boxes().iter().any(|m| m.id == id)
    }

    /// None means the event was queued. Only ordinary output uses the byte
    /// budget. A question, answer or terminal event must never wait for space.
    #[cfg(test)]
    pub fn post(&self, id: u64, native: &str, event: E, output: impl FnOnce(&E) -> Option<usize>, gap: E) -> Option<E> {
        self.post_output(id, native, event, output, |_| false, gap)
    }

    pub fn post_output(&self, id: u64, native: &str, mut event: E,
        output: impl FnOnce(&E) -> Option<usize>, keep_decision: fn(&mut E) -> bool, gap: E,
    ) -> Option<E> {
        if !self.1.load(Ordering::Acquire) { return Some(event); }
        let mut boxes = self.boxes();
        let Some(m) = boxes.iter_mut().find(|m| m.id == id && m.native == native) else { return Some(event) };
        if let Some(n) = output(&event) {
            m.bytes = m.bytes.saturating_add(n.saturating_add(std::mem::size_of::<E>()));
            if m.bytes > OUTPUT {
                if !m.missing {
                    m.missing = true;
                    m.queue.push(gap);
                }
                if !keep_decision(&mut event) { return None; }
            }
        }
        m.queue.push(event);
        None
    }

    /// Called with the live routes locked, as is attach. Each event goes
    /// either to the mailbox or to the reader that has already taken it.
    pub fn broadcast(&self, id: u64, event: impl Fn() -> E) -> Vec<String> {
        self.boxes().iter_mut().filter(|m| m.id == id).map(|m| {
            m.queue.push(event());
            m.session.clone()
        }).collect()
    }

    pub fn take(&self, id: u64, session: &str) -> Vec<E> {
        let mut boxes = self.boxes();
        let Some(at) = boxes.iter().position(|m| m.id == id && m.session == session) else { return vec![] };
        let mail = boxes.swap_remove(at);
        self.1.store(!boxes.is_empty(), Ordering::Release);
        mail.queue
    }

    pub fn attach(&self, id: u64, session: &str, events: &mpsc::UnboundedSender<E>) {
        for event in self.take(id, session) {
            let _ = events.send(event);
        }
    }
}

/// The holder's saved request IDs are independent of reader readiness.
pub(crate) fn requests(turns: &Map<String, Value>) -> std::collections::HashMap<Value, String> {
    turns.iter().flat_map(|(native, turn)| {
        turn.get("request").into_iter().chain(turn["earlier"].as_array().into_iter().flatten())
            .filter(|id| !id.is_null()).map(move |id| (id.clone(), native.clone()))
    }).collect()
}


#[test]
fn overflow_keeps_the_decisions_and_reports_one_gap_only_in_that_reply() {
    let mail = Mailboxes::default();
    let process = Arc::new(());
    for session in ["a", "b"] { mail.reserve(1, &process, session, session); }
    for event in ["text", "ask", "tool", "answer", "child", "finish"] {
        assert!(mail.post(1, "a", event, |_| matches!(event, "text" | "tool").then_some(OUTPUT), "gap").is_none());
    }
    mail.broadcast(1, || "exit");
    assert_eq!(mail.take(1, "a"), ["gap", "ask", "answer", "child", "finish", "exit"]);
    assert_eq!(mail.take(1, "b"), ["exit"]);
    assert!(!mail.pending(1));
}
