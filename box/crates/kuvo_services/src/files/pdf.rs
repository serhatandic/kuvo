//! A PDF's page count, read well enough for a tile: the largest `/Count` of a `/Type /Pages`
//! dictionary in the file's own bytes or its compressed object streams; where neither has one,
//! the `/Type /Page` dictionaries counted. Every scan is bounded.

use std::fs::File;
use std::io::Read;

use super::FILE_LIMIT;
use super::preview::read_start;

/// The most an object stream may inflate to; the whole of them together.
const INFLATED_LIMIT: u64 = 16 * 1024 * 1024;
/// How far back from a `/Type` its dictionary's start is looked for.
const BACK_LIMIT: usize = 16 * 1024;
/// How far a dictionary's end is looked for.
const AHEAD_LIMIT: usize = 256 * 1024;
/// The most `/Type /Pages` dictionaries, and object streams, looked into.
const DICTIONARIES: usize = 4096;
/// The most `/Type` names looked at.
const NAMES: usize = 1_000_000;

pub(crate) fn pages(file: &File) -> Option<u64> {
    let bytes = read_start(file, FILE_LIMIT)?;
    if !bytes.starts_with(b"%PDF") {
        return None;
    }
    let raw = Pages::in_bytes(&bytes);
    let packed = Pages::in_bytes(&object_streams(&bytes));
    match raw.counted.max(packed.counted) {
        Some(count) => Some(count),
        None => Some(raw.leaves + packed.leaves).filter(|leaves| *leaves > 0),
    }
}

/// What a PDF's bytes say of its pages.
#[derive(Debug, Default, PartialEq, Eq)]
struct Pages {
    /// The largest `/Count` of a page tree's node.
    counted: Option<u64>,
    /// The pages, one by one.
    leaves: u64,
}

impl Pages {
    fn in_bytes(bytes: &[u8]) -> Self {
        let mut pages = Self::default();
        let mut trees = 0;
        for at in find_all(bytes, b"/Type").take(NAMES) {
            let mut next = at + b"/Type".len();
            while bytes.get(next).is_some_and(u8::is_ascii_whitespace) {
                next += 1;
            }
            let rest = &bytes[next..];
            if name_is(rest, b"/Pages") {
                if trees == DICTIONARIES {
                    continue;
                }
                trees += 1;
                let count = dictionary_around(bytes, at)
                    .and_then(|(start, end)| count_in(&bytes[start..end]))
                    .filter(|count| *count > 0);
                pages.counted = pages.counted.max(count);
            } else if name_is(rest, b"/Page") {
                pages.leaves += 1;
            }
        }
        pages
    }
}

/// Whether `bytes` start with the PDF name `name` and nothing more of it.
fn name_is(bytes: &[u8], name: &[u8]) -> bool {
    bytes.starts_with(name)
        && !bytes
            .get(name.len())
            .is_some_and(|next| next.is_ascii_alphanumeric() || b"_.-#".contains(next))
}

fn find_all<'a>(bytes: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    bytes
        .windows(needle.len())
        .enumerate()
        .filter(move |(_, window)| *window == needle)
        .map(|(at, _)| at)
}

/// The `<<` … `>>` dictionary `at` is directly inside, where it starts and ends, within
/// `BACK_LIMIT` before it and `AHEAD_LIMIT` after.
fn dictionary_around(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let floor = at.saturating_sub(BACK_LIMIT);
    let mut depth = 0;
    let mut start = None;
    let mut index = at;
    while index >= floor + 2 {
        index -= 1;
        match &bytes[index - 1..=index] {
            b">>" => {
                depth += 1;
                index -= 1;
            }
            b"<<" if depth == 0 => {
                start = Some(index - 1);
                break;
            }
            b"<<" => {
                depth -= 1;
                index -= 1;
            }
            _ => {}
        }
    }
    let start = start?;
    let ceiling = bytes.len().min(start + AHEAD_LIMIT);
    let mut depth = 0;
    let mut index = start;
    while index + 1 < ceiling {
        match &bytes[index..index + 2] {
            b"<<" => {
                depth += 1;
                index += 2;
            }
            b">>" => {
                depth -= 1;
                index += 2;
                if depth == 0 {
                    return Some((start, index));
                }
            }
            _ => index += 1,
        }
    }
    None
}

