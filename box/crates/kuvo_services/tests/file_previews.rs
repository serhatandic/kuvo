//! What the composer's attachment tiles get from the box (#5269), through the real file routes:
//! `kuvo/file/info?preview=1` (each kind and the words under its name, a code file's, log's and
//! Markdown's first lines, a CSV's and an XLSX's first cells, a PDF's pages, the name a message
//! calls an attachment by when another took it), an older app's answer without `preview=1`, and
//! `kuvo/file/preview` (a Mac's PNG of exactly the tile's size, made once and kept, a failed
//! making remembered; elsewhere a picture as it is; the refusals). How one making is shared and
//! what's pruned are covered beside them, in `src/pictures.rs`. Everything is real: files in a
//! temporary folder, the box's own routes, and on a Mac its `sips` and Quick Look.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use http::{HeaderMap, Method, StatusCode};
use kuvo_os::platform::Platform;
use kuvo_server::{Caller, DispatchRequest, Dispatcher, LineTiming, LocalOrigin, Registry, Transport};
use kuvo_services::files::{Places, register_files};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct Box {
    folder: tempfile::TempDir,
    dispatcher: Dispatcher,
}

struct Answer {
    status: StatusCode,
    content_type: String,
    bytes: Vec<u8>,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }
}

impl Box {
    /// A box's file routes as a Mac's (`sips`, Quick Look) or another computer's.
    fn on(platform: Platform) -> Self {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder.path().join("files")).unwrap();
        let places = Places {
            home: folder.path().to_owned(),
            box_home: folder.path().join("box"),
            platform,
            worktrees: None,
        };
        let mut registry = Registry::new();
        register_files(&mut registry, &places);
        Self {
            folder,
            dispatcher: registry.build(LineTiming::default()),
        }
    }

    fn file(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let file = self.folder.path().join("files").join(name);
        fs::write(&file, contents).unwrap();
        file
    }

    fn previews(&self) -> PathBuf {
        self.folder.path().join("box/library/previews")
    }

    async fn ask(&self, path: &str) -> Answer {
        let request = DispatchRequest {
            method: Method::GET,
            path: path.to_owned(),
            headers: HeaderMap::new(),
            body: bytes::Bytes::new(),
            caller: Caller::Local(Transport::Http {
                origin: LocalOrigin::Direct,
                internal: false,
            }),
        };
        let reply = self.dispatcher.dispatch(request, CancellationToken::new()).await;
        let content_type = reply
            .headers
            .get(http::header::CONTENT_TYPE)
            .map(|value| value.to_str().unwrap().to_owned())
            .unwrap_or_default();
        Answer {
            status: reply.status,
            content_type,
            bytes: reply.checked_body("GET", path).await.to_vec(),
        }
    }

    /// `kuvo/file/info` of a file, with `preview=1` and the names already taken where given.
    async fn info(&self, file: &Path, preview: bool, taken: &[&str]) -> Answer {
        let mut path = format!("kuvo/file/info?uri={}", encoded(&uri(file)));
        if preview {
            path.push_str("&preview=1");
        }
        for name in taken {
            path.push_str(&format!("&taken={}", encoded(name)));
        }
        self.ask(&path).await
    }

    async fn described(&self, file: &Path) -> Value {
        let answer = self.info(file, true, &[]).await;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.json());
        answer.json()
    }
}

fn uri(file: &Path) -> String {
    url::Url::from_file_path(file).unwrap().to_string()
}

fn encoded(text: &str) -> String {
    form_urlencoded::byte_serialize(text.as_bytes()).collect()
}

/// A tile's picture address, its `uri` encoded as JavaScript's `encodeURIComponent` does.
fn preview_address(file: &Path) -> String {
    const COMPONENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    format!(
        "kuvo/file/preview?uri={}&w=176&h=120",
        percent_encoding::utf8_percent_encode(&uri(file), COMPONENT)
    )
}

