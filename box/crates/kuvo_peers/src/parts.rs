//! Bounded multipart snapshots, in the existing peer mail format.

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use kuvo_wire::{
    json::ordinary,
    keys::{decode, encode},
    mail::{Envelope, MAX_PLAINTEXT},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const PART_BYTES: usize = 40_000;
/// The most parts one whole goes in to a computer that doesn't say `LONG_FEATURE`.
const MAX_PARTS: usize = 200;
/// Takes a whole of more parts than a release before did (`MAX_PARTS`): about 45 MB, where a list of
/// 20,000 conversations is 7.
pub const LONG_FEATURE: &str = "line.long-lists";
const LONG_PARTS: usize = 1_500;
/// The parts of all unfinished wholes of one sender together (84 MB): a long one, and three that any
/// computer takes beside it.
const MAX_PENDING_PARTS: usize = LONG_PARTS + 3 * MAX_PARTS;
/// The most bytes that go in parts to a computer without `LONG_FEATURE`.
pub const SHORT_BYTES: usize = MAX_PARTS * PART_BYTES / 4 * 3;

#[derive(Deserialize, Serialize)]
pub struct Part {
    whole: String,
    i: usize,
    of: usize,
    d: String,
    s: String,
}

#[derive(Default)]
pub struct Parts(VecDeque<Assembly>);

struct Assembly {
    digest: String,
    letter: String,
    pieces: Vec<Option<String>>,
    remaining: usize,
}

impl Parts {
    pub fn add(&mut self, part: Part) -> Option<Vec<u8>> {
        if !(2..=LONG_PARTS).contains(&part.of)
            || part.i >= part.of
            || part.d.len() > PART_BYTES
            || decode(&part.whole)?.len() != 32
        {
            return None;
        }
        let before = self
            .0
            .iter()
            .position(|current| current.digest == part.whole && current.letter == part.s);
        let index = match before {
            Some(index) if self.0[index].pieces.len() == part.of => index,
            _ => {
                if let Some(index) = before {
                    self.0.remove(index);
                }
                while self.0.len() == 4
                    || self.0.iter().map(|whole| whole.pieces.len()).sum::<usize>() + part.of
                        > MAX_PENDING_PARTS
                {
                    self.0.pop_front();
                }
                self.0.push_back(Assembly {
                    digest: part.whole,
                    letter: part.s,
                    pieces: vec![None; part.of],
                    remaining: part.of,
                });
                self.0.len() - 1
            }
        };
        let assembly = &mut self.0[index];
        if assembly.pieces[part.i].replace(part.d).is_none() {
            assembly.remaining -= 1;
        }
        if assembly.remaining != 0 {
            return None;
        }
        let assembly = self.0.remove(index)?;
        let combined: String = assembly.pieces.into_iter().flatten().collect();
        (encode(&Sha256::digest(&combined)) == assembly.digest)
            .then(|| decode(&combined))
            .flatten()
    }
}

/// Whether `len` bytes go in parts: more than one, and no more than one whole goes in.
pub fn fits(len: usize) -> bool {
    (2..=MAX_PARTS).contains(&(len * 4).div_ceil(3).div_ceil(PART_BYTES))
}

pub fn split(bytes: &[u8]) -> Option<Arc<[Part]>> {
    split_up_to(bytes, MAX_PARTS)
}

/// For a computer with `LONG_FEATURE`.
pub fn split_long(bytes: &[u8]) -> Option<Arc<[Part]>> {
    split_up_to(bytes, LONG_PARTS)
}

fn split_up_to(bytes: &[u8], most: usize) -> Option<Arc<[Part]>> {
    let encoded = encode(bytes);
    let of = encoded.len().div_ceil(PART_BYTES);
    if !(2..=most).contains(&of) {
        return None;
    }
    let whole = encode(&Sha256::digest(&encoded));
    Some(
        encoded
            .as_bytes()
            .chunks(PART_BYTES)
            .enumerate()
            .map(|(i, d)| Part {
                whole: whole.clone(),
                i,
                of,
                d: String::from_utf8_lossy(d).into_owned(),
                s: String::new(),
            })
            .collect(),
    )
}

/// Work Queue mail uses the same part spelling and digest as documents. The
/// whole is the compact JSON before the enclosing mail's version and clock.
pub fn work_queue_mails(payload: Value, at: i64) -> Option<Vec<Envelope>> {
    queue_mails(payload, at, false, MAX_PARTS)
}

/// The same for a list's mail (`copies`). An item with as many long notes as it can have, and an
/// offline client's history of them, is more than `MAX_PARTS`: `long`, for a computer with
/// `LONG_FEATURE`.
pub(crate) fn list_mails(payload: Value, at: i64, long: bool) -> Option<Vec<Envelope>> {
    queue_mails(payload, at, false, if long { LONG_PARTS } else { MAX_PARTS })
}

/// Quiet Work Queue reads mark every frame, including a one-frame reply.
/// The marker is outside the assembled JSON and its digest.
pub(crate) fn memory_work_queue_mails(payload: Value, at: i64) -> Option<Vec<Envelope>> {
    queue_mails(payload, at, true, MAX_PARTS)
}

/// What a computer answered another's request with, on its way back.
pub struct Answered<'a> {
    pub status: u16,
    pub value: Value,
    /// It may have changed something, so one that went well is never said to have failed.
    pub changes: bool,
    /// The computer that answers, by its name.
    pub here: &'a str,
}

