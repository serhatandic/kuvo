//! The words Markdown shows, block by block, as the app's reader (`kuvo_ui::markdown`) lays them
//! out: each paragraph, heading, table cell and code block apart, without the marks round them.

use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// What `source` shows, in order.
pub fn blocks(source: &str) -> Vec<String> {
    let options = Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_TABLES;
    let mut blocks = Vec::new();
    let mut words: Option<String> = None;
    let mut code: Option<String> = None;
    let mut picture = false;
    for event in Parser::new_ext(source, options) {
        if picture {
            picture = !matches!(event, Event::End(TagEnd::Image));
            continue;
        }
        match event {
            Event::Start(Tag::Image { .. }) => {
                blocks.extend(words.take());
                picture = true;
            }
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::TableCell) => {
                blocks.extend(words.take());
                words = Some(String::new());
            }
            Event::Start(Tag::CodeBlock(_)) => {
                blocks.extend(words.take());
                code = Some(String::new());
            }
            Event::End(TagEnd::CodeBlock) => blocks.extend(code.take().map(|code| code.trim_end_matches('\n').to_owned())),
            Event::Start(Tag::BlockQuote(_) | Tag::List(_) | Tag::Table(_)) | Event::Rule
            | Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::TableCell | TagEnd::BlockQuote(_) | TagEnd::Item) => blocks.extend(words.take()),
            Event::Text(text) | Event::Code(text) | Event::Html(text) | Event::InlineHtml(text) => match &mut code {
                Some(code) => code.push_str(&text),
                None => words.get_or_insert_default().push_str(&text),
            },
            Event::SoftBreak => words.get_or_insert_default().push(' '),
            Event::HardBreak => words.get_or_insert_default().push('\n'),
            _ => {}
        }
    }
    blocks.extend(words);
    blocks.retain(|words| !words.is_empty());
    blocks
}

#[cfg(test)]
mod tests {
    #[test]
    fn words_are_read_without_their_marks_and_blocks_apart() {
        let source = "# Act**iv**ity\n\nOne [link](https://a.b)\nnext\n\n- a\n- b `c`\n\n| x | y |\n|---|---|\n| 1 | **2** |\n\n```\ncode\n\nmore\n```\n![alt](p.png)";
        assert_eq!(super::blocks(source), ["Activity", "One link next", "a", "b c", "x", "y", "1", "2", "code\n\nmore"]);
    }
}
