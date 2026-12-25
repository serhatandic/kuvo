//! What you wrote, apart: what it quotes, and what was pasted in it.

use serde::{Deserialize, Serialize};

/// The line between your answers to quotes and the words after them: a Markdown rule.
pub const OWN_WORDS: &str = "---";

/// A message as what it quotes and what it says: each quote ("> " lines starting the message or
/// after a blank line) with the words after it, in order; the first part's quote is none when it
/// starts with words, and so is a last part of words after an answer (after `OWN_WORDS`). Lines in
/// a code block, or like ">>> x", are words.
pub fn segments(message: &str) -> Vec<(Option<String>, String)> {
    let mut segments: Vec<(Option<String>, String)> = Vec::new();
    let mut quote: Option<Vec<String>> = None;
    let mut words: Vec<String> = Vec::new();
    let close = |segments: &mut Vec<(Option<String>, String)>, quote: &mut Option<Vec<String>>, words: &mut Vec<String>| {
        let text = words.join("\n").trim().to_owned();
        let quoted = quote.take().map(|lines| lines.join("\n").trim().to_owned()).filter(|quoted| !quoted.is_empty());
        if quoted.is_some() || !text.is_empty() {
            segments.push((quoted, text));
        }
        words.clear();
    };
    let (mut in_code, mut previous_blank, mut quoting) = (false, true, false);
    for line in message.split('\n') {
        let is_quote_line = !in_code && (line == ">" || line.starts_with("> "));
        if line.starts_with("```") {
            in_code = !in_code;
        }
        if is_quote_line && (quoting || previous_blank) {
            if !quoting {
                close(&mut segments, &mut quote, &mut words);
            }
            quoting = true;
            quote.get_or_insert_with(Vec::new).push(if line == ">" { String::new() } else { line[2..].to_owned() });
        } else if !in_code && line == OWN_WORDS && previous_blank && quote.is_some() && !quoting {
            close(&mut segments, &mut quote, &mut words);
        } else {
            quoting = false;
            words.push(line.to_owned());
        }
        previous_blank = line.trim().is_empty();
    }
    close(&mut segments, &mut quote, &mut words);
    if segments.is_empty() { vec![(None, message.to_owned())] } else { segments }
}

/// A part of a message's words that was pasted: where it is in them, as UTF-8 byte offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pasted {
    pub start: usize,
    pub end: usize,
}

impl Pasted {
    pub fn range(self) -> std::ops::Range<usize> {
        self.start..self.end
    }
}

/// `pasted` as they are in `words` (each inside them, on character bounds, after the one before
/// it; one that isn't is left out), as a box keeps them.
pub fn pasted_in(words: &str, pasted: impl IntoIterator<Item = Pasted>) -> Vec<Pasted> {
    let mut after = 0;
    pasted
        .into_iter()
        .filter(|each| {
            let fits = each.start >= after && each.start < each.end && each.end <= words.len() && words.is_char_boundary(each.start) && words.is_char_boundary(each.end);
            if fits {
                after = each.end;
            }
            fits
        })
        .collect()
}
