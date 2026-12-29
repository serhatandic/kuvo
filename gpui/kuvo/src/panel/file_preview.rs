//! Presentation of the bytes read from the conversation's computer. Parse and cap once per
//! read, not when the panel redraws; the Markdown and code drawing are shared with the chat.
use std::{collections::HashMap, sync::Arc};

use gpui::Image;
use kuvo_box::BoxClient;
use kuvo_ui::markdown::{self, Block, Inline};

use super::{
    Load,
    files::{LINES_MOST, Shown, shown},
};
use crate::{
    pictures::{self, Read},
    yours::FileSourceKind,
};

const TEXT_MOST: usize = 128 * 1024;
const ROWS_MOST: usize = 200;
const COLUMNS_MOST: usize = 30;
const ELEMENTS_MOST: usize = 3_000;
const PICTURES_MOST: usize = 8;
/// Inline illustrations are bounded individually as well as in number.
const INLINE_PICTURE_MOST: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Markdown,
    Csv,
    Tsv,
    Json,
    Image,
    Pdf,
    Text(String),
}

impl Kind {
    pub fn of(path: &str) -> Self {
        let extension = path
            .rsplit('/')
            .next()
            .unwrap_or(path)
            .rsplit_once('.')
            .map(|(_, extension)| extension.to_ascii_lowercase())
            .unwrap_or_default();
        match extension.as_str() {
            "md" | "markdown" => Self::Markdown,
            "csv" => Self::Csv,
            "tsv" => Self::Tsv,
            "json" => Self::Json,
            "pdf" => Self::Pdf,
            _ if crate::image_viewer::is_image_path(path) => Self::Image,
            _ => Self::Text(extension),
        }
    }