/// An answer to another computer's request, as mail (`payload`: how it's worded there). It always
/// goes: one too large for mail is answered without what's large in it, as who asked would wait for
/// it in vain, and ask again.
pub fn answer_mails(answer: Answered, at: i64, payload: impl Fn(u16, Value) -> Value) -> Vec<Envelope> {
    answered(answer, at, false, payload)
}

/// See [`memory_work_queue_mails`].
pub(crate) fn memory_answer_mails(answer: Answered, at: i64, payload: impl Fn(u16, Value) -> Value) -> Vec<Envelope> {
    answered(answer, at, true, payload)
}

fn answered(answer: Answered, at: i64, memory: bool, payload: impl Fn(u16, Value) -> Value) -> Vec<Envelope> {
    queue_mails(payload(answer.status, answer.value.clone()), at, memory, MAX_PARTS)
        .or_else(|| {
            let (status, value) = answer.shortened();
            queue_mails(payload(status, value), at, memory, MAX_PARTS)
        })
        .unwrap_or_default()
}

impl Answered<'_> {
    /// The most one field of an answer too large to go may take, to stay in it.
    const SHORT: usize = 64 * 1024;

    fn shortened(self) -> (u16, Value) {
        // (A tool's refusal is an answer that went well, and says so itself.)
        let went = (200..300).contains(&self.status) && self.value["isError"] != true;
        let too_large = format!("What {} answered is too large to send here. Open it there.", self.here);
        if went && !self.changes {
            return (413, json!({"message": too_large}));
        }
        let fields = match self.value {
            Value::Object(fields) => fields,
            _ => Default::default(),
        };
        let mut value: serde_json::Map<String, Value> = fields
            .into_iter()
            .filter(|(name, value)| name.len() + value.to_string().len() <= Self::SHORT)
            .take(32)
            .collect();
        if went {
            value.entry("text").or_insert_with(|| format!("Done on {}. Its answer is too large to send here.", self.here).into());
        } else {
            let said = if (200..300).contains(&self.status) { "text" } else { "message" };
            value.entry(said).or_insert_with(|| too_large.into());
        }
        (self.status, value.into())
    }
}

