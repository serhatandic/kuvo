//! The Work Queue’s Markdown rules, shared by saved references and chat chips.

use markdown::{ParseOptions, mdast::Node, to_mdast};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, ops::Range};

pub struct Mentions {
    number: Regex,
    outside: Regex,
    excluded: Regex,
    preceding_word: Regex,
    following_word: Regex,
    word_char: Regex,
    punctuation: Regex,
    legacy_image: Regex,
}

impl Mentions {
    pub fn new() -> Self {
        let compile = |pattern| Regex::new(pattern).expect("Work Queue reference pattern");
        Self {
            number: compile(r"#([0-9]+)"),
            outside: compile(
                r"(?i)(?:https?://|www\.)[^\s<]+|gh:[a-z0-9][a-z0-9_-]{0,38}/[a-z0-9_.-]{1,100}#[0-9]{1,10}",
            ),
            excluded: compile(r"(?i)(?:^|[^\p{L}\p{N}])(?:pr|mr|pull request|issue|step)$"),
            preceding_word: compile(r"\p{L}+$"),
            following_word: compile(r"^\p{L}+"),
            word_char: compile(r"^[\p{L}\p{N}_]"),
            punctuation: compile(r"^\p{P}+|\p{P}+$"),
            legacy_image: compile(r"\[Image ([0-9]{1,3})\]"),
        }
    }

    /// The same input limit as work-queue/refs. A chat chip can also start a
    /// span of formatted words. Leave bindings in saved descriptions unchanged.
    pub fn in_chat(&self, text: &str) -> Vec<Mention> {
        self.find_in(utf16_head(text, 100_000), false, true)
    }

    pub fn find(&self, text: &str) -> Vec<Mention> {
        self.find_in(text, false, false)
    }

    /// As `find`, in a session's task, where "#1 in the API" names an item.
    pub fn find_in_task(&self, text: &str) -> Vec<Mention> {
        self.find_in(text, true, false)
    }

    fn find_in(&self, text: &str, task: bool, chat: bool) -> Vec<Mention> {
        if !text.contains('#') {
            return Vec::new();
        }
        let mut excluded = Vec::new();
        if let Ok(tree) = to_mdast(text, &ParseOptions::default()) {
            ranges(&tree, protected, &mut excluded);
        }
        excluded.extend(self.outside.find_iter(text).map(|matched| matched.range()));
        excluded.sort_by_key(|range| range.start);
        let mut protected = excluded.into_iter().peekable();
        let mut prior_offset = 0;
        let mut prior_index = 0;
        let mut mentions = Vec::new();
        for capture in self.number.captures_iter(text) {
            let Some(matched) = capture.get(0) else {
                continue;
            };
            let digits = &capture[1];
            let span = matched.range();
            let before = &text[..span.start];
            let before = if chat { before.trim_end_matches(['*', '~']) } else { before };
            if before
                .chars()
                .next_back()
                .is_some_and(|before| {
                    !before.is_whitespace()
                        && !matches!(
                            before,
                            '(' | '[' | '{' | '“' | '‘' | '"' | '\'' | '/' | ',' | '–' | '-'
                        )
                })
                || digits.len() > 6
                || self.word_char.is_match(&text[span.end..])
            {
                continue;
            }
            let Some(number) = digits.parse::<u32>().ok().filter(|number| *number > 0) else {
                continue;
            };
            while protected
                .peek()
                .is_some_and(|range| range.end <= span.start)
            {
                protected.next();
            }
            if protected.peek().is_some_and(|range| range.start < span.end) {
                continue;
            }
            let prefix = utf16_tail(before, 80).trim_end();
            if self.excluded.is_match(prefix)
                || (number <= 10 && self.rank(prefix, &text[span.end..], task))
            {
                continue;
            }
            let start = prior_index + text[prior_offset..span.start].encode_utf16().count();
            let end = start + matched.as_str().len();
            mentions.push(Mention {
                start,
                end,
                number,
                item: None,
            });
            prior_index = end;
            prior_offset = span.end;
        }
        mentions
    }

