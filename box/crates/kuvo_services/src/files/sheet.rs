//! A sheet's first cells for a tile: the first four rows by four columns of a CSV or TSV file,
//! or of an XLSX workbook's first worksheet. Other sheets (xls, numbers, ods) show none.

use std::collections::{BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use quick_xml::events::{BytesRef, Event};

use super::preview::{READ_LIMIT, read_start, utf8_text};

const ROWS: usize = 4;
const COLUMNS: usize = 4;
const CELL_CHARS: usize = 24;
/// The most of a workbook's part (a worksheet, its shared strings) inflated and read.
const PART_LIMIT: u64 = 16 * 1024 * 1024;

pub(crate) fn cells(name: &str, file: &File) -> Option<Vec<Vec<String>>> {
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_lowercase);
    let rows = match extension.as_deref() {
        Some("csv") => delimited(&read_start(file, READ_LIMIT)?, ','),
        Some("tsv") => delimited(&read_start(file, READ_LIMIT)?, '\t'),
        Some("xlsx") => workbook(file)?,
        _ => return None,
    };
    grid(rows)
}

/// The rows as a tile shows them: at most four by four, every row as wide as the widest, each
/// cell on one line and cut at 24 characters. None where there's nothing in them.
fn grid(rows: Vec<Vec<String>>) -> Option<Vec<Vec<String>>> {
    let rows: Vec<Vec<String>> = rows
        .into_iter()
        .take(ROWS)
        .map(|row| row.into_iter().take(COLUMNS).map(|cell| cut(&cell)).collect())
        .collect();
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if rows.iter().flatten().all(String::is_empty) {
        return None;
    }
    Some(
        rows.into_iter()
            .map(|mut row| {
                row.resize(width, String::new());
                row
            })
            .collect(),
    )
}

fn cut(cell: &str) -> String {
    cell.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(CELL_CHARS)
        .collect()
}

/// The first rows of comma- or tab-separated text, with quoted fields (`"a, b"`, `""` for a
/// quote).
fn delimited(bytes: &[u8], delimiter: char) -> Vec<Vec<String>> {
    let Some(text) = utf8_text(bytes) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let (mut quoted, mut fresh) = (false, true);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                _ => field.push(c),
            }
            continue;
        }
        match c {
            '"' if fresh => quoted = true,
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
                if rows.len() == ROWS {
                    return rows;
                }
                fresh = true;
                continue;
            }
            c if c == delimiter => {
                row.push(std::mem::take(&mut field));
                fresh = true;
                continue;
            }
            _ => field.push(c),
        }
        fresh = false;
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// A worksheet cell's value as it's kept: text in the shared strings, or its own.
enum Value {
    Shared(usize),
    Own(String),
}

/// The first rows of an XLSX workbook's first worksheet.
fn workbook(mut file: &File) -> Option<Vec<Vec<String>>> {
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut zip = zip::ZipArchive::new(file).ok()?;
    let sheet = first_sheet(&mut zip).unwrap_or_else(|| "xl/worksheets/sheet1.xml".to_owned());
    let found = worksheet(BufReader::new(zip.by_name(&sheet).ok()?.take(PART_LIMIT)))?;
    let needed: BTreeSet<usize> = found
        .iter()
        .filter_map(|(.., value)| match value {
            Value::Shared(index) => Some(*index),
            Value::Own(_) => None,
        })
        .collect();
    let shared = match needed.is_empty() {
        false => zip
            .by_name("xl/sharedStrings.xml")
            .ok()
            .map(|part| shared_strings(BufReader::new(part.take(PART_LIMIT)), &needed))
            .unwrap_or_default(),
        true => HashMap::new(),
    };
    let mut rows = vec![vec![String::new(); COLUMNS]; ROWS];
    let (mut height, mut width) = (0, 0);
    for (row, column, value) in found {
        let text = match value {
            Value::Shared(index) => shared.get(&index).cloned().unwrap_or_default(),
            Value::Own(text) => text,
        };
        if text.is_empty() {
            continue;
        }
        rows[row][column] = text;
        height = height.max(row + 1);
        width = width.max(column + 1);
    }
    rows.truncate(height);
    for row in &mut rows {
        row.truncate(width);
    }
    Some(rows)
}

