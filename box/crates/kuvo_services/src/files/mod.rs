//! A file on this computer that an agent's reply or tool names (PROTOCOL.md, `kuvo/file`): its
//! bytes for a client to show (`kuvo/file`), its text where it's text (`kuvo/file/text`), or its
//! name, size and kind (`kuvo/file/info`), with what a composer's tile shows of it where asked
//! (`preview=1`), and the tile's picture (`kuvo/file/preview`).

mod address;
mod find;
mod folders;
mod git;
mod opened;
pub(crate) mod order;
mod pdf;
mod picture;
mod preview;
mod remote;
mod sheet;
mod suggested;

pub(crate) use address::resolved;
pub use folders::Places;
pub(crate) use suggested::real;

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use bytes::Bytes;
use http::StatusCode;
use http::header::{CONTENT_LENGTH, HeaderValue};
use kuvo_protocol::JsonStatus;
use kuvo_protocol::routes::{
    get_kuvo_file, get_kuvo_file_info, get_kuvo_file_preview, get_kuvo_file_text,
    get_kuvo_files_find, get_kuvo_folders, get_kuvo_folders_suggested, get_kuvo_folders_tree,
    post_kuvo_folders,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::AsyncReadExt;

use address::{Query, named_file};
use opened::{FileKind, Opened, Unopened, mime_of, open_regular};
use picture::{DEFAULT_HEIGHT, DEFAULT_WIDTH, Previews, SIDES};
use preview::{Kind, Preview, kind_of, preview_of, reference};

/// The features these routes answer.
pub const FEATURES: &[&str] = &[
    "file",
    "file.info",
    kuvo_pictures::FEATURE,
    "file.preview",
    "file.text",
    "folders",
    "folders.tree",
    "files.find",
];

/// The biggest file `kuvo/file` sends.
pub const FILE_LIMIT: u64 = 50 * 1024 * 1024;
/// The biggest `kuvo/file/text` reads into one answer.
pub const TEXT_LIMIT: u64 = 4 * 1024 * 1024;

const CHANGED: &str = "The file changed while it was being read.";

pub fn register(registry: &mut Registry, places: Places, sessions: kuvo_engine::LocalSessions) {
    register_folders(registry, &places, sessions);
    register_files(registry, &places);
}

/// The routes of a single file: its bytes, text, name, size and kind, and its tile's picture
/// (made in `library/previews` in the box's folder).
pub fn register_files(registry: &mut Registry, places: &Places) {
    let previews = Previews::new(
        places.box_home.join("library/previews"),
        crate::pictures::ThumbnailPlatform::of(places.platform),
    );
    let here = (previews.clone(), places.clone());
    registry.register::<get_kuvo_file_info::Spec, _, _>(Access::Any, move |call| {
        let ((previews, places), query) = (here.clone(), Query::of(&call.request.path));
        async move {
            // (About to be opened by its path: it has to be there.)
            let _inside = match query.get("open") {
                Some("1") => places.needs(&file_named(&query, false)?).await?,
                _ => None,
            };
            blocking(move || info(&places, &query, &previews)).await
        }
    });
    let here = places.clone();
    registry.register::<get_kuvo_file_preview::Spec, _, _>(Access::Any, move |call| {
        let (previews, places, query) = (previews.clone(), here.clone(), Query::of(&call.request.path));
        async move { preview_picture(places, &previews, &query).await }
    });
    // (A viewer's: the person opened it, and goes on from it to the files around it.)
    let here = places.clone();
    registry.register::<get_kuvo_file_text::Spec, _, _>(Access::Any, move |call| {
        let (places, query) = (here.clone(), Query::of(&call.request.path));
        async move {
            let _inside = places.needs(&file_named(&query, true)?).await?;
            blocking(move || text(&query)).await
        }
    });
    let here = places.clone();
    registry.register::<get_kuvo_file::Spec, _, _>(Access::Any, move |call| {
        let (places, query) = (here.clone(), Query::of(&call.request.path));
        remote::file(places, query)
    });
}

/// The bounded folder tree used by @ suggestions; shared with the file routes.
pub async fn list_for_mentions(
    places: &Places,
    root: &str,
    dated: bool,
    cancel: &tokio_util::sync::CancellationToken,
) -> Option<(Vec<String>, Option<Vec<Option<u64>>>)> {
    let query = Query::of(&format!(
        "kuvo/folders/tree?path={}{}",
        form_urlencoded::byte_serialize(root.as_bytes()).collect::<String>(),
        if dated { "&dated=1" } else { "" }
    ));
    let tree = folders::tree(places, &query, folders::TREE_LIMIT, cancel)
        .await
        .ok()?;
    Some((tree.files, tree.modified))
}

fn register_folders(registry: &mut Registry, places: &Places, sessions: kuvo_engine::LocalSessions) {
    let here = places.clone();
    registry.register::<get_kuvo_folders::Spec, _, _>(Access::Any, move |call| {
        let (places, query) = (here.clone(), Query::of(&call.request.path));
        async move { blocking(move || folders::list(&places, &query).and_then(typed::<_, 200>)).await }
    });
    let here = places.clone();
    registry.register::<post_kuvo_folders::Spec, _, _>(Access::Any, move |call| {
        let (places, body) = (here.clone(), call.request.body.clone());
        async move {
            blocking(move || {
                folders::make(&places, &body)
                    .and_then(|path| typed::<_, 200>(serde_json::json!({ "path": path })))
            })
            .await
        }
    });
    let here = places.clone();
    registry.register::<get_kuvo_folders_tree::Spec, _, _>(Access::Any, move |call| {
        let (places, query) = (here.clone(), Query::of(&call.request.path));
        async move {
            typed::<_, 200>(
                folders::tree(&places, &query, folders::TREE_LIMIT, &call.cancel).await?,
            )
        }
    });
    let here = places.clone();
    registry.register::<get_kuvo_folders_suggested::Spec, _, _>(Access::Any, move |_| {
        let places = here.clone();
        let catalog = sessions.catalog();
        async move { blocking(move || typed::<_, 200>(suggested::answer(&places, catalog))).await }
    });
    let here = places.clone();
    registry.register::<get_kuvo_files_find::Spec, _, _>(Access::Any, move |call| {
        let (places, query) = (here.clone(), Query::of(&call.request.path));
        async move { typed::<_, 200>(files_find(&places, &query, &call.cancel).await?) }
    });
}

/// `kuvo/files/find?directory=<folder>&q=<text>&limit=<n>`: the files under `directory` that the
/// text matches, best first, and the web address it reads as.
async fn files_find(
    places: &Places,
    query: &Query,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<serde_json::Value, Refusal> {
    let directory = query.get("directory").unwrap_or("").trim();
    if directory.is_empty() {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "Name the folder to look in: directory=<its full path>.",
        ));
    }
    let typed = query.get("q").unwrap_or("");
    let limit = find::limit(js_number(query.get("limit").unwrap_or("")));
    let url = find::web_address(typed);
    // (Nothing typed finds nothing: the folder isn't read for it.)
    if typed
        .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
        .is_empty()
    {
        return Ok(serde_json::json!({ "url": url, "files": [] }));
    }
    let tree = Query::of(&format!(
        "kuvo/folders/tree?path={}",
        form_urlencoded::byte_serialize(directory.as_bytes()).collect::<String>()
    ));
    let tree = folders::tree(places, &tree, folders::TREE_LIMIT, cancel).await?;
    let files: Vec<find::Found> = find::rank_files(&tree.files, typed, limit)
        .iter()
        .map(|at| find::Found::at(&tree.path, at))
        .collect();
    Ok(serde_json::json!({ "url": url, "files": files }))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Refusal> + Send + 'static,
) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))?
}

