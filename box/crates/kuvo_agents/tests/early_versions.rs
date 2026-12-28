#![cfg(unix)]
//! An early version of an agent, taken into Kuvo's store and left again, while the program
//! installed on the computer goes its own way: through a registry of this test's own that serves
//! real archives.

#[path = "../../../test/program.rs"]
mod test_program;

use std::{
    collections::HashMap,
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use kuvo_agents::{
    accounts::AgentKind,
    program_updates::{Build, Definition, Early, Maintenance, Newest, Program, ProgramUpdates, Target, UpdateResult, installed_version, store},
    removed::{EarlyVersions, Removed},
};
use sha2::{Digest, Sha512};

const PROGRAM: &str = "codex";

/// What each tag names, none where the registry can't answer; what it was asked; and versions
/// whose archive isn't the one its checksum is of.
#[derive(Default)]
struct Registry {
    tags: Mutex<HashMap<&'static str, Option<&'static str>>>,
    asked: Mutex<Vec<String>>,
    tampered: Mutex<Vec<&'static str>>,
}

/// A program that says it's `version`, but not while it's busy (a file beside it). Those with
/// `alpha.12` don't start.
fn says(version: &str) -> String {
    if version.ends_with("alpha.12") { "#!/bin/sh\nexit 1\n".into() } else { format!("#!/bin/sh\n[ ! -e \"$0.busy\" ] || exit 1\necho stand {version}\n") }
}

fn archive(program: &str) -> Vec<u8> {
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
    let mut add = |path: &str, text: &str| {
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        tar.append_data(&mut header, path, text.as_bytes()).unwrap();
    };
    add("package/package.json", "{}");
    add("package/vendor/here/bin/stand", program);
    add("package/vendor/here/bin/stand-helper", "#!/bin/sh\n");
    tar.into_inner().unwrap().finish().unwrap()
}

impl Registry {
    fn start() -> Arc<Self> {
        let registry = Arc::new(Self::default());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        // SAFETY: this program's one test sets it before anything else runs in it.
        unsafe { std::env::set_var("KUVO_TEST_NPM_REGISTRY", &url) };
        let serving = registry.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut header = String::new();
                while reader.read_line(&mut header).is_ok_and(|read| read > 2) {
                    header.clear();
                }
                let answer = serving.answer(line.split(' ').nth(1).unwrap(), &url);
                let (status, body) = answer.map_or(("500 Internal Server Error", b"{}".to_vec()), |body| ("200 OK", body));
                let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(&body);
            }
        });
        registry
    }

    fn answer(&self, path: &str, url: &str) -> Option<Vec<u8>> {
        let last = path.rsplit('/').next()?.to_owned();
        self.asked.lock().unwrap().push(last.clone());
        if path.starts_with("/archive/") {
            let tampered = self.tampered.lock().unwrap().contains(&last.as_str());
            return Some(archive(&if tampered { says("6.6.6") } else { says(&last) }));
        }
        let Some(version) = last.strip_suffix("-here") else {
            let version = self.tags.lock().unwrap().get(last.as_str()).copied().flatten()?;
            return Some(format!("{{\"version\":\"{version}\"}}").into_bytes());
        };
        let integrity = format!("sha512-{}", STANDARD.encode(Sha512::digest(archive(&says(version)))));
        let said = serde_json::json!({ "version": last, "dist": { "tarball": format!("{url}/archive/{version}"), "integrity": integrity } });
        Some(said.to_string().into_bytes())
    }

    fn say(&self, latest: Option<&'static str>, alpha: Option<&'static str>) {
        *self.tags.lock().unwrap() = HashMap::from([("latest", latest), ("alpha", alpha)]);
    }

    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut self.asked.lock().unwrap())
    }
}

#[derive(Clone)]
struct Stand(Definition);

impl Program for Stand {
    fn program(&self) -> &str {
        PROGRAM
    }
    fn provider(&self) -> String {
        "stand-cli".into()
    }
    fn name(&self) -> String {
        "Stand".into()
    }
    fn definition(&self) -> Option<Definition> {
        Some(self.0.clone())
    }
}

struct Here {
    home: PathBuf,
    /// The program the person installed.
    installed: PathBuf,
    updates: ProgramUpdates,
}

