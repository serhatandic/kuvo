//! The facts the signed Mac helper writes for clients. This service only reads
//! those observations and keeps the user's decision to be asked later.
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::integrations::host::HostInterface;
use http::StatusCode;
use kuvo_protocol::{
    json::{Null, Nullable},
    routes::{
        get_kuvo_box_permissions as read, post_kuvo_box_permissions as later,
        types::{
            GetKuvoBoxPermissionsStatus200ListItem as Row,
            GetKuvoBoxPermissionsStatus200ListItemId as WireId,
        },
    },
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const HELPER: &str = "Kuvo Helper";
const HAND: &str = "Drag Kuvo Helper into the list in System Settings, then switch it on.";
const UNKNOWN: &str = "Kuvo Helper hasn’t said yet.";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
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
    fn row(self, allowed: Option<bool>, put_off: bool) -> Row {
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
        Row {
            id,
            name: name.into(),
            line: line.into(),
            settings: self.settings().into(),
            allowed: nullable(allowed),
            asks: allowed == Some(false) && !put_off,
            by_hand: true,
            by_hand_line: HAND.into(),
            unknown_line: UNKNOWN.into(),
        }
    }
}
/// Who is at this Mac's screen, as macOS says (the owner of its console).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AtScreen {
    /// This account: what Kuvo opens shows on the screen.
    You,
    /// Nobody: the Mac is at its login window.
    Nobody,
    /// Another account: what Kuvo opens stays out of sight, in this account's session.
    Someone,
}

/// This Mac's screen, as Kuvo opens a System Settings pane on it: the one seam to macOS.
pub trait Screen: Send + Sync {
    /// Who is at the screen; none where it can't be told.
    fn at_screen(&self) -> Option<AtScreen>;
    /// Opens one of System Settings' own addresses (`x-apple.systempreferences:…`) here.
    fn open(&self, address: &str) -> std::io::Result<()>;
}

/// This Mac's own screen.
pub fn screen() -> Arc<dyn Screen> {
    Arc::new(platform::OwnScreen)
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

struct Service {
    home: PathBuf,
    own_mac: bool,
    host: Option<HostInterface>,
    // Two clients changing Not Now cannot overwrite each other's decisions.
    disk: Mutex<()>,
}
impl Service {
    fn kind(&self) -> Kind {
        if !cfg!(target_os = "macos")
            || crate::config::started_by_mac_app(&self.home)
        {
            return Kind::None;
        }
        if self.own_mac {
            Kind::OwnMac
        } else if self.home.join("run/machine-helper").exists()
            || platform::machine_available(&self.home)
        {
            Kind::Machine
        } else {
            Kind::None
        }
    }
    fn note(&self, kind: Kind) -> Option<Observation> {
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
            if !applies {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "Nothing on this computer needs macOS's permission.",
                ));
            }
            if !permissions.contains(&permission) {
                return Err(Refusal::new(
                    StatusCode::CONFLICT,
                    "This permission doesn’t apply to Kuvo on this computer.",
                ));
            }
            later.later.insert(permission.name().into());
            self.keep_later(&later).map_err(|_| unkept())?;
            if allowed(permission) == Some(true) {
                later.later.remove(permission.name());
                let _ = self.keep_later(&later);
            }
        }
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
            list: permissions
                .iter()
                .map(|&permission| {
                    permission.row(allowed(permission), later.later.contains(permission.name()))
                })
                .collect(),
        })
    }
    async fn read(self: Arc<Self>, later: Option<Permission>) -> Result<read::Status200, Refusal> {
        if later.is_none()
            && let Some(interface) = &self.host
            && let Ok(Some(host)) = interface.app_host()
        {
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                interface.ask_host(&host, "permissions", &json!({}), true),
            )
            .await;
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

pub fn register(registry: &mut Registry, home: &Path, is_mac: bool) {
    let own_mac = cfg!(target_os = "macos") && crate::config::is_own_home_mac(home, is_mac);
    let service = Arc::new(Service {
        home: home.to_owned(),
        own_mac,
        host: own_mac.then(|| HostInterface::for_home(home, is_mac)),
        disk: Mutex::new(()),
    });
    let reading = service.clone();
    registry.register::<read::Spec, _, _>(Access::Any, move |_| {
        let reading = reading.clone();
        async move { Ok(RouteReply::json::<200>(reading.read(None).await?)) }
    });
    registry.register::<later::Spec, _, _>(Access::Any, move |call| {
        let service = service.clone();
        async move {
            #[derive(Deserialize)]
            struct Asked {
                later: Permission,
            }
            let asked: Asked = serde_json::from_slice(&call.request.body).map_err(|_| {
                Refusal::new(
                    StatusCode::BAD_REQUEST,
                    "Say which permission to ask about later.",
                )
            })?;
            Ok(RouteReply::json::<200>(
                service.read(Some(asked.later)).await?,
            ))
        }
    });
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
        let real = Account::current()
            .ok()
            .and_then(|account| account.home.join(".kuvo-code").canonicalize().ok())
            .is_some_and(|real| home.canonicalize().is_ok_and(|home| home == real));
        let tools = std::env::var_os("KUVO_TEST_UNINSTALL_TOOLS")
            .map(PathBuf::from)
            .is_some_and(|path| path.is_absolute());
        let bundle = home.join("bin/Kuvo Helper.app");
        (real || tools)
            && bundle.join("Contents/MacOS/Kuvo Helper").is_file()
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
