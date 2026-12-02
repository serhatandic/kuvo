//! A PDF's page count, read well enough for a tile: the largest `/Count` of a `/Type /Pages`
//! dictionary, or else the `/Type /Page` dictionaries counted, in the file's own bytes or in its
//! compressed object streams.

use std::fs::File;
use std::io::Read;

use super::FILE_LIMIT;
use super::preview::read_start;

/// The most an object stream may inflate to; the whole of them together.
const INFLATED_LIMIT: u64 = 16 * 1024 * 1024;

pub(crate) fn pages(file: &File) -> Option<u64> {
    let bytes = read_start(file, FILE_LIMIT)?;
    if !bytes.starts_with(b"%PDF") {
        return None;
    }
    counted(&bytes).or_else(|| counted(&object_streams(&bytes)))
}

fn counted(bytes: &[u8]) -> Option<u64> {
    let mut largest: Option<u64> = None;
    let mut leaves = 0;
    for at in find_all(bytes, b"/Type") {
        let mut next = at + b"/Type".len();
        while bytes.get(next).is_some_and(u8::is_ascii_whitespace) {
            next += 1;
        }
        let rest = &bytes[next..];
        if name_is(rest, b"/Pages") {
            if let Some(count) = dictionary_around(bytes, at).and_then(|(start, end)| {
                count_in(&bytes[start..end])
            }) {
                largest = Some(largest.map_or(count, |seen| seen.max(count)));
            }
        } else if name_is(rest, b"/Page") {
            leaves += 1;
        }
    }
    largest.filter(|count| *count > 0).or((leaves > 0).then_some(leaves))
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

/// The `<<` … `>>` dictionary `at` is directly inside: where it starts and where it ends.
fn dictionary_around(bytes: &[u8], at: usize) -> Option<(usize, usize)> {
    let mut depth = 0;
    let mut start = None;
    let mut index = at;
    while index >= 2 {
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
    let mut depth = 0;
    let mut index = start;
    while index + 1 < bytes.len() {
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
    for at in find_all(bytes, b"/ObjStm") {
        let Some((_, end)) = dictionary_around(bytes, at) else {
            continue;
        };
        let after = &bytes[end..];
        let mut start = after
            .iter()
            .position(|byte| !byte.is_ascii_whitespace())
            .unwrap_or(after.len());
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

    #[test]
    fn pages_by_their_count_or_one_by_one() {
        let tree = b"%PDF-1.4 1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj \
            2 0 obj << /Type /Pages /Kids [3 0 R] /Count 2 >> endobj \
            5 0 obj << /Type /Outlines /Count 9 >> endobj \
            3 0 obj << /Type /Page /Parent 2 0 R /Resources << /Count 7 >> >> endobj";
        assert_eq!(counted(tree), Some(2));
        let leaves = b"<</Type/Page>> <</Type /Page /X 1>> <</Type /PageLabel>>";
        assert_eq!(counted(leaves), Some(2));
        assert_eq!(counted(b"nothing"), None);
    }

    #[test]
    fn pages_inside_a_compressed_object_stream() {
        use std::io::Write;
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
        assert_eq!(counted(&pdf), None);
        assert_eq!(counted(&object_streams(&pdf)), Some(12));
    }
}
