//! The facts the signed Mac helper writes for clients. This service only reads
//! those observations and keeps the user's decision to be asked later.
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

mod asks;
pub use asks::MacAsks;

use crate::integrations::host::HostInterface;
use http::StatusCode;
use kuvo_protocol::{
    json::{Null, Nullable},
    routes::{
        get_kuvo_box_permissions as read, post_kuvo_box_permissions as later,
        types::{
            GetKuvoBoxPermissionsStatus200Copy as Copied,
            GetKuvoBoxPermissionsStatus200CopyState as CopyState,
            GetKuvoBoxPermissionsStatus200ListItem as Row,
            GetKuvoBoxPermissionsStatus200ListItemId as WireId,
            GetKuvoBoxPermissionsStatus200ListItemMissing as Missing,
        },
    },
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

const HELPER: &str = "Kuvo Helper";
const HAND: &str = "Drag Kuvo Helper into the list in System Settings, then switch it on.";
const UNKNOWN: &str = "Kuvo Helper hasn’t said yet.";
/// How long a permission is waited for before its row says what to do where System Settings doesn't
/// list Kuvo Helper: longer than switching it on takes. And how long that wait counts.
const MISSING_AFTER: Duration = Duration::from_secs(20);
const WAITED: Duration = Duration::from_secs(600);
/// How long Kuvo Helper has to ask macOS: five seconds for its copy in Kuvo.app, two for one that has to
/// be ended, five for itself, and some to say how it went.
const ASKS_WITHIN: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
enum Permission {
    ScreenRecording,
    Accessibility,
    FullDiskAccess,
}
impl Permission {
    const ALL: [Self; 3] = [
        Self::ScreenRecording,
        Self::Accessibility,
        Self::FullDiskAccess,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::ScreenRecording => "screenRecording",
            Self::Accessibility => "accessibility",
            Self::FullDiskAccess => "fullDiskAccess",
        }
    }
    /// The System Settings pane it's allowed in.
    fn settings(self) -> &'static str {
        match self {
            Self::ScreenRecording => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Self::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
            Self::FullDiskAccess => {
                "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles"
            }
        }
    }
    /// Whether macOS offers to quit Kuvo Helper and open it again once it's switched on.
    fn reopens(self) -> bool {
        self != Self::Accessibility
    }
    /// What to do in the list System Settings shows, while it's waited for. After a `a_while` also what
    /// to do if it's on there: macOS may have kept another build's entry, which it says to nobody
    /// (docs/architecture/mac-permissions.md).
    fn waiting(self, administrator: bool, a_while: bool) -> String {
        let mut line = String::from("Switch on Kuvo Helper in the list.");
        if a_while {
            line.push_str(" If it’s on already, take it out with −, then press Open Again.");
        }
        if self.reopens() {
            line.push_str(" If macOS offers Quit & Reopen, choose it.");
        }
        if !administrator {
            line.push_str(" macOS asks for an administrator’s name and password.");
        }
        line
    }
    fn row(self, allowed: Option<bool>, put_off: bool, administrator: bool, waited: Option<Duration>) -> Row {
        let (id, name, line) = match self {
            Self::ScreenRecording => (
                WireId::ScreenRecording,
                "Screen Recording",
                "For agents that look at the screen.",
            ),
            Self::Accessibility => (
                WireId::Accessibility,
                "Accessibility",
                "For agents that click and type in other apps.",
            ),
            Self::FullDiskAccess => (
                WireId::FullDiskAccess,
                "Files",
                "For agents that work with your files anywhere on this Mac.",
            ),
        };
        let a_while = allowed != Some(true) && waited.is_some_and(|waited| (MISSING_AFTER..WAITED).contains(&waited));
        Row {
            id,
            name: name.into(),
            line: line.into(),
            settings: self.settings().into(),
            allowed: nullable(allowed),
            asks: allowed == Some(false) && !put_off,
            // COMPAT(0.8.0): [review 2027-03-26] an app from before `waitingLine` has nothing asked of macOS: it shows a tile
            // to drag, with this line. Both go once no app is from before 0.8.0.
            by_hand: true,
            by_hand_line: HAND.into(),
            waiting_line: Some(self.waiting(administrator, a_while)),
            missing: a_while.then(|| Missing {
                line: "Not there?".into(),
                link: "Drag it in from the Finder.".into(),
            }),
            // (Asked before Kuvo Helper last started, it isn't waited for any more: `serve` starts with it.)
            reopens: (allowed == Some(true) && waited.is_some() && self.reopens()).then_some(true),
            unknown_line: UNKNOWN.into(),
        }
    }
}
pub use kuvo_protocol::settings_pages::computer::AtScreen;

