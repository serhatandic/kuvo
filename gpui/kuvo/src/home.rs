//! The window's root: your boxes ([`kuvo_box::boxes::Boxes`]) and the one workspace that shows
//! all your computers, on the nearest box (this computer's). Its lists are the setup's, as that
//! box says them; a session, bot or file on another computer opens in it through that computer's
//! box. There's no computer to pick. Only on a computer with no box of its own is the window
//! another computer's, picked as it first opens.
//!
//! It decides nothing: which computers are yours, how each stands and whether this app is paired
//! are `Boxes`' facts.

use std::collections::HashMap;

use std::time::Duration;

use gpui::{App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, Subscription, Task, Window, div};
use kuvo_ui::ActiveTheme as _;
use kuvo_box::BoxClient;
use kuvo_box::boxes::{Boxes, Pairing, Row};

use crate::notifications::{Effects, Notifier, Open};
use crate::workspace::{Switch, Workspace};

/// What the switcher draws: your computers with how this app stands with each, which one the
/// window shows, and how the app's pairing stands.
#[derive(Clone, Debug, PartialEq)]
pub struct Switching {
    pub rows: Vec<Row>,
    /// The key of the computer shown (none: the nearest, before its box said its key).
    pub shown: Option<String>,
    pub pairing: Pairing,
    /// The setup's update to its accepted release, as the box that lists your computers says it
    /// (none: no release to update to, or that box is older).
    pub fleet: Option<kuvo_box::areas::FleetUpdateSummary>,
}

/// What the window around your computers is told.
pub enum HomeEvent {
    /// This computer's last setup was wiped: its installer is asked again (`Launch`).
    Reinstall,
}

impl gpui::EventEmitter<HomeEvent> for Home {}

pub struct Home {
    boxes: Boxes,
    live: bool,
    /// Each computer's workspace, by its key ("" for the nearest box's).
    workspaces: HashMap<String, (Entity<Workspace>, Subscription)>,
    /// Which client each computer's workspace was made with ([`Boxes::client_made`]).
    made: HashMap<String, u64>,
    shown: String,
    now: Option<f64>,
    /// This device's notifications and Dock count, from every computer it reaches.
    notifier: Entity<Notifier>,
    _watch: Option<Task<()>>,
    /// Whether this computer's own Kuvo shows in its menu bar (its box's `kuvo/box/at-work`
    /// `applies`), so quitting leaves it at work there: the first Quit's note says so. Not known
    /// (its box not reached yet): no note.
    in_menu_bar: Option<bool>,
    /// The newer Kuvo version on this Mac the app last looked for its own update for (`appCheck`).
    app_checked: Option<String>,
    _menu_bar: Option<Task<()>>,
    /// The first Quit's note, while it's shown (`quit_note`), and what had focus before it.
    quit_note: Option<FocusHandle>,
    focused_before: Option<FocusHandle>,
    /// The first-launch note about anonymous usage (`usage_note`): whether this computer's box
    /// says it's due (`noteDue`), its words and link, whether it's drawn and has the pointer over
    /// it, and how much of its time is left (counted by `_usage_clock` only while it's looked at).
    /// It waits for the first run and What's New to end, following the workspace meanwhile
    /// (`_usage_waits`).
    usage_note_due: bool,
    usage_note_words: Option<kuvo_box::settings::UsageNote>,
    usage_note_list: Option<String>,
    usage_note_drawn: bool,
    usage_note_hovered: bool,
    usage_note_left: Duration,
    _usage_note: Option<Task<()>>,
    _usage_clock: Option<Task<()>>,
    _usage_waits: Option<Subscription>,
    /// What the app asks its box once at launch, asked again as the box comes back on another
    /// version (it updated under the app: an answer from before the update is the old box's). Its
    /// version as last listed; the usage note's: whether the box is asked now, the version it was
    /// asked on, the one its answer was given on, whether that answer was from a box before the
    /// note (no `note`), and whether the note was drawn and ended this launch (never again then).
    box_version: Option<String>,
    usage_follows: bool,
    usage_asking: bool,
    usage_asked_on: Option<String>,
    usage_answered_on: Option<Option<String>>,
    usage_before_note: bool,
    usage_settled: bool,
    _notifier: Subscription,
    /// The computer the window showed last time (`yours::Place`), shown again once your
    /// computers' list says whether it's reached; nothing's drawn meanwhile (not another
    /// computer's window first).
    restoring: Option<String>,
    window_handle: gpui::AnyWindowHandle,
    _restoring: Option<Task<()>>,
    /// A link to another computer (`kuvo-code://open`) that came before this app reaches it (as the
    /// app opens for it, or while it's being reached): shown once it is, waited for at most
    /// `RESTORE_WAITS_AT_MOST`, as the computer shown last time is.
    opening: Option<Open>,
    _opening: Option<Task<()>>,
    /// When the window was last used: a key, a click, a scroll or the pointer moved in it.
    used: std::rc::Rc<std::cell::Cell<std::time::Instant>>,
    /// Waiting for a quiet moment to restart into the version that's ready.
    _restarts: Option<Task<()>>,
    _restart_follows: Vec<Subscription>,
}

/// How long the window waits for your computers' list before it opens on the nearest instead
/// of the computer it showed last time.
const RESTORE_WAITS_AT_MOST: Duration = Duration::from_secs(3);

/// The usage note's time is counted in these steps.
const USAGE_NOTE_TICK: Duration = Duration::from_secs(1);

