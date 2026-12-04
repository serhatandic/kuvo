//! The stand-in held to the real box's routes. Every request the app sends it and every answer it
//! gives (each line or event of a followed route too) is checked against the route contract the
//! box is built from (`kuvo_protocol`: its route types come from it, and conformance holds both
//! boxes to it). An answer the real box couldn't give, or a request it wouldn't take, is a stand-in
//! that has drifted from the box, and the app's tests would pass against something that isn't there.
//!
//! In tests drift stops the run, naming the route and the field; shots and the app run against
//! the stand-in (`--stand-in`) only say it, and so do tests with `STAND_IN_DRIFT=list` set, to list
//! every drift at once. It can't see the other way round: the app reading a field no box sends.

use std::collections::BTreeSet;
use std::io::{BufRead, Read, Write};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use kuvo_box::transport::{Request, Response, Stream};

static SAID_ONLY: AtomicBool = AtomicBool::new(false);

/// From now on, drift is only said, never stops the run (shots: a screen set up as no test does).
pub fn said_only() {
    SAID_ONLY.store(true, Ordering::Relaxed);
}

/// Whether drift stops the run, for a stand-in that never answers by itself (tests and shots).
pub(super) fn stops() -> bool {
    !SAID_ONLY.load(Ordering::Relaxed)
}

/// Checks what the app sent.
pub(super) fn request(request: &Request, strict: bool) {
    if let Some(said) = sent_wrong(request) {
        drift(&named(request), said, strict);
    }
}

/// What's wrong with a request, as the box would take it.
fn sent_wrong(request: &Request) -> Option<String> {
    let route = kuvo_protocol::route(&request.method, &request.path)?;
    let error = kuvo_protocol::check_shape(route.body?, request.body.as_ref()).err()?;
    Some(format!("was sent a request the box wouldn't take: {error}"))
}

/// Checks a whole answer.
pub(super) fn answer(request: &Request, response: &Response, strict: bool) {
    check(request, response.status, response.content_type.as_deref(), &response.body, strict);
}

/// Checks a followed route's answer as it's read: its whole body where it's refused, else each
/// line (each event, read as `kuvo_box::lines` reads one).
pub(super) fn stream(request: &Request, stream: Stream, strict: bool) -> Stream {
    let Stream { status, content_type, reader, closer } = stream;
    let request = request.clone();
    let reader = Box::new(Lines::new(reader, status, content_type.as_deref(), move |piece: &[u8]| {
        check(&request, status, Some("application/json"), piece, strict);
    }));
    Stream { status, content_type, reader, closer }
}

fn check(request: &Request, status: u16, content_type: Option<&str>, body: &[u8], strict: bool) {
    if let Some(said) = answered_wrong(request, status, content_type, body) {
        drift(&named(request), said, strict);
    }
}

/// What's wrong with an answer, as the box would give it.
fn answered_wrong(request: &Request, status: u16, content_type: Option<&str>, body: &[u8]) -> Option<String> {
    let error = kuvo_protocol::check_answer(&request.method, &request.path, status, content_type.unwrap_or_default(), body).err()?;
    Some(format!("answered {status} as the box wouldn't: {error}"))
}

/// A request's route as the contract names it (`GET kuvo/bots/:id`), else as it was sent.
fn named(request: &Request) -> String {
    kuvo_protocol::route(&request.method, &request.path)
        .map_or_else(|| format!("{} {}", request.method, request.route()), |route| format!("{} {}", route.method, route.path))
}

/// Says a drift once per run, and stops the run where it's strict; unless it's one of those known.
fn drift(route: &str, said: String, strict: bool) {
    let plain = without_indices(&said);
    if KNOWN.iter().any(|(known, words, _)| *known == route && says(&plain, words)) {
        return;
    }
    let said = format!("{route} {said}");
    static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    if !SAID.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(said.clone()) {
        return;
    }
    // Straight to stderr, past a test's captured output, so it's seen from any thread; and the run
    // stopped whole, since a panic on one of the client's own threads wouldn't fail the test.
    let thread = std::thread::current();
    let during = thread.name().map(|name| format!(" (in {name})")).unwrap_or_default();
    let _ = writeln!(std::io::stderr(), "The stand-in has drifted from the box{during}: {said}");
    if strict && std::env::var("STAND_IN_DRIFT").as_deref() != Ok("list") {
        std::process::abort();
    }
}

