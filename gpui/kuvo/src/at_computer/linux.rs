//! Linux: the last input, from whichever of these the desktop has (Wayland's idle notices, GNOME's,
//! or X11's), and the lock, sleep and shutdown from logind. A desktop that has none of the first
//! doesn't say whether you're there.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry::WlRegistry, wl_seat::WlSeat};
use wayland_client::{Connection as Wayland, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{Event as Notice, ExtIdleNotificationV1};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use x11rb::connection::Connection as _;
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedFd, OwnedObjectPath};

use super::{Event, System, leaving};

/// Wayland says a pause this long; the last input was that long before.
const PAUSE: Duration = Duration::from_secs(10);

const LOGIND: &str = "org.freedesktop.login1";

pub struct Linux {
    input: Input,
    session: Option<Proxy<'static>>,
}

enum Input {
    /// Since when it's unused, as Wayland said.
    Wayland(Arc<Mutex<Option<Instant>>>),
    Gnome(Proxy<'static>),
    X11(RustConnection, u32),
    Unknown,
}

impl Linux {
    /// Connects to each: called on a thread of its own, as they may answer late.
    pub fn follow(tell: Sender<Event>) -> Linux {
        let session = Connection::system().and_then(|logind| follow_logind(&logind, &tell)).inspect_err(|error| eprintln!("This computer won’t say when it sleeps or locks: {error}")).ok();
        let input = if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty()) {
            wayland(tell.clone()).map(Input::Wayland).or_else(|| gnome(tell).map(Input::Gnome))
        } else {
            gnome(tell).map(Input::Gnome).or_else(|| x11().map(|(x11, root)| Input::X11(x11, root)))
        };
        Linux { input: input.unwrap_or(Input::Unknown), session }
    }
}

/// Hears sleep, shutdown and this session's lock, and gives the session.
fn follow_logind(logind: &Connection, tell: &Sender<Event>) -> zbus::Result<Proxy<'static>> {
    let manager = Proxy::new(logind, LOGIND, "/org/freedesktop/login1", "org.freedesktop.login1.Manager")?;
    for (signal, ends) in [("PrepareForSleep", false), ("PrepareForShutdown", true)] {
        let signals = manager.receive_signal(signal)?;
        let (manager, tell) = (manager.clone(), tell.clone());
        // (logind waits for whoever holds this, a few seconds at most.)
        let hold = move || -> Option<OwnedFd> { manager.call("Inhibit", &(if ends { "shutdown" } else { "sleep" }, "Kuvo", "Tells your other computers that you’re away", "delay")).ok() };
        thread::Builder::new().name("kuvo sleep".into()).spawn(move || {
            let mut held = hold();
            for signal in signals {
                match signal.body().deserialize::<bool>() {
                    Ok(true) => {
                        leaving(&tell, ends);
                        held = None;
                    }
                    Ok(false) => {
                        if held.is_none() {
                            held = hold();
                        }
                        let _ = tell.send(Event::Woke);
                    }
                    Err(_) => {}
                }
            }
        })?;
    }
    let path: OwnedObjectPath = manager.call("GetSession", &"auto").or_else(|_| manager.call("GetSession", &std::env::var("XDG_SESSION_ID").unwrap_or_default()))?;
    let session = Proxy::new(logind, LOGIND, path, "org.freedesktop.login1.Session")?;
    for name in ["LockedHint", "Active"] {
        let (session, tell) = (session.clone(), tell.clone());
        thread::Builder::new().name("kuvo lock".into()).spawn(move || {
            for _ in session.receive_property_changed::<bool>(name) {
                let _ = tell.send(Event::Locked(locked(&session)));
            }
        })?;
    }
    Ok(session)
}

fn locked(session: &Proxy<'_>) -> bool {
    session.get_property("LockedHint") == Ok(true) || session.get_property("Active") == Ok(false)
}