/// How long the window in front isn't used before the app restarts into a version that's ready.
pub const QUIET: Duration = Duration::from_secs(60);
/// How often it's looked at whether it's a quiet moment, while a version waits for one.
const QUIET_LOOKS: Duration = Duration::from_secs(5);

/// How long after the window is there the app counts as open at the latest: a window nobody can see (the
/// screen is locked, another one covers it) may not be asked to draw.
const DRAWN_AT_MOST: Duration = Duration::from_secs(10);

/// Restarts the app into the version that's ready, asked for (Settings › Updates): where it was, with
/// what's written in its conversations.
pub fn restart_now(cx: &mut App) {
    with_home(cx, |home, window, cx| home.restart(window, cx));
}

/// Whether something that's written, or on its way, would be gone once the app restarted now.
pub fn restart_loses(cx: &mut App) -> bool {
    with_home(cx, |home, window, cx| crate::composer::unsent_but(&home.workspace().read(cx).carried(), window, cx) || kuvo_ui::text_field::anything_written(cx)).unwrap_or(false)
}

fn with_home<T>(cx: &mut App, act: impl FnOnce(&mut Home, &mut Window, &mut Context<Home>) -> T) -> Option<T> {
    let (window, home) = cx.windows().into_iter().find_map(|window| {
        let home = window.downcast::<Home>().and_then(|window| window.entity(cx).ok()).or_else(|| window.downcast::<crate::launch::Launch>()?.read(cx).ok()?.home().cloned())?;
        Some((window, home))
    })?;
    window.update(cx, |_, window, cx| home.update(cx, |home, cx| act(home, window, cx))).ok()
}

/// How often this computer's box is asked again whether it's in the menu bar, while it hasn't said.
const MENU_BAR_ASKED_EVERY: Duration = Duration::from_secs(30);

/// The app bundle `executable` runs from (`<bundle>.app/Contents/MacOS/<executable>`); none for a
/// program in no bundle (`cargo run`).
fn own_bundle(executable: &std::path::Path) -> Option<std::path::PathBuf> {
    let contents = executable.parent().filter(|folder| folder.file_name().is_some_and(|name| name == "MacOS"))?.parent()?;
    let bundle = contents.parent()?;
    (contents.file_name()? == "Contents" && bundle.extension()? == "app" && bundle.is_absolute()).then(|| bundle.to_owned())
}

/// The nearest box's workspace, whatever its key turns out to be.
const NEAREST: &str = "";