    pub fn without_pictures(&self, mut text: String, urls: &HashSet<&str>) -> String {
        if urls.is_empty() {
            return text;
        }
        let Ok(tree) = to_mdast(&text, &ParseOptions::default()) else {
            return text;
        };
        let mut remove = Vec::new();
        ranges(
            &tree,
            |node| matches!(node, Node::Image(image) if urls.contains(image.url.as_str())),
            &mut remove,
        );
        if text.contains("[Image ")
            && urls
                .iter()
                .any(|url| url.starts_with("kuvo-attachment:legacy/"))
        {
            let mut excluded = Vec::new();
            ranges(&tree, protected, &mut excluded);
            for capture in self.legacy_image.captures_iter(&text) {
                let Some(found) = capture.get(0) else {
                    continue;
                };
                let span = found.range();
                if urls.contains(format!("kuvo-attachment:legacy/{}", &capture[1]).as_str())
                    && !text[..span.start].ends_with('\\')
                    && !excluded
                        .iter()
                        .any(|range| range.start < span.end && span.start < range.end)
                {
                    remove.push(span);
                }
            }
        }
        remove.sort_by_key(|range| std::cmp::Reverse(range.start));
        for range in remove {
            text.replace_range(range, "");
        }
        text
    }

    fn rank(&self, prefix: &str, suffix: &str, task: bool) -> bool {
        let ranked = |word: &str| {
            matches!(
                word,
                "ranked"
                    | "rank"
                    | "number"
                    | "result"
                    | "results"
                    | "spot"
                    | "place"
                    | "position"
                    | "priority"
                    | "seller"
            )
        };
        let left = self
            .preceding_word
            .find(prefix)
            .map(|word| word.as_str().to_lowercase())
            .unwrap_or_default();
        let right = utf16_head(suffix, 100).trim_start().to_lowercase();
        let next = self
            .following_word
            .find(&right)
            .map_or("", |word| word.as_str());
        let second = right
            .split_whitespace()
            .nth(1)
            .map(|word| self.punctuation.replace_all(word, ""));
        ranked(&left)
            || ranked(next)
            || (!task
                && matches!(next, "on" | "in")
                && second
                    .as_ref()
                    .is_some_and(|word| word.chars().any(char::is_alphabetic)))
            || (next == "google"
                && second
                    .as_deref()
                    .is_some_and(|word| matches!(word, "result" | "results")))
    }
}

fn protected(node: &Node) -> bool {
    matches!(
        node,
        Node::Code(_)
            | Node::InlineCode(_)
            | Node::Link(_)
            | Node::LinkReference(_)
            | Node::Image(_)
            | Node::ImageReference(_)
            | Node::Definition(_)
    )
}

fn ranges(tree: &Node, select: impl Fn(&Node) -> bool, out: &mut Vec<Range<usize>>) {
    let mut pending = vec![tree];
    while let Some(node) = pending.pop() {
        if select(node) {
            if let Some(position) = node.position() {
                out.push(position.start.offset..position.end.offset);
            }
        } else if let Some(children) = node.children() {
            pending.extend(children.iter().rev());
        }
    }
}

fn utf16_head(text: &str, units: usize) -> &str {
    let mut used = 0;
    let end = text
        .char_indices()
        .find_map(|(at, ch)| {
            used += ch.len_utf16();
            (used > units).then_some(at)
        })
        .unwrap_or(text.len());
    &text[..end]
}

fn utf16_tail(text: &str, units: usize) -> &str {
    let mut used = 0;
    let start = text
        .char_indices()
        .rev()
        .find_map(|(at, ch)| {
            used += ch.len_utf16();
            (used > units).then_some(at + ch.len_utf8())
        })
        .unwrap_or(0);
    &text[start..]
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Mention {
    pub start: usize,
    pub end: usize,
    pub number: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub item: Option<String>,
}