    pub fn switch_kind(&self) -> Option<FileSourceKind> {
        match self {
            Self::Markdown => Some(FileSourceKind::Markdown),
            Self::Csv | Self::Tsv => Some(FileSourceKind::Table),
            Self::Json => Some(FileSourceKind::Json),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub enum Drawing {
    Source,
    Markdown {
        blocks: Arc<[Block]>,
        pictures: Arc<HashMap<String, Read>>,
        blocks_capped: bool,
    },
    Table(Arc<[Block]>),
    Json(String),
    Picture(Read),
    Pdf(Option<Arc<Image>>),
    Unknown,
}

#[derive(Clone)]
pub struct Preview {
    pub read: Load<Shown>,
    pub drawing: Drawing,
    pub cut: String,
    pub source_capped: bool,
    pub rendered_capped: bool,
}

impl Preview {
    /// It couldn't be read: `why`.
    pub fn failed(why: String) -> Preview {
        Preview { read: Load::Failed(why), drawing: Drawing::Unknown, cut: String::new(), source_capped: false, rendered_capped: false }
    }

    /// Whether it shows the file, not that it couldn't be read.
    fn is_shown(&self) -> bool {
        matches!(self.read, Load::Ready(_)) && !matches!(self.drawing, Drawing::Picture(Read::Failed { .. }))
    }
}

/// Avoid iterating or laying out a multi-megabyte single line, as well as a very long file.
fn cut(text: &str) -> (&str, bool) {
    let end = text.floor_char_boundary(text.len().min(TEXT_MOST));
    let bounded = &text[..end];
    let end = bounded
        .match_indices('\n')
        .nth(LINES_MOST - 1)
        .map_or(end, |(at, _)| at + 1);
    (&text[..end], end < text.len())
}

fn relative_uri(path: &str, reference: &str) -> Option<String> {
    // Resolve on the owning computer, not the client's filesystem. Never fetch a web image
    // automatically; ordinary web links still use the conversation's link handling.
    let base = url::Url::parse(&crate::image_viewer::file_uri(path)).ok()?;
    if url::Url::parse(reference).is_ok()
        || reference.starts_with("//")
        || reference.starts_with("\\")
    {
        return None;
    }
    let resolved = base.join(reference).ok()?;
    (resolved.scheme() == "file" && resolved.host_str() == base.host_str())
        .then(|| resolved.to_string())
}

pub fn read(
    client: &BoxClient,
    path: &str,
    kind: &Kind,
    source_mode: bool,
    before: Option<&Preview>,
) -> Option<Preview> {
    // Its computer sleeps: what showed stays.
    if client.asleep() && before.is_some_and(Preview::is_shown) {
        return None;
    }
    let uri = crate::image_viewer::file_uri(path);
    let blank = |read, drawing| Preview {
        read,
        drawing,
        cut: String::new(),
        source_capped: false,
        rendered_capped: false,
    };
    if *kind == Kind::Image {
        let old = before.and_then(|p| match &p.drawing {
            Drawing::Picture(read) => Some(read),
            _ => None,
        });
        let read =
            pictures::read_file_changed(client, &uri, kuvo_box::pictures::PICTURE_MOST, old)?;
        return Some(blank(
            Load::Ready(Shown::Unshown(String::new())),
            Drawing::Picture(read),
        ));
    }
    if *kind == Kind::Pdf {
        // The composer already asks the owning computer to make this first-page preview.
        let picture = client
            .attachment_tile(std::path::Path::new(path), &[])
            .ok()
            .and_then(|tile| tile.preview.picture)
            .and_then(|address| client.attachment_picture(&address).ok())
            .and_then(|(bytes, _)| match pictures::shown(bytes) {
                Read::Shown { image, .. } => Some(image),
                _ => None,
            });
        if matches!(before.map(|p| &p.drawing), Some(Drawing::Pdf(old)) if *old == picture) {
            return None;
        }
        return Some(blank(
            Load::Ready(Shown::Unshown(String::new())),
            Drawing::Pdf(picture),
        ));
    }
    let file = match client.read_text(path) {
        Ok(file) => shown(file),
        Err(error) if error.status() == Some(413) => {
            let mut preview = blank(
                Load::Ready(Shown::Unshown("Too big to show here.".into())),
                Drawing::Unknown,
            );
            preview.source_capped = true;
            preview.rendered_capped = true;
            return (!before.is_some_and(|old| old.read == preview.read)).then_some(preview);
        }
        Err(error) => {
            let read = Load::Failed(error.to_string());
            return (!before.is_some_and(|old| old.read == read))
                .then(|| blank(read, Drawing::Unknown));
        }
    };
    let read = Load::Ready(file);
    if let Some(old) = before.filter(|old| old.read == read) {
        // An illustration may change or arrive after its document, including while a tab is
        // closed. Refresh it only when the user actually asks to see the rendered document.
        if !source_mode
            && let Drawing::Markdown {
                blocks,
                pictures,
                blocks_capped,
            } = &old.drawing
        {
            let (next, changed, truncated) = illustrations(client, path, blocks, pictures);
            let capped = old.source_capped || *blocks_capped || truncated;
            if changed || capped != old.rendered_capped {
                let mut preview = old.clone();
                preview.rendered_capped = capped;
                preview.drawing = Drawing::Markdown {
                    blocks: blocks.clone(),
                    pictures: Arc::new(next),
                    blocks_capped: *blocks_capped,
                };
                return Some(preview);
            }
        }
        return None;
    }
    let Load::Ready(Shown::Text { text, .. }) = &read else {
        return Some(blank(read, Drawing::Unknown));
    };
    let (source, source_capped) = cut(text);
    let mut capped = source_capped;
    let drawing = match kind {
        Kind::Markdown => {
            let (mut blocks, nesting_capped) = markdown::parse_bounded(source, 64);
            let mut budget = ELEMENTS_MOST;
            let blocks_capped = cap_blocks(&mut blocks, &mut budget) || nesting_capped;
            capped |= blocks_capped;
            let pictures = if source_mode {
                HashMap::new()
            } else {
                let (pictures, _, truncated) =
                    illustrations(client, path, &blocks, &HashMap::new());
                capped |= truncated;
                pictures
            };
            Drawing::Markdown {
                blocks: blocks.into(),
                pictures: Arc::new(pictures),
                blocks_capped,
            }
        }
        Kind::Csv | Kind::Tsv => {
            let (blocks, truncated) = table(source, if *kind == Kind::Csv { b',' } else { b'\t' });
            capped |= truncated;
            Drawing::Table(blocks.into())
        }
        Kind::Json if !capped => match pretty_json(source) {
            Some(pretty) => {
                let (bounded, truncated) = cut(&pretty);
                capped |= truncated;
                Drawing::Json(bounded.to_owned())
            }
            None => Drawing::Source,
        },
        _ => Drawing::Source,
    };
    let cut = source.to_owned();
    Some(Preview {
        read,
        drawing,
        cut,
        source_capped,
        rendered_capped: capped,
    })
}

/// Source limits don't bound the cost of a parsed table: a short cell may expand into many
/// empty cells. Limit the shape of the rendered document as well as its bytes.
fn cap_blocks(blocks: &mut Vec<Block>, budget: &mut usize) -> bool {
    let mut capped = false;
    let mut kept = 0;
    for block in blocks.iter_mut() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        match block {
            Block::Quote(inner) => capped |= cap_blocks(inner, budget),
            Block::List { items, .. } => {
                let mut count = 0;
                for item in items.iter_mut() {
                    if *budget == 0 {
                        break;
                    }
                    *budget -= 1;
                    capped |= cap_blocks(&mut item.blocks, budget);
                    count += 1;
                }
                capped |= count < items.len();
                items.truncate(count);
            }
            Block::Table { header, rows } => {
                let width = header
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0));
                let columns = width.min(COLUMNS_MOST).min(*budget);
                if columns == 0 {
                    break;
                }
                let row_count = rows.len().min(ROWS_MOST).min((*budget - columns) / columns);
                capped |= columns < width || row_count < rows.len();
                header.truncate(columns);
                rows.truncate(row_count);
                for row in rows {
                    row.truncate(columns);
                }
                *budget -= (row_count + 1) * columns;
            }
            _ => {}
        }
        kept += 1;
    }
    capped |= kept < blocks.len();
    blocks.truncate(kept);
    capped
}

