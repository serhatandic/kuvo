//! Running the box's installer, the one the app carries (PROTOCOL.md, "Installing this computer's
//! box"): `sh <bundle>/Contents/Resources/box-release/kuvo-install status|new|move|fresh
//! --app <bundle> [--root <name>]`, its JSON lines read as they come.
//!
//! The box decides everything: what this computer holds (`verdict`), what to run next (`verb`),
//! and every word shown. This only runs what it's told and hands on what was said.
//!
//! One thing is the app's own, checked before the installer is ever started (the installer checks
//! it again): which build may install at all. A build that isn't run from a bundle carrying a
//! release (`cargo run`) only attaches to a box that's there; Kuvo itself (`run.kuvo.code`)
//! installs into `~/.kuvo-code` alone, and a copy only into a root of its own.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

/// Kuvo's own bundle ID: the only one that installs into the real `~/.kuvo-code`.
pub const REAL_APP: &str = "run.kuvo.code";
/// The box's home in your home folder, for Kuvo itself.
pub const REAL_ROOT: &str = ".kuvo-code";

/// What an app bundle carries for this Mac's box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Carried {
    /// The app's bundle (`…/Kuvo.app`), which the installer is told (`--app`): the box reads
    /// its ID from it, and finds `kuvo-keys` in it.
    pub bundle: PathBuf,
    /// Its bundle ID.
    pub id: String,
    /// The box's release: `boxes.json`, the pack, and `kuvo-install` beside them.
    pub release: PathBuf,
    pub installer: PathBuf,
    /// The one-time Keychain hand-over tool, where the bundle has it (`Contents/MacOS/kuvo-keys`).
    /// Only the box's move runs it, never the app.
    pub keys: Option<PathBuf>,
}

/// What the bundle around `executable` carries (`<bundle>/Contents/MacOS/<executable>`); none for
/// a program that isn't in a bundle, or a bundle with no ID or no release in it.
#[cfg(target_os = "macos")]
pub fn carried(executable: &Path) -> Option<Carried> {
    let contents = executable.parent().filter(|folder| folder.file_name().is_some_and(|name| name == "MacOS"))?.parent()?;
    let bundle = contents.parent()?;
    if contents.file_name()? != "Contents" || bundle.extension()? != "app" {
        return None;
    }
    let id = bundle_id_at(&contents.join("Info.plist"))?;
    let release = contents.join("Resources/box-release");
    let installer = release.join("kuvo-install");
    if !installer.is_file() || !release.join("boxes.json").is_file() {
        return None;
    }
    let keys = Some(contents.join("MacOS/kuvo-keys")).filter(|keys| keys.is_file());
    Some(Carried { bundle: bundle.to_owned(), id, release, installer, keys })
}

/// What the app's folder carries on Windows: the release in `box-release` beside its program,
/// with the box's own program (`kuvo-box.exe`, which installs it) and its signed `boxes.json`.
/// There's no bundle ID: the app that carries a release is Kuvo itself.
#[cfg(windows)]
pub fn carried(executable: &Path) -> Option<Carried> {
    let folder = executable.parent()?;
    let release = folder.join("box-release");
    let installer = release.join("kuvo-box.exe");
    if !installer.is_file() || !release.join("boxes.json").is_file() {
        return None;
    }
    Some(Carried { bundle: folder.to_owned(), id: REAL_APP.to_owned(), release, installer, keys: None })
}

/// The Linux release lives beside the executable, just as on Windows.
#[cfg(target_os = "linux")]
pub fn carried(executable: &Path) -> Option<Carried> {
    let folder = executable.parent()?;
    let release = folder.join("box-release");
    let installer = release.join("kuvo-install");
    if !installer.is_file() || !release.join("boxes.json").is_file() {
        return None;
    }
    Some(Carried { bundle: folder.to_owned(), id: REAL_APP.to_owned(), release, installer, keys: None })
}

