//! A message as a list shows it: one short line of plain words, whatever Markdown it was written in.
use markdown::{ParseOptions, mdast::Node, to_mdast};

use crate::work::watch::turns;

/// `text` in one plain line, cut to what a row has room for. None: it says nothing.
pub(crate) fn line(text: &str) -> Option<String> {
    cut(text, 96)
}

/// The start of `text` in plain words, a few lines of it.
pub(crate) fn start(text: &str) -> Option<String> {
    cut(text, 280)
}

fn cut(text: &str, most: usize) -> Option<String> {
    let tree = to_mdast(text, &ParseOptions::gfm()).ok()?;
    let mut line = String::new();
    plain_text(&tree, &mut line);
    let plain = line.split_whitespace().collect::<Vec<_>>().join(" ");
    (!plain.is_empty()).then(|| turns::cut(&plain, most))
}

/// [`line`] with who said it before it, as a group chat's row has it: "Mira: The build passed."
pub(crate) fn said_by(name: Option<&str>, text: &str) -> Option<String> {
    let line = line(text)?;
    Some(match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{name}: {line}"),
        None => line,
    })
}

// Keep link labels and image descriptions, never the markup or destinations.
// Separate blocks without putting spaces between adjacent inline runs.
fn plain_text(node: &Node, line: &mut String) {
    match node {
        Node::Text(text) => line.push_str(&text.value),
        Node::InlineCode(code) => line.push_str(&code.value),
        Node::Code(code) => {
            line.push_str(&code.value);
            line.push(' ');
        }
        Node::Image(image) => line.push_str(&image.alt),
        Node::ImageReference(image) => line.push_str(&image.alt),
        Node::Break(_) => line.push(' '),
        _ => {
            for child in node.children().into_iter().flatten() {
                plain_text(child, line);
            }
            if matches!(
                node,
                Node::Heading(_) | Node::Paragraph(_) | Node::TableCell(_)
            ) {
                line.push(' ');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_is_one_plain_line_after_who_said_it() {
        assert_eq!(said_by(Some("Mira"), "## **Ready**\n\nSee `notes`.").as_deref(), Some("Mira: Ready See notes."));
        assert_eq!(said_by(None, "Mira added Neon.").as_deref(), Some("Mira added Neon."));
        assert_eq!(said_by(Some("Mira"), "  \n"), None);
    }
}