/// The `/Count` of a dictionary, not of one inside it.
fn count_in(dictionary: &[u8]) -> Option<u64> {
    let mut depth = 0;
    let mut index = 0;
    while index + 1 < dictionary.len() {
        match &dictionary[index..index + 2] {
            b"<<" => {
                depth += 1;
                index += 2;
                continue;
            }
            b">>" => {
                depth -= 1;
                index += 2;
                continue;
            }
            _ => {}
        }
        if depth == 1 && name_is(&dictionary[index..], b"/Count") {
            let digits: Vec<u8> = dictionary[index + b"/Count".len()..]
                .iter()
                .skip_while(|byte| byte.is_ascii_whitespace())
                .take_while(|byte| byte.is_ascii_digit())
                .take(18)
                .copied()
                .collect();
            return std::str::from_utf8(&digits).ok()?.parse().ok();
        }
        index += 1;
    }
    None
}

/// The inflated contents of a PDF's `/ObjStm` streams, one after another.
fn object_streams(bytes: &[u8]) -> Vec<u8> {
    let mut inflated = Vec::new();
    for at in find_all(bytes, b"/ObjStm").take(DICTIONARIES) {
        let Some((_, end)) = dictionary_around(bytes, at) else {
            continue;
        };
        let after = &bytes[end..];
        let mut start = after
            .iter()
            .take(64)
            .position(|byte| !byte.is_ascii_whitespace())
            .unwrap_or(after.len().min(64));
        if !after[start..].starts_with(b"stream") {
            continue;
        }
        start += b"stream".len();
        if after[start..].starts_with(b"\r\n") {
            start += 2;
        } else if after[start..].starts_with(b"\n") {
            start += 1;
        }
        let Some(length) = find_all(&after[start..], b"endstream").next() else {
            continue;
        };
        let left = INFLATED_LIMIT.saturating_sub(inflated.len() as u64);
        if left == 0 {
            break;
        }
        let _ = flate2::read::ZlibDecoder::new(&after[start..start + length])
            .take(left)
            .read_to_end(&mut inflated);
        inflated.push(b'\n');
    }
    inflated
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn pages_of(bytes: &[u8]) -> Option<u64> {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        pages(&file)
    }

    #[test]
    fn pages_by_their_count_or_one_by_one() {
        let tree = b"%PDF-1.4 1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj \
            2 0 obj << /Type /Pages /Kids [3 0 R] /Count 2 >> endobj \
            5 0 obj << /Type /Outlines /Count 9 >> endobj \
            3 0 obj << /Type /Page /Parent 2 0 R /Resources << /Count 7 >> >> endobj";
        assert_eq!(pages_of(tree), Some(2));
        let leaves = b"%PDF-1.4 <</Type/Page>> <</Type /Page /X 1>> <</Type /PageLabel>>";
        assert_eq!(pages_of(leaves), Some(2));
        assert_eq!(pages_of(b"%PDF-1.4 nothing"), None);
    }

    #[test]
    fn a_page_tree_in_an_object_stream_counts_over_pages_outside_it() {
        let kids = "3 0 R ".repeat(12);
        let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        packed
            .write_all(format!("2 0 << /Type /Pages /Kids [{kids}] /Count 12 >>").as_bytes())
            .unwrap();
        let packed = packed.finish().unwrap();
        let mut pdf = b"%PDF-1.5\n4 0 obj\n<< /Type /ObjStm /N 1 /Filter /FlateDecode >>\nstream\n"
            .to_vec();
        pdf.extend(packed);
        pdf.extend(b"\nendstream\nendobj\n");
        assert!(find_all(&pdf, b"/Pages").next().is_none(), "compressed");
        // An incremental update's page, written plainly after the stream.
        pdf.extend(b"9 0 obj\n<< /Type /Page /Parent 2 0 R >>\nendobj\n");
        assert_eq!(pages_of(&pdf), Some(12));
    }

    #[test]
    fn a_dictionary_far_before_its_type_is_not_looked_for() {
        let mut far = b"%PDF-1.4 << /Kids [".to_vec();
        far.extend(vec![b' '; BACK_LIMIT + 10]);
        far.extend(b"] /Type /Pages /Count 5 >>");
        assert_eq!(Pages::in_bytes(&far), Pages::default());
    }
}
