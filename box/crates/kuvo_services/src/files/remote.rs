//! Optional conditional picture reads on the existing file routes. The token is
//! about the bytes, not the path, timestamp, mode, or a previous open handle.
use super::*;
use http::header::CONTENT_TYPE;
use kuvo_pictures::{SAME, SIDE, Source};
use sha2::{Digest, Sha256};
use std::io::Seek;
use tokio::sync::Semaphore;

static DECODERS: Semaphore = Semaphore::const_new(2);

/// A platform with a native tile checks its already rendered bytes. Otherwise
/// the route checks the original before decoding it for the requested tile.
pub(super) async fn preview(
    picture: picture::Picture,
    tile: Option<(u32, u32)>,
    known: Option<String>,
) -> Result<RouteReply<get_kuvo_file_preview::Spec>, Refusal> {
    let permit = if tile.is_some() {
        Some(DECODERS.acquire().await.unwrap())
    } else {
        None
    };
    blocking(move || {
        let _permit = permit;
        if known.is_some_and(|known| hex::encode(Sha256::digest(&picture.bytes)) == known) {
            let mut answer = RouteReply::bytes::<200>(picture.mime, Bytes::new());
            unchanged(answer.headers_mut(), picture.mime);
            return Ok(answer);
        }
        if let Some((w, h)) = tile
            && let Some((bytes, source)) = kuvo_pictures::tile(&picture.bytes, w, h)
        {
            let mut answer = RouteReply::bytes::<200>("image/png", bytes);
            reduced(answer.headers_mut(), "image/png", source);
            return Ok(answer);
        }
        Ok(RouteReply::bytes::<200>(picture.mime, picture.bytes))
    })
    .await
}

pub(super) async fn file(
    places: Places,
    query: Query,
) -> Result<RouteReply<get_kuvo_file::Spec>, Refusal> {
    let chat = query.get("picture") == Some("chat") && query.get("withMode") != Some("1");
    let permit = if chat {
        Some(DECODERS.acquire().await.unwrap())
    } else {
        None
    };
    blocking(move || {
        let _permit = permit;
        let mut opened = bytes(&places, &query)?;
        if let Some(known) = query.get("known") {
            // Stream the hash without allocating or decoding an image on a hit.
            let mut hash = Sha256::new();
            let read = io::copy(&mut (&mut opened.file).take(opened.size + 1), &mut hash)
                .map_err(|_| refused())?;
            if read != opened.size {
                return Err(refused());
            }
            if hex::encode(hash.finalize()) == known {
                let mut answer = RouteReply::bytes::<200>(opened.content_type, Bytes::new());
                unchanged(answer.headers_mut(), opened.content_type);
                return Ok(answer);
            }
            opened.file.rewind().map_err(|_| refused())?;
        }
        if !chat {
            return Ok(opened.reply());
        }
        let mut original = Vec::with_capacity(opened.size as usize);
        opened
            .file
            .take(opened.size + 1)
            .read_to_end(&mut original)
            .map_err(|_| refused())?;
        if original.len() as u64 != opened.size {
            return Err(refused());
        }
        let Some((small, mime, width, height)) = kuvo_pictures::thumbnail(&original, SIDE) else {
            return Ok(RouteReply::bytes::<200>(opened.content_type, original));
        };
        let source = Source::of(&original, width, height);
        let mut answer = RouteReply::bytes::<200>(mime, small);
        reduced(answer.headers_mut(), mime, source);
        Ok(answer)
    })
    .await
}

fn unchanged(headers: &mut http::HeaderMap, mime: &'static str) {
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&format!("{mime}{SAME}")).unwrap(),
    );
}

fn reduced(headers: &mut http::HeaderMap, mime: &'static str, source: Source) {
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&source.content_type(mime)).unwrap(),
    );
}