/// Validate as JSON, then change whitespace only. Keeping its tokens verbatim preserves the
/// author's key order, duplicate keys and exact number literals.
fn pretty_json(source: &str) -> Option<String> {
    serde_json::from_str::<&serde_json::value::RawValue>(source).ok()?;
    let mut pretty = String::new();
    let mut depth = 0usize;
    let mut quoted = false;
    let mut escaped = false;
    let mut previous = None;
    let line = |pretty: &mut String, depth: usize| {
        pretty.push('\n');
        pretty.extend(std::iter::repeat_n(' ', depth * 2));
    };
    for ch in source.chars() {
        if quoted {
            pretty.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
                previous = Some(ch);
            }
        } else if !ch.is_whitespace() {
            match ch {
                '}' | ']' => {
                    depth = depth.saturating_sub(1);
                    if !matches!(previous, Some('{' | '[')) {
                        line(&mut pretty, depth);
                    }
                    pretty.push(ch);
                }
                _ => {
                    if matches!(previous, Some('{' | '[' | ',')) {
                        line(&mut pretty, depth);
                    }
                    pretty.push(ch);
                    match ch {
                        '{' | '[' => depth += 1,
                        ':' => pretty.push(' '),
                        '"' => quoted = true,
                        _ => {}
                    }
                }
            }
            previous = Some(ch);
        }
        // Leave a little extra so cut() can detect that formatting itself exceeded the limit.
        if pretty.len() > TEXT_MOST {
            break;
        }
    }
    Some(pretty)
}

fn illustrations(
    client: &BoxClient,
    path: &str,
    blocks: &[Block],
    before: &HashMap<String, Read>,
) -> (HashMap<String, Read>, bool, bool) {
    let mut pictures = HashMap::new();
    let mut changed = false;
    let mut capped = false;
    for reference in markdown::image_urls(blocks) {
        if pictures.contains_key(&reference) {
            continue;
        }
        let Some(uri) = relative_uri(path, &reference) else {
            continue;
        };
        if pictures.len() == PICTURES_MOST {
            capped = true;
            break;
        }
        let old = before.get(&reference);
        let read = match pictures::read_file_changed(client, &uri, INLINE_PICTURE_MOST, old) {
            Some(read) => {
                changed = true;
                read
            }
            None => old
                .expect("an unchanged picture has a previous state")
                .clone(),
        };
        pictures.insert(reference, read);
    }
    (pictures, changed, capped)
}