impl Home {
    /// `first`: the box the window opens with (the nearest, or with none here, one of your
    /// computers the kept list names). `live`: whether it follows your boxes (the app), or shows
    /// what it's handed (tests and shots).
    pub fn new(boxes: Boxes, first: BoxClient, live: bool, window: &mut Window, cx: &mut Context<Self>) -> Home {
        let shown = if boxes.nearest().is_some() { NEAREST.to_owned() } else { boxes.rows().iter().find(|row| row.usable()).map(|row| row.key().to_owned()).unwrap_or_default() };
        // (Only the app touches the Dock and makes sounds; tests and shots keep to the window.)
        let effects = if live { Effects::system() } else { Effects::none() };
        let notifier = cx.new(|cx| {
            let mut notifier = Notifier::new(effects, cx);
            // (An update started from the bell runs on the computer whose notice it is.)
            let reach = boxes.clone();
            notifier.reach_with(move |key| if key == NEAREST { reach.nearest() } else { reach.client(key) });
            notifier
        });
        // (Every window's bell lists what it shows in Kuvo.)
        cx.set_global(crate::notifications::Shared(notifier.clone()));
        let opens = cx.subscribe_in(&notifier, window, |this: &mut Home, _, open: &Open, window, cx| this.open_notice(open, window, cx));
        if live {
            let home = cx.entity().downgrade();
            cx.on_system_notification_response(move |response, cx| {
                let _ = home.update(cx, |home, cx| home.notifier.update(cx, |notifier, cx| notifier.clicked(&response.tag, cx)));
            });
        }
        let mut home = Home { boxes: boxes.clone(), live, workspaces: HashMap::new(), made: HashMap::new(), shown: shown.clone(), now: None, notifier, _watch: None, _notifier: opens, in_menu_bar: None, app_checked: None, _menu_bar: None, quit_note: None, focused_before: None, usage_note_due: false, usage_note_words: None, usage_note_list: None, usage_note_drawn: false, usage_note_hovered: false, usage_note_left: Duration::ZERO, _usage_note: None, _usage_clock: None, _usage_waits: None, box_version: None, usage_follows: false, usage_asking: false, usage_asked_on: None, usage_answered_on: None, usage_before_note: false, usage_settled: false, restoring: None, window_handle: window.window_handle(), _restoring: None, opening: None, _opening: None, used: std::rc::Rc::new(std::cell::Cell::new(cx.background_executor().now())), _restarts: None, _restart_follows: Vec::new() };
        home.make(&shown, first, window, cx);
        // The computer shown last time, where it isn't this one: once the list says it's reached.
        // (Only with no box on this computer: otherwise the window is all of them.)
        home.restoring = crate::yours::place(cx).computer.filter(|key| key != &shown && boxes.nearest().is_none());
        if live && home.restoring.is_some() {
            home._restoring = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RESTORE_WAITS_AT_MOST).await;
                this.update(cx, |this, cx| {
                    this.restoring = None;
                    cx.notify();
                })
                .ok();
            }));
        }
        home.ask_menu_bar(cx);
        // The app's own events go through this computer's box (`usage_note::tell`); a development
        // build of the app sends none and shows no note (tests and shots aren't live).
        let sends = !(live && cfg!(debug_assertions));
        cx.set_global(crate::usage_note::Through(boxes.nearest().filter(|_| sends)));
        home.usage_follows = sends;
        if sends {
            home.ask_usage_note(cx);
        }
        // Links opened in the app (`kuvo-code://open`: the menu bar's Kuvo Helper opens its
        // computers and their sessions so), shown as a notification clicked would show them,
        // those from before the window was there first.
        if live {
            let opened = crate::notifications::opened::receiver();
            cx.spawn_in(window, async move |this, cx| {
                while let Ok(open) = opened.recv().await {
                    if this.update_in(cx, |home, window, cx| home.open_notice(&open, window, cx)).is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
        // Closing the window quits the app (it has only the one): the first time, the note first.
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| this.update(cx, |home, cx| !home.notes_quit(window, cx)).unwrap_or(true));
        if live {
            boxes.start();
            let changed = boxes.changed();
            home._watch = Some(cx.spawn(async move |this, cx| {
                while changed.recv().await.is_ok() {
                    if this.update(cx, |this, cx| this.rows_changed(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        home.rows_changed(cx);
        home.follow_restarts(window, cx);
        home
    }

    pub fn boxes(&self) -> &Boxes {
        &self.boxes
    }

    // MARK: Restarting into a version that's ready

    /// Tells this computer's Kuvo that the app is open, once this window is drawn; and restarts at a
    /// quiet moment where a newer version waits for that (an installed app's, on Windows and Linux).
    fn follow_restarts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(updates) = crate::updates::Updates::get(cx) else { return };
        if self.live
            && crate::reopen::has_screen()
            && let Some(nearest) = self.boxes.nearest()
        {
            let (updates, told) = (updates.clone(), std::rc::Rc::new(std::cell::Cell::new(false)));
            let tell = move |cx: &mut App| {
                if !told.replace(true) {
                    updates.update(cx, |updates, cx| updates.opened(nearest.clone(), cx));
                }
            };
            let drawn = tell.clone();
            window.on_next_frame(move |window, _| {
                // (The frame after this one: this one is drawn by then.)
                window.on_next_frame(move |_, cx| drawn(cx));
            });
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(DRAWN_AT_MOST).await;
                cx.update(tell);
            })
            .detach();
        }
        // (What's said of its updates may have changed while nobody looked.)
        let asks = cx.observe_window_activation(window, |_, window, cx| {
            if let Some(updates) = crate::updates::Updates::get(cx).filter(|_| window.is_window_active()) {
                updates.update(cx, |updates, cx| updates.ask(cx));
            }
        });
        self._restart_follows.push(asks);
        let Some(restarts) = cx.try_global::<crate::reopen::Restarts>().cloned() else { return };
        // (What was written before it restarted goes back where it was.)
        if let Some(reopened) = &restarts.reopened {
            self.workspace().clone().update(cx, |workspace, cx| workspace.written_before(reopened.written.clone(), cx));
        }
        // (It was behind the others, and is again: it fills the screen once somebody comes to it.)
        if let Some(reopened) = restarts.reopened.as_ref().filter(|reopened| !reopened.front)
            && let Some(placed) = reopened.placed
        {
            crate::reopen::put_behind(window, placed.minimized);
            let mut fills = placed.maximized || placed.full_screen;
            let comes = cx.observe_window_activation(window, move |_, window, _| {
                if window.is_window_active() && std::mem::take(&mut fills) {
                    if placed.full_screen { window.toggle_fullscreen() } else { window.zoom_window() }
                }
            });
            self._restart_follows.push(comes);
        }
        let tried = restarts.reopened.map(|reopened| reopened.into);
        let used = self.used.clone();
        let keys = cx.observe_keystrokes(move |_, _, _, cx| used.set(cx.background_executor().now()));
        let follows = cx.observe_in(&updates, window, move |this, updates, window, cx| this.wait_for_quiet(updates.read(cx).facts().ready.clone(), tried.as_deref(), window, cx));
        self._restart_follows.extend([keys, follows]);
    }

    /// Waits for a quiet moment, while `ready` waits for the app to restart; not again by itself for one
    /// it just `tried` and came back from.
    fn wait_for_quiet(&mut self, ready: Option<String>, tried: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        if ready.is_none() || ready.as_deref() == tried {
            self._restarts = None;
            return;
        }
        if self._restarts.is_some() {
            return;
        }
        self._restarts = Some(cx.spawn_in(window, async move |this, cx| {
            let mut pointer = None;
            loop {
                cx.background_executor().timer(QUIET_LOOKS).await;
                // (Asked beside the window: it may take a moment.)
                let behind = this.update_in(cx, |_, window, _| !window.is_window_active()).unwrap_or(false);
                if behind && !cx.background_spawn(async { crate::reopen::comes_back_quietly() }).await {
                    continue;
                }
                let goes_on = this.update_in(cx, |this, window, cx| {
                    // (The pointer that moved was somebody's; where it rests is nobody's.)
                    let at = window.mouse_position();
                    if pointer.replace(at).is_some_and(|before| before != at) && window.is_window_active() {
                        this.used.set(cx.background_executor().now());
                    }
                    !(this.is_quiet(window, cx) && this.restart(window, cx))
                });
                if !goes_on.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    /// Whether the app can go and come back with nobody noticing: it isn't in front, or wasn't used for a
    /// minute; nothing asks for an answer; and nothing is written that isn't sent, or on its way.
    pub fn is_quiet(&self, window: &Window, cx: &App) -> bool {
        let unused = !window.is_window_active() || cx.background_executor().now().duration_since(self.used.get()) >= QUIET;
        unused && !crate::overlay::is_shown() && !cx.has_active_drag() && !crate::composer::anything_unsent(window, cx) && !kuvo_ui::text_field::anything_written(cx)
    }

    /// Goes, to come back as the version that's ready. Whether it does.
    fn restart(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(restarts) = cx.try_global::<crate::reopen::Restarts>().cloned() else { return false };
        let Some(into) = crate::updates::Updates::get(cx).and_then(|updates| updates.read(cx).facts().ready.clone()) else { return false };
        let placed = crate::reopen::Placed { minimized: crate::reopen::is_minimized(window), ..crate::reopen::Placed::of(window.window_bounds()) };
        let mut noted = crate::reopen::Reopened::new(into, window.is_window_active(), Some(placed));
        noted.written = self.workspace().read(cx).written(cx);
        match (restarts.go)(&noted, cx) {
            Ok(()) => true,
            Err(why) => {
                eprintln!("{why}");
                false
            }
        }
    }

    /// Asks this computer's own box whether it shows in the menu bar (off the window's thread for
    /// the app; at once against a stand-in), again every so often until it says.
    fn ask_menu_bar(&mut self, cx: &mut Context<Self>) {
        let Some(nearest) = self.boxes.nearest() else { return };
        if !self.live {
            self.in_menu_bar = nearest.at_work().ok().map(|said| said.applies);
            return;
        }
        self._menu_bar = Some(cx.spawn(async move |this, cx| {
            loop {
                let client = nearest.clone();
                if let Ok(said) = cx.background_executor().spawn(async move { client.at_work() }).await {
                    this.update(cx, |this, _| this.in_menu_bar = Some(said.applies)).ok();
                    // Kuvo on this Mac is told where this app is and its version, so its menu bar's
                    // Open Kuvo opens this very app (an older copy with the same ID never), and it
                    // says when it runs a newer Kuvo than this app (`appCheck`). What it answers is
                    // no matter: an older box doesn't take it.
                    if let Some(bundle) = std::env::current_exe().ok().and_then(|executable| own_bundle(&executable)) {
                        let client = nearest.clone();
                        cx.background_executor().spawn(async move { client.register_desktop(&bundle.to_string_lossy(), crate::updates::version()) }).await.ok();
                    }
                    return;
                }
                cx.background_executor().timer(MENU_BAR_ASKED_EVERY).await;
            }
        }));
    }

    /// Asks this computer's own box whether the first-launch usage note is due (off the window's
    /// thread for the app, again every so often until it answers; at once against a stand-in).
    fn ask_usage_note(&mut self, cx: &mut Context<Self>) {
        let Some(nearest) = self.boxes.nearest() else { return };
        self.usage_asking = true;
        self.usage_asked_on = self.box_version.clone();
        if !self.live {
            match nearest.analytics() {
                Ok(said) => self.usage_note_said(said, cx),
                Err(_) => self.usage_asking = false,
            }
            return;
        }
        self._usage_note = Some(cx.spawn(async move |this, cx| {
            loop {
                let client = nearest.clone();
                if let Ok(said) = cx.background_executor().spawn(async move { client.analytics() }).await {
                    this.update(cx, |this, cx| this.usage_note_said(said, cx)).ok();
                    return;
                }
                cx.background_executor().timer(MENU_BAR_ASKED_EVERY).await;
            }
        }));
    }

    /// The box said whether the note is due, and its words: where it is (and has words), it's
    /// drawn once the first run and What's New are over (the window follows the workspace until
    /// then).
    fn usage_note_said(&mut self, said: kuvo_box::settings::Analytics, cx: &mut Context<Self>) {
        self.usage_asking = false;
        // (Once drawn and ended, or while it's up, an answer asked meanwhile changes nothing.)
        if self.usage_settled || self.usage_note_drawn {
            return;
        }
        self.usage_answered_on = Some(self.usage_asked_on.clone());
        self.usage_before_note = said.note.is_none();
        let due = said.note_due && said.note.is_some();
        self.usage_note_due = due;
        self.usage_note_left = said.note.as_ref().map_or(Duration::ZERO, |note| Duration::from_millis(note.closes_after_ms));
        self.usage_note_words = said.note;
        self.usage_note_list = said.list;
        self._usage_waits = due.then(|| cx.observe(&self.workspace().clone(), |_, _, cx| cx.notify()));
        cx.notify();
    }

    /// Whether the usage note is drawn now.
    pub fn usage_note_shown(&self) -> bool {
        self.usage_note_drawn
    }

    /// The pointer over the usage note, or not (shots; the card says so itself).
    #[cfg(feature = "stand-in")]
    pub fn set_usage_note_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.usage_note_hovered = hovered;
        cx.notify();
    }

    /// How much of the usage note's time is left.
    pub fn usage_note_left(&self) -> Duration {
        self.usage_note_left
    }

    /// Whether the usage note can be drawn now: due, and nothing it waits for is over the window.
    fn usage_note_ready(&self, cx: &App) -> bool {
        let workspace = self.workspace().read(cx);
        // (Not first while Help is read: What's New may be on its way, and comes first.)
        self.usage_note_due && self.restoring.is_none() && workspace.first_run().is_none() && !workspace.awaits_box() && !workspace.whats_new_shown()
            && (self.usage_note_drawn || !workspace.reading_help())
    }

    /// The box this app runs with, as its computer's row lists it: on another version than before
    /// (it updated under the app), what was asked of it once is asked again.
    fn follow_box_version(&mut self, cx: &mut Context<Self>) {
        let Some(version) = self.boxes.rows().into_iter().find(|row| row.computer.here).and_then(|row| row.computer.kuvo.clone()) else { return };
        if self.box_version.as_deref() == Some(version.as_str()) {
            return;
        }
        let before = self.box_version.replace(version.clone());
        // Whether it shows in the menu bar, and where this app is (a box from before didn't take it).
        if before.is_some() {
            self.ask_menu_bar(cx);
        }
        // The usage note, where the last answer was given on another version, or by a box from
        // before the note on one not known then.
        let again = match &self.usage_answered_on {
            Some(Some(on)) => on != &version,
            Some(None) => self.usage_before_note,
            None => false,
        };
        if self.usage_follows && again && !self.usage_settled && !self.usage_note_due && !self.usage_asking {
            self.ask_usage_note(cx);
        }
    }

    /// A second of the usage note's time, counted only while it's drawn, the window is in front
    /// and the pointer isn't over it; at its end it closes, sharing left on.
    fn usage_note_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.usage_note_drawn || !window.is_window_active() || self.usage_note_hovered {
            return;
        }
        self.usage_note_left = self.usage_note_left.saturating_sub(USAGE_NOTE_TICK);
        if self.usage_note_left.is_zero() {
            self.usage_noted(false, cx);
        }
    }

    /// The usage note ended: Turn Off (`turn_off`) turns sharing off; its close or its time leave
    /// it on. Either way the box is told it was shown, and it's never drawn again (told again next
    /// launch where it couldn't be).
    fn usage_noted(&mut self, turn_off: bool, cx: &mut Context<Self>) {
        self.usage_settled = true;
        self.usage_note_due = false;
        self.usage_note_drawn = false;
        self.usage_note_hovered = false;
        self._usage_waits = None;
        self._usage_clock = None;
        if let Some(nearest) = self.boxes.nearest() {
            cx.background_spawn(async move {
                let _ = nearest.note_shown(turn_off);
            })
            .detach();
        }
        cx.notify();
    }

    /// Quit (⌘Q): the first time on a Mac whose Kuvo stays at work in the menu bar, the note
    /// first; else the app quits.
    pub fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.notes_quit(window, cx) {
            cx.quit();
        }
    }

    /// Shows the first Quit's note where it's owed (or is shown already): whether it did.
    fn notes_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.quit_note.is_some() {
            return true;
        }
        if self.in_menu_bar != Some(true) || crate::quit_note::seen(cx) {
            return false;
        }
        self.focused_before = window.focused(cx);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.quit_note = Some(focus);
        cx.notify();
        true
    }

    /// Whether the first Quit's note is shown.
    pub fn quit_note_shown(&self) -> bool {
        self.quit_note.is_some()
    }

    /// The note answered: seen either way; Quit goes on, Cancel stays.
    fn quit_noted(&mut self, quits: bool, window: &mut Window, cx: &mut Context<Self>) {
        crate::quit_note::note_seen(cx);
        self.quit_note = None;
        if quits {
            return cx.quit();
        }
        // Back where you were (the composer you were typing in, a list).
        match self.focused_before.take() {
            Some(before) => window.focus(&before, cx),
            None => {
                let workspace = self.workspace().clone();
                workspace.update(cx, |workspace, cx| {
                    if workspace.is_landing() {
                        window.focus(&workspace.landing().focus_handle(cx), cx);
                    }
                });
            }
        }
        cx.notify();
    }

    pub fn notifier(&self) -> &Entity<Notifier> {
        &self.notifier
    }

    /// A notification clicked: the window comes forward on its computer, at its session.
    fn open_notice(&mut self, open: &Open, window: &mut Window, cx: &mut Context<Self>) {
        // Another computer this app doesn't reach yet (it opened for this link, or that computer is
        // being reached): waited for, a little, rather than lost.
        if self.slot(&open.computer) != NEAREST && self.boxes.client(&open.computer).is_none() {
            cx.activate(true);
            window.activate_window();
            self.opening = Some(open.clone());
            self._opening = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RESTORE_WAITS_AT_MOST).await;
                this.update(cx, |this, cx| {
                    this.opening = None;
                    cx.notify();
                })
                .ok();
            }));
            return;
        }
        self.opening = None;
        self._opening = None;
        // (It wins over where the window was last time.)
        self.restoring = None;
        cx.activate(true);
        window.activate_window();
        // (Every computer's sessions are in the one window: it opens there, whichever it's on.)
        let shown = if open.computer == NEAREST || self.boxes.nearest().is_some() {
            self.leave_first_run(cx);
            self.workspaces.contains_key(&self.shown)
        } else {
            self.switch_to(&open.computer, window, cx)
        };
        if shown {
            self.keep_shown(cx);
        }
        if let (true, Some(session)) = (shown, &open.session) {
            let workspace = self.workspace().clone();
            workspace.update(cx, |workspace, cx| workspace.open_session_now(session, window, cx));
        }
        if let (true, Some(item)) = (shown, &open.item) {
            let workspace = self.workspace().clone();
            workspace.update(cx, |workspace, cx| workspace.open_queue_reference(item, window, cx));
        }
        if let (true, Some("bot-import")) = (shown, open.open.as_deref()) {
            let computer = (!open.computer.is_empty() && self.boxes.nearest_key().as_deref() != Some(open.computer.as_str())).then(|| open.computer.clone());
            let workspace = self.workspace().clone();
            workspace.update(cx, |workspace, cx| workspace.import_bots(computer, None, cx));
        }
        cx.notify();
    }

    /// The workspace shown.
    pub fn workspace(&self) -> &Entity<Workspace> {
        &self.workspaces[&self.shown].0
    }

    /// The key of the computer shown (none: the nearest, before its box said its key).
    pub fn shown_key(&self) -> Option<String> {
        if self.shown == NEAREST { self.boxes.nearest_key() } else { Some(self.shown.clone()) }
    }

    /// Now, as each workspace's times count from it (fixed for shots).
    pub fn set_now(&mut self, now: f64, cx: &mut Context<Self>) {
        self.now = Some(now);
        for (workspace, _) in self.workspaces.values() {
            workspace.update(cx, |workspace, cx| workspace.set_now(now, cx));
        }
    }

    fn slot(&self, key: &str) -> String {
        if self.boxes.nearest().is_some() && self.boxes.nearest_key().as_deref() == Some(key) { NEAREST.to_owned() } else { key.to_owned() }
    }

    fn make(&mut self, slot: &str, client: BoxClient, window: &mut Window, cx: &mut Context<Self>) {
        let live = self.live;
        let switching = !self.workspaces.is_empty() || slot != NEAREST;
        let is_shown = slot == self.shown;
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(client, live, window, cx);
            workspace.set_shown(is_shown, cx);
            workspace.moves().update(cx, |moves, _| moves.set_computers(self.boxes.clone()));
            if switching {
                workspace.skip_first_run(cx);
            }
            workspace
        });
        // Each computer's window opens where it was last time on this device.
        let key = if slot == NEAREST { crate::yours::NEAREST.to_owned() } else { slot.to_owned() };
        workspace.update(cx, |workspace, cx| workspace.restore(key, window, cx));
        if let Some(now) = self.now {
            workspace.update(cx, |workspace, cx| workspace.set_now(now, cx));
        }
        let subscription = cx.subscribe_in(&workspace, window, |this: &mut Home, _, event: &Switch, window, cx| match event {
            // The window shows all your computers: one asked for is already in it. (Only with no
            // box on this computer is the window another's, picked as it first opens.)
            Switch::To(key) => {
                this.restoring = None;
                if this.boxes.nearest().is_none() && this.switch_to(key, window, cx) {
                    this.keep_shown(cx);
                }
            }
            // Another computer's session or move opens in this window, through that computer's box.
            Switch::OpenMoved { target, .. } => {
                this.restoring = None;
                this.workspace().clone().update(cx, |view, cx| view.open_moved(target, window, cx));
            }
            Switch::Session { session, .. } => {
                this.workspace().clone().update(cx, |workspace, cx| workspace.open_session(session, window, cx));
            }
            Switch::SessionAt { session, message, .. } => {
                this.workspace().clone().update(cx, |workspace, cx| workspace.open_session_at(session, message.as_deref(), window, cx));
            }
            Switch::PairAgain => this.pair_again(cx),
            // (Followed live, the list says it by itself.)
            Switch::ReadList => {
                if !this.live {
                    let _ = this.boxes.read_list();
                    this.rows_changed(cx);
                }
            }
            Switch::ShowComputer { key, add_at } => this.show_computer(key, add_at.as_deref(), window, cx),
            Switch::Reinstall => cx.emit(HomeEvent::Reinstall),
        });
        self.workspaces.insert(slot.to_owned(), (workspace, subscription));
    }

    /// Tells every workspace whether it's the one currently shown: background workspaces first so
    /// they stop writing to shared `bot_face` states, then the shown one so it restores its bots.
    fn sync_shown(&self, cx: &mut Context<Self>) {
        for (slot, (workspace, _)) in &self.workspaces {
            if slot != &self.shown {
                workspace.update(cx, |workspace, cx| workspace.set_shown(false, cx));
            }
        }
        if let Some((workspace, _)) = self.workspaces.get(&self.shown) {
            workspace.update(cx, |workspace, cx| workspace.set_shown(true, cx));
        }
    }

    /// Selecting work ends this device's onboarding for all cached computers.
    fn leave_first_run(&mut self, cx: &mut Context<Self>) {
        crate::yours::change(crate::yours::Change::Welcomed, cx);
        for (workspace, _) in self.workspaces.values() {
            workspace.update(cx, |workspace, cx| workspace.skip_first_run(cx));
        }
    }

    /// Shows the computer with this key: its own box's sessions, bots, queue and settings. False
    /// for one this app doesn't reach (not yours, not paired, nowhere it can be found).
    pub fn switch_to(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let slot = self.slot(key);
        if !self.workspaces.contains_key(&slot) {
            let Some(client) = self.boxes.client(key) else { return false };
            self.make(&slot, client, window, cx);
            if let Some(made) = self.boxes.client_made(key) {
                self.made.insert(slot.clone(), made);
            }
            #[cfg(feature = "stand-in")]
            if !self.live {
                self.workspaces[&slot].0.update(cx, |workspace, cx| workspace.read_at_once(cx));
            }
        }
        self.leave_first_run(cx);
        self.shown = slot;
        self.sync_shown(cx);
        self.rows_changed(cx);
        let workspace = self.workspace().clone();
        workspace.update(cx, |workspace, cx| {
            if workspace.is_landing() {
                window.focus(&workspace.landing().focus_handle(cx), cx);
            }
        });
        cx.notify();
        true
    }

    /// The computer shown last time, where this app reaches it now (connected, or held for its
    /// update, which it says itself); else the window stays on the one it opened with, quietly.
    fn restore_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.restoring.take() else { return };
        self._restoring = None;
        if self.slot(&key) != self.shown && self.boxes.rows().iter().any(|row| row.key() == key && row.usable()) {
            self.switch_to(&key, window, cx);
        }
        cx.notify();
    }

    /// Keeps the computer shown now, for the next time the window opens.
    fn keep_shown(&self, cx: &App) {
        let computer = if self.shown == NEAREST { None } else { Some(self.shown.clone()) };
        crate::yours::keep(crate::yours::Moved::Computer(computer), cx);
    }

    /// Whether the window still waits for your computers' list to show the one it showed last time.
    pub fn is_restoring(&self) -> bool {
        self.restoring.is_some()
    }

    /// After this app was removed from your devices, on your word: paired anew, off the UI's thread.
    fn pair_again(&mut self, cx: &mut Context<Self>) {
        let boxes = self.boxes.clone();
        if !self.live {
            boxes.pair_again();
            boxes.settle();
            return self.rows_changed(cx);
        }
        cx.background_spawn(async move {
            boxes.pair_again();
        })
        .detach();
    }

    /// Shows a computer in Computers, on the box that lists your computers (this Mac's, where it
    /// has one): Add a Machine with `add_at` typed in, else its page.
    fn show_computer(&mut self, key: &str, add_at: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        self.restoring = None;
        let workspace = self.workspace().clone();
        workspace.update(cx, |workspace, cx| workspace.show_computer(key, add_at, window, cx));
        cx.notify();
    }


    /// Your computers, or how one stands, changed: every workspace's switcher draws them.
    pub fn rows_changed(&mut self, cx: &mut Context<Self>) {
        self.follow_box_version(cx);
        // Kuvo on this Mac runs a newer version than this app: the app looks for its own update
        // now, in the background (Sparkle installs it as you set it), once for each version.
        if self.live {
            let said = self.boxes.rows().into_iter().find(|row| row.computer.here).and_then(|row| row.computer.app_check.clone());
            // (On Windows and Linux: the version the app is to restart into, or that none waits any more.)
            if cfg!(not(target_os = "macos")) && said != self.app_checked {
                self.app_checked = said.clone();
                if let Some(updates) = crate::updates::Updates::get(cx) {
                    updates.update(cx, |updates, cx| updates.ask(cx));
                }
            }
            if let Some(version) = crate::updates::app_check_due(said.as_deref(), self.app_checked.as_deref()).map(str::to_owned)
                && let Some(updates) = crate::updates::Updates::get(cx)
                && updates.update(cx, |updates, cx| updates.check_quietly(cx))
            {
                self.app_checked = Some(version);
            }
        }
        // A computer this app no longer reaches (dropped from your list, filed apart), or reaches
        // with another client now (paired anew, found elsewhere): its workspace held the old one,
        // and goes. The window falls back to the first it still has.
        let gone: Vec<String> = self.workspaces.keys().filter(|slot| slot.as_str() != NEAREST && self.boxes.client_made(slot) != self.made.get(*slot).copied()).cloned().collect();
        for slot in gone {
            if self.workspaces.len() > 1 {
                self.workspaces.remove(&slot);
                self.made.remove(&slot);
            }
        }
        if !self.workspaces.contains_key(&self.shown) {
            self.shown = if self.workspaces.contains_key(NEAREST) { NEAREST.to_owned() } else { self.workspaces.keys().next().cloned().unwrap_or_default() };
            self.sync_shown(cx);
        }
        if self.live {
            let nearest = self.boxes.nearest();
            self.notifier.update(cx, |notifier, cx| notifier.follow(nearest, cx));
        }
        // Your computers are known (the nearest box listed them, or there's none here and the
        // kept list is all there is): the computer shown last time, if it's reached.
        // One still being reached is waited for (at most `RESTORE_WAITS_AT_MOST`, then this
        // computer's window): one that isn't answering yet isn't opened on.
        if let Some(key) = self.restoring.clone()
            && (self.boxes.nearest().is_none() || self.boxes.nearest_key().is_some())
        {
            let row = self.boxes.rows().into_iter().find(|row| row.key() == key);
            if self.live && row.as_ref().is_some_and(|row| row.reach == kuvo_box::boxes::Reach::Connecting) {
                // (Asked again as it's reached, or isn't.)
            } else if row.is_some_and(|row| row.usable()) {
                let (this, handle) = (cx.entity().downgrade(), self.window_handle);
                App::defer(cx, move |cx| {
                    handle.update(cx, |_, window, cx| this.update(cx, |this, cx| this.restore_shown(window, cx))).ok();
                });
            } else {
                self.restoring = None;
                self._restoring = None;
            }
        }
        // A link waiting for its computer: shown once this app reaches it.
        if self.opening.as_ref().is_some_and(|open| self.boxes.client(&open.computer).is_some())
            && let Some(open) = self.opening.take()
        {
            self._opening = None;
            let (this, handle) = (cx.entity().downgrade(), self.window_handle);
            App::defer(cx, move |cx| {
                handle.update(cx, |_, window, cx| this.update(cx, |this, cx| this.open_notice(&open, window, cx))).ok();
            });
        }
        let (rows, pairing, fleet) = (self.boxes.rows(), self.boxes.pairing(), self.boxes.fleet_update());
        let nearest = self.boxes.nearest_key();
        let lister = self.boxes.lister();
        for (slot, (workspace, _)) in &self.workspaces {
            let shown = if slot == NEAREST { nearest.clone() } else { Some(slot.clone()) };
            let switching = Switching { rows: rows.clone(), shown, pairing: pairing.clone(), fleet: fleet.clone() };
            workspace.update(cx, |workspace, cx| {
                workspace.set_lister(lister.clone());
                workspace.set_switching(Some(switching), cx);
            });
        }
        cx.notify();
    }

    /// Reads your computers and how each stands at once (tests and shots: nothing waits on a thread).
    #[cfg(feature = "stand-in")]
    pub fn read_at_once(&mut self, cx: &mut Context<Self>) {
        let _ = self.boxes.read_list();
        self.boxes.settle();
        self.workspace().clone().update(cx, |workspace, cx| workspace.read_at_once(cx));
        self.rows_changed(cx);
    }
}