/// Whose folders a build keeps to: the box's home (a folder's name in your home folder) and the
/// bundle ID its own things are named by (its folder in Application Support, its Keychain item).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Names {
    pub root: String,
    pub app_id: String,
}

/// The names the build at `executable` keeps to, or none for one that has no folders of its own
/// to use. Kuvo itself, and a build in no bundle at all (`cargo run`, which only ever
/// attaches), keep to the real ones. A copy of the app (a bundle with another ID) keeps to its
/// own ID and the root it was given (`demo_root`); given none, or one that isn't its own, it has
/// nothing: it never reads the real Kuvo's password, Keychain item or folders.
#[cfg(target_os = "macos")]
pub fn names_for(executable: &Path, demo_root: Option<&str>, home: &Path) -> Option<Names> {
    let real = || Names { root: REAL_ROOT.to_owned(), app_id: REAL_APP.to_owned() };
    let Some(contents) = executable.parent().filter(|folder| folder.file_name().is_some_and(|name| name == "MacOS")).and_then(Path::parent).filter(|contents| contents.file_name().is_some_and(|name| name == "Contents") && contents.parent().is_some_and(|bundle| bundle.extension().is_some_and(|extension| extension == "app"))) else {
        return Some(real());
    };
    // (A bundle whose ID can't be read is nobody's: nothing is taken for the real one.)
    let id = bundle_id_at(&contents.join("Info.plist"))?;
    if id == REAL_APP {
        return Some(real());
    }
    demo_root.filter(|root| own_root(root, home)).map(|root| Names { root: root.to_owned(), app_id: id })
}

/// On Windows every build keeps to the real names: there's no bundle ID to tell a copy by, and a
/// test's Kuvo is in a home folder of its own (`USERPROFILE`).
#[cfg(any(windows, target_os = "linux"))]
pub fn names_for(_executable: &Path, _demo_root: Option<&str>, _home: &Path) -> Option<Names> {
    Some(Names { root: REAL_ROOT.to_owned(), app_id: REAL_APP.to_owned() })
}

/// Whether `root` can be a copy's own home in `home`: a plain folder's name that isn't the real
/// one, however it's written. Not the same folder as `~/.kuvo-code` where both are there (a
/// Mac's disk takes `.KUVO-CODE` for it); not its name in other letters' case where one isn't
/// there yet; and never a link, which could lead there later.
fn own_root(root: &str, home: &Path) -> bool {
    if root.is_empty() || root == "." || root == ".." || !root.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        return false;
    }
    if root.eq_ignore_ascii_case(REAL_ROOT) {
        return false;
    }
    let (own, real) = (home.join(root), home.join(REAL_ROOT));
    if std::fs::symlink_metadata(&own).is_ok_and(|found| found.file_type().is_symlink()) {
        return false;
    }
    match (std::fs::canonicalize(&own), std::fs::canonicalize(&real)) {
        (Ok(own), Ok(real)) => own != real,
        _ => true,
    }
}

