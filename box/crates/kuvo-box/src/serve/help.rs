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
/// As many titled highlights as the sheet has room for (it scrolls past the first few).
const MOST_HIGHLIGHTS: usize = 8;
/// As many of a section's first lines, where it lists no highlights: they're long.
const MOST_LINES: usize = 4;
/// The version What's New was last shown for, in the box's own settings.
const SEEN: &str = "whats-new.json";

/// One highlight, in the words the release gave it.
#[derive(Debug, PartialEq, Serialize)]
struct Highlight {
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    body: String,
    /// The heading it's listed under (`#### Computers`), where the release groups them.
    #[serde(skip_serializing_if = "Option::is_none")]
    group: Option<String>,
}

/// A section's highlights: its `### Highlights` list (`- **Title**: one line.`; a note in `<!-- -->`
/// after it is left out: What's New draws no icons, #5384),
/// each under the `#### Group` it's listed in; or, for a release that has none yet, its first lines
/// as they are.
fn highlights(section: &str) -> Vec<Highlight> {
    let listed = section
        .lines()
        .skip_while(|line| line.trim() != "### Highlights")
        .skip(1)
        .take_while(|line| !line.starts_with("# ") && !line.starts_with("## ") && !line.starts_with("### "));
    let mut group = None;
    let mut chosen = Vec::new();
    for line in listed {
        if let Some(heading) = line.strip_prefix("#### ") {
            // (An empty heading names no group: what follows stays under the one before.)
            let heading = plain(heading);
            if !heading.is_empty() {
                group = Some(heading);
            }
        } else if let Some(item) = line.strip_prefix("- ").and_then(highlight) {
            chosen.push(Highlight { group: group.clone(), ..item });
        }
    }
    if chosen.is_empty() {
        return section.lines().skip(1).filter_map(|line| line.strip_prefix("- ")).filter_map(highlight).take(MOST_LINES).collect();
    }
    chosen.truncate(MOST_HIGHLIGHTS);
    chosen
}

