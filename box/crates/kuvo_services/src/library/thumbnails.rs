//! Thumbnails for Library items (`library/thumbnails/<id>-<stamp>.png`),
//! matching `box/src/link/library/thumbnails.ts` with one platform seam (`crate::pictures`).

use std::{
    fs,
    path::{Path, PathBuf},
};

use super::store::{Item, LibraryKind};
use crate::artifacts::kinds::basename;
use crate::pictures::{Flights, blocking, digest, run_tool, scratch, version_of};
pub use crate::pictures::ThumbnailPlatform;

pub(crate) const THUMBNAIL_SIDE: u32 = 480;
const AS_IT_IS_LIMIT: u64 = 25 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Thumbnail { pub bytes: Vec<u8>, pub mime: String }

#[derive(Clone)]
pub struct Thumbnails {
    folder: PathBuf,
    platform: ThumbnailPlatform,
    flights: Flights<Option<Vec<u8>>>,
}

impl Thumbnails {
    pub fn new(folder: PathBuf, platform: ThumbnailPlatform) -> Self {
        Self { folder, platform, flights: Flights::new(2) }
    }

    pub fn can(&self, item: &Item) -> bool {
        item.kind == LibraryKind::Image
            || (self.platform == ThumbnailPlatform::MacOs && matches!(item.kind, LibraryKind::Document | LibraryKind::Page))
    }

    pub async fn of(&self, item: &Item, copy: impl FnOnce() -> Option<Vec<u8>>) -> Option<Thumbnail> {
        let meta = match fs::metadata(&item.path) {
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return None,
            Err(_) => {
                return (item.kind == LibraryKind::Image).then(copy).flatten()
                    .map(|bytes| Thumbnail { bytes, mime: item.mime.clone() });
            }
        };
        if self.platform != ThumbnailPlatform::MacOs {
            if item.kind != LibraryKind::Image || meta.len() > AS_IT_IS_LIMIT { return None; }
            return fs::read(&item.path).ok().map(|bytes| Thumbnail { bytes, mime: item.mime.clone() });
        }
        let key = format!("{}-{}", item.id, digest(&version_of(&meta)));
        let file = self.folder.join(format!("{key}.png"));
        let look = || {
            let file = file.clone();
            async move { blocking(move || fs::read(file).ok()).await.flatten().map(Some) }
        };
        self.flights.get(&key, look, || self.make(item, &file)).await
            .map(|bytes| Thumbnail { bytes, mime: "image/png".to_owned() })
    }

    async fn make(&self, item: &Item, file: &Path) -> Option<Vec<u8>> {
        let scratch = scratch(&self.folder).await?;
        let side = THUMBNAIL_SIDE.to_string();
        let made = if item.kind == LibraryKind::Image {
            let out = scratch.path().join("thumbnail.png");
            run_tool("/usr/bin/sips", &["-Z", &side, "-s", "format", "png", &item.path, "--out", &out.to_string_lossy()]).await.map(|_| out)?
        } else {
            let out = scratch.path().join(format!("{}.png", basename(&item.path)));
            run_tool("/usr/bin/qlmanage", &["-t", "-s", &side, "-o", &scratch.path().to_string_lossy(), &item.path]).await.map(|_| out)?
        };
        let (folder, prefix, file) = (self.folder.clone(), format!("{}-", item.id), file.to_owned());
        blocking(move || {
            let bytes = fs::read(&made).ok()?;
            for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
                if entry.file_name().to_string_lossy().starts_with(&prefix) { let _ = fs::remove_file(entry.path()); }
            }
            fs::rename(&made, &file).ok()?;
            Some(bytes)
        }).await.flatten()
    }
}