impl Render for Home {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The usage note, at the window's corner once it's due and nothing it waits for is over
        // the window; its clock runs while it's there.
        let usage_ready = self.usage_note_ready(cx);
        self.usage_note_drawn = usage_ready;
        if !usage_ready {
            // (Hidden with the pointer on it, it gets no leave: back, it counts until it's hovered.)
            self.usage_note_hovered = false;
        }
        if usage_ready && self._usage_clock.is_none() {
            self._usage_clock = Some(cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(USAGE_NOTE_TICK).await;
                    if this.update_in(cx, |home, window, cx| home.usage_note_tick(window, cx)).is_err() {
                        return;
                    }
                }
            }));
        }
        let usage_note = self.usage_note_words.as_ref().filter(|_| usage_ready).map(|words| {
            let this = cx.entity().downgrade();
            let (closing, hovering) = (this.clone(), this.clone());
            crate::usage_note::card(
                words,
                self.usage_note_list.clone(),
                self.usage_note_hovered,
                crate::usage_note::Ends {
                    turn_off: move |_: &mut Window, cx: &mut App| drop(this.update(cx, |home, cx| home.usage_noted(true, cx))),
                    close: move |_: &mut Window, cx: &mut App| drop(closing.update(cx, |home, cx| home.usage_noted(false, cx))),
                    hover: move |hovered: bool, _: &mut Window, cx: &mut App| {
                        drop(hovering.update(cx, |home, cx| {
                            home.usage_note_hovered = hovered;
                            cx.notify();
                        }))
                    },
                },
                cx,
            )
        });
        let note = self.quit_note.as_ref().map(|focus| {
            let this = cx.entity().downgrade();
            let other = this.clone();
            crate::quit_note::card(
                focus,
                move |window: &mut Window, cx: &mut App| drop(this.update(cx, |home, cx| home.quit_noted(false, window, cx))),
                move |window: &mut Window, cx: &mut App| drop(other.update(cx, |home, cx| home.quit_noted(true, window, cx))),
                cx,
            )
        });
        if self.restoring.is_some() {
            // (Nothing yet, not another computer's window first: only the window's colour.)
            // (Quit meanwhile: its note, over it.)
            return div().debug_selector(|| "window-restoring".into()).relative().size_full().bg(cx.theme().colors.background).children(note).into_any_element();
        }
        div().relative().size_full().child(self.workspace().clone()).children(usage_note).children(note).child(self.hears_use()).into_any_element()
    }
}

