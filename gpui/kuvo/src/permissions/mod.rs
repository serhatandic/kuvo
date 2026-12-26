//! What macOS allows the program this Mac's agents run under, where it needs you: a step of
//! setting up (the first run, and after a move from an earlier Kuvo Code), listing each permission
//! with its own Open System Settings. Pressed, that program asks macOS for it, so the list it's
//! switched on in has it, and System Settings opens there; the row waits, and says Allowed by
//! itself. Nothing is brought up over the main window: Settings › This Mac shows how each stands
//! afterwards ([`HeadsUp::opened`]).
//!
//! Every fact and name is the box's (`kuvo/box/permissions`): each permission's name and lines, the
//! address of its list in System Settings, the program's name, whether to ask about it (`asks`), and
//! "Not Now" kept so it isn't asked about again. This only draws them, and opens what only an app on
//! that Mac can: System Settings, for the box on this computer alone.

use std::time::{Duration, Instant};

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div};
use kuvo_box::BoxClient;
use kuvo_box::permissions::{Missing, Permission, Permissions};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize, small, theme::space};

/// How often the box is asked while a permission is waited for (macOS says nothing when Screen
/// Recording changes), and after how many it's given up on (ten minutes).
const ASKS_EVERY: Duration = Duration::from_secs(1);
const GIVEN_UP_AFTER: u32 = 600;
/// How long System Settings waits, once its button is pressed, for a box that doesn't answer: where
/// this app is, and in all.
const TOLD_WITHIN: Duration = Duration::from_secs(3);
const OPENS_WITHIN: Duration = Duration::from_secs(45);

pub struct HeadsUp {
    client: BoxClient,
    live: bool,
    /// What the box last said.
    facts: Option<Permissions>,
    /// Which read is the latest asked for: an older one's answer is dropped.
    asked: u64,
    /// The permission System Settings was opened for.
    asking: Option<String>,
    /// A change that couldn't be made, in the box's words.
    problem: Option<SharedString>,
    _follow: Option<Task<()>>,
    tasks: Vec<Task<()>>,
    _activation: Subscription,
}

impl HeadsUp {
    pub fn new(client: BoxClient, live: bool, window: &mut Window, cx: &mut Context<Self>) -> HeadsUp {
        // Back in this window (from System Settings, as likely as not): what the box says now.
        let activation = cx.observe_window_activation(window, |this: &mut HeadsUp, window, cx| {
            if window.is_window_active() && this.facts.is_some() {
                this.read(cx);
            }
        });
        HeadsUp { client, live, facts: None, asked: 0, asking: None, problem: None, _follow: None, tasks: Vec::new(), _activation: activation }
    }

    /// Whether this is the box on this computer, and can be asked (System Settings can't be
    /// opened on another, and one held for its update says nothing).
    fn reachable(&self) -> bool {
        self.client.here() && !self.client.gate().is_held()
    }

    /// The permissions the box lists, where they apply to this computer.
    pub fn list(&self) -> &[Permission] {
        match &self.facts {
            Some(facts) if facts.applies && self.reachable() => &facts.list,
            _ => &[],
        }
    }

    /// Whether the box says a permission is to be asked about now (known not to be allowed, and
    /// not put off): what brings the step up while setting up.
    pub fn asks(&self) -> bool {
        self.list().iter().any(|permission| permission.asks)
    }

    /// The first permission the box says to ask about now.
    pub fn shown(&self) -> Option<&Permission> {
        self.list().iter().find(|permission| permission.asks)
    }

    /// The program agents run under, as the box names it.
    pub fn program(&self) -> SharedString {
        self.facts.as_ref().and_then(|facts| facts.name.clone()).unwrap_or_else(|| "Kuvo Helper".into()).into()
    }

    /// The permission System Settings was opened for, while it's asked for.
    pub fn asking(&self) -> Option<&str> {
        self.asking.as_deref()
    }