/// The pictures kept in the box's folder.
fn kept_pictures(folder: &Path, extension: &str) -> Vec<PathBuf> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|found| found == extension))
        .collect()
}

/// A PNG of one colour, `width` by `height`.
fn png(width: u32, height: u32) -> Vec<u8> {
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let mut crc = flate2::Crc::new();
        crc.update(kind);
        crc.update(data);
        out.extend(kind);
        out.extend(data);
        out.extend(crc.sum().to_be_bytes());
    }
    let mut header = Vec::new();
    header.extend(width.to_be_bytes());
    header.extend(height.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    let mut rows = Vec::new();
    for _ in 0..height {
        rows.push(0);
        for _ in 0..width {
            rows.extend([40, 120, 200]);
        }
    }
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    packed.write_all(&rows).unwrap();
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &packed.finish().unwrap());
    chunk(&mut out, b"IEND", &[]);
    out
}

fn png_size(bytes: &[u8]) -> (u32, u32) {
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "not a PNG");
    assert_eq!(&bytes[12..16], b"IHDR");
    let number = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    (number(16), number(20))
}

/// A valid PDF of `pages` pages, each 200 by 100 points with a line of text.
fn pdf(pages: usize) -> Vec<u8> {
    let mut objects: Vec<String> = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {pages} >>",
            (0..pages).map(|page| format!("{} 0 R", 4 + 2 * page)).collect::<Vec<_>>().join(" ")
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".into(),
    ];
    for page in 0..pages {
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R >> >> >>",
            5 + 2 * page
        ));
        let text = format!("BT /F1 18 Tf 20 40 Td (Page {}) Tj ET", page + 1);
        objects.push(format!("<< /Length {} >>\nstream\n{text}\nendstream", text.len()));
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{object}\nendobj\n", index + 1).bytes());
    }
    let table = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n",
            objects.len() + 1
        )
        .bytes(),
    );
    out
}

/// A minimal XLSX workbook: its first sheet ("Totals") isn't sheet1.xml, and its cells are
/// shared strings, an inline string, numbers and a boolean, one past the fourth column and row.
fn xlsx() -> Vec<u8> {
    let parts = [
        (
            "xl/workbook.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Totals" sheetId="1" r:id="rId7"/><sheet name="Other" sheetId="2" r:id="rId1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId7" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/></Relationships>"#,
        ),
        (
            "xl/sharedStrings.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="3" uniqueCount="3"><si><t>Item</t></si><si><t>Price &amp; tax</t></si><si><r><t>Rich</t></r><r><t xml:space="preserve"> text that goes on past the cut</t></r></si></sst>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Not the first sheet</t></is></c></row></sheetData></worksheet>"#,
        ),
        (
            "xl/worksheets/sheet2.xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>
              <row r="1"><c r="A1" t="s"><v>0</v></c><c r="B1" t="s"><v>1</v></c><c r="E1" t="s"><v>0</v></c></row>
              <row r="2"><c r="A2" t="inlineStr"><is><t>Tea</t></is></c><c r="B2"><f>1+2</f><v>3.5</v></c></row>
              <row r="3"><c r="A3" t="s"><v>2</v></c><c r="C3" t="b"><v>1</v></c></row>
              <row r="5"><c r="A5"><v>99</v></c></row>
            </sheetData></worksheet>"#,
        ),
    ];
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, text) in parts {
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(text.as_bytes()).unwrap();
    }
    out.finish().unwrap().into_inner()
}