/// An answer of the route's declared shape, built from this module's own types.
fn typed<R, const STATUS: u16>(value: impl Serialize) -> Result<RouteReply<R>, Refusal>
where
    R: JsonStatus<STATUS>,
    <R as JsonStatus<STATUS>>::Body: DeserializeOwned,
{
    serde_json::to_value(value)
        .and_then(serde_json::from_value)
        .map(RouteReply::json::<STATUS>)
        .map_err(|error| Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()))
}

fn file_named(query: &Query, accepts_path: bool) -> Result<PathBuf, Refusal> {
    named_file(query, accepts_path)
        .map_err(|why| Refusal::new(StatusCode::BAD_REQUEST, why.message()))
}

/// A file's name, as Node's `basename` gives it: on Windows, a network path's share where nothing
/// follows it (`\\host\x`: `x`).
fn name_of(file: &Path) -> String {
    if let Some(name) = file.file_name() {
        return name.to_string_lossy().into_owned();
    }
    if let Some(std::path::Component::Prefix(prefix)) = file.components().next()
        && let std::path::Prefix::UNC(_, share) | std::path::Prefix::VerbatimUNC(_, share) =
            prefix.kind()
    {
        return share.to_string_lossy().into_owned();
    }
    String::new()
}

/// A file that isn't there (or isn't a file), or can't be opened here, as the bytes and text
/// routes say it.
fn unopened(why: Unopened) -> Refusal {
    match why {
        Unopened::Missing => Refusal::json(
            StatusCode::NOT_FOUND,
            serde_json::json!({ "message": "That file isn’t there anymore.", "reason": "fileNotFound" }),
        ),
        Unopened::Refused => refused(),
        Unopened::TooLarge => too_big("That file is too big to open here."),
    }
}

