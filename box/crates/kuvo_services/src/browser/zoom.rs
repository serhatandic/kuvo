//! The zoom someone chose for a site in this computer's browser: one small file a site, kept until
//! they let pages fit by themselves again, forget the site or clear the history.
use kuvo_store::files;
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
};

/// How many sites' zoom is kept. The one chosen longest ago goes first.
const SITES: usize = 300;
/// The stops zooming in and out goes by, as browsers have them.
pub(super) const STOPS: [u32; 17] = [25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500];

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Kept {
    format_version: u32,
    percent: u32,
}

/// The site an address belongs to, as its zoom is kept: its host, whatever the port. Every local
/// file is one site. A blank page has none.
pub(super) fn site(address: &str) -> Option<String> {
    let url = url::Url::parse(address).ok()?;
    match url.scheme() {
        "file" => Some("_file".into()),
        "http" | "https" => url.host_str().and_then(named),
        _ => None,
    }
}
/// A host as its zoom's file names it. (An IPv6 address's colons can't be in a Windows file name.)
fn named(host: &str) -> Option<String> {
    let host = host.strip_prefix("www.").unwrap_or(host).replace(':', "_");
    let safe = host.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_[]".contains(&b));
    (!host.is_empty() && host.len() <= 240 && safe && !host.contains("..")).then_some(host)
}
fn folder(browser: &Path) -> PathBuf {
    browser.join("zoom")
}
fn file(browser: &Path, site: &str) -> PathBuf {
    folder(browser).join(format!("site-{site}.json"))
}

/// What was chosen for the site, if anything (nothing for a file a newer version wrote).
pub(super) fn read(browser: &Path, site: &str) -> Option<u32> {
    let bytes = files::read(&file(browser, site)).ok()??;
    let kept: Kept = serde_json::from_slice(&bytes).ok()?;
    (kept.format_version == 1 && (STOPS[0]..=STOPS[STOPS.len() - 1]).contains(&kept.percent)).then_some(kept.percent)
}
/// Keeps what was chosen for the site, or nothing more of it.
pub(super) fn keep(browser: &Path, site: &str, percent: Option<u32>) -> io::Result<()> {
    let Some(percent) = percent else {
        return files::remove_file_synced(&file(browser, site));
    };
    let bytes = serde_json::to_vec(&Kept { format_version: 1, percent }).map_err(io::Error::other)?;
    files::write_secret(&file(browser, site), &bytes)?;
    let folder = folder(browser);
    let mut kept: Vec<_> = files::list_of(&folder)
        .into_iter()
        .filter(|name| name.to_string_lossy().starts_with("site-"))
        .map(|name| folder.join(name))
        .collect();
    if kept.len() > SITES {
        kept.sort_by_key(|file| std::fs::metadata(file).and_then(|m| m.modified()).ok());
        for old in &kept[..kept.len() - SITES] {
            files::remove_file_synced(old)?;
        }
    }
    Ok(())
}
/// Forgets the site as the history names it (its host, with a port where it has one).
pub(super) fn forget(browser: &Path, host: &str) -> io::Result<()> {
    let host = url::Url::parse(&format!("http://{host}")).ok().and_then(|url| url.host_str().and_then(named));
    host.map_or(Ok(()), |site| keep(browser, &site, None))
}
pub(super) fn clear(browser: &Path) -> io::Result<()> {
    files::remove_tree_synced(&folder(browser))
}

/// The stop after or before `percent`.
pub(super) fn step(percent: u32, larger: bool) -> u32 {
    let next = if larger {
        STOPS.iter().find(|stop| **stop > percent)
    } else {
        STOPS.iter().rev().find(|stop| **stop < percent)
    };
    next.copied().unwrap_or(percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zoom_is_kept_for_its_site_alone_until_its_taken_back() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path();
        assert_eq!(site("https://www.example.com:8443/a?b"), Some("example.com".into()));
        assert_eq!(site("http://[::1]:80/"), Some("[__1]".into()));
        assert_eq!(site("file:///tmp/page.html"), Some("_file".into()));
        assert_eq!(site("about:blank"), None);

        assert_eq!(read(folder, "example.com"), None);
        keep(folder, "example.com", Some(80)).unwrap();
        keep(folder, "other.example.com", Some(125)).unwrap();
        assert_eq!((read(folder, "example.com"), read(folder, "other.example.com")), (Some(80), Some(125)));
        keep(folder, "example.com", None).unwrap();
        assert_eq!((read(folder, "example.com"), read(folder, "other.example.com")), (None, Some(125)));
        forget(folder, "other.example.com:3000").unwrap();
        assert_eq!(read(folder, "other.example.com"), None);

        // A newer version's file isn't guessed at.
        std::fs::write(file(folder, "example.com"), br#"{"formatVersion":2,"percent":80}"#).unwrap();
        assert_eq!(read(folder, "example.com"), None);
        clear(folder).unwrap();
        assert!(!folder.join("zoom").exists());
    }

    #[test]
    fn only_so_many_sites_are_kept_the_oldest_going_first() {
        let home = tempfile::tempdir().unwrap();
        for at in 0..SITES {
            keep(home.path(), &format!("s{at}.test"), Some(90)).unwrap();
        }
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(file(home.path(), "s7.test")).unwrap().set_modified(long_ago).unwrap();
        keep(home.path(), "one-more.test", Some(110)).unwrap();
        assert_eq!(read(home.path(), "s7.test"), None);
        assert_eq!((read(home.path(), "s8.test"), read(home.path(), "one-more.test")), (Some(90), Some(110)));
        assert_eq!(files::list_of(&folder(home.path())).len(), SITES);
    }

    #[test]
    fn zooming_goes_by_the_stops_from_wherever_a_page_was_fitted() {
        assert_eq!((step(100, true), step(100, false)), (110, 90));
        assert_eq!((step(64, true), step(64, false)), (67, 50));
        assert_eq!((step(500, true), step(25, false)), (500, 25));
    }
}
