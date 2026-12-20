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

fn digest(bytes: &[u8]) -> String {
    encode(&Sha256::digest(bytes))
}

/// End chunks at object boundaries so inserting or reordering rows
/// doesn't shift every later match. Even a brace inside a string is a
/// safe cut: the receiver checks the entire result before parsing it.
pub fn between(old: &[u8], new: &[u8]) -> Option<Value> {
    if new.len() < 256 {
        return None;
    }
    let mut offsets = HashMap::new();
    let mut offset = 0;
    for chunk in old.split_inclusive(|b| *b == b'}') {
        offsets.entry(chunk).or_insert(offset);
        offset += chunk.len();
    }
    let mut pieces = Vec::new();
    for chunk in new.split_inclusive(|b| *b == b'}') {
        if let Some(Piece::Keep(_, end)) = pieces.last_mut()
            && old[*end..].starts_with(chunk)
        {
            *end += chunk.len();
            continue;
        }
        if let Some(&start) = offsets.get(chunk) {
            pieces.push(Piece::Keep(start, start + chunk.len()));
        } else {
            let text = std::str::from_utf8(chunk).ok()?;
            if let Some(Piece::Add(last)) = pieces.last_mut() {
                last.push_str(text);
            } else {
                pieces.push(Piece::Add(text.into()));
            }
        }
    }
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

pub fn apply(old: &[u8], delta: Value) -> Option<Vec<u8>> {
    let delta: Delta = serde_json::from_value(delta).ok()?;
    if digest(old) != delta.base {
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
    (digest(&out) == delta.result).then_some(out)
}