fn highlight(item: &str) -> Option<Highlight> {
    let words = item.split_once("<!--").map_or(item, |(words, _)| words).trim();
    let (title, body) = match words.strip_prefix("**").and_then(|rest| rest.split_once("**")) {
        Some((title, body)) if body.starts_with(':') => (Some(plain(title)), plain(&body[1..])),
        _ => (None, plain(words)),
    };
    (!body.is_empty()).then_some(Highlight { title, body, group: None })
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

/// The release What's New was last shown (or taken as seen) for, and a print of its highlights.
#[derive(Serialize, Deserialize)]
struct Seen {
    seen: String,
    /// What its highlights said ([`notes_print`]): a release that says the same again isn't shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notes: Option<String>,
}

/// What a release's highlights say, in one string to compare: the same words, the same print.
fn notes_print(highlights: &[Highlight]) -> String {
    use sha2::Digest as _;
    let words: Vec<(&Option<String>, &str)> = highlights.iter().map(|each| (&each.title, each.body.as_str())).collect();
    sha2::Sha256::digest(serde_json::to_vec(&words).unwrap_or_default()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// How this computer's Kuvo came to the version it runs, for a home with no What's New record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Arrival {
    /// A fresh install: its first run is still to come, or under way now.
    FirstRun,
    /// From an earlier version: moved from Kuvo Code 0.7, or a release before What's New.
    Updated,
}

/// A home moved from 0.7 has the move's record, done, and its first run marked had by the move;
/// one an earlier release ran had its first run before this box started. A fresh install has
/// neither (its first run comes, or came, while this box runs).
fn arrival(home: &Home, started_ms: u64) -> io::Result<Arrival> {
    if kuvo_move::rehome_status(home)["state"] == "done" {
        return Ok(Arrival::Updated);
    }
    let Some(bytes) = files::read(&home.run().join("welcomed.json"))? else { return Ok(Arrival::FirstRun) };
    let welcomed: serde_json::Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let earlier = welcomed["moved"] == true || welcomed["at"].as_u64().is_none_or(|at| at < started_ms);
    Ok(if earlier { Arrival::Updated } else { Arrival::FirstRun })
}

/// Whether What's New is due for `version`, whose highlights print as `notes`: once after an
/// update, unless they say what the release last shown said (it's then taken as seen). A fresh
/// install with no record yet takes this version as seen; a build that isn't a release never
/// shows it.
fn due(file: &Path, version: Option<&str>, notes: &str, arrival: impl FnOnce() -> io::Result<Arrival>) -> io::Result<bool> {
    let Some(version) = version else { return Ok(false) };
    match files::read(file)? {
        Some(bytes) => {
            let seen = serde_json::from_slice::<Seen>(&bytes).map_err(io::Error::other)?;
            if seen.seen == version {
                Ok(false)
            } else if seen.notes.as_deref() == Some(notes) {
                mark_seen(file, version, notes)?;
                Ok(false)
            } else {
                Ok(true)
            }
        }
        None => match arrival()? {
            Arrival::Updated => Ok(true),
            Arrival::FirstRun => {
                mark_seen(file, version, notes)?;
                Ok(false)
            }
        },
    }
}

/// Whether What's New is due now for `version`, the release `home` runs: never while this
/// computer waits to switch to a newer release with the others (the app may be that release
/// already; once the switch is made, What's New shows it, with its own notes); else as [`due`]
/// says; and not where the setup says it was shown on another of its computers
/// (`seen_in_setup`), which is kept here too, for a computer that later leaves the setup.
fn due_now(
    home: &Home,
    version: Option<&str>,
    notes: &str,
    seen_in_setup: impl FnOnce(&str) -> bool,
    arrival: impl FnOnce() -> io::Result<Arrival>,
) -> io::Result<bool> {
    if let Some(version) = version
        && kuvo_keeper::update_status::switch_waiting(home, version)?.is_some()
    {
        return Ok(false);
    }
    let file = home.settings().join(SEEN);
    if !due(&file, version, notes, arrival)? {
        return Ok(false);
    }
    match version {
        Some(version) if seen_in_setup(version) => {
            mark_seen(&file, version, notes)?;
            Ok(false)
        }
        _ => Ok(true),
    }
}

fn mark_seen(file: &Path, version: &str, notes: &str) -> io::Result<()> {
    files::write_atomic(file, &serde_json::to_vec(&Seen { seen: version.to_owned(), notes: Some(notes.to_owned()) })?)
}

#[derive(Clone)]
struct Help {
    home: Home,
    peers: Reader,
    setup: kuvo_setup::SetupHandle,
    /// When this box started, ms since 1970: a first run had before it was an earlier version's.
    started_ms: u64,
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
        let notes = notes_print(&highlights(NOTES));
        let in_setup = |version: &str| self.setup.whats_new_seen(version);
        let show = due_now(&self.home, version.as_deref(), &notes, in_setup, || arrival(&self.home, self.started_ms)).unwrap_or_else(|error| {
            eprintln!("What's New can't tell whether it was shown: {error}");
            false
        });
        let view = self.peers.view();
        let systems: Vec<System> = view.systems().into_iter().filter_map(|(kind, said)| System::of(kind, said)).collect();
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

pub fn register(home: &Path, peers: Reader, setup: kuvo_setup::SetupHandle, routes: &mut Registry) -> io::Result<()> {
    let started_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64);
    let help = Help { home: Home::new(home.to_owned())?, peers, setup, started_ms };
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
                mark_seen(&help.seen_file(), &given.version, &notes_print(&highlights(NOTES))).map_err(internal)?;
                help.setup.mark_whats_new_seen(&given.version).await;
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
    fn a_release_s_highlights_come_with_their_titles_and_no_icons() {
        let section = "## 0.8.0\n\n### Highlights\n\n- **All your computers**: one window for them. <!-- icon: computer -->\n- **Quiet**: `less` work.\n\n### All Changes\n\n- Something else.\n";
        assert_eq!(
            highlights(section),
            vec![
                Highlight { title: Some("All your computers".into()), body: "one window for them.".into(), group: None },
                Highlight { title: Some("Quiet".into()), body: "less work.".into(), group: None },
            ]
        );
        assert_eq!(section_version(section), Some("0.8.0"));
    }

    #[test]
    fn a_section_without_highlights_shows_its_first_lines_as_they_are() {
        let section = "## Unreleased\n\n- **Bold** words stay words.\n- Two.\n\n- Three.\n- Four.\n- Five.\n";
        let shown = highlights(section);
        assert_eq!(shown.len(), MOST_LINES);
        assert_eq!(shown[0], Highlight { title: None, body: "Bold words stay words.".into(), group: None });
        assert_eq!(shown[3].body, "Four.");
        assert_eq!(section_version(section), None);
    }

    #[test]
    fn the_built_notes_are_the_changelog_s_newest_section() {
        assert!(NOTES.starts_with("## "), "{NOTES:.80}");
        assert!(!highlights(NOTES).is_empty());
    }

    #[test]
    fn highlights_keep_the_group_they_are_listed_under() {
        let section = "## 0.8.0\n\n### Highlights\n\n#### Computers\n\n- **One window**: all of them. <!-- icon: computer -->\n- **Updates**: together.\n\n#### Work Queue\n\n- **Sub-items**: and links.\n\n### All Changes\n\n- Something else.\n";
        let shown = highlights(section);
        let groups: Vec<(Option<&str>, Option<&str>)> = shown.iter().map(|each| (each.group.as_deref(), each.title.as_deref())).collect();
        assert_eq!(groups, vec![(Some("Computers"), Some("One window")), (Some("Computers"), Some("Updates")), (Some("Work Queue"), Some("Sub-items"))]);
    }

    /// What's New after an update: short titled entries in groups, never the changelog's first raw
    /// lines (#5150).
    #[test]
    fn the_built_notes_have_titled_grouped_highlights_of_one_sentence() {
        let shown = highlights(NOTES);
        assert!(shown.len() >= 4, "{shown:?}");
        for each in &shown {
            assert!(each.title.is_some() && each.group.is_some(), "{each:?}");
            let sentences = each.body.trim_end_matches('.').matches(". ").count();
            assert!(sentences == 0 && each.body.len() <= 140, "one short sentence: {each:?}");
        }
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
        assert_eq!(System::of(ComputerKind::Machine, Some("Windows")), Some(System::Windows));
        assert_eq!(System::of(ComputerKind::Machine, None), None);
    }

    #[test]
    fn what_s_new_shows_once_after_an_update_and_never_on_a_first_run() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(SEEN);
        let fresh = || Ok(Arrival::FirstRun);
        assert!(!due(&file, Some("0.8.0"), NOTES_A, fresh).unwrap(), "a first run");
        assert!(!due(&file, Some("0.8.0"), NOTES_A, fresh).unwrap(), "the same version again");
        assert!(due(&file, Some("0.8.1"), NOTES_B, fresh).unwrap(), "after an update");
        assert!(due(&file, Some("0.8.1"), NOTES_B, fresh).unwrap(), "until it's shown");
        mark_seen(&file, "0.8.1", NOTES_B).unwrap();
        assert!(!due(&file, Some("0.8.1"), NOTES_B, fresh).unwrap(), "shown once");
        assert!(!due(&folder.path().join("other.json"), None, NOTES_A, fresh).unwrap(), "a build that isn't a release");
        assert!(!folder.path().join("other.json").exists());
    }

    const NOTES_A: &str = "notes-a";
    const NOTES_B: &str = "notes-b";

    /// A release whose highlights say what those last shown said isn't shown again (#5384): it's
    /// taken as seen, and the next with new words shows.
    #[test]
    fn what_s_new_skips_a_release_whose_highlights_are_the_last_shown() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(SEEN);
        let updated = || Ok(Arrival::Updated);
        let section = |words: &str| format!("## Unreleased\n\n### Highlights\n\n- **One window**: {words}\n");
        let (same, new) = (notes_print(&highlights(&section("all of them."))), notes_print(&highlights(&section("every one of them."))));
        assert_ne!(same, new);
        mark_seen(&file, "0.8.0-beta.55", &same).unwrap();
        assert!(!due(&file, Some("0.8.0-beta.56"), &same, updated).unwrap(), "the same highlights");
        assert!(!due(&file, Some("0.8.0-beta.56"), &same, updated).unwrap(), "taken as seen");
        assert!(due(&file, Some("0.8.0-beta.57"), &new, updated).unwrap(), "new highlights show");
        // A record from before prints: shown as before.
        std::fs::write(&file, r#"{"seen":"0.8.0-beta.54"}"#).unwrap();
        assert!(due(&file, Some("0.8.0-beta.55"), &same, updated).unwrap());
    }

    /// The app came as beta.56 while this computer's Kuvo still ran beta.55, its switch prepared
    /// and waiting: What's New showed beta.55's notes in a beta.56 app (#5384). It waits for the
    /// switch, then shows the release switched to.
    #[test]
    fn what_s_new_waits_while_a_switch_to_a_newer_release_waits() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(folder.path().join("run")).unwrap();
        std::fs::create_dir_all(folder.path().join("box")).unwrap();
        let home = Home::new(folder.path().to_owned()).unwrap();
        let updated = || Ok(Arrival::Updated);
        mark_seen(&home.settings().join(SEEN), "0.8.0-beta.54", NOTES_A).unwrap();
        let ready = |version: &str| {
            std::fs::write(home.run().join("fleet-ready.json"), json!({ "version": version, "sha256": "abcdef0123456789" }).to_string()).unwrap();
        };

        ready("0.8.0-beta.56");
        assert!(!due_now(&home, Some("0.8.0-beta.55"), NOTES_B, |_| false, updated).unwrap(), "beta.56 waits to switch");
        // Switched, and shown on another of the setup's computers: not again here, and kept.
        assert!(!due_now(&home, Some("0.8.0-beta.56"), NOTES_B, |version| version == "0.8.0-beta.56", updated).unwrap(), "seen elsewhere in the setup");
        assert!(!due_now(&home, Some("0.8.0-beta.56"), NOTES_B, |_| false, updated).unwrap(), "kept as seen here");
        mark_seen(&home.settings().join(SEEN), "0.8.0-beta.54", NOTES_A).unwrap();
        // Switched: beta.56 runs, its ready mark stays behind, and What's New shows beta.56.
        assert!(due_now(&home, Some("0.8.0-beta.56"), NOTES_B, |_| false, updated).unwrap(), "after the switch");
        // An older ready mark doesn't hold it either.
        ready("0.8.0-beta.54");
        assert!(due_now(&home, Some("0.8.0-beta.55"), NOTES_B, |_| false, updated).unwrap(), "nothing newer waits");
        // Nor one whose trial failed here: this computer went back to beta.55 and stays on it.
        ready("0.8.0-beta.56");
        std::fs::write(home.run().join("update-cannot"), "1 0.8.0-beta.56 abcdef012345").unwrap();
        assert!(due_now(&home, Some("0.8.0-beta.55"), NOTES_B, |_| false, updated).unwrap(), "a release whose trial failed doesn't wait");
    }

    #[test]
    fn a_home_from_an_earlier_version_sees_what_s_new_on_its_first_launch() {
        let file = |home: &Home| home.settings().join(SEEN);
        let home = |name: &str| {
            let folder = tempfile::tempdir().unwrap().keep().join(name);
            std::fs::create_dir_all(folder.join("run")).unwrap();
            std::fs::create_dir_all(folder.join("box")).unwrap();
            Home::new(folder).unwrap()
        };
        let started = 2_000;
        let shows = |home: &Home| due(&file(home), Some("0.8.0"), NOTES_A, || arrival(home, started)).unwrap();

        let fresh = home("fresh");
        assert_eq!(arrival(&fresh, started).unwrap(), Arrival::FirstRun);
        assert!(!shows(&fresh), "a fresh install's first run");
        let welcomed_now = home("welcomed-now");
        std::fs::write(welcomed_now.run().join("welcomed.json"), r#"{"formatVersion":1,"at":3000}"#).unwrap();
        assert!(!shows(&welcomed_now), "a fresh install whose first run ended while this box runs");

        let beta = home("beta");
        std::fs::write(beta.run().join("welcomed.json"), r#"{"formatVersion":1,"at":1000}"#).unwrap();
        assert!(shows(&beta), "an earlier beta's home");
        assert!(shows(&beta), "until it's shown");
        mark_seen(&file(&beta), "0.8.0", NOTES_A).unwrap();
        assert!(!shows(&beta), "shown once");

        let moved = home("moved");
        std::fs::write(moved.run().join("welcomed.json"), r#"{"moved":true,"formatVersion":1}"#).unwrap();
        assert!(shows(&moved), "a home moved from 0.7");
        let moved_record = home("moved-record");
        std::fs::create_dir_all(moved_record.updates().join("rehome")).unwrap();
        std::fs::write(
            moved_record.updates().join("rehome/state.json"),
            r#"{"state":"done","way":"move","formatVersion":1}"#,
        )
        .unwrap();
        assert!(shows(&moved_record), "the move's record, done");
        for home in [fresh, welcomed_now, beta, moved, moved_record] {
            std::fs::remove_dir_all(home.root().parent().unwrap()).unwrap();
        }
    }
}
