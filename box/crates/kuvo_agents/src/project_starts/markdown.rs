//! Skills, commands and agents written as text with a header: what of them runs a program.

use std::path::Path;

/// A header's fields by name, each as it's written, and the text after it. `Err`: a header in a
/// form that isn't read here, which could hold anything.
pub(super) struct Parts<'a> {
    pub header: Result<Vec<(String, String)>, &'static str>,
    pub text: &'a str,
}

const ODD: &str = "Its header can't be read.";

pub(super) fn parts(file: &str) -> Parts<'_> {
    let file = file.strip_prefix('\u{feff}').unwrap_or(file);
    let mut lines = file.split_inclusive('\n');
    if lines.next().is_none_or(|first| first.trim_end() != "---") {
        return Parts { header: Ok(Vec::new()), text: file };
    }
    let start = file.find('\n').map_or(file.len(), |at| at + 1);
    let mut end = start;
    let mut closed = false;
    for line in lines {
        end += line.len();
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
    }
    if !closed {
        return Parts { header: Ok(Vec::new()), text: file };
    }
    let header = &file[start..end];
    let header = &header[..header.trim_end().len() - 3];
    Parts { header: fields(header), text: &file[end..] }
}

fn fields(header: &str) -> Result<Vec<(String, String)>, &'static str> {
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in header.lines() {
        let inner = line.starts_with([' ', '\t', '-']) || line.trim().is_empty();
        if inner || line.starts_with('#') {
            if let Some((_, text)) = fields.last_mut() {
                text.push('\n');
                text.push_str(line);
            } else if line.starts_with([' ', '\t']) && !line.trim().is_empty() {
                return Err(ODD);
            }
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            // (A long text goes on at the start of a line in some.)
            match fields.last_mut() {
                Some((_, text)) if !line.starts_with(['{', '?', '&', '*', '!', '"', '\'']) => {
                    text.push('\n');
                    text.push_str(line);
                    continue;
                }
                _ => return Err(ODD),
            }
        };
        let name = name.trim();
        let name = ['"', '\''].iter().find_map(|quote| name.strip_prefix(*quote)?.strip_suffix(*quote)).unwrap_or(name);
        if name.contains(['\\', '{', '&', '*', '!', '?', '<', '"', '\'']) {
            return Err(ODD);
        }
        fields.push((name.to_owned(), value.trim().to_owned()));
    }
    Ok(fields)
}

/// The commands in `text` that run as it's used: `` !`…` `` and a block that begins with ```` ```! ````.
/// Each place one could begin is one: which of two that overlap runs is the agent's to say.
pub(super) fn inline(text: &str) -> Vec<String> {
    let mut commands = Vec::new();
    for (begins, ends) in [("!`", "`"), ("```!", "```")] {
        for (at, _) in text.match_indices(begins) {
            let rest = &text[at + begins.len()..];
            // (The last line of a block in a text, "…!```", is none.)
            let end = rest.find(ends).or((begins != "!`").then_some(rest.len())).filter(|end| begins != "!`" || *end > 0);
            commands.extend(end.map(|end| rest[..end].trim().to_owned()));
        }
    }
    commands.retain(|command| !command.is_empty());
    commands
}

/// Whether a header's field has fields of its own.
pub(super) fn has_parts(value: &str) -> bool {
    let value = value.trim();
    let part = |line: &str| {
        let line = line.trim_start().trim_start_matches("- ");
        line.split_once(':').is_some_and(|(name, rest)| !name.is_empty() && !name.contains(char::is_whitespace) && (rest.is_empty() || rest.starts_with(' ')))
    };
    !value.starts_with(['|', '>']) && (value.starts_with(['{', '&', '*', '!']) || value.starts_with('[') && value.contains('{') || value.lines().skip(1).any(part))
}

/// What a skill, command or agent is called where its text doesn't say: its file, or its folder for
/// a `SKILL.md`.
pub(super) fn name(file: &Path, folder: &Path) -> String {
    let file = if file.file_name().is_some_and(|name| name.eq_ignore_ascii_case("SKILL.md")) { file.parent().unwrap_or(file).to_owned() } else { file.with_extension("") };
    file.strip_prefix(folder).unwrap_or(&file).to_string_lossy().replace('\\', "/")
}

pub(super) fn is(file: &Path) -> bool {
    file.extension().is_some_and(|end| end.eq_ignore_ascii_case("md"))
}

/// A header's text as it's meant: without quotes, a long one in one piece.
pub(super) fn said(value: &str) -> String {
    let value = value.trim();
    if value.starts_with('"') && let Ok(text) = serde_json::from_str::<String>(value) {
        return text;
    }
    if let Some(text) = value.strip_prefix('\'').and_then(|text| text.strip_suffix('\'')) {
        return text.replace("''", "'");
    }
    let mut lines = value.lines();
    let first = lines.next().unwrap_or_default();
    let block = first.starts_with(['|', '>']);
    let kept = Some(first).filter(|_| !block);
    let joined = if first.starts_with('|') { "\n" } else { " " };
    kept.into_iter().chain(lines).map(str::trim).collect::<Vec<_>>().join(joined).trim().to_owned()
}

/// A header's list, in any of the ways it's written: `a, b`, `[a, b]` or a line for each.
pub(super) fn list(value: &str) -> Vec<String> {
    let value = value.trim();
    let lines: Vec<&str> = value.lines().filter_map(|line| line.trim_start().strip_prefix("- ")).collect();
    let mut parts = Vec::new();
    if lines.is_empty() {
        // (`Bash(git add, git commit)` is one.)
        let (mut depth, mut from) = (0_usize, 0);
        let inner = value.strip_prefix('[').and_then(|inner| inner.strip_suffix(']')).unwrap_or(value);
        for (at, c) in inner.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    parts.push(&inner[from..at]);
                    from = at + 1;
                }
                _ => {}
            }
        }
        parts.push(&inner[from..]);
    } else {
        parts = lines;
    }
    parts.into_iter().map(said).filter(|part| !part.is_empty()).collect()
}
