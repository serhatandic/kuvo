//! A message as a list shows it: one short line of plain words, whatever Markdown it was written in.
use markdown::{ParseOptions, mdast::Node, to_mdast};

/// `text` in one plain line, cut to what a row has room for. None: it says nothing.
pub fn line(text: &str) -> Option<String> {
    plain(text, 96)
}

/// The start of `text` in plain words, a few lines of it.
pub fn start(text: &str) -> Option<String> {
    plain(text, 280)
}

fn plain(text: &str, most: usize) -> Option<String> {
    let tree = to_mdast(text, &ParseOptions::gfm()).ok()?;
    let mut line = String::new();
    plain_text(&tree, &mut line);
    let plain = line.split_whitespace().collect::<Vec<_>>().join(" ");
    (!plain.is_empty()).then(|| cut(&plain, most))
}

/// Text cut to `count` characters, with an ellipsis where it was cut.
pub fn cut(text: &str, count: usize) -> String {
    if text.chars().count() <= count {
        return text.to_owned();
    }
    text.chars().take(count - 1).chain(['…']).collect()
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