/// What's said with a list's places left out (`rows[2].kind` as `rows[].kind`), as `KNOWN` says it.
fn without_indices(said: &str) -> String {
    let mut plain = String::with_capacity(said.len());
    let mut chars = said.chars().peekable();
    while let Some(next) = chars.next() {
        plain.push(next);
        if next == '[' {
            while chars.next_if(char::is_ascii_digit).is_some() {}
        }
    }
    plain
}

/// Whether `said` says `words` somewhere, a `*` in them standing for one key of a map (no `.`).
fn says(said: &str, words: &str) -> bool {
    fn from_here(said: &str, words: &str) -> bool {
        let Some((head, tail)) = words.split_once('*') else { return said.starts_with(words) };
        let Some(rest) = said.strip_prefix(head) else { return false };
        let key = rest.find('.').unwrap_or(rest.len());
        key > 0 && from_here(&rest[key..], tail)
    }
    said.char_indices().any(|(at, _)| from_here(&said[at..], words))
}

/// Drift known when the check came in (#5197): each a route, the words of what's wrong (from
/// `body`; a `*` is any one key of a map), and why it's left. Only ever shorter: fix one and take
/// it out. One hides the rest of its answer: whatever comes after it, and for a field the box
/// doesn't send, everything else in the object it's in. "The box sends it" means the real box
/// answers that beyond its contract: the contract (`kuvo_protocol`'s Rust additions) is behind.
const KNOWN: &[(&str, &str, &str)] = &[
    ("GET kuvo/computers", "body.computers[].vouching is an unexpected field", "no box says it: the app's vouching notice is left over"),
    ("GET kuvo/groups/:id", "body.busy is an unexpected field", "the box sends it (kuvo_work groups/view.rs)"),
    ("GET kuvo/sessions/list", "body.projects.*.folders is an unexpected field", "the box sends it: a project's record, kept whole"),
    ("GET kuvo/settings/:section", ".groups[].rows[].choices[].mark is an unexpected field", "the box sends it (kuvo_services settings/new_sessions.rs)"),
    ("GET kuvo/settings/:section/events", ".groups[].rows[].choices[].mark is an unexpected field", "the box sends it (kuvo_services settings/new_sessions.rs)"),
    ("GET kuvo/setup", "body.standby is an unexpected field", "the box sends it: the setup's document, kept whole"),
    ("GET kuvo/work", "body.activity.sessions[].folder is an unexpected field", "the box sends it (kuvo-box serve/agents/background.rs)"),
    ("PATCH kuvo/settings/:section", ".groups[].rows[].choices[].mark is an unexpected field", "the box sends it (kuvo_services settings/new_sessions.rs)"),
    ("PATCH kuvo/work-queue/items/:item", "body matches none of its alternatives (body.reason is an unexpected field", "the box sends it (kuvo_work queue/items/edit.rs, changed-meanwhile)"),
    ("POST kuvo/computers/key_devbox/allow-devices", "POST kuvo/computers/key_devbox/allow-devices has no exported shape", "no box has this route: the app's Allow Devices action is left over"),
    ("GET kuvo/sessions/:id/queue", "body.deliveryLine is an unexpected field", "the box sends it (kuvo_engine queue.rs, a delivery not confirmed)"),
    ("GET kuvo/accounts/catalog", "body.engine[].actions[].id matches none of its alternatives (body does not match String(\"signIn\")", "stand-in: an engine account's action the catalog doesn't name"),
    ("GET kuvo/agents/api/event", "body.reason is an unexpected field", "stand-in: the coding agents away, as the old box said it"),
    ("GET kuvo/agents/api/session/:id/message", "body.reason is an unexpected field", "stand-in: the coding agents away, as the old box said it"),
    ("GET kuvo/bots", "body.bots[].look.color is missing", "stand-in: a bot's look without its color"),
    ("GET kuvo/bots", "body.bots[].now.asking is missing", "stand-in: a bot's state without all its counts"),
    ("GET kuvo/bots", "body.bots[].now.since is missing", "stand-in: a bot's state without since"),
    ("GET kuvo/bots", "body.elsewhere[].now.since is missing", "stand-in: a bot's state without since"),
    ("GET kuvo/bots/events", "body.elsewhere[].now.since is missing", "stand-in: a bot's state without since"),
    ("GET kuvo/computers", "body.computers[].title is missing", "stand-in: a computer row without its title"),
    ("GET kuvo/computers", "body.joining[].reachTitles is missing", "stand-in: a joining row without its reach titles"),
    ("GET kuvo/file/text", "body.message is missing", "stand-in: a route it doesn't answer, as a bare 404"),
    ("GET kuvo/folders", "body.message is missing", "stand-in: a route it doesn't answer, as a bare 404"),
    ("GET kuvo/groups", "body.groups[].members[].look.color is missing", "stand-in: a bot's look without its color"),
    ("GET kuvo/groups/joinable", "body.bots[].look.color is missing", "stand-in: a bot's look without its color"),
    ("GET kuvo/sessions/:id/asks", "body.message is missing", "stand-in: a route it doesn't answer, as a bare 404"),
    ("GET kuvo/sessions/models", "body.sessions.*.name does not match String", "stand-in: a model without a name, as null"),
    ("GET kuvo/setup/outputs", "body.artifacts[].kind matches none of its alternatives (body does not match String(\"memory\")", "stand-in: an output kind the box doesn't say"),
    ("GET kuvo/setup/runs-on/events", "body.computers[].offered.known is missing", "stand-in: an offered computer without known"),
    ("GET kuvo/setup/sessions/list/events", "body.projects.*.asking is missing", "stand-in: another computer's project without asking"),
    ("GET kuvo/setup/sessions/list/events", "body.projects.*.on.lastSeen does not match Number", "stand-in: lastSeen as null"),
    ("GET kuvo/setup/sessions/list/events", "body.sessions.*.on.lastSeen does not match Number", "stand-in: lastSeen as null"),
    ("GET kuvo/wakes/:session", "body.watches[].check is missing", "stand-in: a watch without its check"),
    ("GET kuvo/work-queue", "body.items[].doneAt does not match Number", "stand-in: doneAt as null"),
    ("GET kuvo/work-queue", "body.items[].lastNote.mentions is an unexpected field", "stand-in: its own note fields, left in the row"),
    ("GET kuvo/work-queue", "body.items[].relations is an unexpected field", "stand-in: its own links, left in the row (the box says itemRelations)"),
    ("GET kuvo/work-queue/items/:item", "body.item.bodyMentions[].item is missing", "stand-in: a mention without its item"),
    ("GET kuvo/work-queue/items/:item", "body.item.files[].size is missing", "stand-in: a file without its size"),
    ("GET kuvo/work-queue/items/:item", "body.item.lastNote.mentions is an unexpected field", "stand-in: its own note fields, left in the row"),
    ("GET kuvo/work-queue/items/:item", "body.item.relations is an unexpected field", "stand-in: its own links, left in the row (the box says itemRelations)"),
    ("GET kuvo/work-queue/preferences", "body.useWorkQueue is missing", "stand-in: a box from before it kept useWorkQueue"),
    ("GET kuvo/work/background/:session", "body.subagents[].model is an unexpected field", "stand-in: a subagent row with its model"),
    ("GET kuvo/work/subagents/:session", "body.done[].effort is an unexpected field", "stand-in: a finished subagent with its effort"),
    ("PATCH kuvo/bots/:id", "body.bot matches none of its alternatives (body.deletes is missing", "stand-in: a bot without what deleting it takes"),
    ("PATCH kuvo/work-queue/items/:item", "body matches none of its alternatives (body.item.relations is an unexpected field", "stand-in: its own links, left in the row (the box says itemRelations)"),
    ("PATCH kuvo/work-queue/preferences", "body.useWorkQueue is missing", "stand-in: a box from before it kept useWorkQueue"),
    ("POST kuvo/bots", "body.bot.deletes is missing", "stand-in: a bot without what deleting it takes"),
    ("POST kuvo/computers/add/:id/answer", "body.try.destination is missing", "stand-in: an add's try without its destination"),
    ("POST kuvo/groups", "body.group matches none of its alternatives (body.members[].look.color is missing", "stand-in: a bot's look without its color"),
    ("POST kuvo/marketplace/agents/:id/add", "body.bot.deletes is missing", "stand-in: a bot without what deleting it takes"),
    ("POST kuvo/update", "body.blocked is missing", "stand-in: Update Now answered with only where it's got to"),
];

