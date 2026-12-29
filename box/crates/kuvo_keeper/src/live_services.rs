//! A profile, an installed version file or a user agent can't identify a release.
//! The release tools stamp both fields in the finished executable.
use std::{env, sync::Once};

use crate::build_stamp;

fn stamped(commit: Option<&str>, version: Option<&str>) -> bool {
    commit.is_some_and(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        && version.is_some_and(kuvo_store::release_version::valid)
}

fn named(endpoint: &str, list: &str) -> bool {
    !endpoint.is_empty() && list.split(',').any(|s| s.trim() == endpoint)
}

/// Opting in to the account service must never turn on anonymous usage sends
/// or the catalog, even though all three have the same host.
pub fn allows(endpoint: &str) -> bool {
    if !cfg!(any(test, debug_assertions)) && stamped(build_stamp::commit(), build_stamp::version())
    {
        return true;
    }
    static NOTICE: Once = Once::new();
    NOTICE.call_once(|| {
        eprintln!("Development build: disconnected from Kuvo’s live services by default.")
    });
    env::var("KUVO_LIVE_SERVICES").is_ok_and(|list| named(endpoint, &list))
}

/// A signed update record can name a public pack even when the feed was local.
/// Guard both initial requests and the alternative download address.
pub(crate) fn check_download(url: &str) -> std::io::Result<()> {
    use crate::updater::{RELEASES, SECOND_RELEASES};

    let url = reqwest::Url::parse(url).map_err(std::io::Error::other)?;
    let host = url.host_str().unwrap_or_default().trim_end_matches('.');
    for root in [RELEASES, SECOND_RELEASES] {
        let base = reqwest::Url::parse(root).expect("Kuvo release address");
        if Some(host) == base.host_str()
            && (root == SECOND_RELEASES || url.path().to_ascii_lowercase().starts_with(base.path()))
            && !allows(root)
        {
            return Err(std::io::Error::other(
                "Live Kuvo updates are disabled in development.",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_services_need_both_release_stamps() {
        let commit = Some("123456789abc");
        let version = Some("0.8.0-beta.106");
        assert!(stamped(commit, version));
        assert!(stamped(commit, Some("0.8.0")));
        assert!(!stamped(None, version));
        assert!(!stamped(commit, None));
        assert!(!stamped(Some("------------"), version));
        assert!(!stamped(Some("1234"), version));
        assert!(!stamped(commit, Some("0.0.0-dev")));
        assert!(!stamped(build_stamp::commit(), build_stamp::version()));
    }

    #[test]
    fn live_services_include_both_download_addresses() {
        for root in [crate::updater::RELEASES, crate::updater::SECOND_RELEASES] {
            assert!(super::check_download(&format!("{root}/latest/download/boxes.json")).is_err());
        }
        assert!(
            super::check_download("https://UPDATES.kuvo.run.:443/releases/boxes.json").is_err()
        );
        assert!(
            super::check_download("https://github.com:443/serhatandic/kuvo/releases/download/x")
                .is_err()
        );
        assert!(super::check_download("http://127.0.0.1:4321/boxes.json").is_ok());
    }

    #[test]
    fn live_services_are_named_individually() {
        let account = "https://api.kuvo.run";
        let usage = "https://api.kuvo.run/analytics/v1/batch";
        let choices = format!("{account}, https://link.kuvo.run/setup-code");
        assert!(named(account, &choices));
        assert!(named("https://link.kuvo.run/setup-code", &choices));
        assert!(!named(usage, &choices));
        for list in ["", "yes", "*", usage, "https://api.kuvo.run.invalid"] {
            assert!(!named(account, list));
        }
    }
}