    fn run<T: Send + 'static>(&mut self, work: impl FnOnce(&BoxClient) -> T + Send + 'static, then: impl FnOnce(&mut HeadsUp, T, &mut Context<HeadsUp>) + 'static, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let live = self.live;
        let started = crate::live::run(
            self,
            live,
            cx,
            move || work(&client),
            move |this, done, cx| {
                then(this, done, cx);
                cx.notify();
            },
        );
        if let Some(task) = started.into_task() {
            self.tasks.retain(|task| !task.is_ready());
            self.tasks.push(task);
        }
    }

    /// Asks the box what macOS allows (only the box on this computer: nothing's drawn of another's).
    pub fn read(&mut self, cx: &mut Context<Self>) {
        if !self.client.here() {
            return;
        }
        self.asked += 1;
        let asked = self.asked;
        self.run(
            |client| client.permissions(),
            move |this, read, cx| {
                // (One it couldn't say leaves what's shown: nothing's brought up on a guess.)
                if asked == this.asked
                    && let Ok(facts) = read
                {
                    this.take(facts, cx);
                }
            },
            cx,
        );
    }

    fn take(&mut self, facts: Permissions, cx: &mut Context<Self>) {
        // Allowed, the one System Settings was opened for: Kuvo comes back to the front. Not over
        // macOS's own question whether to quit Kuvo Helper and open it again: once it's back, or
        // you came back yourself (Later).
        let allowed = self.asking.as_ref().is_some_and(|id| facts.of(id).is_some_and(|permission| permission.allowed == Some(true) && (!permission.reopens || cx.active_window().is_some())));
        // (One the box no longer lists at all isn't asked for any more, with nothing claimed.)
        let gone = self.asking.as_ref().is_some_and(|id| facts.of(id).is_none());
        self.facts = Some(facts);
        if allowed || gone {
            self.asking = None;
        }
        if allowed && self.live {
            cx.activate(true);
        }
        cx.notify();
    }

    /// Has the program ask macOS for one permission, then opens System Settings on its list: macOS
    /// lists only a program that asked. It opens whatever becomes of the asking (a box from before it
    /// could, one that starts again): the list is where you switch it on. The box is told first where
    /// this very app is: on a Mac the copy of Kuvo Helper in it asks too, for the list to have it
    /// (docs/architecture/mac-permissions.md), and nothing else has said so by now while setting up.
    /// A box that hangs keeps the list from opening for `OPENS_WITHIN` at most.
    pub fn open_settings(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(permission) = self.list().iter().find(|permission| permission.id == id).cloned() else { return };
        // (Only an address of System Settings' own is ever opened, whatever a box says.)
        if !permission.settings.starts_with("x-apple.systempreferences:") {
            return;
        }
        self.wait_for(&permission, cx);
        self.asked += 1;
        let (asked, id, this_app) = (self.asked, permission.id.clone(), crate::this_app::ThisApp::get(cx));
        self.run(
            move |client| {
                let since = Instant::now();
                if let Some(app) = this_app {
                    let client = client.clone();
                    crate::live::within(TOLD_WITHIN, move || app.register(&client));
                }
                let client = client.clone();
                crate::live::within(OPENS_WITHIN.saturating_sub(since.elapsed()), move || client.ask_permission(&id).ok()).flatten()
            },
            move |this, facts, cx| {
                let allowed = facts.as_ref().is_some_and(|facts| facts.of(&permission.id).is_some_and(|now| now.allowed == Some(true)));
                let waits = this.asking() == Some(permission.id.as_str());
                if waits && !allowed {
                    kuvo_ui::links::open(&permission.settings, kuvo_ui::links::Place::Permissions, cx);
                }
                if asked == this.asked
                    && let Some(facts) = facts
                {
                    this.take(facts, cx);
                }
            },
            cx,
        );
    }

    /// Something was opened from somewhere else in the window (Settings › This Mac, where the
    /// permissions are looked up after "Not Now"): a permission's list, by its name or its address
    /// in System Settings. Where this Mac's Kuvo says it isn't allowed, it's waited for as after the
    /// step's own button. Says whether it was one.
    pub fn opened(&mut self, what: &str, cx: &mut Context<Self>) -> bool {
        if !self.reachable() {
            return false;
        }
        let Some(permission) = self.facts.as_ref().and_then(|facts| facts.list.iter().find(|permission| (permission.id == what || permission.settings == what) && permission.allowed == Some(false))).cloned() else { return false };
        self.wait_for(&permission, cx);
        true
    }

    /// The box asked every second whether `permission` is allowed yet, until it is.
    fn wait_for(&mut self, permission: &Permission, cx: &mut Context<Self>) {
        self.problem = None;
        self.asking = Some(permission.id.clone());
        self._follow = Some(cx.spawn(async move |this, cx| {
            for _ in 0..GIVEN_UP_AFTER {
                cx.background_executor().timer(ASKS_EVERY).await;
                let going = this.update(cx, |this, cx| {
                    let waits = this.asking.is_some();
                    if waits {
                        this.read(cx);
                    }
                    waits
                });
                if !going.unwrap_or(false) {
                    return;
                }
            }
            this.update(cx, |this, cx| this.stop_asking(cx)).ok();
        }));
        cx.notify();
    }

    /// The one waited for isn't any more, and the box is no longer asked each second.
    pub fn stop_asking(&mut self, cx: &mut Context<Self>) {
        self.asking = None;
        self._follow = None;
        cx.notify();
    }

    /// Not Now: every one still asked about is put off, and the box keeps that, so no client asks
    /// again until it's been allowed and taken away. Nothing waits on it: what couldn't be kept is
    /// only asked about again the next time you set up.
    pub fn not_now(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.list().iter().filter(|permission| permission.asks).map(|permission| permission.id.clone()).collect();
        if ids.is_empty() {
            return;
        }
        self.stop_asking(cx);
        self.asked += 1;
        self.run(
            move |client| {
                // (The first one refused stops it, and says so: none is put off unseen.)
                let mut said = None;
                for id in &ids {
                    let answer = client.permission_later(id);
                    let refused = answer.is_err();
                    said = Some(answer);
                    if refused {
                        break;
                    }
                }
                said
            },
            |this, said, cx| match said {
                Some(Ok(facts)) => {
                    this.problem = None;
                    this.take(facts, cx);
                }
                Some(Err(error)) => this.problem = Some(kuvo_box::accounts::said(&error).into()),
                None => {}
            },
            cx,
        );
    }

    /// One permission's row: its name, the box's line (or, while its list is open in System
    /// Settings, what to do there), and at its end Allowed, or its own Open System Settings.
    fn row(&self, permission: &Permission, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let allowed = permission.allowed == Some(true);
        let waits = !allowed && self.asking() == Some(permission.id.as_str());
        // COMPAT(0.8.0): [review 2027-03-26] a box from before `waiting_line` has nothing asked of macOS.
        let by_hand = permission.by_hand_line.as_ref().filter(|_| permission.waiting_line.is_none());
        let (detail, color) = match (permission.allowed, permission.waiting_line.as_ref().or(by_hand)) {
            (Some(_) | None, Some(waiting)) if waits => (waiting.clone(), c.text),
            (None, _) => (permission.unknown_line.clone(), c.text_muted),
            (Some(_), _) => (permission.line.clone(), c.text_muted),
        };
        let icon = match permission.id.as_str() {
            "screenRecording" => IconName::Computer,
            "fullDiskAccess" => IconName::Folder,
            _ => IconName::Pointer,
        };
        let missing = permission.missing.clone().or(by_hand.map(|_| Missing { line: String::new(), link: "Show in Finder".into() }));
        let missing = missing.filter(|_| waits).zip(self.facts.as_ref().and_then(|facts| facts.bundle.clone()));
        let missing = missing.map(|(missing, bundle)| {
            let selector = format!("permission-{}-show", permission.id);
            div()
                .flex()
                .flex_wrap()
                .gap_x(space::S1)
                .text_ui(TypeSize::Caption)
                .text_color(c.text_muted)
                .children((!missing.line.is_empty()).then(|| missing.line.clone()))
                .child(
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .tab_index(0)
                        .cursor_pointer()
                        .text_color(c.accent_text)
                        .hover(|s| s.underline())
                        .focus_visible(|s| s.underline())
                        .child(missing.link.clone())
                        .on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(&bundle))),
                )
        });
        let id = permission.id.clone();
        let open = |title: &'static str, cx: &mut Context<Self>| {
            let id = id.clone();
            Button::new(SharedString::from(format!("permission-{id}-open")), title).size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.open_settings(&id, cx)))
        };
        let standing = |what: &'static str| {
            let selector = format!("permission-{}-{what}", permission.id);
            div().debug_selector(move || selector).flex().flex_none().items_center().gap(space::S1_5).text_ui(TypeSize::Small).text_color(c.text_muted)
        };
        let end = if allowed {
            standing("allowed").child(Icon::new(IconName::Check).color(c.success)).child("Allowed").into_any_element()
        } else if waits {
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(space::S3)
                .child(standing("waiting").child(small::spinner("permission-waiting", IconSize::Nav, c.text_muted)).child("Waiting"))
                .child(open("Open Again", cx))
                .into_any_element()
        } else {
            open("Open System Settings", cx).into_any_element()
        };
        let selector = format!("permission-{}", permission.id);
        div()
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(space::S3)
            .px(space::S4)
            .py(space::S3)
            .child(crate::first_run::icon_tile(icon, cx))
            // (Its line wraps: what to do in System Settings is read whole.)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).truncate().child(permission.name.clone()))
                    .child(div().text_ui(TypeSize::Caption).text_color(color).child(detail))
                    .children(missing),
            )
            .child(end)
            .into_any_element()
    }

    /// The step's heading words: its title, and the line under it.
    pub fn heading(&self) -> (String, String) {
        let program = self.program();
        // (Only ever this Mac's own: System Settings opens on no other.)
        let place = "this Mac";
        (format!("Let {program} work on {place}"), format!("Agents on {place} run as {program}. Only you can allow these, in System Settings. You can change them later in Settings › This Mac."))
    }
}

/// The step's body: each permission's row, and what went wrong, where something did.
impl gpui::Render for HeadsUp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list: Vec<Permission> = self.list().to_vec();
        let rows: Vec<AnyElement> = list.iter().map(|permission| self.row(permission, cx)).collect();
        div()
            .debug_selector(|| "permissions-step".into())
            .flex()
            .flex_col()
            .flex_none()
            .gap(space::S3)
            .child(crate::first_run::list(rows, cx))
            .children(self.problem.clone().map(|why| div().px(space::S1).child(kuvo_ui::Notice::said("permission-problem", kuvo_ui::Tone::Error, why))))
    }
}