impl Here {
    fn definition(&self) -> Definition {
        Definition {
            name: "Stand".into(),
            executable: self.installed.clone(),
            npm_package: Some("stand".into()),
            native: None,
            early: Some(Early {
                home: self.home.clone(),
                kind: AgentKind::Codex,
                tags: &["alpha"],
                build: Build { package: "stand".into(), suffix: "-here".into(), part: "package/vendor/here".into(), entry: "bin/stand".into() },
                on: EarlyVersions::of(&self.home).has(AgentKind::Codex),
            }),
        }
    }

    fn turn(&self, on: bool) {
        EarlyVersions::of(&self.home).choose(on).unwrap();
    }

    async fn read(&self, newest: Newest) -> Maintenance {
        self.updates.maintenance(&self.definition(), newest).await
    }

    async fn go(&self, target: Target) -> UpdateResult {
        self.updates.update_to(Arc::new(Stand(self.definition())), target).await
    }

    /// The program a new session runs, and the version it says it is.
    async fn session(&self) -> (store::Staged, String) {
        let (home, source) = (self.home.clone(), self.installed.clone());
        let staged = tokio::task::spawn_blocking(move || store::prepare(&home, PROGRAM, &source, None)).await.unwrap().unwrap();
        let version = installed_version(&staged.executable).await.unwrap();
        (staged, version)
    }

    /// The computer's own program replaced, as in Terminal.
    fn install(&self, version: &str) {
        install(&self.installed, version);
    }
}

fn install(path: &Path, version: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let new = path.with_extension("new");
    test_program::write(&new, says(version)).unwrap();
    fs::set_permissions(&new, fs::Permissions::from_mode(0o755)).unwrap();
    fs::rename(new, path).unwrap();
}