/// The part the workbook names as its first sheet.
fn first_sheet(zip: &mut zip::ZipArchive<&File>) -> Option<String> {
    let mut id = None;
    each_element(zip, "xl/workbook.xml", |name, element| {
        if name == "sheet" {
            id = attribute(element, "id");
            return false;
        }
        true
    });
    let id = id?;
    let mut target = None;
    each_element(zip, "xl/_rels/workbook.xml.rels", |name, element| {
        if name == "Relationship" && attribute(element, "Id").as_ref() == Some(&id) {
            target = attribute(element, "Target");
            return false;
        }
        true
    });
    let target = target?;
    Some(match target.strip_prefix('/') {
        Some(absolute) => absolute.to_owned(),
        None => format!("xl/{target}"),
    })
}

type Element<'a> = quick_xml::events::BytesStart<'a>;

/// Each element of a part, by its local name, until `each` says to stop.
fn each_element(
    zip: &mut zip::ZipArchive<&File>,
    part: &str,
    mut each: impl FnMut(&str, &Element<'_>) -> bool,
) {
    let Ok(part) = zip.by_name(part) else {
        return;
    };
    let mut reader = quick_xml::Reader::from_reader(BufReader::new(part.take(PART_LIMIT)));
    let mut buffer = Vec::new();
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(element) | Event::Empty(element)) => {
                if !each(element.local_name().into_inner(), &element) {
                    return;
                }
            }
            Ok(Event::Eof) | Err(_) => return,
            Ok(_) => {}
        }
        buffer.clear();
    }
}

/// An attribute's value by its local name (`r:id` is `id`).
fn attribute(element: &Element<'_>, name: &str) -> Option<String> {
    element
        .attributes()
        .flatten()
        .find(|found| found.key.local_name().into_inner() == name)
        .map(|found| found.value.into_owned())
}