fn table(source: &str, delimiter: u8) -> (Vec<Block>, bool) {
    // A CSV field is literal text, not Markdown. Reuse the Markdown renderer's table block,
    // with a real CSV reader (quotes, escaped quotes and newlines in a cell).
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter)
        .from_reader(source.as_bytes());
    let mut capped = false;
    let mut rows = Vec::new();
    for record in reader.records().take(ROWS_MOST + 1) {
        let Ok(record) = record else {
            capped = true;
            break;
        };
        if rows.len() == ROWS_MOST {
            capped = true;
            break;
        }
        capped |= record.len() > COLUMNS_MOST;
        rows.push(
            record
                .iter()
                .take(COLUMNS_MOST)
                .map(|field| Inline {
                    text: field.to_owned(),
                    ..Inline::default()
                })
                .collect::<Vec<_>>(),
        );
    }
    if rows.is_empty() {
        return (vec![], capped);
    }
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    for row in &mut rows {
        row.resize(columns, Inline::default());
    }
    let header = rows.remove(0);
    let mut blocks = vec![Block::Table { header, rows }];
    let mut budget = ELEMENTS_MOST;
    capped |= cap_blocks(&mut blocks, &mut budget);
    (blocks, capped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_fields_are_literal_and_quoted_separators_and_newlines_stay_in_their_cell() {
        let (blocks, capped) = table(
            "Name,Count\r\n\"Green, apples\",3\r\n\"Two\nlines\",\"a \"\"quote\"\"\"\n",
            b',',
        );
        let [Block::Table { header, rows }] = blocks.as_slice() else {
            panic!("a table")
        };
        assert!(!capped);
        assert_eq!(
            header
                .iter()
                .map(|cell| cell.text.as_str())
                .collect::<Vec<_>>(),
            ["Name", "Count"]
        );
        assert_eq!(
            rows.iter()
                .map(|row| row
                    .iter()
                    .map(|cell| cell.text.as_str())
                    .collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            [
                vec!["Green, apples", "3"],
                vec!["Two\nlines", "a \"quote\""]
            ]
        );
        let (blocks, capped) = table("Name\tCount\nApple\t3\n", b'\t');
        let [Block::Table { rows, .. }] = blocks.as_slice() else {
            panic!("a table")
        };
        assert!(!capped);
        assert_eq!(rows[0][1].text, "3");
    }

    #[test]
    fn relative_picture_addresses_are_resolved_on_the_file_owners_computer() {
        assert_eq!(
            relative_uri("/work/docs/guide.md", "../plot%20one.png").as_deref(),
            Some("file:///work/plot%20one.png")
        );
        assert_eq!(
            relative_uri(r"C:\work\docs\guide.md", "../plot%20one.png").as_deref(),
            Some("file:///C:/work/plot%20one.png")
        );
        assert_eq!(
            relative_uri(r"\\server\share\docs\guide.md", "plot.png").as_deref(),
            Some("file://server/share/docs/plot.png")
        );
        assert!(relative_uri("/work/guide.md", "https://example.test/plot.png").is_none());
    }

    #[test]
    fn json_is_indented_without_changing_the_authors_keys_or_number_tokens() {
        let text = r#"{"z":1,"a":18446744073709551616,"z":2,"x":[{}, "a b"]}"#;
        let expected = "{\n  \"z\": 1,\n  \"a\": 18446744073709551616,\n  \"z\": 2,\n  \"x\": [\n    {},\n    \"a b\"\n  ]\n}";
        assert_eq!(pretty_json(text).as_deref(), Some(expected));
        assert!(pretty_json("{broken").is_none());
    }

    #[test]
    fn many_markdown_cells_are_bounded_even_when_source_bytes_fit() {
        let header = "|a".repeat(30) + "|\n";
        let rule = "|---".repeat(30) + "|\n";
        let source = header.clone() + &rule + &header.repeat(200);
        let mut blocks = markdown::parse(&source);
        let mut budget = ELEMENTS_MOST;
        assert!(cap_blocks(&mut blocks, &mut budget));
        let [Block::Table { rows, .. }] = blocks.as_slice() else {
            panic!("table")
        };
        assert!(rows.len() < 200);
        assert!(rows.len() * 30 <= ELEMENTS_MOST);
    }

    #[test]
    fn deeply_nested_markdown_is_a_bounded_preview() {
        let source = "# Guide\n\n".to_owned() + &"> ".repeat(1_000) + "deep";
        let (blocks, capped) = markdown::parse_bounded(&source, 64);
        assert!(capped);
        assert!(matches!(blocks.as_slice(), [Block::Heading(1, _)]));
    }

    #[test]
    fn long_single_lines_are_bounded_at_a_character_boundary() {
        let text = "é".repeat(TEXT_MOST);
        let (shown, capped) = cut(&text);
        assert!(capped);
        assert_eq!(shown.len(), TEXT_MOST);
    }
}