fn refused() -> Refusal {
    Refusal::new(StatusCode::FORBIDDEN, "That file can’t be opened here.")
}

fn too_big(message: &'static str) -> Refusal {
    Refusal::new(StatusCode::PAYLOAD_TOO_LARGE, message)
}

#[derive(Serialize)]
#[serde(untagged)]
enum Info {
    /// With what a composer's tile shows of it (`preview=1`).
    Described(Described),
    There {
        exists: bool,
        name: String,
        size: u64,
        #[serde(rename = "sizeWords")]
        size_words: String,
        kind: FileKind,
        mime: &'static str,
    },
    Missing {
        exists: bool,
        name: String,
        size: (),
        kind: (),
        mime: (),
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Described {
    exists: bool,
    name: String,
    size: u64,
    size_words: String,
    kind: Kind,
    mime: &'static str,
    kind_label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pages: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview: Option<Preview>,
    reference: String,
}

fn described(query: &Query, previews: &Previews, file: &Path, opened: &Opened) -> Described {
    let name = name_of(file);
    let size = opened.metadata.len();
    let kinded = kind_of(&name, &opened.file);
    let picture = previews
        .can(file, kinded.kind, size)
        .then(|| Previews::address(file))
        .flatten();
    let (preview, pages) = preview_of(&name, &opened.file, &kinded, picture);
    Described {
        exists: true,
        reference: reference(&name, &query.all("taken")),
        name,
        size,
        size_words: kuvo_protocol::display_words::file_size(size),
        kind: kinded.kind,
        mime: mime_of(file),
        kind_label: kinded.label,
        pages,
        preview,
    }
}

fn info(places: &Places, query: &Query, previews: &Previews) -> Result<RouteReply<get_kuvo_file_info::Spec>, Refusal> {
    let file = file_named(query, false)?;
    let name = name_of(&file);
    let answer = match places.look_at(&file) {
        Ok(opened) if query.get("preview") == Some("1") => {
            Info::Described(described(query, previews, &file, &opened))
        }
        Ok(Opened { metadata, .. }) => {
            let mime = mime_of(&file);
            Info::There {
                exists: true,
                name,
                size: metadata.len(),
                size_words: kuvo_protocol::display_words::file_size(metadata.len()),
                kind: FileKind::of(mime),
                mime,
            }
        }
        Err(Unopened::Missing) => Info::Missing {
            exists: false,
            name,
            size: (),
            kind: (),
            mime: (),
        },
        Err(why) => return Err(unopened(why)),
    };
    typed::<_, 200>(answer)
}

/// `kuvo/file/preview?uri=…&w=176&h=120`: the picture on a file’s tile, of the size asked.
async fn preview_picture(
    places: Places,
    previews: &Previews,
    query: &Query,
) -> Result<RouteReply<get_kuvo_file_preview::Spec>, Refusal> {
    let file = file_named(query, false)?;
    let size = (
        side(query, "w", DEFAULT_WIDTH)?,
        side(query, "h", DEFAULT_HEIGHT)?,
    );
    let (file, opened, kind) = blocking(move || {
        let opened = places.look_at(&file).map_err(unopened)?;
        let kind = kind_of(&name_of(&file), &opened.file).kind;
        Ok((file, opened, kind))
    })
    .await?;
    let picture = previews
        .of(&file, opened, kind, size)
        .await
        .ok_or_else(|| Refusal::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "This file has no preview."))?;
    let tile = previews.sends_original() && query.get("picture") == Some("tile");
    remote::preview(picture, tile.then_some(size), query.get("known").map(str::to_owned)).await
}

/// A preview's width or height: a whole number of pixels from 16 to 1024.
fn side(query: &Query, name: &str, default: u32) -> Result<u32, Refusal> {
    let Some(given) = query.get(name) else {
        return Ok(default);
    };
    given
        .bytes()
        .all(|byte| byte.is_ascii_digit())
        .then(|| given.parse::<u32>().ok())
        .flatten()
        .filter(|side| SIDES.contains(side))
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::BAD_REQUEST,
                "A preview's width and height are whole numbers from 16 to 1024.",
            )
        })
}

