//! The Help menu and What's New (`kuvo/help`): this computer's Kuvo version, where the menu's
//! links open, and the release's highlights from its section of the changelog, shown once after
//! an update and never on a first run (`kuvo/help/seen`).

use std::{
    io,
    path::{Path, PathBuf},
};

use http::StatusCode;
use kuvo_peers::{session::ComputerKind, setup_lists::Reader};
use kuvo_protocol::routes::{get_kuvo_help, post_kuvo_help_seen};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_store::{files, home::Home};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// The newest section of the changelog this program was built with (build.rs).
const NOTES: &str = include_str!(concat!(env!("OUT_DIR"), "/release-notes.md"));
const DOCS: &str = "https://www.kuvo.run/code/docs/";
const REPOSITORY: &str = "https://github.com/serhatandic/kuvo";
/// As many highlights as the sheet has room for.
const MOST_HIGHLIGHTS: usize = 4;
/// The version What's New was last shown for, in the box's own settings.
const SEEN: &str = "whats-new.json";

/// One highlight, in the words the release gave it.
#[derive(Debug, PartialEq, Serialize)]
struct Highlight {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
}

/// A section's highlights: its `### Highlights` list (`- **Title**: one line. <!-- icon: name -->`),
/// or, for a release that has none yet, its first lines as they are.
fn highlights(section: &str) -> Vec<Highlight> {
    let items = |lines: &mut dyn Iterator<Item = &str>| -> Vec<Highlight> {
        lines.filter_map(|line| line.strip_prefix("- ")).filter_map(highlight).take(MOST_HIGHLIGHTS).collect()
    };
    let mut chosen = section.lines().skip_while(|line| line.trim() != "### Highlights").skip(1).take_while(|line| !line.starts_with('#'));
    let chosen = items(&mut chosen);
    if !chosen.is_empty() {
        return chosen;
    }
    items(&mut section.lines().skip(1))
}

fn highlight(item: &str) -> Option<Highlight> {
    let (words, notes) = item.split_once("<!--").map_or((item, ""), |(words, notes)| (words, notes));
    let icon = notes
        .trim_end()
        .trim_end_matches("-->")
        .split(';')
        .find_map(|note| note.trim().strip_prefix("icon:"))
        .map(|icon| icon.trim().to_owned())
        .filter(|icon| !icon.is_empty());
    let words = words.trim();
    let (title, body) = match words.strip_prefix("**").and_then(|rest| rest.split_once("**")) {
        Some((title, body)) if body.starts_with(':') => (Some(plain(title)), plain(&body[1..])),
        _ => (None, plain(words)),
    };
    (!body.is_empty()).then_some(Highlight { title, body, icon })
}

/// Words as people read them: without Markdown's marks.
fn plain(text: &str) -> String {
    text.replace("**", "").replace('`', "").trim().to_owned()
}

/// The section's version, where a release named it ("## 0.8.0"; none for Unreleased).
fn section_version(section: &str) -> Option<&str> {
    let heading = section.lines().next()?.strip_prefix("## ")?.trim();
    heading.starts_with(|first: char| first.is_ascii_digit()).then_some(heading)
}

/// The kinds of computer a feedback form may name: nothing that tells one from another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum System {
    Mac,
    Linux,
    Windows,
}

impl System {
    fn of(kind: ComputerKind, said: Option<&str>) -> Option<Self> {
        let said = said.map(str::to_ascii_lowercase);
        match (kind, said.as_deref()) {
            (ComputerKind::Mac, _) => Some(Self::Mac),
            (_, Some(said)) if said.starts_with("macos") => Some(Self::Mac),
            (_, Some(said)) if said.starts_with("windows") => Some(Self::Windows),
            (_, Some(_)) => Some(Self::Linux),
            (_, None) => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Mac => "Mac",
            Self::Linux => "Linux",
            Self::Windows => "Windows",
        }
    }
}

/// A new issue on the public repository, its environment filled in: the version and the kinds
/// of computer in the setup, in that order ("Kuvo 0.8.0 · Mac, Linux").
fn feedback(version: &str, systems: &[System]) -> String {
    let mut kinds: Vec<System> = systems.to_vec();
    kinds.sort();
    kinds.dedup();
    let kinds: Vec<&str> = kinds.into_iter().map(System::name).collect();
    let mut environment = format!("Kuvo {version}");
    if !kinds.is_empty() {
        environment.push_str(" · ");
        environment.push_str(&kinds.join(", "));
    }
    format!("{REPOSITORY}/issues/new?template=feedback.yml&environment={}", utf8_percent_encode(&environment, NON_ALPHANUMERIC))
}

#[derive(Serialize, Deserialize)]
struct Seen {
    seen: String,
}

/// Whether What's New is due for `version`: once after an update. A computer with no record
/// yet (a first run) takes this version as seen; a build that isn't a release never shows it.
fn due(file: &Path, version: Option<&str>) -> io::Result<bool> {
    let Some(version) = version else { return Ok(false) };
    match files::read(file)? {
        Some(bytes) => Ok(serde_json::from_slice::<Seen>(&bytes).map_err(io::Error::other)?.seen != version),
        None => {
            mark_seen(file, version)?;
            Ok(false)
        }
    }
}

fn mark_seen(file: &Path, version: &str) -> io::Result<()> {
    files::write_atomic(file, &serde_json::to_vec(&Seen { seen: version.to_owned() })?)
}

#[derive(Clone)]
struct Help {
    home: Home,
    peers: Reader,
}

