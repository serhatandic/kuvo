//! Where Kuvo's releases are, for everything that updates it: the updater, and Sparkle on a Mac whose
//! app the updater can't update.

/// Kuvo's releases on GitHub.
pub const RELEASES: &str = "https://github.com/serhatandic/kuvo/releases";
/// The same releases' second address, with the same files under the same names, asked only where
/// GitHub can't be reached or has no such file. Nothing need be there.
pub const SECOND_RELEASES: &str = "https://updates.kuvo.run/releases";

/// Where a file of the releases at `first` is among those at `second`: none for a file from elsewhere
/// (a private channel's).
pub fn at_second(url: &str, first: &str, second: &str) -> Option<String> {
    let file = url.strip_prefix(first.trim_end_matches('/'))?.strip_prefix('/')?;
    Some(format!("{}/{file}", second.trim_end_matches('/')))
}

#[cfg(test)]
mod tests {
    use super::{RELEASES, SECOND_RELEASES, at_second};

    #[test]
    fn only_a_file_of_the_releases_has_a_second_address() {
        let second = |url: &str| at_second(url, RELEASES, SECOND_RELEASES);
        assert_eq!(
            second("https://github.com/serhatandic/kuvo/releases/latest/download/boxes-current.json").as_deref(),
            Some("https://updates.kuvo.run/releases/latest/download/boxes-current.json")
        );
        for elsewhere in [
            "https://github.com/serhatandic/kuvo/releases",
            "https://github.com/serhatandic/kuvo/releases-of-another/boxes.json",
            "https://github.com/serhatandic/kuvo-code/releases/latest/download/appcast.xml",
            "https://feed.example/boxes.json",
            "https://updates.kuvo.run/releases/download/beta/boxes.json",
        ] {
            assert_eq!(second(elsewhere), None, "{elsewhere}");
        }
    }
}