fn queue_mails(payload: Value, at: i64, memory: bool, most: usize) -> Option<Vec<Envelope>> {
    if !payload.is_object() {
        return None;
    }
    let unmarked = memory.then(|| ordinary(&payload));
    let mail = |mut work_queue: Value| {
        if memory {
            work_queue["memory"] = true.into();
        }
        Envelope(
            [("workQueue".into(), work_queue), ("at".into(), at.into())]
                .into_iter()
                .collect(),
        )
    };
    let one = mail(payload);
    if one.encode().len() <= MAX_PLAINTEXT {
        return Some(vec![one]);
    }
    let payload = unmarked.unwrap_or_else(|| ordinary(&one.0["workQueue"]));
    let parts = split_up_to(payload.as_bytes(), most)?;
    Some(
        parts
            .iter()
            .map(|part| mail(json!({"part": part})))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `bytes` in as many parts as it takes, as a later release may send them.
    fn pieces(bytes: &[u8]) -> Vec<Part> {
        let encoded = encode(bytes);
        let whole = encode(&Sha256::digest(&encoded));
        let of = encoded.len().div_ceil(PART_BYTES);
        let part = |(i, d): (usize, &[u8])| Part {
            whole: whole.clone(),
            i,
            of,
            d: String::from_utf8(d.to_vec()).unwrap(),
            s: String::new(),
        };
        encoded.as_bytes().chunks(PART_BYTES).enumerate().map(part).collect()
    }

    /// Who asked reads the answer that came, never waits for one that couldn't be sent.
    #[test]
    fn an_answer_too_large_for_mail_goes_without_what_is_large_in_it() {
        let large = "x".repeat(7_000_000);
        let read = |mails: Vec<Envelope>| {
            let mut parts = Parts::default();
            mails.into_iter().find_map(|mail| match mail.0["workQueue"].get("part") {
                Some(part) => parts.add(serde_json::from_value(part.clone()).unwrap()).map(|whole| serde_json::from_slice(&whole).unwrap()),
                None => Some(mail.0["workQueue"].clone()),
            }).expect("an answer")
        };
        let ask = |status, value: Value, changes| read(answer_mails(Answered { status, value, changes, here: "Studio" }, 42, |status, value| json!({"acted":{"id":"wqa_1","status":status,"value":value}})));

        let kept = ask(200, json!({"notes":["y".repeat(2_000_000)]}), false);
        assert_eq!(kept["acted"]["value"]["notes"][0].as_str().unwrap().len(), 2_000_000, "one that fits goes whole");
        let looked = ask(200, json!({"notes":[large]}), false);
        assert_eq!((&looked["acted"]["id"], &looked["acted"]["status"]), (&json!("wqa_1"), &json!(413)));
        assert!(looked["acted"]["value"]["message"].as_str().unwrap().contains("Studio"));
        let made = ask(200, json!({"createdItem":"wqi_1","isError":false,"text":large,"item":{"title":"Small"},"copy":{"notes":[large]}}), true);
        let value = &made["acted"]["value"];
        assert_eq!((&made["acted"]["status"], &value["createdItem"], &value["isError"]), (&json!(200), &json!("wqi_1"), &json!(false)), "it was done");
        assert_eq!((&value["item"]["title"], value.get("copy")), (&json!("Small"), None), "what's small in it stays");
        assert!(value["text"].as_str().unwrap().starts_with("Done on Studio"));
        assert_eq!(ask(409, json!({"message":large}), true)["acted"]["status"], 409);
        let refused = ask(200, json!({"isError":true,"text":large}), true);
        let value = &refused["acted"]["value"];
        assert_eq!((&refused["acted"]["status"], &value["isError"]), (&json!(200), &json!(true)));
        assert!(value["text"].as_str().unwrap().contains("too large"), "a tool's refusal is never said to be done: {value}");
    }

    #[test]
    fn a_long_whole_is_read_and_unfinished_ones_together_stay_under_84_mb() {
        let of = |parts: usize, byte: u8| vec![byte; parts * PART_BYTES / 4 * 3];
        assert!(split(&of(MAX_PARTS, 1)).is_some());
        assert!(split(&of(MAX_PARTS + 1, 1)).is_none());

        let mut parts = Parts::default();
        let large = pieces(&of(LONG_PARTS, 1));
        assert_eq!(large.len(), 1_500, "computers in use read this many for good");
        let (last, first) = large.split_last().unwrap();
        let again = |part: &Part| serde_json::from_value(json!(part)).unwrap();
        for part in first {
            assert!(parts.add(again(part)).is_none());
        }
        assert_eq!(parts.add(again(last)), Some(of(LONG_PARTS, 1)));
        assert!(parts.add(pieces(&of(LONG_PARTS + 1, 1)).remove(0)).is_none());
        assert!(parts.0.is_empty(), "more than it reads is never kept");

        // Three that any computer takes come in beside a long one; past that, the oldest makes room.
        let held = |parts: &Parts| parts.0.iter().map(|whole| whole.pieces.len()).sum::<usize>();
        parts.add(again(&large[0]));
        for byte in 2..5 {
            parts.add(pieces(&of(MAX_PARTS, byte)).remove(0));
        }
        assert_eq!((parts.0.len(), held(&parts)), (4, MAX_PENDING_PARTS));
        parts.add(pieces(&of(LONG_PARTS, 5)).remove(0));
        assert_eq!((parts.0.len(), held(&parts)), (4, MAX_PENDING_PARTS), "only the long one went");
        parts.add(pieces(&of(LONG_PARTS, 6)).remove(0));
        assert_eq!(parts.0.len(), 1, "two long ones never wait side by side");
    }

    #[test]
    fn durable_peer_mail_keeps_its_sender_and_letter_on_every_part() {
        let value =
            json!({"kind":"memory","memory":{"chat":"grp_a","transcript":"word ".repeat(35000)}});
        let first = peer_mails(value.clone(), 42, Some("letter_one")).unwrap();
        let second = peer_mails(value.clone(), 42, Some("letter_two")).unwrap();
        assert!(first.len() > 1);
        assert_eq!(first.len(), second.len());
        let mut received = PeerMailParts::default();
        assert!(received.take("peer_a", &first[0]).is_none());
        assert!(received.take_with_id("peer_a", &first[0]).is_none());
        for frame in &first[1..] {
            assert!(received.take_with_id("peer_b", frame).is_none());
        }
        // Another letter may carry the same content. It cannot complete the
        // other letter's partial assembly and acknowledge the wrong id.
        for frame in &second[1..] {
            assert!(received.take_with_id("peer_a", frame).is_none());
        }
        let mut complete = None;
        for frame in &first[1..] {
            if let Some(mail) = received.take_with_id("peer_a", frame) {
                complete = Some(mail);
            }
        }
        assert_eq!(complete, Some((value.clone(), Some("letter_one".into()))));
        assert_eq!(
            received.take_with_id("peer_a", &second[0]),
            Some((value, Some("letter_two".into())))
        );
        let small = json!({"kind":"drop","seat":"ses_seat"});
        let frame = peer_mails(small.clone(), 42, Some("letter_one"))
            .unwrap()
            .remove(0);
        assert!(received.take("peer_a", &frame).is_none());
        assert_eq!(
            received.take_with_id("peer_a", &frame),
            Some((small, Some("letter_one".into())))
        );
    }

    /// The largest item there can be: 200 notes of 20,000 characters, three bytes each, said again in
    /// its history. It was never sent, and nobody was told.
    #[test]
    fn the_largest_item_goes_to_the_other_computers() {
        let item = json!({"notes":vec!["\u{8a9e}".repeat(20_000); 200],"offlineEdits":vec!["\u{8a9e}".repeat(20_000); 200]});
        let queue = json!({"queue":{"page":0,"of":1,"rows":[item]}});
        let mails = list_mails(queue.clone(), 42, true).unwrap();
        assert!(list_mails(queue.clone(), 42, false).is_none(), "a release before takes no more than 200 parts");
        let mut receiver = WorkQueueParts::default();
        let mut taken = None;
        for mut mail in mails {
            receiver.receive([1; 32], &mut mail);
            taken = mail.0.get("workQueue").cloned().or(taken);
        }
        assert!(taken == Some(queue));
    }

    #[test]
    fn quiet_work_queue_parts_mark_each_frame_and_keep_an_independent_assembly() {
        let small = json!({"act":{"method":"GET"}});
        let one = memory_work_queue_mails(small.clone(), 42).unwrap();
        let mut marked = small;
        marked["memory"] = true.into();
        assert_eq!(one[0].0["workQueue"], marked);

        let large = json!({"acted":{"body":"x".repeat(128 * 1024)}});
        let mut tracked = work_queue_mails(large.clone(), 42).unwrap();
        let mut quiet = memory_work_queue_mails(large.clone(), 42).unwrap();
        assert!(tracked.len() > 1);
        assert_eq!(tracked.len(), quiet.len());
        for (tracked, quiet) in tracked.iter().zip(&quiet) {
            let quiet = &quiet.0["workQueue"];
            assert_eq!(quiet["part"], tracked.0["workQueue"]["part"]);
            assert_eq!(quiet["memory"], true);
        }
        let mut receiver = WorkQueueParts::default();
        let key = [3; 32];
        assert!(receiver.receive(key, &mut tracked[0]));
        for piece in &mut quiet[1..] {
            assert!(!receiver.receive(key, piece));
        }
        assert!(receiver.receive(key, &mut quiet[0]));
        let mut marked = large.clone();
        marked["memory"] = true.into();
        assert_eq!(quiet[0].0["workQueue"], marked);
        for piece in &mut tracked[1..] {
            receiver.receive(key, piece);
        }
        assert_eq!(tracked.last().unwrap().0["workQueue"], large);
    }
}

#[derive(Default)]
pub(crate) struct WorkQueueParts(HashMap<([u8; 32], bool), Parts>);

impl WorkQueueParts {
    /// Assemble inside the relay task, before publishing to lossy subscribers.
    /// Memory-only reads and tracked mail have independent part sets.
    pub(crate) fn receive(&mut self, sender: [u8; 32], mail: &mut Envelope) -> bool {
        let Some(queue) = mail.0.get_mut("workQueue") else {
            return true;
        };
        let Some(part) = queue.get("part").filter(|part| part.is_object()) else {
            return true;
        };
        let memory = queue.get("memory").and_then(Value::as_bool) == Some(true);
        let mut first = true;
        let complete = serde_json::from_value::<Part>(part.clone())
            .ok()
            .and_then(|part| {
                let parts = self.0.entry((sender, memory)).or_default();
                first = !parts.0.iter().any(|pending| pending.digest == part.whole);
                parts.add(part)
            });
        let Some(Value::Object(mut whole)) = complete
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .filter(|whole: &Value| !whole.get("part").is_some_and(Value::is_object))
        else {
            if memory {
                return false;
            }
            mail.0.shift_remove("workQueue");
            // A partial delivery still answers reach, as one ordinary mail does.
            return first || mail.0.keys().any(|field| field != "at");
        };
        if memory {
            whole.insert("memory".into(), true.into());
        }
        *queue = Value::Object(whole);
        true
    }

    pub(crate) fn retain(&mut self, mut member: impl FnMut(&[u8; 32]) -> bool) {
        self.0.retain(|(sender, _), _| member(sender));
    }
}
/// The envelope keys of mail between two computers about their group chats (turns, answers,
/// memory, work) and their usage: whole, its letter's id, or a part. The wire and kept letters
/// keep the names from the releases that made group seats.
pub const PEER_MAIL: &str = "seat";
const PEER_MAIL_ID: &str = "seatID";
pub const PEER_MAIL_PART: &str = "seatPart";
/// In a part: the `kind` of the whole it's part of, for the traffic line. Earlier releases send
/// none and pass over it.
pub(crate) const PART_KIND: &str = "kind";

/// Peer mail arriving in parts. Usage/Insights payloads are nondurable. Each assembly is scoped
/// to the authenticated computer and bounded to the historic 512 KiB usage limit.
#[derive(Default)]
pub struct PeerMailParts(HashMap<String, Parts>);
impl PeerMailParts {
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.0.retain(|key, _| keep(key));
    }
    pub fn take(&mut self, sender: &str, envelope: &Envelope) -> Option<Value> {
        if envelope.0.contains_key(PEER_MAIL_ID) {
            return None;
        }
        if envelope
            .0
            .get(PEER_MAIL_PART)
            .and_then(|p| p.get("s"))
            .and_then(Value::as_str)
            .is_some_and(|id| !id.is_empty())
        {
            return None;
        }
        self.take_with_id(sender, envelope).map(|(value, _)| value)
    }
    pub fn take_with_id(
        &mut self,
        sender: &str,
        envelope: &Envelope,
    ) -> Option<(Value, Option<String>)> {
        if let Some(value) = envelope.0.get(PEER_MAIL) {
            let id = envelope
                .0
                .get(PEER_MAIL_ID)
                .and_then(Value::as_str)
                .map(str::to_owned);
            return value.is_object().then(|| (value.clone(), id));
        }
        self.take_part(sender, envelope.0.get(PEER_MAIL_PART)?)
    }

    /// One part, as `peer_parts` spelled it: the whole object and its letter's id once every
    /// part has come.
    pub fn take_part(&mut self, sender: &str, part: &Value) -> Option<(Value, Option<String>)> {
        let part: Part = serde_json::from_value(part.clone()).ok()?;
        if part.of > MOST_PEER_PARTS {
            return None;
        }
        let id = (!part.s.is_empty()).then(|| part.s.clone());
        let scope = sender.to_owned();
        let bytes = self.0.entry(scope).or_default().add(part)?;
        if bytes.len() > MOST_PEER_MAIL {
            return None;
        }
        Some((
            serde_json::from_slice::<Value>(&bytes)
                .ok()
                .filter(Value::is_object)?,
            id,
        ))
    }
}

