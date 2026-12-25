//! What a person is told after each kind of update, over real homes on disk.

use kuvo_protocol::news::{Also, Moved, New};

use super::*;

const VERSIONS: &str = "\
## 0.8.4 - 2027-02-09

### New

- **Files in group chats.** Drop a file into a group chat.

### Also

- Archiving a session no longer scrolls the list.

## 0.8.3 - 2027-02-02

Nothing you’d notice.

## 0.8.2 - 2027-01-25

### New

- **Mute one chat.** Right-click it.

## 0.8.1 - 2027-01-12

### Also

- A wake-up set for midnight comes at midnight.

## 0.8.0

Some things have a new place.

### Moved

- Usage → Insights
- Saved passwords → Settings › Vault: Bring them over there.

Session tabs are gone.

### New

- **Work Queue.** A list of work.
- **Vault.** Sign-ins and keys.

### Also

#### Bots

- Pin up to nine.
";

struct Computer {
    folder: tempfile::TempDir,
    news: News,
}

impl Computer {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        for part in ["run", "box"] {
            std::fs::create_dir_all(folder.path().join(part)).unwrap();
        }
        let news = Self::started(folder.path());
        Self { folder, news }
    }

    /// One that had an earlier version, with the record it left.
    fn with(seen: &str) -> Self {
        let computer = Self::new();
        std::fs::write(computer.file(), seen).unwrap();
        computer
    }

    fn had(version: &str) -> Self {
        Self::with(&format!(r#"{{"seen":"{version}"}}"#))
    }

    /// One moved from 0.7.2, which has no record.
    fn moved() -> Self {
        let computer = Self::new();
        std::fs::write(computer.folder.path().join("run/welcomed.json"), r#"{"moved":true,"formatVersion":1}"#).unwrap();
        computer
    }

    fn started(home: &Path) -> News {
        News { releases: releases(VERSIONS), ..News::new(Home::new(home.to_owned()).unwrap(), 2_000) }
    }

    fn restart(&mut self) {
        self.news = Self::started(self.folder.path());
    }

    fn file(&self) -> PathBuf {
        self.folder.path().join("box").join(SEEN)
    }

    fn record(&self) -> Option<String> {
        std::fs::read_to_string(self.file()).ok()
    }

    /// An app of the same version looks.
    fn look(&self, version: &str) -> Shown {
        self.news.shown(Some(version), Some(version), Ask::Look)
    }

    fn claim(&self, version: &str) -> Shown {
        self.news.shown(Some(version), Some(version), Ask::Claim)
    }

    /// What it's told as it starts on `version`: the page or a note, and the note's words.
    fn told(&self, version: &str) -> Option<(bool, String)> {
        let looked = self.look(version).due;
        assert_eq!(looked, self.claim(version).due, "what's told is what was due");
        assert_eq!(self.look(version).due, None, "told once");
        looked.map(|due| (due.page, due.note))
    }
}

fn note(words: &str) -> Option<(bool, String)> {
    Some((false, words.into()))
}

fn page(version: &str) -> Option<(bool, String)> {
    Some((true, format!("New in Kuvo {version}: some things have a new place")))
}

#[test]
fn each_kind_of_release_speaks_up_as_much_as_it_matters() {
    // Things moved: the page. Coming from 0.7.2, whose home has no record.
    assert_eq!(Computer::moved().told("0.8.0"), page("0.8.0"));
    // Something new: a note.
    assert_eq!(Computer::had("0.8.3").told("0.8.4"), note("New in Kuvo 0.8.4: Files in group chats"));
    // Only fixes, or nothing to notice: nothing.
    assert_eq!(Computer::had("0.8.0").told("0.8.1"), None);
    assert_eq!(Computer::had("0.8.2").told("0.8.3"), None);
    // Several versions: one note for all, and where they start.
    let skipped = Computer::had("0.8.1");
    assert_eq!(skipped.told("0.8.4"), note("New in Kuvo 0.8.4: Files in group chats, Mute one chat"));
    assert_eq!(skipped.look("0.8.4").had.as_deref(), Some("0.8.1"), "still marked after it was told");
    // Someone new: nothing, then or later on that version.
    let new = Computer::new();
    assert_eq!(new.told("0.8.0"), None);
    assert_eq!(new.record().as_deref(), Some(r#"{"seen":"0.8.0"}"#));
    std::fs::write(new.folder.path().join("run/welcomed.json"), r#"{"formatVersion":1,"at":3000}"#).unwrap();
    assert_eq!(new.told("0.8.0"), None, "its first run done");
}

#[test]
fn from_0_7_2_in_steps_or_straight_over_several() {
    let mut steps = Computer::moved();
    assert_eq!(steps.told("0.8.0"), page("0.8.0"));
    steps.restart();
    assert_eq!(steps.told("0.8.1"), None);
    steps.restart();
    assert_eq!(steps.told("0.8.4"), note("New in Kuvo 0.8.4: Files in group chats, Mute one chat"));

    // (0.8.0 only ran for the moment of the update: no app was told of it.)
    let mut straight = Computer::moved();
    straight.restart();
    assert_eq!(straight.told("0.8.4"), page("0.8.4"));
    assert_eq!(straight.look("0.8.4").had, None, "0.7 isn't on the page");
    let shown: Vec<String> = straight.look("0.8.2").releases.into_iter().map(|release| release.version).collect();
    assert_eq!(shown, ["0.8.2", "0.8.1", "0.8.0"], "never a version this computer doesn't run");
}

#[test]
fn many_new_things_are_counted_in_the_note() {
    let versions = VERSIONS.replace("### Moved", "### Also");
    let releases = releases(&versions);
    let all: Vec<&Release> = releases.iter().collect();
    assert_eq!(due(&all).unwrap().note, "New in Kuvo 0.8.4: Files in group chats, Mute one chat and 2 more");
}

#[test]
fn betas_have_the_words_of_the_version_they_lead_to_and_tell_them_once() {
    let mut beta = Computer::had("0.8.3");
    assert_eq!(beta.told("0.8.4-beta.1"), note("New in Kuvo 0.8.4: Files in group chats"));
    beta.restart();
    assert_eq!(beta.told("0.8.4-beta.2"), None, "beta to beta");
    beta.restart();
    assert_eq!(beta.told("0.8.4"), None, "beta to its release");
    // The record of a beta before 0.8.0, which kept a print too.
    assert_eq!(Computer::with(r#"{"seen":"0.8.0-beta.103","notes":"ab12"}"#).told("0.8.0"), None);
    assert_eq!(Computer::with(r#"{"seen":"0.8.0-beta.103","notes":"ab12"}"#).told("0.8.2"), note("New in Kuvo 0.8.2: Mute one chat"));
}

#[test]
fn it_stays_due_over_a_restart_until_someone_is_told() {
    let mut computer = Computer::had("0.8.3");
    assert!(computer.look("0.8.4").due.is_some());
    computer.restart();
    assert!(computer.look("0.8.4").due.is_some(), "not seen before the restart");
    assert!(computer.claim("0.8.4").due.is_some());
    computer.restart();
    assert_eq!(computer.look("0.8.4").due, None);
}

#[test]
fn of_two_windows_that_were_both_told_it_is_due_one_shows_it() {
    let computer = Computer::had("0.8.3");
    assert!(computer.look("0.8.4").due.is_some() && computer.look("0.8.4").due.is_some());
    let told = std::thread::scope(|scope| {
        let windows: Vec<_> = (0..8).map(|_| scope.spawn(|| computer.claim("0.8.4").due.is_some())).collect();
        windows.into_iter().map(|window| window.join().unwrap()).filter(|told| *told).count()
    });
    assert_eq!(told, 1);
}

#[test]
fn a_missing_or_damaged_record() {
    // Missing on a home an earlier version ran.
    let earlier = Computer::new();
    std::fs::write(earlier.folder.path().join("run/welcomed.json"), r#"{"formatVersion":1,"at":1000}"#).unwrap();
    assert_eq!(earlier.told("0.8.0"), page("0.8.0"));
    // Damaged, or of a version no one can read: nothing is said, and the next update is told as ever.
    for damaged in ["{", "", r#"{"seen":"soon"}"#, r#"{"at":1}"#] {
        let computer = Computer::with(damaged);
        assert_eq!(computer.told("0.8.2"), None, "{damaged}");
        assert_eq!(computer.record().as_deref(), Some(r#"{"seen":"0.8.2"}"#));
        assert_eq!(computer.told("0.8.4"), note("New in Kuvo 0.8.4: Files in group chats"));
    }
    // One that can't be read at all is left as it is.
    let unreadable = Computer::new();
    std::fs::create_dir(unreadable.file()).unwrap();
    assert_eq!(unreadable.look("0.8.4").due, None);
    assert_eq!(unreadable.look("0.8.4").releases.len(), 5, "the page is there all the same");
}

#[test]
fn an_app_and_a_computer_on_different_versions_wait_for_each_other() {
    let computer = Computer::had("0.8.1");
    for app in [Some("0.8.3"), Some("0.8.5"), Some("dev"), None] {
        for ask in [Ask::Look, Ask::Claim] {
            assert_eq!(computer.news.shown(Some("0.8.4"), app, ask).due, None, "{app:?}");
        }
    }
    assert_eq!(computer.record().as_deref(), Some(r#"{"seen":"0.8.1"}"#), "and nothing is taken as seen");
    assert!(computer.told("0.8.4").is_some(), "both on it");
    // A build that isn't a release has the page and says nothing.
    let dev = Computer::moved();
    let shown = dev.news.shown(None, Some("dev"), Ask::Claim);
    assert_eq!((shown.releases.len(), shown.due, dev.record()), (5, None, None));
}

/// The app came as 0.8.4 while this computer still ran 0.8.2, its switch prepared and waiting.
#[test]
fn it_waits_while_a_switch_to_a_newer_release_waits() {
    let computer = Computer::had("0.8.1");
    let ready = |version: &str| {
        let ready = serde_json::json!({ "version": version, "sha256": "abcdef0123456789" });
        std::fs::write(computer.folder.path().join("run/fleet-ready.json"), ready.to_string()).unwrap();
    };
    ready("0.8.4");
    assert_eq!(computer.claim("0.8.2").due, None);
    assert_eq!(computer.record().as_deref(), Some(r#"{"seen":"0.8.1"}"#));
    // One whose trial failed here isn't waited for.
    std::fs::write(computer.folder.path().join("run/update-cannot"), "1 0.8.4 abcdef012345").unwrap();
    assert!(computer.look("0.8.2").due.is_some());
    std::fs::remove_file(computer.folder.path().join("run/update-cannot")).unwrap();
    // Switched: its ready mark stays behind.
    assert_eq!(computer.told("0.8.4"), note("New in Kuvo 0.8.4: Files in group chats, Mute one chat"));
}

#[test]
fn going_back_a_version_and_on_again_tells_only_what_is_newer() {
    let computer = Computer::had("0.8.2");
    assert_eq!(computer.told("0.8.1"), None);
    assert_eq!(computer.record().as_deref(), Some(r#"{"seen":"0.8.2"}"#), "never moved back");
    assert_eq!(computer.told("0.8.2"), None);
    assert_eq!(computer.told("0.8.4"), note("New in Kuvo 0.8.4: Files in group chats"));
}

#[test]
fn the_version_before_is_marked_only_over_several() {
    let one = Computer::had("0.8.3");
    assert_eq!(one.look("0.8.4").had, None);
    let several = Computer::had("0.8.2");
    assert_eq!(several.look("0.8.4").had.as_deref(), Some("0.8.2"));
}

#[test]
fn a_computer_behind_is_named_with_its_version() {
    let other = |name, version, connected| Other { name, version, connected };
    assert_eq!(behind(Some("0.8.4"), &[other("lab", Some("0.8.4"), true), other("mini", None, true)]), None);
    assert_eq!(behind(Some("0.8.4"), &[other("lab", Some("0.8.4-beta.2"), true)]), None, "the same words");
    assert_eq!(
        behind(Some("0.8.4"), &[other("studio-mini", Some("0.8.1"), true)]).unwrap(),
        "studio-mini still has 0.8.1. What’s new works there once it has updated."
    );
    assert_eq!(
        behind(Some("0.8.4"), &[other("studio-mini", Some("0.8.1"), false)]).unwrap(),
        "studio-mini had 0.8.1 when it was last connected. What’s new works there once it has updated."
    );
    assert_eq!(
        behind(Some("0.8.4"), &[other("lab", Some("0.8.3"), true), other("mini", Some("0.8.1"), false)]).unwrap(),
        "Not on 0.8.4 yet: lab (0.8.3), mini (0.8.1 when last connected). What’s new works there once they have updated."
    );
    assert_eq!(behind(None, &[other("lab", Some("0.8.1"), true)]), None);
}

#[test]
fn a_section_is_read_part_by_part() {
    let releases = releases(VERSIONS);
    assert_eq!(releases[0].date.as_deref(), Some("2027-02-09"));
    assert_eq!(releases[1].intro.as_deref(), Some("Nothing you’d notice."));
    let first = releases.last().unwrap();
    assert_eq!(first.intro.as_deref(), Some("Some things have a new place."));
    assert_eq!(first.gone.as_deref(), Some("Session tabs are gone."));
    assert_eq!(
        first.moved[1],
        Moved { what: "Saved passwords".into(), place: "Settings › Vault".into(), detail: Some("Bring them over there.".into()), opens: Some("vault".into()) }
    );
    assert_eq!(first.new[0], New { title: "Work Queue".into(), body: "A list of work.".into() });
    assert_eq!(first.also, [Also { group: Some("Bots".into()), lines: vec!["Pin up to nine.".into()] }]);
    assert_eq!(releases[0].also[0].group, None);
}

/// The changelog this program is built with: every line of 0.8.0 is on the page, and each moved
/// row opens its place.
#[test]
fn the_built_changelog_is_read_whole() {
    let releases = releases(CHANGELOG);
    let first = releases.last().unwrap();
    assert_eq!(first.version, "0.8.0");
    let section = CHANGELOG.split("## 0.8.0").nth(1).unwrap();
    let lines = section.lines().filter(|line| line.starts_with("- ")).count();
    assert_eq!(first.moved.len() + first.new.len() + first.also.iter().map(|group| group.lines.len()).sum::<usize>(), lines);
    for release in &releases {
        assert!(release.moved.iter().all(|moved| moved.opens.is_some()), "{:?}", release.moved);
    }
}