/// A followed route's reader, handing on each line or event (or a refusal's whole body) as it's
/// read, and what it reads unchanged.
struct Lines<F> {
    reader: Box<dyn BufRead + Send>,
    /// What the last `fill_buf` gave, so what's consumed of it can be kept.
    seen: Vec<u8>,
    line: Vec<u8>,
    /// An event's `data:` lines so far, joined as a client joins them.
    event: Option<Vec<u8>>,
    sse: bool,
    /// A refusal: one answer, handed on whole once it's read.
    whole: bool,
    json: bool,
    each: F,
}

impl<F: FnMut(&[u8])> Lines<F> {
    fn new(reader: Box<dyn BufRead + Send>, status: u16, content_type: Option<&str>, each: F) -> Lines<F> {
        let sse = content_type.is_some_and(|kind| kind.starts_with("text/event-stream"));
        let json = sse || content_type.is_some_and(|kind| kind.contains("json"));
        Lines { reader, seen: Vec::new(), line: Vec::new(), event: None, sse, whole: status >= 300, json, each }
    }

    fn ended(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if self.sse && !self.whole {
            if line.is_empty() {
                if let Some(event) = self.event.take() {
                    (self.each)(&event);
                }
            } else if let Some(data) = line.strip_prefix(b"data:") {
                let data = data.strip_prefix(b" ").unwrap_or(data);
                let event = self.event.get_or_insert_with(Vec::new);
                if !event.is_empty() {
                    event.push(b'\n');
                }
                event.extend_from_slice(data);
            }
            return;
        }
        if !line.iter().all(u8::is_ascii_whitespace) {
            (self.each)(line);
        }
    }
}

