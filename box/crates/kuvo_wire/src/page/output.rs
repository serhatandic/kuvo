//! One open command's rolling output. The reader checks the retained suffix
//! before using it. An initial answer (or a replacement) stands on its own.
use serde_json::{Value, json};

/// Length of the longest suffix of old which is also a prefix of new.
/// The prefix function keeps this linear even for runs of identical lines.
fn overlap(old: &str, new: &str) -> usize {
    if new.starts_with(old) {
        return old.len();
    }
    let bytes = new.as_bytes();
    let mut matched = 0;
    let mut prefix = vec![0; bytes.len()];
    for i in 1..bytes.len() {
        while matched > 0 && bytes[matched] != bytes[i] {
            matched = prefix[matched - 1];
        }
        matched += usize::from(bytes[matched] == bytes[i]);
        prefix[i] = matched;
    }
    matched = 0;
    for &byte in old.as_bytes().iter().rev().take(bytes.len()).rev() {
        while matched > 0 && bytes[matched] != byte {
            matched = prefix[matched - 1];
        }
        matched += usize::from(bytes[matched] == byte);
    }
    matched
}

pub fn change(old: &str, new: &str) -> Value {
    let keep = overlap(old, new);
    if keep == 0 {
        return json!({"text":new});
    }
    let from = old.len() - keep;
    json!({"from":from, "at":old.len(), "check":crate::keys::encode(&crate::json::digest(&json!(&old[from..]))),
           "delta": &new[keep..]})
}

pub fn apply(previous: &str, update: &Value) -> Option<String> {
    if let Some(text) = update["text"].as_str() {
        return Some(text.to_owned());
    }
    let from = usize::try_from(update.get("from").map_or(Some(0), Value::as_u64)?).ok()?;
    let at = usize::try_from(update["at"].as_u64()?).ok()?;
    let prefix = previous.get(from..at)?;
    super::checked(&json!(prefix), &update["check"]).then_some(())?;
    Some(prefix.to_owned() + update["delta"].as_str()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_over_a_repeated_multibyte_tail_checks_just_the_reused_bytes() {
        let old = "a🙂".repeat(15_000);
        let new = format!("{}終", &old[1..]);
        let patch = change(&old, &new);
        assert_eq!(patch["delta"], "終");
        assert_eq!(apply(&old, &patch).as_deref(), Some(&*new));
        assert_eq!(apply(&"b🙂".repeat(15_000), &patch), None);
        assert_eq!(apply("bad", &patch), None);
        for (old, new) in [
            ("abc", "abcd"),
            ("aba", "abab"),
            ("aaa", "aa"),
            ("a", ""),
            ("", "abc"),
            ("xyz", "def"),
        ] {
            assert_eq!(apply(old, &change(old, new)).as_deref(), Some(new));
        }
    }
}