/// The ID of the bundle whose Info.plist is at `plist`: read as XML, and where it's written the
/// binary way, asked of macOS's own `plutil` (as the box's installer reads it).
#[cfg(target_os = "macos")]
fn bundle_id_at(plist: &Path) -> Option<String> {
    if let Some(id) = std::fs::read_to_string(plist).ok().and_then(|text| bundle_id(&text)) {
        return Some(id);
    }
    if !cfg!(target_os = "macos") || !plist.is_file() {
        return None;
    }
    let asked = Command::new("/usr/bin/plutil").args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"]).arg(plist).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let id = String::from_utf8(asked.stdout).ok()?.trim().to_owned();
    (asked.status.success() && !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')).then_some(id)
}

/// `CFBundleIdentifier` in an Info.plist written as XML (as every build of ours writes it).
#[cfg(target_os = "macos")]
fn bundle_id(plist: &str) -> Option<String> {
    let after = &plist[plist.find("<key>CFBundleIdentifier</key>")? + "<key>CFBundleIdentifier</key>".len()..];
    let value = &after[after.find("<string>")? + "<string>".len()..];
    let id = value[..value.find("</string>")?].trim();
    (!id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')).then(|| id.to_owned())
}

/// Why this build installs nothing, in words to show as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnlyAttaches(pub String);

/// The installer, for a build that may run it.
#[derive(Debug, Clone)]
pub struct Installer {
    carried: Carried,
    root: String,
    #[cfg_attr(windows, allow(dead_code))]
    shell: PathBuf,
}

/// One of the installer's verbs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Status,
    New,
    Move,
    /// A new Kuvo beside an earlier one's data, where moving that failed ([`StartFresh`]).
    Fresh,
    /// Restart Kuvo, where it runs but doesn't answer.
    Restart,
}

impl Verb {
    pub fn word(self) -> &'static str {
        match self {
            Verb::Status => "status",
            Verb::New => "new",
            Verb::Move => "move",
            Verb::Fresh => "fresh",
            Verb::Restart => "restart",
        }
    }
}

/// The installer's last line: its answer, as the box said it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Answer {
    /// `done`, `nothing`, `refused`, `failed` or `waits`; none for `status`'s own answer.
    pub result: Option<String>,
    pub verdict: Option<String>,
    /// What to run next, as `status` names it.
    pub verb: Option<String>,
    /// Setup action offered once the old installation has been erased.
    pub offer: Option<crate::setup::SetupOffer>,
    /// Words to show as they are.
    pub message: Option<String>,
    /// What to download instead, where the box refused this app's release.
    pub download: Option<Download>,
    /// What to ask before starting fresh, where the box offers that.
    pub start_fresh: Option<StartFresh>,
    /// Whether what was made runs now.
    pub started: Option<bool>,
    /// How a move stands (`kuvo/box/rehome`'s answer).
    pub status: Value,
    /// A release is being put in place or tried: this computer's Kuvo is down only for a moment.
    pub switching: bool,
    /// The one that runs is bringing data over to its version, and answers once that's done.
    pub moving: bool,
}

/// A download the box offers where it refused this app's release (an earlier Kuvo Code's Mac
/// takes 0.8.0 first): the button's words, and the link it opens in the browser.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Download {
    pub label: String,
    pub url: String,
}

/// Starting without an earlier Kuvo Code's data, which the box offers where moving it failed: what's
/// asked first, in its words, a paragraph each.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct StartFresh {
    pub title: String,
    pub says: Vec<String>,
    pub confirm: String,
}

/// What came of one run.
#[derive(Debug, Clone, PartialEq)]
pub enum Ran {
    Answered { exit: i32, answer: Answer },
    /// It couldn't be run, or said nothing that can be read: an app's fault, never the user's.
    Broken(String),
}

/// What the installer is doing, for the window to draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// Asking what this computer holds.
    Asking,
    /// Running what `status` named, for a computer that holds `verdict`; `moved`: what the box
    /// says of a move ahead of it (its steps, to list).
    Running { verb: Verb, verdict: Option<String>, moved: MoveFacts },
    /// A step of it, in the box's words (`title`), and for a move's where it is among them
    /// (`index` of `of`).
    Step(Step),
}

/// A step, as the box says it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Step {
    pub step: String,
    pub title: Option<String>,
    /// Where it is among the steps (from 1), and how many there are.
    pub index: Option<u32>,
    pub of: Option<u32>,
    /// What to ask before going on at once, in the box's words (an update that waits for work to
    /// end: Update Now asks this first).
    pub confirm: Option<crate::accounts::Confirm>,
    /// What it waits for the person to do, in the box's words (macOS asks for the Mac's password).
    pub waits: Option<String>,
}

