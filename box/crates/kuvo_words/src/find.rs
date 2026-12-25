//! Finding words as people type them: capitals, accents and Markdown marks aside.

use std::{ops::Range, sync::LazyLock};

use regex::bytes::Regex;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// How many letters of the words a row's stored text is looked through for.
const MOST_LETTERS: usize = 24;

/// Words looked for.
#[derive(Clone, Debug)]
pub struct Words {
    folded: String,
    stored: Option<Regex>,
}

/// `text` as it's compared, and where each of its bytes was (none: at the same place).
struct Folded {
    text: String,
    at: Option<Vec<u32>>,
}

fn plain(byte: u8) -> u8 {
    if byte.is_ascii_whitespace() { b' ' } else { byte.to_ascii_lowercase() }
}

fn fold(text: &str) -> Folded {
    if text.is_ascii() {
        let bytes = text.bytes().map(plain).collect();
        return Folded { text: String::from_utf8(bytes).unwrap_or_default(), at: None };
    }
    let mut folded = String::with_capacity(text.len());
    let mut places = Vec::with_capacity(text.len() + 1);
    for (at, ch) in text.char_indices() {
        if ch.is_ascii() {
            folded.push(char::from(plain(ch as u8)));
        } else if marks(ch) {
            continue;
        } else {
            folded.push(letter(ch));
        }
        places.resize(folded.len(), at as u32);
    }
    places.push(text.len() as u32);
    Folded { text: folded, at: Some(places) }
}

fn marks(ch: char) -> bool {
    matches!(ch, '\u{300}'..='\u{1fff}' | '\u{20d0}'..='\u{20ff}' | '\u{fe00}'..='\u{fe2f}') && is_combining_mark(ch)
}

/// A letter as it's compared: small, without its accent.
fn letter(ch: char) -> char {
    static LATIN: LazyLock<Vec<char>> = LazyLock::new(|| (0xa0..0x250).filter_map(char::from_u32).map(without_accent).collect());
    match ch {
        '\u{a0}'..='\u{24f}' => LATIN[ch as usize - 0xa0],
        // (No case and no accents: lines, arrows and pictures, and most writing of East Asia.)
        '\u{2010}'..='\u{20ff}' | '\u{2190}'..='\u{2bff}' | '\u{2e80}'..='\u{2fff}' | '\u{3400}'..='\u{a63f}' | '\u{ac00}'..='\u{d7ff}' | '\u{1f000}'.. => ch,
        _ => without_accent(ch),
    }
}

fn without_accent(ch: char) -> char {
    if ch.is_whitespace() {
        return ' ';
    }
    let mut plain = ch.to_lowercase().nfd().filter(|ch| !is_combining_mark(*ch)).nfc();
    match (plain.next(), plain.next()) {
        (Some('ı'), None) => 'i',
        (Some(plain), None) => plain,
        _ => ch,
    }
}

impl Words {
    /// None where there's nothing to look for.
    pub fn new(words: &str) -> Option<Words> {
        let folded = fold(words).text;
        if folded.trim().is_empty() {
            return None;
        }
        let run = folded.split(|ch: char| !ch.is_alphanumeric()).max_by_key(|run| run.chars().count()).unwrap_or_default();
        Some(Words { stored: stored(run), folded })
    }

    /// Whether these are found only where `earlier` is, so what that found is all there is to read.
    pub fn narrows(&self, earlier: &Words) -> bool {
        self.folded.contains(&earlier.folded)
    }

    /// Whether a message kept as `body` (its JSON) could say them once it's shown: never no where it
    /// does. Each letter may be another's capital or accented, with Markdown marks between them.
    pub fn may_be_in(&self, body: &[u8]) -> bool {
        let Some(stored) = &self.stored else { return true };
        // (Colours a command printed can stand within a word.)
        stored.is_match(body) || memchr::memmem::find(body, b"\\u001b").is_some()
    }

    /// Where `text` says them, one after another.
    pub fn find(&self, text: &str) -> Vec<Range<usize>> {
        let folded = fold(text);
        let found = folded.text.match_indices(&self.folded).map(|(at, _)| at..at + self.folded.len());
        match &folded.at {
            None => found.collect(),
            Some(places) => found.map(|range| places[range.start] as usize..places[range.end] as usize).collect(),
        }
    }

    pub fn count(&self, text: &str) -> usize {
        let text = fold(text).text;
        match self.folded.as_bytes() {
            [letter] => memchr::memchr_iter(*letter, text.as_bytes()).count(),
            words => memchr::memmem::find_iter(text.as_bytes(), words).count(),
        }
    }
}

/// What a run of letters can be written as in a message's JSON.
fn stored(run: &str) -> Option<Regex> {
    const BETWEEN: &str = r"(?:[*_~`\\]|\xCC[\x80-\xBF]|\xCD[\x80-\xAF])*";
    let mut pattern = String::from("(?s-u)");
    for (n, ch) in run.chars().take(MOST_LETTERS).enumerate() {
        if n > 0 {
            pattern.push_str(BETWEEN);
        }
        match ch {
            '0'..='9' => pattern.push(ch),
            'a'..='z' => {
                let accented = r"[\xC3-\xCA][\x80-\xBF]|\xE1[\xB4-\xBB][\x80-\xBF]|\xE2\x84[\xAA\xAB]";
                pattern.push_str(&format!("(?:[{ch}{}]|{accented})", ch.to_ascii_uppercase()));
            }
            _ => pattern.push_str(r"[\xC2-\xF4][\x80-\xBF]+"),
        }
    }
    (!run.is_empty()).then(|| Regex::new(&pattern).ok()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(words: &str, text: &str) -> Vec<String> {
        Words::new(words).unwrap().find(text).into_iter().map(|range| text[range].to_owned()).collect()
    }

    #[test]
    fn capitals_accents_and_line_breaks_are_the_same_words() {
        assert_eq!(found("activity mon", "Activity Monitor, ACTIVITY\nMON"), ["Activity Mon", "ACTIVITY\nMON"]);
        assert_eq!(found("cafe", "Café, cafe\u{301}s, CAFÉ"), ["Café", "cafe\u{301}", "CAFÉ"]);
        assert_eq!(found("ISIK", "ışık İşik"), ["ışık", "İşik"]);
        assert_eq!(found("ışık", "isik"), ["isik"]);
        assert_eq!(found("日本", "in 日本語"), ["日本"]);
        assert_eq!(found("aa", "aaaa"), ["aa", "aa"]);
        assert_eq!(found("$1.", "$1. $12"), ["$1."]);
        assert!(Words::new(" \n").is_none());
    }

    #[test]
    fn whats_kept_is_read_wherever_it_could_say_them() {
        let may = |words: &str, body: &str| Words::new(words).unwrap().may_be_in(body.as_bytes());
        assert!(may("activity", r#"{"text":"**A**ctivity"}"#));
        assert!(may("cafe", "CAFÉ") && may("cafe", "cafe\u{301}") && may("isik", "ışık"));
        assert!(may("жук", "ЖУК") && may("angstrom", "\u{212b}ngström"));
        assert!(may("foo_bar", r"foo\\_bar") && may("--", "nothing to go by"));
        assert!(may("act", r"\u001b[31ma\u001b[0mct"));
        assert!(!may("activity", "act") && !may("activity monitor", "monitor"));
    }

    #[test]
    fn a_letter_more_narrows() {
        let words = |words| Words::new(words).unwrap();
        assert!(words("Activity").narrows(&words("act")));
        assert!(!words("act").narrows(&words("activity")) && !words("abc").narrows(&words("bd")));
    }
}