#[tokio::test]
async fn every_kind_has_the_words_its_tile_shows_under_the_name() {
    let computer = Box::on(Platform::Linux);
    for (name, contents, kind, label) in [
        ("main.rs", &b"fn main() {}\n"[..], "code", "Rust"),
        ("app.tsx", b"export {}\n", "code", "TypeScript"),
        ("tool.py", b"print(1)\n", "code", "Python"),
        ("View.swift", b"import SwiftUI\n", "code", "Swift"),
        ("settings.json", b"{}\n", "code", "JSON"),
        ("ci.yml", b"on: push\n", "code", "YAML"),
        ("build.sh", b"echo hi\n", "code", "Shell"),
        ("Makefile", b"all:\n", "code", "Makefile"),
        ("notes.md", b"# Notes\n", "markdown", "Markdown"),
        ("run.log", b"started\n", "text", "Log"),
        ("plain.txt", b"hello\n", "text", "Text"),
        ("README", b"Plain words, no extension\n", "text", "Text"),
        ("data.csv", b"a,b\n", "sheet", "Sheet"),
        ("book.xlsx", &xlsx(), "sheet", "Sheet"),
        ("budget.numbers", b"\x00\x01", "sheet", "Sheet"),
        ("photo.png", &png(4, 4), "picture", "PNG"),
        ("photo.JPG", b"\xFF\xD8\xFF", "picture", "JPEG"),
        ("phone.heic", b"\x00", "picture", "HEIC"),
        ("anim.webp", b"RIFF", "picture", "WebP"),
        ("icon.svg", b"<svg/>", "picture", "SVG"),
        ("doc.pdf", &pdf(1), "pdf", "PDF"),
        ("bundle.zip", b"PK\x05\x06", "archive", "ZIP"),
        ("installer.dmg", b"\x00", "archive", "DMG"),
        ("backup.7z", b"7z", "archive", "7Z"),
        ("movie.mp4", b"\x00\x00\x00\x18ftyp", "other", "MP4"),
        ("blob", b"\x00\x01\x02", "other", "File"),
        ("data.sqlite3", b"\x00", "other", "File"),
    ] {
        let file = computer.file(name, contents);
        let answer = computer.described(&file).await;
        assert_eq!(
            (answer["kind"].as_str(), answer["kindLabel"].as_str()),
            (Some(kind), Some(label)),
            "{name}: {answer}"
        );
    }
}

#[tokio::test]
async fn a_code_file_shows_its_first_eight_lines_and_its_language() {
    let computer = Box::on(Platform::Linux);
    let source = "use std::io;\n\nfn main() {\n\tlet x = 1;\r\n\tprintln!(\"{x}\");\n}\n// 7\n// 8\n// 9\n";
    let file = computer.file("main.rs", source);
    let answer = computer.info(&file, true, &[]).await;
    assert_eq!(answer.status, StatusCode::OK);
    assert_eq!(
        answer.json(),
        json!({
            "exists": true,
            "kind": "code",
            "kindLabel": "Rust",
            "mime": "text/plain",
            "name": "main.rs",
            "preview": {
                "language": "rust",
                "lines": ["use std::io;", "", "fn main() {", "    let x = 1;", "    println!(\"{x}\");", "}", "// 7", "// 8"]
            },
            "reference": "main.rs",
            "size": source.len(),
            "sizeWords": format!("{} bytes", source.len())
        })
    );
}

#[tokio::test]
async fn a_logs_lines_are_cut_at_eighty_characters() {
    let computer = Box::on(Platform::Linux);
    let long = "é".repeat(30) + &"x".repeat(70);
    let log: String = (1..=12).map(|n| format!("{n} {long}\r\n")).collect();
    let file = computer.file("server.log", &log);
    let answer = computer.described(&file).await;
    let lines: Vec<String> = (1..=8)
        .map(|n| format!("{n} {long}").chars().take(80).collect())
        .collect();
    assert_eq!(answer["kindLabel"], "Log");
    assert_eq!(answer["preview"], json!({ "lines": lines }));
    assert_eq!(answer["preview"]["lines"][0].as_str().unwrap().chars().count(), 80);
}