impl Step {
    /// A step out of what the box said: a line of the installer's, or a move's `progress`.
    fn said(said: &Value) -> Option<Step> {
        let count = |name: &str| said.get(name).and_then(Value::as_u64).and_then(|count| u32::try_from(count).ok());
        let confirm = said.get("confirm").cloned().and_then(|confirm| serde_json::from_value(confirm).ok());
        Some(Step { step: said.get("step")?.as_str()?.to_owned(), title: said.get("title").and_then(Value::as_str).map(str::to_owned), index: count("index"), of: count("of"), confirm, waits: said.get("waits").and_then(Value::as_str).map(str::to_owned) })
    }
}

/// What the box says of a move besides where it is (`kuvo/box/rehome`'s answer, as the installer
/// hands it on in `status`): every step in order, in its words; the step it stopped at; and what
/// it didn't carry over, each in words to show once.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MoveFacts {
    /// Each step's name and its words, in order (none from a box that doesn't list them).
    pub steps: Vec<(String, String)>,
    pub stopped_at: Option<String>,
    pub dropped: Vec<String>,
}

impl MoveFacts {
    fn said(status: &Value) -> MoveFacts {
        let word = |value: &Value, name: &str| value.get(name).and_then(Value::as_str).map(str::to_owned);
        let steps = status.get("steps").and_then(Value::as_array).map(|steps| steps.iter().filter_map(|step| word(step, "step").zip(word(step, "title"))).collect()).unwrap_or_default();
        let dropped = status.get("dropped").and_then(Value::as_array).map(|dropped| dropped.iter().filter_map(Value::as_str).map(str::to_owned).collect()).unwrap_or_default();
        MoveFacts { steps, stopped_at: status.get("failed").and_then(|failed| word(failed, "step")), dropped }
    }

    /// Where a step is among the steps listed, from 1.
    pub fn place_of(&self, step: &str) -> Option<u32> {
        self.steps.iter().position(|(name, _)| name == step).and_then(|at| u32::try_from(at + 1).ok())
    }
}

/// How setting up ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// Nothing to run: the app attaches to what's here.
    Attach,
    /// The last setup was wiped. A fresh installation requires the user's choice.
    OfferReinstall,
    /// A box was made or started: its server is up in a moment.
    Started,
    /// Made, but it doesn't run (a demo copy's home): said in `message`.
    NotStarted,
    /// Refused or failed, in the box's words.
    Stopped,
    /// Another move holds the lock.
    Waits,
    Broken,
}

/// What came of `status` and the verb it named.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub end: End,
    /// What this computer holds, where the box judged it.
    pub verdict: Option<String>,
    /// What was run after `status`.
    pub ran: Option<Verb>,
    pub offer: Option<crate::setup::SetupOffer>,
    pub message: Option<String>,
    /// What the box offers to download instead, with its words.
    pub download: Option<Download>,
    pub start_fresh: Option<StartFresh>,
    /// Where a move stands that's still at work in a process of its own (`status.progress`): one
    /// an app that quit left running, to draw while it's waited for.
    pub progress: Option<Step>,
    pub moved: MoveFacts,
}

impl Outcome {
    /// An outcome with no move still at work behind it.
    pub fn new(end: End, verdict: Option<String>, ran: Option<Verb>, message: Option<String>) -> Outcome {
        Outcome { end, verdict, ran, offer: None, message, download: None, start_fresh: None, progress: None, moved: MoveFacts::default() }
    }
}