fn gnome(tell: Sender<Event>) -> Option<Proxy<'static>> {
    let desktop = Connection::session().ok()?;
    let monitor = Proxy::new(&desktop, "org.gnome.Mutter.IdleMonitor", "/org/gnome/Mutter/IdleMonitor/Core", "org.gnome.Mutter.IdleMonitor").ok()?;
    monitor.call::<_, _, u64>("GetIdletime", &()).ok()?;
    let fired = monitor.receive_signal("WatchFired").ok()?;
    thread::Builder::new()
        .name("kuvo input".into())
        .spawn(move || {
            for _ in fired {
                let _ = tell.send(Event::Used);
            }
        })
        .ok()?;
    Some(monitor)
}

fn x11() -> Option<(RustConnection, u32)> {
    let (x11, screen) = x11rb::connect(None).ok()?;
    let root = x11.setup().roots.get(screen)?.root;
    x11.screensaver_query_info(root).ok()?.reply().ok()?;
    Some((x11, root))
}

/// What hears Wayland's pauses.
struct Pauses {
    unused: Arc<Mutex<Option<Instant>>>,
    tell: Sender<Event>,
}

fn wayland(tell: Sender<Event>) -> Option<Arc<Mutex<Option<Instant>>>> {
    let wayland = Wayland::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<Pauses>(&wayland).ok()?;
    let handle = queue.handle();
    let notifier: ExtIdleNotifierV1 = globals.bind(&handle, 1..=2, ()).ok()?;
    let seat: WlSeat = globals.bind(&handle, 1..=1, ()).ok()?;
    let after = PAUSE.as_millis() as u32;
    // (The newer one counts a film playing as unused too.)
    if wayland_client::Proxy::version(&notifier) >= 2 {
        notifier.get_input_idle_notification(after, &seat, &handle, ());
    } else {
        notifier.get_idle_notification(after, &seat, &handle, ());
    }
    let unused = Arc::new(Mutex::new(None));
    let mut pauses = Pauses { unused: unused.clone(), tell };
    queue.roundtrip(&mut pauses).ok()?;
    thread::Builder::new().name("kuvo input".into()).spawn(move || while queue.blocking_dispatch(&mut pauses).is_ok() {}).ok()?;
    Some(unused)
}

impl Dispatch<ExtIdleNotificationV1, ()> for Pauses {
    fn event(pauses: &mut Self, _: &ExtIdleNotificationV1, notice: Notice, _: &(), _: &Wayland, _: &QueueHandle<Self>) {
        let unused = match notice {
            Notice::Idled => Instant::now().checked_sub(PAUSE),
            _ => None,
        };
        *pauses.unused.lock().unwrap_or_else(PoisonError::into_inner) = unused;
        if unused.is_none() {
            let _ = pauses.tell.send(Event::Used);
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Pauses {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as wayland_client::Proxy>::Event, _: &GlobalListContents, _: &Wayland, _: &QueueHandle<Self>) {}
}

delegate_noop!(Pauses: ignore WlSeat);
delegate_noop!(Pauses: ignore ExtIdleNotifierV1);

impl System for Linux {
    fn idle(&self) -> Option<Duration> {
        match &self.input {
            Input::Wayland(unused) => Some(unused.lock().unwrap_or_else(PoisonError::into_inner).map_or(Duration::ZERO, |since| since.elapsed())),
            Input::Gnome(monitor) => monitor.call("GetIdletime", &()).ok().map(Duration::from_millis),
            Input::X11(x11, root) => Some(Duration::from_millis(x11.screensaver_query_info(*root).ok()?.reply().ok()?.ms_since_user_input.into())),
            Input::Unknown => None,
        }
    }

    fn locked(&self) -> bool {
        self.session.as_ref().is_some_and(locked)
    }

    fn tells_when_used(&self) -> bool {
        match &self.input {
            Input::Wayland(_) => true,
            Input::Gnome(monitor) => monitor.call::<_, _, u32>("AddUserActiveWatch", &()).is_ok(),
            Input::X11(..) | Input::Unknown => false,
        }
    }
}
