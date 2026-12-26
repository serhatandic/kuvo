//! Restart to Update on Windows where no updater runs: the app comes back by its real launcher, in a folder
//! of each test's own. This program is the stand-in app too, installed as two versions: it notes that it began
//! and ended as the app does, and does what the test says of its version. Nothing here is shown, and nothing
//! of an installed Kuvo is reached.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    let own = std::env::current_exe().unwrap();
    match kuvo_installed_app::App::around(&own) {
        Some(app) => stand_in::main(&app, &own),
        None => tests::main(),
    }
}

/// Every time a version was opened, a line each: its version and process.
#[cfg(windows)]
const OPENED: &str = "test-opened";

#[cfg(windows)]
mod stand_in {
    use std::{fs, io::Write as _, path::Path, process::exit, thread::sleep, time::Duration};

    use kuvo_installed_app::{App, coming_back};

    /// What `test-does-<version>` says: `crashes`, `closes` (a person does), or it stays until `test-over`.
    pub fn main(app: &App, own: &Path) {
        let arguments: Vec<String> = std::env::args().skip(1).collect();
        if let [asked, goes] = &arguments[..]
            && asked == "--bring-back"
        {
            exit(coming_back::bring_back(own, goes.parse().unwrap()));
        }
        // (The one that's open as a person presses Restart to Update.)
        if arguments == ["--goes"] {
            return sleep(Duration::from_millis(500));
        }
        let version = app.version_of(own).unwrap();
        app.note_began(&version).unwrap();
        let mut opened = fs::File::options().create(true).append(true).open(app.folder().join(super::OPENED)).unwrap();
        opened.write_all(format!("{version} {}\n", std::process::id()).as_bytes()).unwrap();
        let does = fs::read_to_string(app.folder().join(format!("test-does-{version}"))).unwrap();
        match does.as_str() {
            "crashes" => {
                sleep(Duration::from_millis(700));
                exit(3);
            }
            "closes" => {
                sleep(Duration::from_millis(700));
                app.note_ended().unwrap();
            }
            _ => {
                app.note_open(&version, std::process::id()).unwrap();
                for _ in 0..1_200 {
                    if app.folder().join("test-over").exists() {
                        break;
                    }
                    sleep(Duration::from_millis(100));
                }
            }
        }
    }
}

#[cfg(windows)]
mod tests {
    use std::{
        fs,
        process::{Child, Command},
        thread::{self, sleep},
        time::{Duration, Instant},
    };

    use kuvo_installed_app::{App, coming_back::detached};

    const NEW: &str = "0.8.1";
    const OLD: &str = "0.8.0";

    pub fn main() {
        let only = std::env::args().skip(1).find(|argument| !argument.starts_with("--"));
        let tests: [(&str, fn()); 9] = [
            ("a_version_that_crashes_gives_way_to_the_one_before", a_version_that_crashes_gives_way_to_the_one_before),
            ("it_is_opened_five_times_at_most", it_is_opened_five_times_at_most),
            ("what_a_person_closes_stays_closed", what_a_person_closes_stays_closed),
            ("the_one_before_that_a_person_closes_stays_closed", the_one_before_that_a_person_closes_stays_closed),
            ("a_launcher_that_waits_for_what_changes_the_app_is_left_to_it", a_launcher_that_waits_for_what_changes_the_app_is_left_to_it),
            ("with_nothing_open_a_launcher_is_left_waiting", with_nothing_open_a_launcher_is_left_waiting),
            ("an_app_thats_open_is_left_as_it_is", an_app_thats_open_is_left_as_it_is),
            ("a_closed_app_isnt_opened_for_what_changes_it", a_closed_app_isnt_opened_for_what_changes_it),
            ("a_moments_change_doesnt_send_it_away", a_moments_change_doesnt_send_it_away),
        ];
        let running: Vec<_> = tests.into_iter().filter(|(name, _)| only.as_ref().is_none_or(|only| name.contains(only.as_str()))).map(|(name, test)| (name, thread::spawn(test))).collect();
        let mut failed = false;
        for (name, test) in running {
            let ok = test.join().is_ok();
            println!("test {name} ... {}", if ok { "ok" } else { "FAILED" });
            failed |= !ok;
        }
        std::process::exit(i32::from(failed));
    }

    /// The app in a folder of its own, updated from `OLD` to `NEW` and not decided on.
    struct Pc {
        app: App,
        _folder: tempfile::TempDir,
    }

    impl Drop for Pc {
        fn drop(&mut self) {
            let _ = fs::write(self.app.folder().join("test-over"), "");
            let _ = self.app.wait_closed(Duration::from_secs(20));
        }
    }

    impl Pc {
        fn new(new: &str, old: &str) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let app = App::in_local_data(folder.path());
            for (version, does) in [(NEW, new), (OLD, old)] {
                fs::create_dir_all(app.version_folder(version)).unwrap();
                fs::copy(std::env::current_exe().unwrap(), app.version_folder(version).join("kuvo.exe")).unwrap();
                fs::write(app.folder().join(format!("test-does-{version}")), does).unwrap();
            }
            fs::copy(env!("CARGO_BIN_EXE_kuvo-launcher"), app.launcher()).unwrap();
            app.select(NEW, Some(OLD)).unwrap();
            Self { app, _folder: folder }
        }

        /// Restart to Update is pressed: the app that's open goes, and its own program brings it back.
        fn restarts(&self) -> Child {
            let program = self.app.program(OLD).unwrap();
            let mut goes = Command::new(&program).arg("--goes").spawn().unwrap();
            let brings = detached(Command::new(&program).arg("--bring-back").arg(goes.id().to_string())).spawn().unwrap();
            goes.wait().unwrap();
            brings
        }