/// The most a whole in parts may be, and the parts it may take.
pub const MOST_PEER_MAIL: usize = 512 * 1024;
const MOST_PEER_PARTS: usize = 18;

/// `json` (an object, compact) as parts `PeerMailParts::take_part` puts together, each marked
/// with its letter's `id`; none if it's more than one may be.
pub(crate) fn peer_parts(json: &str, id: &str) -> Option<Vec<Value>> {
    if json.len() > MOST_PEER_MAIL {
        return None;
    }
    let parts = split(json.as_bytes())?;
    (parts.len() <= MOST_PEER_PARTS).then(|| {
        parts
            .iter()
            .map(|part| {
                let mut value = serde_json::to_value(part).expect("peer mail part");
                value["s"] = id.into();
                value
            })
            .collect()
    })
}

pub fn usage_peer_mails(payload: Value, at: i64) -> Option<Vec<Envelope>> {
    peer_mails(payload, at, None)
}
pub fn peer_mails(payload: Value, at: i64, id: Option<&str>) -> Option<Vec<Envelope>> {
    let json = ordinary(&payload);
    if json.len() > MOST_PEER_MAIL {
        return None;
    }
    let mail = |key: &str, value: Value| {
        Envelope(
            [(key.into(), value), ("at".into(), at.into())]
                .into_iter()
                .collect(),
        )
    };
    if json.len() <= 48_000 {
        let mut envelope = mail(PEER_MAIL, payload);
        if let Some(id) = id {
            envelope.0.insert(PEER_MAIL_ID.into(), id.into());
        }
        return Some(vec![envelope]);
    }
    let parts = split(json.as_bytes())?;
    let kind = payload.get("kind").filter(|kind| kind.is_string());
    Some(
        parts
            .iter()
            .map(|part| {
                let mut value = serde_json::to_value(part).expect("peer mail part");
                if let Some(id) = id {
                    value["s"] = id.into();
                }
                if let Some(kind) = kind {
                    value[PART_KIND] = kind.clone();
                }
                mail(PEER_MAIL_PART, value)
            })
            .collect(),
    )
}