/// This Mac's screen, as Kuvo opens a System Settings pane on it: the one seam to macOS.
pub trait Screen: Send + Sync {
    /// Who is at the screen; none where it can't be told.
    fn at_screen(&self) -> Option<AtScreen>;
    /// Opens one of System Settings' own addresses (`x-apple.systempreferences:…`) here.
    fn open(&self, address: &str) -> std::io::Result<()>;
    /// Select the local Helper in the Finder when it isn't listed.
    fn reveal(&self, _bundle: &Path) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
}

/// This Mac's own screen.
pub fn screen() -> Arc<dyn Screen> {
    Arc::new(platform::OwnScreen)
}

/// A Mac joined as a machine can still offer Files through its own Helper.
pub(crate) fn machine_helper(home: &Path) -> bool {
    #[cfg(feature = "agent-runtime-fixture")]
    if fixture::active(home) { return true; }
    cfg!(target_os = "macos") && (home.join("run/machine-helper").exists() || platform::machine_available(home))
}

/// The System Settings pane each permission is allowed in, by its id (`fullDiskAccess`): only
/// these, never an address someone sends.
pub fn pane(id: &str) -> Option<&'static str> {
    Permission::ALL
        .into_iter()
        .find(|permission| permission.name() == id)
        .map(Permission::settings)
}