/// The most a client asked for (`max`, a whole number of bytes as JavaScript's `Number` reads it),
/// or `most` where it asked for none or for something that isn't a finite number.
fn asked_most(query: &Query, most: u64) -> f64 {
    let Some(given) = query.get("max") else {
        return most as f64;
    };
    let given = js_number(given).floor();
    if given.is_finite() {
        given
    } else {
        most as f64
    }
}

/// A string as JavaScript's `Number` reads it (NaN for what it doesn't).
pub(crate) fn js_number(text: &str) -> f64 {
    let text = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
    if text.is_empty() {
        return 0.0;
    }
    for (prefix, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(digits) = text.strip_prefix(prefix) {
            return u128::from_str_radix(digits, radix).map_or(f64::NAN, |n| n as f64);
        }
    }
    let lower = text.to_ascii_lowercase();
    // Rust reads `inf`, `nan` and `infinity` in any case; JavaScript only `Infinity`.
    if lower.trim_start_matches(['+', '-']).starts_with(['i', 'n'])
        && text.trim_start_matches(['+', '-']) != "Infinity"
    {
        return f64::NAN;
    }
    text.parse().unwrap_or(f64::NAN)
}

/// Whether a file is text a viewer shows: UTF-8 with no NUL byte in it; a byte-order mark at its
/// start isn't part of the text.
#[derive(Serialize)]
#[serde(untagged)]
enum Text {
    Not {
        text: bool,
    },
    Utf8 {
        text: bool,
        encoding: &'static str,
        content: String,
    },
}

fn text_of(bytes: Vec<u8>) -> Text {
    if bytes.contains(&0) {
        return Text::Not { text: false };
    }
    let bytes = bytes
        .strip_prefix(b"\xEF\xBB\xBF")
        .map_or(bytes.clone(), <[u8]>::to_vec);
    match String::from_utf8(bytes) {
        Ok(content) => Text::Utf8 {
            text: true,
            encoding: "utf-8",
            content,
        },
        Err(_) => Text::Not { text: false },
    }
}

fn text(query: &Query) -> Result<RouteReply<get_kuvo_file_text::Spec>, Refusal> {
    let file = file_named(query, true)?;
    let Opened { file, metadata, .. } = open_regular(&file).map_err(unopened)?;
    let max = asked_most(query, TEXT_LIMIT);
    let size = metadata.len();
    if size > TEXT_LIMIT || size as f64 > max {
        return Err(too_big("That file is too big to show here."));
    }
    // One byte past the end shows a file that grew or reports no size (as /proc's do).
    let end = max.min(TEXT_LIMIT as f64) as u64;
    let mut read = Vec::new();
    file.take(end + 1)
        .read_to_end(&mut read)
        .map_err(|_| refused())?;
    if read.len() as u64 > end {
        return Err(too_big("That file is too big to show here."));
    }
    typed::<_, 200>(text_of(read))
}

/// A file's bytes about to be sent: as long as its handle said, with its type.
struct Download {
    file: std::fs::File,
    size: u64,
    content_type: &'static str,
}

fn bytes(places: &Places, query: &Query) -> Result<Download, Refusal> {
    let file = file_named(query, false)?;
    let Opened {
        file: handle,
        metadata,
        ..
    } = places.look_at(&file).map_err(unopened)?;
    let size = metadata.len();
    if size > FILE_LIMIT {
        return Err(too_big("That file is too big to open here."));
    }
    if size as f64 > asked_most(query, FILE_LIMIT) {
        return Err(too_big("That file is too big to show here."));
    }
    // The source's mode on the same answer as its bytes, where asked (a copy to another computer).
    let content_type = match (
        query.get("withMode") == Some("1"),
        kuvo_os::files::mode(&metadata).is_some_and(|mode| mode & 0o111 != 0),
    ) {
        (true, true) => "application/vnd.kuvo.file; executable=1",
        (true, false) => "application/vnd.kuvo.file; executable=0",
        (false, _) => mime_of(&file),
    };
    Ok(Download {
        file: handle,
        size,
        content_type,
    })
}

