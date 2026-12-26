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
pub(super) fn inline(text: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("!`") {
        rest = &rest[at + 2..];
        // (The last line of a block in a text, "…!```", is none.)
        if rest.starts_with('`') {
            continue;
        }
        let Some(end) = rest.find('`') else { break };
        commands.push(rest[..end].trim().to_owned());
        rest = &rest[end + 1..];
    }
    let mut rest = text;
    while let Some(at) = rest.find("```!") {
        rest = &rest[at + 4..];
        let end = rest.find("```").unwrap_or(rest.len());
        commands.push(rest[..end].trim().to_owned());
        rest = &rest[end..];
    }
    commands.retain(|command| !command.is_empty());
    commands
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