impl Installer {
    /// The installer for the app at `executable`, or why this build installs nothing. `demo_root`:
    /// the root a copy of the app was given (`KUVO_DEMO_MACHINE_ROOT`: a folder's name in your
    /// home folder, `home`).
    pub fn for_app(executable: &Path, demo_root: Option<&str>, home: &Path) -> Result<Installer, OnlyAttaches> {
        let Some(carried) = carried(executable) else {
            return Err(OnlyAttaches("This build of Kuvo doesn’t set up a computer. It connects to Kuvo where it’s already set up.".into()));
        };
        let root = match (carried.id == REAL_APP, demo_root) {
            (true, None) => REAL_ROOT.to_owned(),
            (true, Some(_)) => return Err(OnlyAttaches("Kuvo itself sets up in ~/.kuvo-code only.".into())),
            (false, Some(root)) if own_root(root, home) => root.to_owned(),
            (false, _) => return Err(OnlyAttaches("This copy of Kuvo doesn’t set up a computer: only Kuvo itself does, or a copy given a folder of its own.".into())),
        };
        Ok(Installer { carried, root, shell: PathBuf::from("/bin/sh") })
    }

    pub fn carried(&self) -> &Carried {
        &self.carried
    }

    /// The box's home, as a folder's name in your home folder.
    pub fn root(&self) -> &str {
        &self.root
    }