impl<F: FnMut(&[u8])> Read for Lines<F> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let available = self.fill_buf()?;
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        self.consume(count);
        Ok(count)
    }
}

impl<F: FnMut(&[u8])> BufRead for Lines<F> {
    fn fill_buf(&mut self) -> std::io::Result<&[u8]> {
        let available = self.reader.fill_buf()?;
        self.seen.clear();
        self.seen.extend_from_slice(available);
        if available.is_empty() {
            let line = std::mem::take(&mut self.line);
            if !line.is_empty() {
                self.ended(&line);
            }
            if let Some(event) = self.event.take() {
                (self.each)(&event);
            }
        }
        Ok(&self.seen)
    }

    fn consume(&mut self, count: usize) {
        self.reader.consume(count);
        let consumed: Vec<u8> = self.seen.drain(..count.min(self.seen.len())).collect();
        if !self.json {
            return;
        }
        for byte in consumed {
            if byte == b'\n' && !self.whole {
                let line = std::mem::take(&mut self.line);
                self.ended(&line);
            } else {
                self.line.push(byte);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Cursor;

    /// What a reader over `text` hands on, and what it reads.
    fn read(text: &str, status: u16, content_type: &str) -> (Vec<String>, String) {
        let mut pieces = Vec::new();
        let mut read = String::new();
        let reader: Box<dyn BufRead + Send> = Box::new(Cursor::new(text.as_bytes().to_vec()));
        let mut lines = Lines::new(reader, status, Some(content_type), |piece: &[u8]| pieces.push(String::from_utf8_lossy(piece).into_owned()));
        lines.read_to_string(&mut read).unwrap();
        drop(lines);
        (pieces, read)
    }

    #[test]
    fn a_followed_route_is_checked_a_line_at_a_time_and_read_as_it_came() {
        let text = "{\"a\":1}\n\n{\"b\":2}\r\n{\"c\":3}";
        assert_eq!(read(text, 200, "application/x-ndjson"), (vec!["{\"a\":1}".into(), "{\"b\":2}".into(), "{\"c\":3}".into()], text.into()));
    }

    #[test]
    fn an_event_is_checked_whole_however_many_lines_it_takes() {
        let text = "data: {\"a\":\ndata: 1}\n\n: kept alive\ndata: {\"b\":2}\n\n";
        assert_eq!(read(text, 200, "text/event-stream"), (vec!["{\"a\":\n1}".into(), "{\"b\":2}".into()], text.into()));
    }

    #[test]
    fn a_refused_followed_route_is_checked_whole() {
        let text = "{\"message\":\n\"No.\"}";
        assert_eq!(read(text, 404, "application/json").0, vec![text.to_owned()]);
    }

    #[test]
    fn an_answer_the_box_couldnt_give_is_named_by_its_route_and_field() {
        assert_eq!(named(&Request::get("kuvo/wakes/ses_mira?after=1")), "GET kuvo/wakes/:session");
        let said = answered_wrong(&Request::get("kuvo/work-queue/preferences"), 200, Some("application/json"), br#"{"visible":true,"useWorkQueue":true,"extra":1}"#);
        assert_eq!(said.as_deref(), Some("answered 200 as the box wouldn't: body.extra is an unexpected field"));
        assert_eq!(answered_wrong(&Request::get("kuvo/work-queue/preferences"), 200, Some("application/json"), br#"{"visible":true,"useWorkQueue":true}"#), None);
    }

    #[test]
    fn a_refusal_says_what_the_box_says_of_it() {
        let gone = Request::delete("kuvo/sessions/ses_a/queue/msg_a");
        assert!(answered_wrong(&gone, 404, Some("application/json"), b"{}").is_some_and(|said| said.contains("body.message is missing")));
        assert_eq!(answered_wrong(&gone, 404, Some("application/json"), br#"{"message":"That message isn't waiting any more."}"#), None);
    }

    #[test]
    fn known_drift_is_matched_whatever_place_in_a_list_it_is_at() {
        assert_eq!(without_indices("body.activity.sessions[12].folder in [a]"), "body.activity.sessions[].folder in [a]");
    }

    #[test]
    fn known_drift_under_a_map_is_matched_by_one_key_only() {
        let words = "body.sessions.*.name does not match String";
        assert!(says("answered 200: body.sessions.ses_a.name does not match String", words));
        assert!(!says("answered 200: body.sessions.ses_a.account.name does not match String", words));
        assert!(says("x .groups[].rows[] y", ".groups[].rows[]"));
    }

    #[test]
    fn a_request_the_box_wouldnt_take_is_named() {
        assert!(sent_wrong(&Request::post("kuvo/sign-in/return", json!({ "url": 1 }))).is_some_and(|said| said.contains("body.url")));
        assert!(sent_wrong(&Request { body: None, ..Request::post("kuvo/sign-in/return", json!({})) }).is_some_and(|said| said.contains("is missing")));
        assert_eq!(sent_wrong(&Request::post("kuvo/sign-in/return", json!({ "url": "http://127.0.0.1/" }))), None);
    }
}