        fn opened(&self) -> Vec<String> {
            let text = fs::read_to_string(self.app.folder().join(super::OPENED)).unwrap_or_default();
            text.lines().map(|line| line.split(' ').next().unwrap().to_owned()).collect()
        }

        fn until_opened(&self, times: usize) {
            until("it to open", Duration::from_secs(30), || self.opened().len() >= times);
        }

        fn is_open(&self) -> bool {
            self.app.is_open().unwrap()
        }
    }

    fn until(what: &str, limit: Duration, is: impl Fn() -> bool) {
        let end = Instant::now() + limit;
        while !is() {
            assert!(Instant::now() < end, "waited for {what}");
            sleep(Duration::from_millis(20));
        }
    }

    /// What it ended with, and after how long.
    fn ended(mut brings: Child, limit: u64) -> (i32, Duration) {
        let began = Instant::now();
        loop {
            if let Some(status) = brings.try_wait().unwrap() {
                return (status.code().unwrap(), began.elapsed());
            }
            if began.elapsed() > Duration::from_secs(limit) {
                let _ = brings.kill();
                panic!("it's still there after {limit} s");
            }
            sleep(Duration::from_millis(20));
        }
    }

    fn a_version_that_crashes_gives_way_to_the_one_before() {
        let pc = Pc::new("crashes", "stays");
        let (code, took) = ended(pc.restarts(), 60);
        println!("  back as the one before after {took:?}: {:?}", pc.opened());
        assert_eq!((code, pc.opened()), (0, vec![NEW.into(), NEW.into(), OLD.into()]));
        assert!(pc.is_open());
    }

    fn it_is_opened_five_times_at_most() {
        let pc = Pc::new("crashes", "crashes");
        let (code, took) = ended(pc.restarts(), 90);
        println!("  given up after {took:?}: {:?}", pc.opened());
        assert_eq!((code, pc.opened().len()), (1, 5));
        sleep(Duration::from_secs(5));
        assert_eq!((pc.opened().len(), pc.is_open()), (5, false));
    }

    fn what_a_person_closes_stays_closed() {
        let pc = Pc::new("closes", "stays");
        let (code, _) = ended(pc.restarts(), 60);
        sleep(Duration::from_secs(5));
        assert_eq!((code, pc.opened(), pc.is_open()), (0, vec![NEW.into()], false));
    }

    fn the_one_before_that_a_person_closes_stays_closed() {
        let pc = Pc::new("crashes", "closes");
        let (code, _) = ended(pc.restarts(), 60);
        sleep(Duration::from_secs(5));
        assert_eq!((code, pc.opened(), pc.is_open()), (0, vec![NEW.into(), NEW.into(), OLD.into()], false));
    }

    fn a_launcher_that_waits_for_what_changes_the_app_is_left_to_it() {
        let pc = Pc::new("stays", "stays");
        let held = pc.app.lock(Duration::ZERO).unwrap().unwrap();
        let (code, took) = ended(pc.restarts(), 20);
        assert!(code == 0 && (3..7).contains(&took.as_secs()), "{code} after {took:?}");
        assert_eq!((pc.opened().len(), pc.app.running().unwrap().len()), (0, 1), "one launcher waits");
        drop(held);
        pc.until_opened(1);
        assert_eq!(pc.opened(), [NEW]);
    }

    fn with_nothing_open_a_launcher_is_left_waiting() {
        let pc = Pc::new("crashes", "stays");
        let brings = pc.restarts();
        pc.until_opened(1);
        let held = pc.app.lock(Duration::from_secs(2)).unwrap().unwrap();
        let (code, took) = ended(brings, 20);
        println!("  gone {took:?} after the app was held");
        assert!(code == 0 && (2..7).contains(&took.as_secs()), "{code} after {took:?}");
        assert_eq!((pc.opened().len(), pc.is_open(), pc.app.running().unwrap().len()), (1, false, 1), "only a launcher runs, and waits");
        // Nothing of it is in the way of what holds the app.
        let old = pc.app.version_folder(OLD);
        fs::rename(&old, old.with_extension("moved")).unwrap();
        fs::rename(old.with_extension("moved"), &old).unwrap();
        drop(held);
        pc.until_opened(2);
    }

    fn an_app_thats_open_is_left_as_it_is() {
        let pc = Pc::new("stays", "stays");
        let brings = pc.restarts();
        pc.until_opened(1);
        let _held = pc.app.lock(Duration::from_secs(2)).unwrap().unwrap();
        let (code, took) = ended(brings, 20);
        assert!(code == 0 && (2..7).contains(&took.as_secs()), "{code} after {took:?}");
        sleep(Duration::from_secs(1));
        assert_eq!((pc.opened(), pc.app.running().unwrap().len()), (vec![NEW.into()], 1), "no launcher beside it");
    }

    fn a_closed_app_isnt_opened_for_what_changes_it() {
        let pc = Pc::new("closes", "stays");
        let brings = pc.restarts();
        pc.until_opened(1);
        let held = pc.app.lock(Duration::from_secs(2)).unwrap().unwrap();
        assert_eq!(ended(brings, 20).0, 0);
        assert_eq!(pc.app.running().unwrap(), Vec::<u32>::new());
        drop(held);
        sleep(Duration::from_secs(3));
        assert_eq!(pc.opened(), [NEW]);
    }

    fn a_moments_change_doesnt_send_it_away() {
        let pc = Pc::new("crashes", "stays");
        let brings = pc.restarts();
        pc.until_opened(1);
        let held = pc.app.lock(Duration::from_secs(2)).unwrap().unwrap();
        sleep(Duration::from_millis(1_500));
        drop(held);
        assert_eq!(ended(brings, 60).0, 0);
        assert_eq!(pc.opened(), [NEW, NEW, OLD]);
        assert!(pc.is_open());
    }
}