    /// Runs one verb to its end, handing each step on as it's said.
    pub fn run(&self, verb: Verb, on: &mut dyn FnMut(Progress)) -> Ran {
        let mut command = self.command(verb);
        // Nothing this app was started with reaches the box's own commands (the script drops them
        // COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
        // too): a shell's, an older app's. (Windows and Linux: but a test's switches, which the box takes only
        // in a test's home, as the script keeps them.)
        for (name, _) in std::env::vars_os() {
            let name_said = name.to_string_lossy();
            if name_said.starts_with("KUVO_") && !(cfg!(any(windows, target_os = "linux")) && name_said.starts_with("KUVO_TEST_")) {
                command.env_remove(name);
            }
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => return Ran::Broken(format!("Its installer couldn’t be started ({error}).")),
        };
        // Its stderr is read beside its lines, so neither waits on the other.
        let errors = child.stderr.take().map(|mut stderr| {
            std::thread::spawn(move || {
                let mut said = String::new();
                let _ = stderr.read_to_string(&mut said);
                said
            })
        });
        let mut answer = None;
        if let Some(stdout) = child.stdout.take() {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let Ok(Value::Object(said)) = serde_json::from_str::<Value>(&line) else { continue };
                // (An answer names its result or its verdict; a step neither.)
                if said.get("result").is_none()
                    && said.get("verdict").is_none()
                    && let Some(step) = Step::said(&Value::Object(said.clone()))
                {
                    on(Progress::Step(step));
                    continue;
                }
                // (Its answer names a result or a verdict: anything else it prints is neither a
                // step nor an answer, and never takes the answer's place.)
                if said.get("result").is_none() && said.get("verdict").is_none() {
                    continue;
                }
                let word = |name: &str| said.get(name).and_then(Value::as_str).map(str::to_owned);
                answer = Some(Answer {
                    result: word("result"),
                    verdict: word("verdict"),
                    verb: word("verb"),
                    offer: said.get("offer").cloned().and_then(|offer| serde_json::from_value(offer).ok()),
                    message: word("message").filter(|message| !message.trim().is_empty()),
                    download: said.get("download").cloned().and_then(|download| serde_json::from_value::<Download>(download).ok()).filter(|download| !download.label.trim().is_empty() && download.url.starts_with("https://")),
                    start_fresh: said.get("startFresh").cloned().and_then(|asks| serde_json::from_value(asks).ok()),
                    started: said.get("started").and_then(Value::as_bool),
                    status: said.get("status").cloned().unwrap_or(Value::Null),
                    switching: said.get("switching").and_then(Value::as_bool).unwrap_or(false),
                    moving: said.get("moving").and_then(Value::as_bool).unwrap_or(false),
                });
            }
        }
        let exit = child.wait().ok().and_then(|status| status.code());
        let errors = errors.and_then(|reading| reading.join().ok()).unwrap_or_default();
        let last = errors.lines().rev().find(|line| !line.trim().is_empty()).map(|line| line.trim().to_owned());
        match (exit, answer) {
            // (Exit 2: not asked as its usage says. It prints no JSON then.)
            (Some(exit), Some(answer)) if exit != 2 && (answer.result.is_some() || answer.verdict.is_some()) => Ran::Answered { exit, answer },
            (exit, _) => Ran::Broken(match (last, exit) {
                (Some(last), _) => format!("Its installer said: {last}"),
                (None, Some(exit)) => format!("Its installer ended without an answer (exit {exit})."),
                (None, None) => "Its installer was stopped before it answered.".into(),
            }),
        }
    }

    /// `kuvo-install <verb> --app <bundle> [--root <name>]`, run by the shell.
    #[cfg(not(windows))]
    fn command(&self, verb: Verb) -> Command {
        let mut command = Command::new(&self.shell);
        command.arg(&self.carried.installer).arg(verb.word());
        #[cfg(target_os = "macos")]
        command.arg("--app").arg(&self.carried.bundle);
        if self.root != REAL_ROOT {
            command.arg("--root").arg(&self.root);
        }
        command
    }

    /// Windows has no installer script: the box's own program installs from the release beside
    /// it (`kuvo-box.exe install-windows <verb> <release> <root>`), and never shows a console.
    #[cfg(windows)]
    fn command(&self, verb: Verb) -> Command {
        use std::os::windows::process::CommandExt as _;
        /// `CREATE_NO_WINDOW`.
        const NO_WINDOW: u32 = 0x0800_0000;
        let mut command = Command::new(&self.carried.installer);
        command.arg("install-windows").arg(verb.word()).arg(&self.carried.release).arg(&self.root);
        command.creation_flags(NO_WINDOW);
        command
    }

    /// Sets Kuvo up anew on a computer whose last setup was wiped, as you chose from its offer
    /// (`status` said `reinstall-local`): `new`, run as the box runs it.
    pub fn reinstall(&self, on: &mut dyn FnMut(Progress)) -> Outcome {
        self.make(Verb::New, on)
    }

    /// Sets Kuvo up without the earlier one's data, once that was asked ([`StartFresh`]).
    pub fn start_fresh(&self, on: &mut dyn FnMut(Progress)) -> Outcome {
        self.make(Verb::Fresh, on)
    }

    /// Whether the box offers to start fresh now, where that wasn't said with how it ended.
    pub fn offers_fresh(&self) -> Option<StartFresh> {
        match self.run(Verb::Status, &mut |_| {}) {
            Ran::Answered { answer, .. } => answer.start_fresh,
            Ran::Broken(_) => None,
        }
    }

    fn make(&self, verb: Verb, on: &mut dyn FnMut(Progress)) -> Outcome {
        on(Progress::Running { verb, verdict: Some("fresh".into()), moved: MoveFacts::default() });
        let (exit, answer) = match self.run(verb, on) {
            Ran::Answered { exit, answer } => (exit, answer),
            Ran::Broken(why) => return Outcome::new(End::Broken, None, Some(verb), Some(why)),
        };
        let end = match stopped(exit, &answer) {
            Some(end) => end,
            None if answer.started == Some(false) => End::NotStarted,
            None => End::Started,
        };
        Outcome { end, verdict: answer.verdict, ran: Some(verb), offer: answer.offer, message: answer.message, download: answer.download, start_fresh: answer.start_fresh, progress: None, moved: MoveFacts::default() }
    }

    /// Asks what this computer holds, then runs what the box names, if anything.
    pub fn set_up(&self, on: &mut dyn FnMut(Progress)) -> Outcome {
        on(Progress::Asking);
        let (exit, status) = match self.run(Verb::Status, on) {
            Ran::Answered { exit, answer } => (exit, answer),
            Ran::Broken(why) => return Outcome::new(End::Broken, None, None, Some(why)),
        };
        let before = MoveFacts::said(&status.status);
        if let Some(end) = stopped(exit, &status) {
            return Outcome { end, verdict: status.verdict, ran: None, offer: status.offer, message: status.message, download: status.download, start_fresh: status.start_fresh, progress: None, moved: before };
        }
        let verb = match status.verb.as_deref() {
            None => {
                let waits = status.verdict.as_deref() == Some("waits");
                let progress = waits.then(|| status.status.get("progress").and_then(Step::said)).flatten();
                let end = if waits { End::Waits }
                    else if status.offer == Some(crate::setup::SetupOffer::ReinstallLocal) { End::OfferReinstall }
                    else { End::Attach };
                return Outcome { end, verdict: status.verdict, ran: None, offer: status.offer, message: status.message, download: status.download, start_fresh: status.start_fresh, progress, moved: before };
            }
            Some("new") => Verb::New,
            Some("move") => Verb::Move,
            // (A release newer than this app would name only what this app carries: its own.)
            Some(other) => return Outcome::new(End::Broken, status.verdict, None, Some(format!("Its installer asked for “{other}”, which this app doesn’t know."))),
        };
        on(Progress::Running { verb, verdict: status.verdict.clone(), moved: before.clone() });
        let (exit, answer) = match self.run(verb, on) {
            Ran::Answered { exit, answer } => (exit, answer),
            Ran::Broken(why) => return Outcome { end: End::Broken, verdict: status.verdict, ran: Some(verb), offer: None, message: Some(why), download: None, start_fresh: status.start_fresh, progress: None, moved: before },
        };
        // (What it says now, its steps as they were listed where it lists none this time.)
        let mut moved = MoveFacts::said(&answer.status);
        if moved.steps.is_empty() {
            moved.steps = before.steps;
        }
        let verdict = answer.verdict.clone().or(status.verdict);
        let end = match stopped(exit, &answer) {
            Some(end) => end,
            None if answer.started == Some(false) => End::NotStarted,
            None => End::Started,
        };
        Outcome { end, verdict, ran: Some(verb), offer: answer.offer, message: answer.message, download: answer.download, start_fresh: answer.start_fresh, progress: None, moved }
    }
}

