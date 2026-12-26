//! Small changes to a complete peer publication. Work on the serialized
//! copy so nested lists (including archive actions) retain order and all
//! fields. Only use a delta when it fits in one mail and beats a full copy.
use kuvo_wire::{keys::encode, mail::MAX_PLAINTEXT};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

pub const FEATURE: &str = "line.copy-deltas";

#[derive(Serialize, Deserialize)]
struct Delta {
    base: String,
    result: String,
    pieces: Vec<Piece>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Piece {
    Keep(usize, usize),
    Add(String),
}

pub fn digest(bytes: &[u8]) -> String {
    encode(&Sha256::digest(bytes))
}

/// Up to this size a copy is cut at each field too: a longer one, as of thousands of rows, would be
/// a hundred thousand pieces to look up.
const SHORT: usize = 128 * 1024;
/// Naming where fewer bytes stand takes as much as saying them.
const WORTH: usize = 16;

/// End chunks at object and list boundaries so inserting or reordering rows
/// doesn't shift every later match. Even a brace inside a string is a
/// safe cut: the receiver checks the entire result before parsing it.
pub fn between(old: &[u8], new: &[u8]) -> Option<Value> {
    if new.len() < 256 {
        return None;
    }
    let fields = old.len().max(new.len()) <= SHORT;
    let ends = |b: &u8| matches!(b, b'}' | b']') || fields && *b == b',';
    let mut offsets = HashMap::<_, Vec<usize>>::new();
    let mut offset = 0;
    for chunk in old.split_inclusive(ends) {
        offsets.entry(chunk).or_default().push(offset);
        offset += chunk.len();
    }
    let mut pieces = Vec::new();
    // Where the last piece kept ended: what follows a change most likely goes on there.
    let mut kept = 0;
    for chunk in new.split_inclusive(ends) {
        if let Some(Piece::Keep(_, end)) = pieces.last_mut()
            && old[*end..].starts_with(chunk)
        {
            *end += chunk.len();
            kept = *end;
            continue;
        }
        let found = offsets.get(chunk).filter(|_| chunk.len() >= WORTH)
            .map(|at| at.get(at.partition_point(|at| *at < kept)).unwrap_or(&at[0]));
        if let Some(&start) = found {
            kept = start + chunk.len();
            pieces.push(Piece::Keep(start, kept));
        } else {
            let text = std::str::from_utf8(chunk).ok()?;
            if let Some(Piece::Add(last)) = pieces.last_mut() {
                last.push_str(text);
            } else {
                pieces.push(Piece::Add(text.into()));
            }
        }
    }
    let pieces = narrowed(old, pieces);
    let delta = Delta {
        base: digest(old),
        result: digest(new),
        pieces,
    };
    let bytes = serde_json::to_vec(&delta).ok()?;
    (bytes.len() + 256 < new.len().min(MAX_PLAINTEXT))
        .then(|| serde_json::from_slice(&bytes).ok())
        .flatten()
}

fn keep(pieces: &mut Vec<Piece>, start: usize, end: usize) {
    match pieces.last_mut() {
        Some(Piece::Keep(_, last)) if *last == start => *last = end,
        _ => pieces.push(Piece::Keep(start, end)),
    }
}

/// What's added goes without how it begins and ends where that stands in the old copy too, beside
/// what's kept: of a long text that changed in one place, only that place goes.
fn narrowed(old: &[u8], pieces: Vec<Piece>) -> Vec<Piece> {
    let mut out = Vec::with_capacity(pieces.len());
    let mut from = 0;
    let mut pieces = pieces.into_iter().peekable();
    while let Some(piece) = pieces.next() {
        let text = match piece {
            Piece::Keep(start, end) => {
                from = end;
                keep(&mut out, start, end);
                continue;
            }
            Piece::Add(text) => text,
        };
        let to = match pieces.peek() {
            Some(Piece::Keep(start, _)) => *start,
            _ => old.len(),
        };
        let same = |a: &mut dyn Iterator<Item = (&u8, &u8)>| a.take_while(|(a, b)| a == b).count();
        let mut begins = same(&mut text.as_bytes().iter().zip(&old[from..]));
        while !text.is_char_boundary(begins) { begins -= 1; }
        if begins < WORTH { begins = 0; }
        let rest = &text[begins..];
        let mut ends = same(&mut rest.as_bytes().iter().rev().zip(old[..to].iter().rev()));
        while !rest.is_char_boundary(rest.len() - ends) { ends -= 1; }
        if ends < WORTH { ends = 0; }
        if begins > 0 { keep(&mut out, from, from + begins); }
        if ends < rest.len() { out.push(Piece::Add(rest[..rest.len() - ends].into())); }
        if ends > 0 { keep(&mut out, to - ends, to); }
    }
    out
}

pub fn apply(old: &[u8], delta: Value) -> Option<Vec<u8>> {
    let (out, is) = follow(old, &digest(old), delta)?;
    (digest(&out) == is).then_some(out)
}

/// What `delta` makes of `old`, whose digest is `was`, with the digest it says that has: for one of
/// many in a row, of which only the last is held against its digest.
pub fn follow(old: &[u8], was: &str, delta: Value) -> Option<(Vec<u8>, String)> {
    let delta: Delta = serde_json::from_value(delta).ok()?;
    if was != delta.base {
        return None;
    }
    let mut out = Vec::new();
    for piece in &delta.pieces {
        let bytes = match piece {
            Piece::Keep(start, end) => old.get(*start..*end)?,
            Piece::Add(text) => text.as_bytes(),
        };
        // Same bound as a multipart copy, even for repeated ranges.
        if out.len() + bytes.len() > 6_000_000 {
            return None;
        }
        out.extend_from_slice(bytes);
    }
    Some((out, delta.result))
}