impl Home {
    /// Notes each click and scroll in the window, before what they're for gets them.
    fn hears_use(&self) -> impl IntoElement {
        let used = self.used.clone();
        gpui::canvas(
            |_, _, _| (),
            move |_, (), window, _| {
                let scrolled = used.clone();
                window.on_mouse_event(move |_: &gpui::MouseDownEvent, phase, _, cx| if phase.capture() { used.set(cx.background_executor().now()) });
                window.on_mouse_event(move |_: &gpui::ScrollEvent, phase, _, cx| if phase.capture() { scrolled.set(cx.background_executor().now()) });
            },
        )
        .absolute()
        .size_0()
    }
}

/// Your boxes over a stand-in: it's the nearest, and its other computers are reached as it says
/// itself (its made-up peers), with no relay and no key kept.
#[cfg(feature = "stand-in")]
pub fn stand_in_boxes(stand_in: crate::stand_in::StandIn) -> Boxes {
    use std::sync::Arc;
    Boxes::new(kuvo_box::boxes::Options {
        nearest: Some(Arc::new(stand_in)),
        keeper: Arc::new(kuvo_box::link::MemoryKeeper::default()),
        dial: kuvo_box::link::stand_in::Relay::new().dial(),
        name: "Stand-in".into(),
        app: env!("CARGO_PKG_VERSION").into(),
        kept: None,
        timing: Default::default(),
    })
}