impl crate::BoxClient {
    /// Hands the app's bundled release to the box for its fleet.
    pub fn share_release(&self, folder: &Path) -> crate::Result<Value> {
        self.value(&crate::transport::Request::post("kuvo/box/update", serde_json::json!({ "from": folder })))
    }
}

/// Whether an answer says it went no further: another move holds the lock (exit 4), or it was
/// refused or failed. None for one that's done, did nothing, or only judged.
fn stopped(exit: i32, answer: &Answer) -> Option<End> {
    match answer.result.as_deref() {
        Some("waits") => Some(End::Waits),
        _ if exit == 4 => Some(End::Waits),
        Some("done" | "nothing") if exit == 0 => None,
        None if exit == 0 => None,
        _ => Some(End::Stopped),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_os = "macos")]
    fn a_bundle_s_id_is_read_from_its_plist() {
        let plist = "<plist><dict>\n<key>CFBundleExecutable</key><string>kuvo</string>\n<key>CFBundleIdentifier</key>\n\t<string>run.kuvo.code</string></dict></plist>";
        assert_eq!(bundle_id(plist).as_deref(), Some("run.kuvo.code"));
        // (Nothing is taken for an ID that couldn't be one.)
        for plist in ["", "bplist00", "<key>CFBundleIdentifier</key><string></string>", "<key>CFBundleIdentifier</key><string>a b; rm</string>"] {
            assert_eq!(bundle_id(plist), None, "{plist}");
        }
    }
}