fn nullable<T>(value: Option<T>) -> Nullable<T> {
    value.map_or(Nullable::Null(Null), Nullable::Value)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    None,
    OwnMac,
    Machine,
}
impl Kind {
    fn permissions(self) -> &'static [Permission] {
        match self {
            Self::None => &[],
            Self::OwnMac => &Permission::ALL,
            Self::Machine => &[Permission::FullDiskAccess],
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Observation {
    v: u32,
    pid: u32,
    started: f64,
    observed_at: f64,
    #[serde(default)]
    screen_recording: Value,
    #[serde(default)]
    accessibility: Value,
    #[serde(default)]
    full_disk_access: Value,
}
impl Observation {
    fn allowed(&self, permission: Permission) -> Option<bool> {
        match permission {
            Permission::ScreenRecording => &self.screen_recording,
            Permission::Accessibility => &self.accessibility,
            Permission::FullDiskAccess => &self.full_disk_access,
        }
        .as_bool()
    }
}

#[derive(Default, Deserialize, Serialize)]
struct Later {
    later: BTreeSet<String>,
}

/// What Kuvo Helper says became of having its copy in Kuvo.app ask macOS. None from one that doesn't say
/// (from before it could), or says what this doesn't know.
fn copied(answer: &Map<String, Value>) -> Option<Copied> {
    let said = answer.get("copy")?;
    Some(Copied {
        state: match said["state"].as_str()? {
            "asked" => CopyState::Asked,
            "missing" => CopyState::Missing,
            "private" => CopyState::Private,
            "foreign" => CopyState::Foreign,
            "failed" => CopyState::Failed,
            _ => return None,
        },
        why: said["why"].as_str().map(str::to_owned),
    })
}

struct Service {
    home: PathBuf,
    own_mac: bool,
    host: Option<HostInterface>,
    // Two clients changing Not Now cannot overwrite each other's decisions.
    disk: Mutex<()>,
    /// Since when each is waited for in System Settings.
    asked: Mutex<Vec<(Permission, Instant)>>,
    /// What became of the copy of Kuvo Helper in Kuvo.app, when macOS was last asked.
    copy: Mutex<Option<Copied>>,
}
impl Service {
    /// How long ago `permission` was first waited for, since Kuvo Helper started.
    fn waited(&self, permission: Permission) -> Option<Duration> {
        let asked = self.asked.lock().ok()?;
        asked.iter().find(|(each, _)| *each == permission).map(|(_, since)| since.elapsed())
    }
    /// It's waited for from now, or still is (Open Again starts no new wait).
    fn waits(&self, permission: Permission) {
        if self.waited(permission).is_none_or(|waited| waited >= WAITED)
            && let Ok(mut asked) = self.asked.lock()
        {
            asked.retain(|(each, _)| *each != permission);
            asked.push((permission, Instant::now()));
        }
    }
    fn kind(&self) -> Kind {
        #[cfg(feature = "agent-runtime-fixture")]
        if fixture::active(&self.home) { return fixture::kind(&self.home); }
        if !cfg!(target_os = "macos")
            || crate::config::started_by_mac_app(&self.home)
        {
            return Kind::None;
        }
        if self.own_mac {
            Kind::OwnMac
        } else if machine_helper(&self.home) {
            Kind::Machine
        } else {
            Kind::None
        }
    }
    fn note(&self, kind: Kind) -> Option<Observation> {
        #[cfg(feature = "agent-runtime-fixture")]
        if fixture::active(&self.home) { return fixture::note(&self.home); }
        let note: Observation =
            serde_json::from_slice(&fs::read(self.home.join("run/permissions.json")).ok()?).ok()?;
        // Keep fractional milliseconds and reject a pre-epoch clock for this observation.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_secs_f64()
            * 1000.;
        let age = now - note.observed_at;
        let max_age = if kind == Kind::OwnMac {
            75_000.
        } else {
            12_000.
        };
        if note.v != 1
            || note.pid <= 1
            || !(0. ..=max_age).contains(&age)
            || !platform::wrote_it(note.pid, note.started)
        {
            return None;
        }
        if kind == Kind::OwnMac
            && !(note.screen_recording.is_boolean() && note.accessibility.is_boolean())
        {
            return None;
        }
        if kind == Kind::Machine && !platform::machine_writer(&self.home, note.pid) {
            return None;
        }
        Some(note)
    }
    fn later_path(&self) -> PathBuf {
        self.home.join("box/permissions-later.json")
    }
    fn put_off(&self) -> Later {
        let value: Value = fs::read(self.later_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        Later {
            later: value["later"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        }
    }
    fn keep_later(&self, later: &Later) -> std::io::Result<()> {
        if later.later.is_empty() {
            match fs::remove_file(self.later_path()) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        } else {
            kuvo_store::files::write_secret(&self.later_path(), &serde_json::to_vec(later)?)
        }
    }
    fn answer(&self, asked: Option<Permission>) -> Result<read::Status200, Refusal> {
        let _disk = self.disk.lock().map_err(|_| unkept())?;
        let kind = self.kind();
        let applies = kind != Kind::None;
        let permissions = kind.permissions();
        let note = applies.then(|| self.note(kind)).flatten();
        let allowed = |permission| {
            permissions
                .contains(&permission)
                .then(|| note.as_ref().and_then(|note| note.allowed(permission)))
                .flatten()
        };
        let mut later = if applies {
            self.put_off()
        } else {
            Later::default()
        };
        if note.is_some() {
            let size = later.later.len();
            later.later.retain(|id| {
                Permission::ALL
                    .iter()
                    .any(|permission| permission.name() == id && allowed(*permission) != Some(true))
            });
            if later.later.len() != size {
                let _ = self.keep_later(&later);
            }
        }
        if let Some(permission) = asked {
            self.applies(permission)?;
            later.later.insert(permission.name().into());
            self.keep_later(&later).map_err(|_| unkept())?;
            if allowed(permission) == Some(true) {
                later.later.remove(permission.name());
                let _ = self.keep_later(&later);
            }
        }
        let administrator = platform::administers();
        Ok(read::Status200 {
            applies,
            name: nullable(applies.then(|| HELPER.into())),
            known: permissions
                .iter()
                .any(|permission| allowed(*permission).is_some()),
            screen_recording: nullable(allowed(Permission::ScreenRecording)),
            accessibility: nullable(allowed(Permission::Accessibility)),
            bundle: nullable(applies.then(|| {
                self.home
                    .join("bin/Kuvo Helper.app")
                    .to_string_lossy()
                    .into_owned()
            })),
            copy: applies.then(|| self.copy.lock().ok()?.clone()).flatten(),
            list: permissions
                .iter()
                .map(|&permission| {
                    permission.row(allowed(permission), later.later.contains(permission.name()), administrator, self.waited(permission))
                })
                .collect(),
        })
    }
    /// Has Kuvo Helper do one thing, as the program macOS knows. (One that can't, or is from before
    /// it could, leaves things as they are: what it says next is what counts.)
    async fn tell_helper(&self, what: &str, given: Value, within: Duration) -> Option<Map<String, Value>> {
        let interface = self.host.as_ref()?;
        let host = interface.app_host().ok()??;
        tokio::time::timeout(within, interface.ask_host(&host, what, &given, true)).await.ok()?.ok()?
    }
    /// Has Kuvo Helper ask macOS for `permission`: macOS lists only a program that asked, so its
    /// list in System Settings is opened after this.
    async fn ask(self: Arc<Self>, permission: Permission) -> Result<read::Status200, Refusal> {
        self.applies(permission)?;
        self.waits(permission);
        // (With where Kuvo.app is: the copy of Kuvo Helper in it is what macOS lists for everyone on
        // this Mac, docs/architecture/mac-permissions.md.)
        let app = crate::mac_app::read(&self.home.join("run")).and_then(|app| app.desktop);
        let registered = app.is_some();
        let answer = self.tell_helper("permissions/ask", json!({ "permission": permission, "app": app }), ASKS_WITHIN).await;
        let copy = if registered { answer.as_ref().and_then(copied) } else { Some(Copied { state: CopyState::Unregistered, why: None }) };
        if let Some(copy) = copy.as_ref().filter(|copy| copy.state != CopyState::Asked) {
            eprintln!("Kuvo Helper's copy in Kuvo.app didn't ask macOS for {}: {:?} {}", permission.name(), copy.state, copy.why.as_deref().unwrap_or_default());
        }
        if let Ok(mut kept) = self.copy.lock() {
            *kept = copy;
        }
        self.read(None).await
    }
    fn applies(&self, permission: Permission) -> Result<(), Refusal> {
        let kind = self.kind();
        let why = if kind == Kind::None {
            "Nothing on this computer needs macOS's permission."
        } else if !kind.permissions().contains(&permission) {
            "This permission doesn’t apply to Kuvo on this computer."
        } else {
            return Ok(());
        };
        Err(Refusal::new(StatusCode::CONFLICT, why))
    }
    async fn read(self: Arc<Self>, later: Option<Permission>) -> Result<read::Status200, Refusal> {
        if later.is_none() {
            self.tell_helper("permissions", json!({}), Duration::from_secs(2)).await;
        }
        tokio::task::spawn_blocking(move || self.answer(later))
            .await
            .map_err(|_| unkept())?
    }
}
fn unkept() -> Refusal {
    Refusal::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Kuvo couldn't keep that on this Mac. Try again.",
    )
}

#[cfg(feature = "agent-runtime-fixture")]
mod fixture;

pub fn register(registry: &mut Registry, home: &Path, is_mac: bool, name: impl Fn() -> String + Send + Sync + 'static) -> MacAsks {
    let own_mac = cfg!(target_os = "macos") && crate::config::is_own_home_mac(home, is_mac);
    let screen = screen();
    #[cfg(feature = "agent-runtime-fixture")]
    let (own_mac, screen) = if fixture::active(home) {
        (false, Arc::new(fixture::Display(home.to_owned())) as Arc<dyn Screen>)
    } else { (own_mac, screen) };
    let service = Arc::new(Service {
        home: home.to_owned(),
        own_mac,
        host: own_mac.then(|| HostInterface::for_home(home, is_mac)),
        disk: Mutex::new(()),
        asked: Mutex::default(),
        copy: Mutex::default(),
    });
    let asks = MacAsks::new(service.clone(), screen, name);
    let reading = service.clone();
    registry.register::<read::Spec, _, _>(Access::Any, move |_| {
        let reading = reading.clone();
        async move { Ok(RouteReply::json::<200>(reading.read(None).await?)) }
    });
    registry.register::<later::Spec, _, _>(Access::Any, move |call| {
        let service = service.clone();
        async move {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            enum Asked {
                Later(Permission),
                Ask(Permission),
            }
            let asked: Asked = serde_json::from_slice(&call.request.body).map_err(|_| {
                Refusal::new(
                    StatusCode::BAD_REQUEST,
                    "Say which permission to ask for, or to ask about later.",
                )
            })?;
            Ok(RouteReply::json::<200>(match asked {
                Asked::Later(permission) => service.read(Some(permission)).await?,
                Asked::Ask(permission) => service.ask(permission).await?,
            }))
        }
    });
    asks
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use kuvo_os::{platform::Account, process::ProcessIdentity};

    pub(super) struct OwnScreen;
    impl Screen for OwnScreen {
        fn at_screen(&self) -> Option<AtScreen> {
            use std::os::unix::fs::MetadataExt;
            // (The console belongs to whoever is at the screen; root, at the login window.)
            let owner = fs::metadata("/dev/console").ok()?.uid();
            Some(if owner == 0 {
                AtScreen::Nobody
            } else if Some(owner) == kuvo_os::platform::user_id() {
                AtScreen::You
            } else {
                AtScreen::Someone
            })
        }
        fn reveal(&self, bundle: &Path) -> std::io::Result<()> {
            let status = std::process::Command::new("/usr/bin/open").arg("-R").arg(bundle).status()?;
            if status.success() { Ok(()) } else { Err(std::io::Error::other("Finder didn't open.")) }
        }
        fn open(&self, address: &str) -> std::io::Result<()> {
            let opened = std::process::Command::new("/usr/bin/open")
                .arg(address)
                .stdin(std::process::Stdio::null())
                .output()?;
            if opened.status.success() {
                Ok(())
            } else {
                Err(std::io::Error::other(
                    String::from_utf8_lossy(&opened.stderr).trim().to_owned(),
                ))
            }
        }
    }
    pub(super) use kuvo_os::platform::administers;
    fn process(pid: u32) -> Option<(ProcessIdentity, String)> {
        if pid <= 1 {
            return None;
        }
        let identity = ProcessIdentity::read(pid).ok()??;
        let output = std::process::Command::new("/bin/ps")
            .args(["-ww", "-o", "uid=,command=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let (uid, command) = text.trim().split_once(char::is_whitespace)?;
        if uid.parse::<u32>().ok()? != kuvo_os::platform::user_id()?
            || ProcessIdentity::read(pid).ok()?? != identity
        {
            return None;
        }
        Some((identity, command.trim().into()))
    }
    pub(super) fn wrote_it(pid: u32, began: f64) -> bool {
        process(pid)
            .and_then(|(identity, _)| {
                identity
                    .start_identity
                    .split(':')
                    .next()?
                    .parse::<f64>()
                    .ok()
            })
            .is_some_and(|started| (started - began).abs() <= 3.)
    }
    pub(super) fn machine_available(home: &Path) -> bool {
        let bundle = home.join("bin/Kuvo Helper.app");
        if !bundle.join("Contents/MacOS/Kuvo Helper").is_file() {
            return false;
        }
        let real = Account::current()
            .ok()
            .and_then(|account| account.home.join(".kuvo-code").canonicalize().ok())
            .is_some_and(|real| home.canonicalize().is_ok_and(|home| home == real));
        let tools = std::env::var_os("KUVO_TEST_UNINSTALL_TOOLS")
            .map(PathBuf::from)
            .is_some_and(|path| path.is_absolute());
        (real || tools)
            && fs::read_to_string(bundle.join("Contents/Info.plist"))
                .ok()
                .and_then(|plist| {
                    plist
                        .split_once("<key>KuvoHelperKeepsMachine</key>")
                        .map(|(_, tail)| tail.trim_start().replace(' ', "").starts_with("<true/>"))
                })
                .unwrap_or(false)
    }
    pub(super) fn machine_writer(home: &Path, pid: u32) -> bool {
        let helper = home.join("bin/Kuvo Helper.app/Contents/MacOS/Kuvo Helper");
        let keeper = || {
            let kept = fs::read_to_string(home.join("run/machine-keeper")).ok()?;
            let mut pids = kept.split_whitespace();
            let keeper = pids.next()?.parse::<u32>().ok()?;
            let helper_pid = pids.next()?.parse::<u32>().ok()?;
            let saved = fs::read_to_string(home.join("run/box.pid"))
                .ok()?
                .trim()
                .parse::<u32>()
                .ok()?;
            if keeper != saved {
                return None;
            }
            let (_, command) = process(keeper)?;
            if !command.contains(&format!("{} keep", home.join("bin/kuvo-start").display())) {
                return None;
            }
            let (_, command) = process(helper_pid)?;
            command
                .contains(&format!("{} keep-machine", helper.display()))
                .then_some(helper_pid)
        };
        if let Some(keeper) = keeper() {
            return keeper == pid;
        }
        process(pid).is_some_and(|(_, command)| {
            command.contains(&format!("{} watch-machine", helper.display()))
        })
    }
}
#[cfg(not(target_os = "macos"))]
mod platform {
    use super::*;
    pub(super) struct OwnScreen;
    impl Screen for OwnScreen {
        fn at_screen(&self) -> Option<AtScreen> {
            None
        }
        fn open(&self, _: &str) -> std::io::Result<()> {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "only a Mac has System Settings",
            ))
        }
    }
    pub(super) fn administers() -> bool {
        true
    }
    pub(super) fn wrote_it(_: u32, _: f64) -> bool {
        false
    }
    pub(super) fn machine_available(_: &Path) -> bool {
        false
    }
    pub(super) fn machine_writer(_: &Path, _: u32) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_says_what_to_do_where_the_list_lacks_the_helper_only_once_its_waited_a_while() {
        let missing = |allowed, waited: Option<u64>| Permission::Accessibility.row(allowed, false, true, waited.map(Duration::from_secs)).missing;
        assert!(missing(Some(false), None).is_none() && missing(Some(false), Some(19)).is_none());
        for allowed in [Some(false), None] {
            let said = missing(allowed, Some(20)).unwrap();
            assert_eq!((said.line.as_str(), said.link.as_str()), ("Not there?", "Drag it in from the Finder."));
        }
        assert!(missing(Some(true), Some(60)).is_none(), "never beside one that's on");
        assert!(missing(Some(false), Some(600)).is_none(), "given up on");
    }

    /// It can be on in System Settings and refused all the same, where macOS kept the entry of another
    /// build: nothing says so, so the row says what to do in that case, once it has waited a while.
    #[test]
    fn one_waited_for_a_while_says_what_to_do_where_its_on_already() {
        let line = |permission: Permission, waited: Option<u64>| permission.row(Some(false), false, true, waited.map(Duration::from_secs)).waiting_line.unwrap();
        for permission in Permission::ALL {
            for waited in [None, Some(19), Some(600)] {
                assert!(!line(permission, waited).contains('−'), "{waited:?}");
            }
            let said = line(permission, Some(20));
            assert!(said.starts_with("Switch on Kuvo Helper in the list. If it’s on already, take it out with −, then press Open Again."), "{said}");
            assert_eq!(said.contains("Quit & Reopen"), permission.reopens(), "{said}");
        }
        assert!(Permission::Accessibility.row(Some(false), false, false, Some(Duration::from_secs(20))).waiting_line.unwrap().ends_with("macOS asks for an administrator’s name and password."));
    }

    #[test]
    fn one_allowed_while_waited_for_says_macos_still_asks_to_quit_and_reopen() {
        let reopens = |permission: Permission, allowed, waited: Option<u64>| permission.row(Some(allowed), false, true, waited.map(Duration::from_secs)).reopens;
        for permission in [Permission::ScreenRecording, Permission::FullDiskAccess] {
            assert_eq!(reopens(permission, true, Some(5)), Some(true));
            assert_eq!(reopens(permission, false, Some(5)), None);
            assert_eq!(reopens(permission, true, None), None, "started again since, or allowed long ago");
        }
        assert_eq!(reopens(Permission::Accessibility, true, Some(5)), None, "macOS never offers it for this one");
    }

    #[test]
    fn opening_the_list_again_goes_on_with_the_same_wait() {
        let service = Service { home: PathBuf::new(), own_mac: true, host: None, disk: Mutex::new(()), asked: Mutex::default(), copy: Mutex::default() };
        assert_eq!(service.waited(Permission::Accessibility), None);
        let began = Instant::now().checked_sub(Duration::from_secs(30)).unwrap();
        service.asked.lock().unwrap().push((Permission::Accessibility, began));
        service.waits(Permission::Accessibility);
        assert!(service.waited(Permission::Accessibility).unwrap() >= Duration::from_secs(30));
        assert_eq!(service.waited(Permission::ScreenRecording), None, "each has its own");
        // One given up on begins again.
        service.asked.lock().unwrap()[0].1 = began.checked_sub(WAITED).unwrap();
        service.waits(Permission::Accessibility);
        assert!(service.waited(Permission::Accessibility).unwrap() < Duration::from_secs(5));
    }
}