#[test]
fn an_early_version_is_kuvos_own_copy_until_its_left_or_the_installed_one_reaches_it() {
    let registry = Registry::start();
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let folder = tempfile::tempdir().unwrap();
        let home = folder.path().canonicalize().unwrap().join("kuvo");
        let start = || ProgramUpdates::at(&home, Arc::new(Vec::new), Arc::new(|_, _| {}));
        let mut here = Here { home: home.clone(), installed: folder.path().canonicalize().unwrap().join("bin/stand"), updates: start() };
        here.install("1.0.0");
        registry.say(Some("1.0.0"), Some("1.1.0-alpha.9"));

        // Off, nothing asks about them but a person's own check; that one's offered, never taken.
        let read = here.read(Newest::Read).await;
        assert_eq!((read.only_early(), registry.asked()), (None, vec!["latest".to_owned()]));
        let read = here.read(Newest::Asked).await;
        assert_eq!((read.only_early(), read.is_outdated()), (Some("1.1.0-alpha.9"), false));
        let (running, version) = here.session().await;
        assert_eq!(version, "1.0.0");
        assert_eq!(store::early(&home, PROGRAM), None);

        // Get It: that one, once. What's installed isn't touched, and a running session goes on.
        let result = here.go(Target::Early).await;
        assert_eq!((result.updated, result.version.as_deref()), (true, Some("1.1.0-alpha.9")), "{result:?}");
        assert_eq!(fs::read_to_string(&here.installed).unwrap(), says("1.0.0"));
        assert_eq!(installed_version(&running.executable).await.as_deref(), Some("1.0.0"));
        assert!(store::is_outdated_executable(&home, PROGRAM, &running.executable));
        drop(running);
        let read = here.read(Newest::Kept).await;
        assert_eq!((read.installed.as_deref(), read.normal.as_deref()), (Some("1.1.0-alpha.9"), Some("1.0.0")));
        assert!(read.on_early && !read.is_outdated());
        let (early, version) = here.session().await;
        assert_eq!(version, "1.1.0-alpha.9");
        assert!(early.executable.with_file_name("stand-helper").is_file(), "all of its release");

        // The installed one moves about below it, is staged, and Kuvo starts again: it stays.
        for moved in ["1.0.5", "0.9.0"] {
            here.install(moved);
            assert_eq!(here.read(Newest::Kept).await.normal.as_deref(), Some(moved));
            store::stage_current(&home, PROGRAM, &here.installed, None).unwrap();
            here.updates = start();
            store::sweep_all(&home);
            assert_eq!(here.session().await.1, "1.1.0-alpha.9");
            assert!(!store::is_outdated_executable(&home, PROGRAM, &early.executable));
        }
        here.install("1.0.0");

        // Only one was asked for: the next is offered, and is the newest there is once they're on.
        registry.say(Some("1.0.0"), Some("1.1.0-alpha.10"));
        let read = here.read(Newest::Asked).await;
        assert_eq!((read.is_outdated(), read.only_early()), (false, Some("1.1.0-alpha.10")));
        here.turn(true);
        assert!(here.read(Newest::Kept).await.is_outdated());
        assert_eq!(here.go(Target::Newest).await.version.as_deref(), Some("1.1.0-alpha.10"));
        let old = early.executable.clone();
        drop(early);
        assert!(!old.exists(), "the one before it goes with its last session");

        // An archive that isn't what the registry says, and one that doesn't start, reach no session.
        registry.tampered.lock().unwrap().push("1.1.0-alpha.11");
        for bad in ["1.1.0-alpha.11", "1.1.0-alpha.12"] {
            registry.say(Some("1.0.0"), Some(bad));
            let result = here.go(Target::Newest).await;
            assert!(!result.updated && result.reason.is_some(), "{result:?}");
            assert_eq!(here.session().await.1, "1.1.0-alpha.10");
        }
        assert_eq!(fs::read_dir(home.join("tmp")).unwrap().count(), 0, "nothing is left of a download");

        // A Kuvo from before early versions ran for a while: it sweeps every version it knows of.
        let copies = home.join("run/agents/programs").join(PROGRAM);
        for entry in fs::read_dir(&copies).unwrap().flatten().filter(|entry| entry.path().is_dir() && entry.file_name().to_string_lossy().starts_with("v_")) {
            fs::remove_dir_all(entry.path()).unwrap();
        }
        here.updates = start();
        assert_eq!(here.session().await.1, "1.1.0-alpha.10");

        // The installed one can't say its version just now: it's still known that Kuvo is on an
        // early one, but there's nothing sure to go back to. Asked again, it's as it was.
        let busy = here.installed.with_file_name("stand.busy");
        here.install("1.0.1");
        fs::write(&busy, "").unwrap();
        let read = here.read(Newest::Asked).await;
        assert_eq!((read.on_early, read.normal), (true, None));
        let result = here.go(Target::Normal).await;
        assert!(!result.updated && result.reason.is_some(), "{result:?}");
        assert_eq!(here.session().await.1, "1.1.0-alpha.10");
        fs::remove_file(&busy).unwrap();
        assert_eq!(here.read(Newest::Asked).await.normal.as_deref(), Some("1.0.1"));
        here.install("1.0.0");

        // Back to the installed one, with nothing asked of the internet.
        registry.say(None, None);
        registry.asked();
        here.turn(false);
        let result = here.go(Target::Normal).await;
        assert_eq!((result.updated, result.version.as_deref()), (true, Some("1.0.0")), "{result:?}");
        assert_eq!(registry.asked(), Vec::<String>::new());
        assert_eq!(here.session().await.1, "1.0.0");
        assert_eq!(store::early(&home, PROGRAM), None);

        // Taken out of Kuvo while one was downloaded: it isn't on it when it's added back.
        registry.say(Some("1.0.0"), Some("1.1.0-alpha.10"));
        let removed = Removed::at(&home.join("agents"));
        removed.set(AgentKind::Codex, true).unwrap();
        assert!(!here.go(Target::Early).await.updated);
        assert_eq!(store::early(&home, PROGRAM), None);
        removed.set(AgentKind::Codex, false).unwrap();

        // The registry can't say which early one is newest: that's no answer.
        registry.say(Some("1.0.0"), None);
        assert!(here.read(Newest::Asked).await.unconfirmed);

        // The installed one reaches an early one, however it got there: Kuvo is on it from then on.
        registry.say(Some("1.0.0"), Some("1.1.0-alpha.10"));
        assert!(here.go(Target::Early).await.updated);
        registry.say(Some("1.1.0"), Some("1.1.0-alpha.10"));
        let read = here.read(Newest::Asked).await;
        assert_eq!((read.on_early, read.is_outdated(), read.only_early()), (true, true, None));
        here.install("1.1.0");
        let read = here.read(Newest::Kept).await;
        assert_eq!((read.installed.as_deref(), read.on_early, read.normal), (Some("1.1.0"), false, None));
        assert!(read.left_early && !here.read(Newest::Kept).await.left_early, "said once, for what still runs the early one");
        assert_eq!(store::early(&home, PROGRAM), None);
        assert_eq!(here.session().await.1, "1.1.0");
    });
}