/// A stand-in app bundle for tests and shots: laid out as the real one, its installer a shell
/// script that says what the test tells it to and notes how it was asked. Nothing real is run,
/// fetched or written outside its folder.
#[cfg(feature = "stand-in")]
pub mod stand_in {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    const SCRIPT: &str = r#"#!/bin/sh
D=$(cd "$(dirname "$0")" && pwd -P)
echo "$*" >>"$D/asked"
env | sed -n 's/^\(KUVO_[A-Za-z0-9_]*\)=.*/\1/p' >>"$D/env"
n=$(grep -c -e "^$1 " -e "^$1\$" "$D/asked")
f="$D/said/$1.$n"
[ -f "$f" ] || f="$D/said/$1"
[ -f "$f.stderr" ] && cat "$f.stderr" >&2
[ -f "$f" ] || { echo "Usage: sh kuvo-install status|new|move|fresh [--app <bundle>] [--root <name>]" >&2; exit 2; }
if [ -f "$f.takes" ]; then while IFS= read -r line; do sleep "$(cat "$f.takes")"; printf '%s\n' "$line"; done <"$f"; else cat "$f"; fi
exit "$(cat "$f.exit" 2>/dev/null || echo 0)"
"#;

    pub struct Bundle {
        pub path: PathBuf,
    }

    impl Bundle {
        /// A bundle named `Kuvo.app` in `folder`, with bundle ID `id`, carrying a release
        /// whose installer is the stand-in, and a stand-in `kuvo-keys`.
        pub fn make(folder: &Path, id: &str) -> Bundle {
            let path = folder.join("Kuvo.app");
            let release = path.join("Contents/Resources/box-release");
            fs::create_dir_all(release.join("said")).unwrap();
            fs::create_dir_all(path.join("Contents/MacOS")).unwrap();
            fs::write(path.join("Contents/Info.plist"), format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>\n\t<key>CFBundleIdentifier</key>\n\t<string>{id}</string>\n</dict></plist>\n")).unwrap();
            fs::write(release.join("boxes.json"), "{}").unwrap();
            for (file, text) in [(release.join("kuvo-install"), SCRIPT), (path.join("Contents/MacOS/kuvo"), "#!/bin/sh\nexit 0\n"), (path.join("Contents/MacOS/kuvo-keys"), "#!/bin/sh\nexit 2\n")] {
                fs::write(&file, text).unwrap();
                #[cfg(unix)]
                fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            }
            Bundle { path }
        }

        /// The app's own program in it.
        pub fn executable(&self) -> PathBuf {
            self.path.join("Contents/MacOS/kuvo")
        }

        fn release(&self) -> PathBuf {
            self.path.join("Contents/Resources/box-release")
        }

        /// What the installer says when asked `verb`: these lines, then this exit. `nth`: only
        /// the nth time it's asked that (from 1); none: every time not said otherwise.
        pub fn says(&self, verb: &str, nth: Option<usize>, exit: i32, lines: &[&str]) -> &Bundle {
            let name = nth.map_or_else(|| verb.to_owned(), |nth| format!("{verb}.{nth}"));
            let said = self.release().join("said");
            fs::write(said.join(&name), lines.iter().map(|line| format!("{line}\n")).collect::<String>()).unwrap();
            fs::write(said.join(format!("{name}.exit")), exit.to_string()).unwrap();
            self
        }

        /// How long it takes for each line it says when asked `verb` (none: they're all there at once).
        pub fn takes(&self, verb: &str, secs: f32) -> &Bundle {
            fs::write(self.release().join("said").join(format!("{verb}.takes")), secs.to_string()).unwrap();
            self
        }

        /// What it also says on standard error when asked `verb`.
        pub fn complains(&self, verb: &str, words: &str) -> &Bundle {
            fs::write(self.release().join("said").join(format!("{verb}.stderr")), format!("{words}\n")).unwrap();
            self
        }

        /// How it was asked, each time: its arguments on a line.
        pub fn asked(&self) -> Vec<String> {
            fs::read_to_string(self.release().join("asked")).unwrap_or_default().lines().map(str::to_owned).collect()
        }

        /// Every `KUVO_*` variable it was ever started with.
        pub fn kuvo_variables(&self) -> Vec<String> {
            fs::read_to_string(self.release().join("env")).unwrap_or_default().lines().map(str::to_owned).collect()
        }
    }
}