impl Download {
    /// The announced length of the file's bytes, even if it grows; an error if it shrinks.
    fn pieces(self) -> impl futures_util::Stream<Item = io::Result<Bytes>> + Send + 'static {
        let file = tokio::fs::File::from_std(self.file);
        futures_util::stream::unfold((file, self.size), |(mut file, left)| async move {
            if left == 0 {
                return None;
            }
            let mut piece = vec![0; left.min(32 * 1024) as usize];
            match file.read(&mut piece).await {
                Ok(0) => Some((Err(io::Error::other(CHANGED)), (file, 0))),
                Ok(read) => {
                    piece.truncate(read);
                    Some((Ok(Bytes::from(piece)), (file, left - read as u64)))
                }
                Err(error) => Some((Err(error), (file, 0))),
            }
        })
    }

    fn reply(self) -> RouteReply<get_kuvo_file::Spec> {
        let (content_type, size) = (self.content_type, self.size);
        let mut reply = RouteReply::stream::<200>(content_type, self.pieces());
        reply
            .headers_mut()
            .insert(CONTENT_LENGTH, HeaderValue::from(size));
        reply
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    /// A file that changes once its length is announced: the announced length of what's there
    /// when it grew, and a broken answer when it shrank.
    #[tokio::test]
    async fn bytes_keep_the_announced_length_when_a_file_changes() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("changing.txt");
        let places = Places {
            home: folder.path().to_owned(),
            box_home: folder.path().join("box"),
            platform: kuvo_os::platform::Platform::Linux,
            worktrees: None,
        };
        let address = |file: &Path| {
            let uri = url::Url::from_file_path(file).unwrap();
            Query::of(&format!(
                "kuvo/file?uri={}&max=3",
                form_urlencoded::byte_serialize(uri.as_str().as_bytes()).collect::<String>()
            ))
        };
        std::fs::write(&file, "old").unwrap();
        let growing = bytes(&places, &address(&file)).ok().unwrap();
        assert_eq!(growing.size, 3);
        std::fs::write(&file, "new longer content").unwrap();
        let sent: Vec<io::Result<Bytes>> = growing.pieces().collect().await;
        let sent: Vec<u8> = sent
            .into_iter()
            .flat_map(|piece| piece.unwrap().to_vec())
            .collect();
        assert_eq!(sent, b"new");

        std::fs::write(&file, "old").unwrap();
        let shrinking = bytes(&places, &address(&file)).ok().unwrap();
        std::fs::File::create(&file).unwrap();
        let sent: Vec<io::Result<Bytes>> = shrinking.pieces().collect().await;
        assert_eq!(
            sent.last().unwrap().as_ref().unwrap_err().to_string(),
            CHANGED
        );
    }

    #[test]
    fn max_reads_as_javascript_numbers_do() {
        for (given, read) in [
            ("12.9", 12.0),
            ("", 0.0),
            (" 7 ", 7.0),
            ("1e3", 1000.0),
            ("0x10", 16.0),
            ("-3", -3.0),
        ] {
            assert_eq!(js_number(given).floor(), read, "{given}");
        }
        for given in ["abc", "inf", "nan", "-0x10", "1_000"] {
            assert!(js_number(given).is_nan(), "{given}");
        }
        assert!(js_number("Infinity").is_infinite());
    }

    #[cfg(windows)]
    #[test]
    fn a_network_paths_name_is_its_share_where_nothing_follows() {
        assert_eq!(name_of(Path::new(r"\\host\x")), "x");
        assert_eq!(name_of(Path::new(r"\\host\x\a.txt")), "a.txt");
        assert_eq!(name_of(Path::new(r"C:\")), "");
    }

    #[test]
    fn text_is_utf8_without_nul_and_without_its_mark() {
        assert!(
            matches!(text_of(b"\xEF\xBB\xBFhi".to_vec()), Text::Utf8 { content, .. } if content == "hi")
        );
        assert!(matches!(text_of(b"a\0b".to_vec()), Text::Not { .. }));
        assert!(matches!(text_of(vec![0xff, 0xfe, b'a']), Text::Not { .. }));
    }
}