impl Help {
    fn seen_file(&self) -> PathBuf {
        self.home.settings().join(SEEN)
    }

    /// This computer's released version (none for a build that isn't one).
    fn version(&self) -> Option<String> {
        let view = self.peers.view();
        view.running_version()
            .map(str::to_owned)
            .or_else(|| kuvo_keeper::update_status::version(&self.home).ok().flatten())
    }

    fn answer(&self) -> serde_json::Value {
        let version = self.version();
        let show = due(&self.seen_file(), version.as_deref()).unwrap_or_else(|error| {
            eprintln!("What's New can't tell whether it was shown: {error}");
            false
        });
        let view = self.peers.view();
        let said = view.systems();
        // (A Windows computer doesn't say its system: this one knows its own.)
        let here_unsaid = said.first().is_some_and(|(_, said)| said.is_none());
        let mut systems: Vec<System> = said.into_iter().filter_map(|(kind, said)| System::of(kind, said)).collect();
        if cfg!(windows) && here_unsaid {
            systems.push(System::Windows);
        }
        let shown = version.clone().unwrap_or_else(|| "dev".to_owned());
        json!({
            "version": shown,
            "links": {
                "changelog": format!("{REPOSITORY}/blob/main/CHANGELOG.md"),
                "docs": DOCS,
                "feedback": feedback(&shown, &systems),
            },
            "news": {
                "version": section_version(NOTES).map_or(shown.clone(), str::to_owned),
                "highlights": highlights(NOTES),
                "show": show,
            },
        })
    }
}

fn internal(error: impl std::fmt::Display) -> Refusal {
    Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
}

pub fn register(home: &Path, peers: Reader, routes: &mut Registry) -> io::Result<()> {
    let help = Help { home: Home::new(home.to_owned())?, peers };
    let reading = help.clone();
    routes.register::<get_kuvo_help::Spec, _, _>(Access::Any, move |_| {
        let answer = serde_json::from_value(reading.answer()).map(RouteReply::json::<200>).map_err(internal);
        std::future::ready(answer)
    });
    routes.register::<post_kuvo_help_seen::Spec, _, _>(Access::Any, move |call| {
        let help = help.clone();
        async move {
            #[derive(Deserialize)]
            struct Given {
                version: String,
            }
            let given: Given = serde_json::from_slice(&call.request.body)
                .map_err(|_| Refusal::new(StatusCode::BAD_REQUEST, "Say which version What's New was shown for."))?;
            if help.version().is_some_and(|version| version == given.version) {
                mark_seen(&help.seen_file(), &given.version).map_err(internal)?;
            }
            serde_json::from_value(help.answer()).map(RouteReply::json::<200>).map_err(internal)
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_s_highlights_come_with_their_titles_and_icons() {
        let section = "## 0.8.0\n\n### Highlights\n\n- **All your computers**: one window for them. <!-- icon: computer -->\n- **Quiet**: `less` work.\n\n### All Changes\n\n- Something else.\n";
        assert_eq!(
            highlights(section),
            vec![
                Highlight { title: Some("All your computers".into()), body: "one window for them.".into(), icon: Some("computer".into()) },
                Highlight { title: Some("Quiet".into()), body: "less work.".into(), icon: None },
            ]
        );
        assert_eq!(section_version(section), Some("0.8.0"));
    }

    #[test]
    fn a_section_without_highlights_shows_its_first_lines_as_they_are() {
        let section = "## Unreleased\n\n- **Bold** words stay words.\n- Two.\n\n- Three.\n- Four.\n- Five.\n";
        let shown = highlights(section);
        assert_eq!(shown.len(), MOST_HIGHLIGHTS);
        assert_eq!(shown[0], Highlight { title: None, body: "Bold words stay words.".into(), icon: None });
        assert_eq!(shown[3].body, "Four.");
        assert_eq!(section_version(section), None);
    }

    #[test]
    fn the_built_notes_are_the_changelog_s_newest_section() {
        assert!(NOTES.starts_with("## "), "{NOTES:.80}");
        assert!(!highlights(NOTES).is_empty());
    }

    #[test]
    fn feedback_names_the_version_and_the_kinds_of_computer_once_each() {
        let systems = [System::Linux, System::Mac, System::Windows, System::Linux];
        assert_eq!(
            feedback("0.8.0", &systems),
            "https://github.com/serhatandic/kuvo/issues/new?template=feedback.yml&environment=Kuvo%200%2E8%2E0%20%C2%B7%20Mac%2C%20Linux%2C%20Windows"
        );
        assert_eq!(System::of(ComputerKind::Machine, Some("Ubuntu 24.04 LTS")), Some(System::Linux));
        assert_eq!(System::of(ComputerKind::Machine, Some("macOS 26.1")), Some(System::Mac));
        assert_eq!(System::of(ComputerKind::Machine, None), None);
    }

    #[test]
    fn what_s_new_shows_once_after_an_update_and_never_on_a_first_run() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(SEEN);
        assert!(!due(&file, Some("0.8.0")).unwrap(), "a first run");
        assert!(!due(&file, Some("0.8.0")).unwrap(), "the same version again");
        assert!(due(&file, Some("0.8.1")).unwrap(), "after an update");
        assert!(due(&file, Some("0.8.1")).unwrap(), "until it's shown");
        mark_seen(&file, "0.8.1").unwrap();
        assert!(!due(&file, Some("0.8.1")).unwrap(), "shown once");
        assert!(!due(&folder.path().join("other.json"), None).unwrap(), "a build that isn't a release");
        assert!(!folder.path().join("other.json").exists());
    }
}
