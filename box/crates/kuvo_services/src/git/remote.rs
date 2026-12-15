//! A project's remote, as another computer clones it (`projects.remote`): the address its `origin`
//! fetches from, when that's one git clones without asking anything, with nothing secret in it.

use std::path::Path;

/// A repository address git clones without asking anything: https, or ssh (`git@host:path`,
/// `ssh://`). Never a path here, or a command in disguise.
pub fn cloneable(address: &str) -> bool {
    let starts = |part: &str| part.starts_with(|ch: char| ch.is_ascii_alphanumeric());
    let only = |part: &str, more: &str| {
        let fits = |ch: char| ch.is_ascii_alphanumeric() || more.contains(ch);
        starts(part) && part.chars().all(fits)
    };
    if address.starts_with('-') || address.contains(char::is_whitespace) {
        return false;
    }
    let web = address.strip_prefix("https://");
    if let Some(rest) = web.or(address.strip_prefix("ssh://")) {
        let (host, path) = rest.split_once('/').unwrap_or_default();
        return starts(host) && !path.is_empty();
    }
    let Some((user, rest)) = address.split_once('@') else {
        return false;
    };
    let (host, path) = rest.split_once(':').unwrap_or_default();
    only(&user.replace(['_', '.', '-'], "a"), "") && only(host, ".-") && !path.is_empty()
}

/// The remote of the repository at `folder` that another computer clones: its `origin`'s address
/// as `.git/config` gives it, without what's before an `@` in an https one (a user name, or a token
/// kept there), and only where git clones it without asking anything. None for a folder that isn't
/// a repository of its own, one with no origin, or one whose origin is a path.
pub fn of(folder: &Path) -> Option<String> {
    let config = std::fs::read_to_string(folder.join(".git/config")).ok()?;
    let address = origin(&config)?;
    let address = if let Some(rest) = address.strip_prefix("https://") {
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
        format!("https://{host}/{path}")
    } else if let Some(rest) = address.strip_prefix("ssh://") {
        // (The user ssh signs in as stays; a password after it never does.)
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = match host.rsplit_once('@') {
            Some((user, host)) => format!("{}@{host}", user.split(':').next().unwrap_or_default()),
            None => host.to_owned(),
        };
        format!("ssh://{host}/{path}")
    } else {
        address
    };
    cloneable(&address).then_some(address)
}

/// `url` in the `[remote "origin"]` section of a git config file: the first one, unquoted.
fn origin(config: &str) -> Option<String> {
    let mut inside = false;
    for line in config.lines().map(str::trim) {
        if line.starts_with('[') {
            let section = line.trim_start_matches('[').split(']').next().unwrap_or_default();
            let (kind, name) = section.split_once(char::is_whitespace).unwrap_or((section, ""));
            inside = kind.eq_ignore_ascii_case("remote") && name.trim() == "\"origin\"";
            continue;
        }
        if !inside {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        if key.trim().eq_ignore_ascii_case("url") {
            let value = value.trim();
            let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
            return Some(value.to_owned());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{cloneable, of};

    #[test]
    fn only_addresses_git_clones_without_asking() {
        for good in ["https://github.com/a/b", "ssh://host/x.git", "git@github.com:a/b.git"] {
            assert!(cloneable(good), "{good}");
        }
        let bad = ["-u x", "/tmp/repo", "file:///tmp/repo", "https://host", "https:///x", "git@host"];
        for bad in bad.into_iter().chain(["git@-h:x", "a b", "a@b@c:d", "x:y@h:p", "https://-h/x"]) {
            assert!(!cloneable(bad), "{bad}");
        }
    }

    fn origin_of(config: &str) -> Option<String> {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join(".git")).unwrap();
        std::fs::write(folder.path().join(".git/config"), config).unwrap();
        of(folder.path())
    }

    #[test]
    fn a_projects_remote_is_its_origin_with_nothing_secret_and_only_one_git_clones() {
        let config = |url: &str| format!(
            "[core]\n\tbare = false\n[remote \"upstream\"]\n\turl = https://other.example/x.git\n\
             [remote \"origin\"]\n\turl = {url}\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n"
        );
        assert_eq!(origin_of(&config("git@github.com:team/app.git")).as_deref(), Some("git@github.com:team/app.git"));
        assert_eq!(origin_of(&config("ssh://git@host/team/app.git")).as_deref(), Some("ssh://git@host/team/app.git"));
        assert_eq!(
            origin_of(&config("https://ada:ghp_secret@github.com/team/app.git")).as_deref(),
            Some("https://github.com/team/app.git"),
        );
        assert_eq!(origin_of(&config("https://ghp_secret@github.com/team/app.git")).as_deref(), Some("https://github.com/team/app.git"));
        assert_eq!(origin_of(&config("\"https://github.com/team/app.git\"")).as_deref(), Some("https://github.com/team/app.git"));
        for path in ["/srv/repos/app.git", "../app", "file:///srv/app.git"] {
            assert_eq!(origin_of(&config(path)), None, "{path}");
        }
        assert_eq!(origin_of("[remote \"upstream\"]\n\turl = https://other.example/x.git\n"), None);
        let none = tempfile::tempdir().unwrap();
        assert_eq!(of(none.path()), None);
    }

    #[test]
    fn an_ssh_remote_with_a_password_in_it_is_listed_without_the_password() {
        let config = "[remote \"origin\"]\n\turl = ssh://ada:hunter2@host.example/team/app.git\n";
        let listed = origin_of(config);
        assert!(listed.as_deref().is_none_or(|listed| !listed.contains("hunter2")), "{listed:?}");
    }
}
