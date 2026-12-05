//! How much of a long output a step keeps, the same for every agent: a command's last
//! characters (where it got to), counted in characters and cut where one starts.

/// The most of a tool's output a step keeps, in characters.
pub(crate) const OUTPUT_LIMIT: usize = 30_000;

/// The last `limit` characters of `text` (all of it, when it's no longer).
pub(crate) fn last_chars(text: &str, limit: usize) -> &str {
    let Some(last) = limit.checked_sub(1) else {
        return "";
    };
    text.char_indices()
        .rev()
        .nth(last)
        .map_or(text, |(at, _)| &text[at..])
}

/// `text` cut to its last `limit` characters, in place.
pub(crate) fn keep_last_chars(text: &mut String, limit: usize) {
    let from = text.len() - last_chars(text, limit).len();
    text.drain(..from);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_keeps_the_last_characters_cut_where_one_starts() {
        // Multi-byte text: counted in characters, never cut inside one.
        assert_eq!(last_chars("aé😀b", 2), "😀b");
        assert_eq!(last_chars("aé😀b", 3), "é😀b");
        assert_eq!(last_chars("😀😀😀", 1), "😀");
        // At the limit exactly, and under it: all of it.
        assert_eq!(last_chars("abc", 3), "abc");
        assert_eq!(last_chars("aé😀", 3), "aé😀");
        assert_eq!(last_chars("abc", 10), "abc");
        // Empty text, or none kept.
        assert_eq!(last_chars("", 5), "");
        assert_eq!(last_chars("abc", 0), "");

        let long = "é".repeat(OUTPUT_LIMIT) + "😀";
        let kept = last_chars(&long, OUTPUT_LIMIT);
        assert_eq!(kept.chars().count(), OUTPUT_LIMIT);
        assert!(kept.ends_with('😀') && kept.starts_with('é'));

        let mut text = String::from("one é two 😀");
        keep_last_chars(&mut text, 5);
        assert_eq!(text, "two 😀");
        keep_last_chars(&mut text, 5);
        assert_eq!(text, "two 😀");
        keep_last_chars(&mut text, 0);
        assert_eq!(text, "");
    }
}