#[tokio::test]
async fn markdown_shows_its_first_lines_and_binary_text_shows_none() {
    let computer = Box::on(Platform::Linux);
    let file = computer.file("plan.md", "\u{feff}# Plan\n\n- one\n- two\n");
    let answer = computer.described(&file).await;
    assert_eq!(answer["kind"], "markdown");
    assert_eq!(answer["preview"], json!({ "lines": ["# Plan", "", "- one", "- two"] }));

    let file = computer.file("broken.txt", b"text\x00with a NUL\n");
    let answer = computer.described(&file).await;
    assert_eq!(answer["kind"], "text");
    assert_eq!(answer.get("preview"), None, "{answer}");
}

#[tokio::test]
async fn a_csv_shows_its_first_four_rows_and_columns_with_quoted_commas() {
    let computer = Box::on(Platform::Linux);
    let file = computer.file(
        "prices.csv",
        "Item,\"Price, with tax\",Note,Stock,Extra\r\nTea,3.50,\"says \"\"hi\"\"\",4,x\nA very long name that goes past the cut,1,,2\nb,2\nhidden,5\n",
    );
    let answer = computer.described(&file).await;
    assert_eq!(answer["kind"], "sheet");
    assert_eq!(
        answer["preview"],
        json!({ "cells": [
            ["Item", "Price, with tax", "Note", "Stock"],
            ["Tea", "3.50", "says \"hi\"", "4"],
            ["A very long name that go", "1", "", "2"],
            ["b", "2", "", ""],
        ] })
    );
    assert_eq!(answer["preview"]["cells"][2][0].as_str().unwrap().chars().count(), 24);
}

#[tokio::test]
async fn an_xlsx_shows_its_first_sheets_first_cells() {
    let computer = Box::on(Platform::Linux);
    let file = computer.file("book.xlsx", xlsx());
    let answer = computer.described(&file).await;
    assert_eq!(
        answer["preview"],
        json!({ "cells": [
            ["Item", "Price & tax", ""],
            ["Tea", "3.5", ""],
            ["Rich text that goes on p", "", "TRUE"],
        ] })
    );
}

#[tokio::test]
async fn a_pdf_says_its_pages() {
    let computer = Box::on(Platform::Linux);
    let file = computer.file("report.pdf", pdf(3));
    let answer = computer.info(&file, true, &[]).await;
    assert_eq!(
        answer.json(),
        json!({
            "exists": true,
            "kind": "pdf",
            "kindLabel": "PDF",
            "mime": "application/pdf",
            "name": "report.pdf",
            "pages": 3,
            "reference": "report.pdf",
            "size": pdf(3).len(),
            "sizeWords": kuvo_protocol::display_words::file_size(pdf(3).len() as u64)
        })
    );
}

#[tokio::test]
async fn an_archive_has_no_preview() {
    let computer = Box::on(Platform::Linux);
    let file = computer.file("site.zip", b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
    let answer = computer.info(&file, true, &[]).await;
    assert_eq!(
        answer.json(),
        json!({
            "exists": true,
            "kind": "archive",
            "kindLabel": "ZIP",
            "mime": "application/octet-stream",
            "name": "site.zip",
            "reference": "site.zip",
            "size": 22,
            "sizeWords": "22 bytes"
        })
    );
    let refused = computer.ask(&preview_address(&file)).await;
    assert_eq!(
        (refused.status, refused.json()),
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, json!({ "message": "This file has no preview." }))
    );
}

#[tokio::test]
async fn a_name_another_attachment_took_gets_the_next_number() {
    let computer = Box::on(Platform::Linux);
    for (name, taken, reference) in [
        ("shot.png", &[][..], "shot.png"),
        ("shot.png", &["Shot.png", "other.png"][..], "shot.png"),
        ("shot.png", &["shot.png"][..], "shot (2).png"),
        ("shot.png", &["shot.png", "shot (2).png"][..], "shot (3).png"),
        ("LICENSE", &["LICENSE"][..], "LICENSE (2)"),
        (".env", &[".env"][..], ".env (2)"),
    ] {
        let file = computer.file(name, b"x");
        let answer = computer.info(&file, true, taken).await;
        assert_eq!(answer.json()["reference"], reference, "{name} {taken:?}");
    }
}

