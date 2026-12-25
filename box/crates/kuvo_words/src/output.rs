//! What a step printed, as it's shown: its lines, without the codes a terminal acts on.

/// The most lines shown whole: past this, the rest is counted, not drawn.
pub const MOST: usize = 400;
/// The most characters of one line shown: past this, it ends in "…" (a minified file's one line
/// would otherwise be laid out whole).
pub const LINE_MOST: usize = 400;

/// `line`, cut to [`LINE_MOST`] characters.
pub fn capped(line: &str) -> std::borrow::Cow<'_, str> {
    match line.char_indices().nth(LINE_MOST) {
        Some((at, _)) => format!("{}…", &line[..at]).into(),
        None => line.into(),
    }
}

/// `text` without the colour and cursor codes a terminal would act on; a line redrawn after a
/// carriage return (a progress bar) keeps only what it was redrawn to.
pub fn plain(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains(['\u{1b}', '\r']) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut back = false;
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.peek() {
                // CSI: up to its final byte.
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC: up to BEL or ST.
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' || (next == '\u{1b}' && chars.peek() == Some(&'\\')) {
                            if next == '\u{1b}' {
                                chars.next();
                            }
                            break;
                        }
                    }
                }
                _ => {
                    chars.next();
                }
            }
            continue;
        }
        match ch {
            // (Back to the line's start: what's drawn next goes over it. Ended first, by "\r\n"
            // or as it's read so far, it keeps what it showed.)
            '\r' => back = true,
            '\n' => {
                back = false;
                out.push(ch);
            }
            _ => {
                if std::mem::take(&mut back) {
                    out.truncate(out.rfind('\n').map_or(0, |at| at + 1));
                }
                out.push(ch);
            }
        }
    }
    out.into()
}