/// The cells in a worksheet's first rows and columns: where each is and what it holds.
fn worksheet(part: impl std::io::BufRead) -> Option<Vec<(usize, usize, Value)>> {
    let mut reader = quick_xml::Reader::from_reader(part);
    let mut buffer = Vec::new();
    let mut found = Vec::new();
    let (mut row, mut column): (usize, Option<usize>) = (0, None);
    let mut kind = String::new();
    let mut text: Option<String> = None;
    let (mut started, mut capturing) = (false, false);
    loop {
        let event = reader.read_event_into(&mut buffer).ok()?;
        match event {
            Event::Start(element) | Event::Empty(element)
                if element.local_name().into_inner() == "row" =>
            {
                row = attribute(&element, "r")
                    .and_then(|r| r.parse::<usize>().ok())
                    .map_or(if started { row + 1 } else { 0 }, |r| r.saturating_sub(1));
                started = true;
                column = None;
                if row >= ROWS {
                    break;
                }
            }
            Event::Start(element) if element.local_name().into_inner() == "c" => {
                let at = attribute(&element, "r").and_then(|r| place(&r));
                column = Some(at.map_or(column.map_or(0, |c| c + 1), |(_, c)| c));
                kind = attribute(&element, "t").unwrap_or_default();
                text = None;
            }
            Event::Empty(element) if element.local_name().into_inner() == "c" => {
                let at = attribute(&element, "r").and_then(|r| place(&r));
                column = Some(at.map_or(column.map_or(0, |c| c + 1), |(_, c)| c));
            }
            Event::Start(element) if matches!(element.local_name().into_inner(), "v" | "t") => {
                text.get_or_insert_with(String::new);
                capturing = true;
            }
            Event::End(element) if matches!(element.local_name().into_inner(), "v" | "t") => {
                capturing = false;
            }
            Event::Text(content) if capturing => {
                if let Some(text) = text.as_mut() {
                    text.push_str(&content.xml10_content());
                }
            }
            Event::CData(content) if capturing => {
                if let Some(text) = text.as_mut() {
                    text.push_str(&content);
                }
            }
            Event::GeneralRef(reference) if capturing => {
                if let Some(text) = text.as_mut() {
                    text.push_str(&resolved(&reference));
                }
            }
            Event::End(element) if element.local_name().into_inner() == "c" => {
                let column = column.unwrap_or(0);
                if let Some(value) = text.take()
                    && row < ROWS
                    && column < COLUMNS
                {
                    let value = match kind.as_str() {
                        "s" => value.trim().parse().map_or(Value::Own(String::new()), Value::Shared),
                        "b" => Value::Own(if value.trim() == "1" { "TRUE" } else { "FALSE" }.into()),
                        _ => Value::Own(value),
                    };
                    found.push((row, column, value));
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    Some(found)
}

/// Where a cell reference like `B3` is: its row and column, from zero.
fn place(reference: &str) -> Option<(usize, usize)> {
    let letters = reference.chars().take_while(char::is_ascii_alphabetic).count();
    if letters == 0 || letters > 3 {
        return None;
    }
    let column = reference[..letters]
        .bytes()
        .fold(0usize, |sum, letter| sum * 26 + usize::from(letter.to_ascii_uppercase() - b'A' + 1));
    let row: usize = reference[letters..].parse().ok()?;
    Some((row.checked_sub(1)?, column - 1))
}

/// The shared strings the cells shown need, by their place in the list.
fn shared_strings(part: impl std::io::BufRead, needed: &BTreeSet<usize>) -> HashMap<usize, String> {
    let Some(&last) = needed.last() else {
        return HashMap::new();
    };
    let mut reader = quick_xml::Reader::from_reader(part);
    let mut buffer = Vec::new();
    let mut strings = HashMap::new();
    let mut index = 0;
    let (mut current, mut in_text, mut phonetic) = (None::<String>, false, false);
    loop {
        let Ok(event) = reader.read_event_into(&mut buffer) else {
            break;
        };
        match event {
            Event::Start(element) => match element.local_name().into_inner() {
                "si" => current = needed.contains(&index).then(String::new),
                "t" => in_text = true,
                "rPh" => phonetic = true,
                _ => {}
            },
            Event::Empty(element) if element.local_name().into_inner() == "si" => {
                index += 1;
                if index > last {
                    break;
                }
            }
            Event::End(element) => match element.local_name().into_inner() {
                "si" => {
                    if let Some(text) = current.take() {
                        strings.insert(index, text);
                    }
                    index += 1;
                    if index > last {
                        break;
                    }
                }
                "t" => in_text = false,
                "rPh" => phonetic = false,
                _ => {}
            },
            Event::Text(content) if in_text && !phonetic => {
                if let Some(current) = current.as_mut() {
                    current.push_str(&content.xml10_content());
                }
            }
            Event::CData(content) if in_text && !phonetic => {
                if let Some(current) = current.as_mut() {
                    current.push_str(&content);
                }
            }
            Event::GeneralRef(reference) if in_text && !phonetic => {
                if let Some(current) = current.as_mut() {
                    current.push_str(&resolved(&reference));
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buffer.clear();
    }
    strings
}

/// An entity or character reference as the text it stands for.
fn resolved(reference: &BytesRef<'_>) -> String {
    if let Ok(Some(c)) = reference.resolve_char_ref() {
        return c.to_string();
    }
    match reference.xml10_content().as_ref() {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        _ => "",
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoted_fields_keep_their_commas_and_quotes() {
        let rows = delimited(b"a,\"b, c\",\"say \"\"hi\"\"\"\r\n1,2\n", ',');
        assert_eq!(rows, [vec!["a", "b, c", "say \"hi\""], vec!["1", "2"]]);
        assert_eq!(
            grid(rows),
            Some(vec![
                vec!["a".to_owned(), "b, c".into(), "say \"hi\"".into()],
                vec!["1".into(), "2".into(), String::new()],
            ])
        );
        assert_eq!(delimited(b"x\ty\n", '\t'), [vec!["x", "y"]]);
    }

    #[test]
    fn cell_references_read_as_rows_and_columns() {
        assert_eq!(place("A1"), Some((0, 0)));
        assert_eq!(place("D4"), Some((3, 3)));
        assert_eq!(place("AA10"), Some((9, 26)));
        assert_eq!(place("1"), None);
    }
}