#[tokio::test]
async fn an_older_app_gets_todays_answer_without_preview() {
    let computer = Box::on(Platform::Mac);
    for (name, contents, today) in [
        ("main.rs", &b"fn main() {}\n"[..], r#"{"exists":true,"kind":"text","mime":"text/plain","name":"main.rs","size":13,"sizeWords":"13 bytes"}"#),
        ("data.csv", b"a,b\n", r#"{"exists":true,"kind":"text","mime":"text/csv","name":"data.csv","size":4,"sizeWords":"4 bytes"}"#),
        ("site.zip", b"PK", r#"{"exists":true,"kind":"other","mime":"application/octet-stream","name":"site.zip","size":2,"sizeWords":"2 bytes"}"#),
        ("photo.png", b"x", r#"{"exists":true,"kind":"picture","mime":"image/png","name":"photo.png","size":1,"sizeWords":"1 bytes"}"#),
    ] {
        let file = computer.file(name, contents);
        let answer = computer.info(&file, false, &[]).await;
        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(String::from_utf8(answer.bytes).unwrap(), today, "{name}");
    }
    // A missing file answers as it always has, asked for a preview or not.
    let gone = computer.folder.path().join("files/gone.rs");
    for preview in [false, true] {
        let answer = computer.info(&gone, preview, &["gone.rs"]).await;
        assert_eq!(
            String::from_utf8(answer.bytes).unwrap(),
            r#"{"exists":false,"kind":null,"mime":null,"name":"gone.rs","size":null}"#
        );
    }
}

#[tokio::test]
async fn the_preview_route_refuses_what_it_cant_show() {
    let computer = Box::on(Platform::Linux);
    let gone = computer.folder.path().join("files/gone.png");
    let missing = computer.ask(&preview_address(&gone)).await;
    assert_eq!(
        (missing.status, missing.json()),
        (
            StatusCode::NOT_FOUND,
            json!({ "message": "That file isn’t there anymore.", "reason": "fileNotFound" })
        )
    );
    let file = computer.file("photo.png", png(8, 8));
    for size in ["w=8&h=120", "w=176&h=2000", "w=abc", "w=17.5", "h=-20", "w="] {
        let path = format!("kuvo/file/preview?uri={}&{size}", encoded(&uri(&file)));
        let refused = computer.ask(&path).await;
        assert_eq!(
            (refused.status, refused.json()),
            (
                StatusCode::BAD_REQUEST,
                json!({ "message": "A preview's width and height are whole numbers from 16 to 1024." })
            ),
            "{size}"
        );
    }
    use base64::Engine as _;
    let path64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(file.to_string_lossy().as_bytes());
    for asked in [
        "kuvo/file/preview?uri=https%3A%2F%2Fexample.com".to_owned(),
        format!("kuvo/file/preview?path64={path64}"),
    ] {
        let refused = computer.ask(&asked).await;
        assert_eq!(
            (refused.status, refused.json()),
            (StatusCode::BAD_REQUEST, json!({ "message": "That isn’t a file:// address." })),
            "{asked}"
        );
    }
}

#[tokio::test]
async fn without_a_mac_a_common_picture_is_sent_as_it_is_and_a_pdf_has_none() {
    let computer = Box::on(Platform::Linux);
    let picture = png(300, 200);
    let file = computer.file("photo.png", &picture);
    let answer = computer.described(&file).await;
    assert_eq!(answer["preview"], json!({ "picture": preview_address(&file) }));
    let sent = computer.ask(&preview_address(&file)).await;
    assert_eq!((sent.status, sent.content_type.as_str()), (StatusCode::OK, "image/png"));
    assert_eq!(sent.bytes, picture);

    let file = computer.file("phone.heic", b"\x00");
    assert_eq!(computer.described(&file).await.get("preview"), None);
    let file = computer.file("report.pdf", pdf(2));
    let answer = computer.described(&file).await;
    assert_eq!((answer.get("preview"), &answer["pages"]), (None, &json!(2)));
    let refused = computer.ask(&preview_address(&file)).await;
    assert_eq!(refused.status, StatusCode::UNSUPPORTED_MEDIA_TYPE);
    assert!(!computer.previews().exists());
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn on_a_mac_a_picture_is_a_png_of_the_tiles_size_made_once() {
    let computer = Box::on(Platform::Mac);
    let file = computer.file("wide photo #1.png", png(400, 300));
    let answer = computer.described(&file).await;
    assert_eq!(answer["preview"]["picture"], preview_address(&file));

    let made = computer.ask(&preview_address(&file)).await;
    assert_eq!((made.status, made.content_type.as_str()), (StatusCode::OK, "image/png"));
    assert_eq!(png_size(&made.bytes), (176, 120));

    // Kept: the second ask is the kept picture's, not made again.
    let kept = kept_pictures(&computer.previews(), "png");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(fs::read(&kept[0]).unwrap() == made.bytes, "the kept picture isn't the one sent");
    let marked = png(200, 150);
    fs::write(&kept[0], &marked).unwrap();
    let again = computer.ask(&preview_address(&file)).await;
    assert!(again.bytes == marked, "made again rather than the kept picture sent");

    // Another size is another picture.
    let path = format!("kuvo/file/preview?uri={}&w=64&h=64", encoded(&uri(&file)));
    let small = computer.ask(&path).await;
    assert_eq!(png_size(&small.bytes), (64, 64));

    // A tall screenshot is cut to the tile, not sent 176 wide and thousands high.
    let tall = computer.file("screenshot.png", png(300, 2000));
    let made = computer.ask(&preview_address(&tall)).await;
    assert_eq!((made.status, png_size(&made.bytes)), (StatusCode::OK, (176, 120)));

    // Whatever its shape, the picture covers the tile: its own colour to every edge, no bars.
    for (name, width, height) in [("wide.png", 900, 300), ("small.png", 60, 40), ("same.png", 176, 120), ("square.png", 500, 500)] {
        let file = computer.file(name, png(width, height));
        let made = computer.ask(&preview_address(&file)).await;
        assert_eq!((made.status, png_size(&made.bytes)), (StatusCode::OK, (176, 120)), "{name}");
        let whole = computer.file("made.png", &made.bytes);
        let corner = computer.folder.path().join("files/corner.bmp");
        for (down, right) in [("1", "1"), ("119", "175")] {
            let cut = std::process::Command::new("/usr/bin/sips")
                .args(["-s", "format", "bmp", "--cropToHeightWidth", "1", "1", "--cropOffset", down, right])
                .arg(&whole)
                .arg("--out")
                .arg(&corner)
                .output()
                .unwrap();
            assert!(cut.status.success());
            let bitmap = fs::read(&corner).unwrap();
            let at = u32::from_le_bytes(bitmap[10..14].try_into().unwrap()) as usize;
            let near = |found: u8, wanted: u8| found.abs_diff(wanted) < 12;
            let (blue, green, red) = (bitmap[at], bitmap[at + 1], bitmap[at + 2]);
            assert!(near(red, 40) && near(green, 120) && near(blue, 200), "{name}: {red},{green},{blue} at {down},{right}");
        }
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn on_a_mac_a_picture_that_cant_be_made_is_remembered() {
    let computer = Box::on(Platform::Mac);
    let file = computer.file("broken.png", b"not a picture at all");
    for _ in 0..2 {
        let refused = computer.ask(&preview_address(&file)).await;
        assert_eq!(
            (refused.status, refused.json()),
            (StatusCode::UNSUPPORTED_MEDIA_TYPE, json!({ "message": "This file has no preview." }))
        );
    }
    assert_eq!(kept_pictures(&computer.previews(), "none").len(), 1);
    assert_eq!(kept_pictures(&computer.previews(), "png").len(), 0);
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn on_a_mac_a_pdf_shows_its_first_page() {
    let computer = Box::on(Platform::Mac);
    let file = computer.file("report.pdf", pdf(3));
    let answer = computer.described(&file).await;
    assert_eq!(answer["pages"], 3);
    assert_eq!(answer["preview"], json!({ "picture": preview_address(&file) }));

    let made = computer.ask(&preview_address(&file)).await;
    assert_eq!((made.status, made.content_type.as_str()), (StatusCode::OK, "image/png"));
    assert_eq!(png_size(&made.bytes), (176, 120));
}

#[tokio::test]
async fn a_file_has_the_same_size_words_with_or_without_a_preview() {
    let computer = Box::on(Platform::Linux);
    let file = computer.file("notes.txt", vec![b'a'; 1500]);
    for preview in [false, true] {
        let answer = computer.info(&file, preview, &[]).await.json();
        assert_eq!(answer["size"], 1500);
        assert_eq!(answer["sizeWords"], "1.5 KB");
    }
    let missing = computer.info(&computer.folder.path().join("missing"), false, &[]).await.json();
    assert_eq!(missing.get("sizeWords"), None);
}

/// A client on the previous release always gets the unmodified file. One asking for a
/// chat picture can reuse a small original, including after a mode change, until the
/// bytes change. The same check applies to the old tile route.
#[tokio::test]
async fn a_copy_is_checked_against_the_open_file_before_sending_any_pixels() {
    use sha2::{Digest, Sha256};
    let here = Box::on(Platform::Linux);
    let data = b"<svg><rect fill='red'/></svg>";
    let file = here.file("one.svg", data);
    let get = format!("kuvo/file?uri={}", encoded(&uri(&file)));
    let known = hex::encode(Sha256::digest(data));
    let check = format!("{get}&picture=chat&known={known}");
    assert_eq!(here.ask(&get).await.bytes, data);
    let same = here.ask(&check).await;
    assert_eq!(same.status, StatusCode::OK);
    assert!(same.bytes.is_empty());
    assert!(same.content_type.ends_with("; kuvo-same=1"));
    assert_eq!(here.ask(&format!("{check}&max=1")).await.status, StatusCode::PAYLOAD_TOO_LARGE);
    let before = fs::metadata(&file).unwrap().modified().unwrap();
    let new = b"<svg><rect fill='tan'/></svg>";
    fs::write(&file, new).unwrap();
    fs::File::options().write(true).open(&file).unwrap().set_modified(before).unwrap();
    assert_eq!(here.ask(&check).await.bytes, new);
    fs::remove_file(file).unwrap();
    assert_eq!(here.ask(&check).await.status, StatusCode::NOT_FOUND);
    let file = here.file("tile.png", data);
    let tile = format!("kuvo/file/preview?uri={}", encoded(&uri(&file)));
    assert_eq!(here.ask(&tile).await.bytes, data);
    assert!(here.ask(&format!("{tile}&known={known}")).await.bytes.is_empty());
}

#[tokio::test]
async fn a_paired_tile_on_other_platforms_gets_only_the_pixels_of_the_tile() {
    use sha2::{Digest, Sha256};
    let here = Box::on(Platform::Linux);
    let data = png(1000, 1500);
    let file = here.file("tile.png", &data);
    let old = preview_address(&file);
    assert_eq!(here.ask(&old).await.bytes, data);
    let get = format!("{old}&picture=tile");
    let picture = here.ask(&get).await;
    assert_eq!(png_size(&picture.bytes), (176, 120));
    let known = hex::encode(Sha256::digest(&data));
    assert!(picture.content_type.contains(&format!("kuvo-source={known}.1000.1500.")));
    let same = here.ask(&format!("{get}&known={known}")).await;
    assert!(same.bytes.is_empty());
    assert!(same.content_type.ends_with("; kuvo-same=1"));
}
