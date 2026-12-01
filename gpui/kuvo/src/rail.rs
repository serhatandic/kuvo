//! The rail: the areas' buttons at the top, with what waits on you in each on its icon; at its foot
//! a usage ring per account, then Help and Settings. Clicking the area already open folds its
//! sidebar away, or brings it back (Zed's panel buttons).
//!
//! The rings are their own view ([`Rings`]): a limits update redraws only the rings.

use kuvo_ui::anchor::{Placement, Popover};
use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext as _, Context, Hsla, InteractiveElement, IntoElement, LineCap, MouseButton, ParentElement, PathBuilder, PathStyle, Pixels, Render, SharedString,
    StatefulInteractiveElement, StrokeOptions, Styled, Task, Window, canvas, div, point, prelude::FluentBuilder as _, px,
};
use kuvo_box::areas::{Account, BotState, Waiting, Card, CardLine, CardResets, CardTone, CardWord, Level, RailItem, UsageSnapshot};
use kuvo_box::error::Offered;
use kuvo_box::{BoxClient, Refusal, follow::Followed};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize,
    menu::{ContextMenuArea, Menu, MenuEntry, Tooltip, card_frame},
    small::spinner,
    theme::{radius, space},
};

use crate::dots::Dot;
use crate::area::{Area, ShowAccounts, ShowUsage, UsageFilter};
use crate::time;
use crate::workspace::Workspace;

/// How wide it is.
pub const WIDTH: Pixels = px(46.);
/// Its buttons' size.
const BUTTON: Pixels = px(36.);
/// A ring's size and stroke; an account's second ring sits just inside the first.
const RING: Pixels = px(34.);
const STROKE: Pixels = px(2.5);
const INNER_GAP: Pixels = px(1.5);
/// How many rings show before "+N", where the window is tall enough.
const MOST_RINGS: usize = 4;
/// The room a ring takes in the rail, its gap included.
const RING_ROOM: f32 = 48.;
/// The rail's height besides its rings: the title bar, the six areas, Help and Settings, gaps.
const RAIL_REST: f32 = 44. + 6. * 46. + 2. * 46. + 40.;
/// How often the accounts are read again while the app runs (the box reads them on its own clock;
/// this only picks up what it read), and sooner after a read that failed (a box still starting).
const REREAD: Duration = Duration::from_secs(120);
const RETRY: Duration = Duration::from_secs(10);
/// How the rings show while the coding agents restart: the last readings, quieter.
const UPDATING_OPACITY: f32 = 0.5;
/// How long the pointer rests on a ring before its card opens (one already open moves at once).
pub const CARD_DELAY: Duration = Duration::from_millis(300);
/// How long the card stays once the pointer is on neither ring nor card: across the gap between
/// two rings, the open card moves to the next at once rather than closing.
pub const CARD_GRACE: Duration = Duration::from_millis(120);

pub fn render(workspace: &Workspace, cx: &mut Context<Workspace>) -> AnyElement {
    let open = workspace.area();
    let waiting = workspace.waiting();
    // (The Library only where this computer's Kuvo has one: nothing to explain where it hasn't.
    // Those you hid don't show, but for the one open now: its keys still open it.)
    let areas = workspace.rail_areas();
    let appearance = crate::yours::now(cx).appearance;
    let top = areas
        .clone()
        .into_iter()
        .filter(|area| *area == open || appearance.shows_area(area.slug()))
        .map(|area| {
        let dot = area_dot(workspace, &waiting, area, cx);
        let button = area_button(area, area == open, dot, cx);
        let button = ContextMenuArea::new(SharedString::from(format!("rail-{}-menu", area.slug())), button, rail_menu(Some(area), areas.clone(), cx));
        crate::shot_points::capture(format!("rail-{}", area.slug()), div().child(button)).into_any_element()
    });
    div()
        .id("rail")
        .w(WIDTH)
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .pt(space::S1)
        .pb(space::S3)
        .gap(space::S1_5)
        .children(top)
        .child(div().flex_1())
        .child(workspace.rings().clone())
        .child(foot(workspace, open, cx))
        .into_any_element()
}

/// Help and Settings, with Help's menu opening beside them, its foot level with theirs.
fn foot(workspace: &Workspace, open: Area, cx: &mut Context<Workspace>) -> impl IntoElement {
    let menu = workspace.help_menu().clone();
    let help = button("rail-help", IconName::Question, menu.is_open(), None, cx)
        .when(!menu.is_open(), |d| d.tooltip(|_, cx| Tooltip::new("Help").build(cx)))
        // (On the press, as a dropdown's trigger: a press while it's open closes it, rather than
        // closing on the press and opening again on the release.)
        .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| {
            window.prevent_default();
            this.toggle_help_menu(window, cx);
            cx.stop_propagation();
        }));
    div()
        .relative()
        .flex()
        .flex_col()
        .items_center()
        .gap(space::S1_5)
        .child(help)
        .child(ContextMenuArea::new("rail-settings-menu", area_button(Area::Settings, open == Area::Settings, None, cx), rail_menu(None, workspace.rail_areas(), cx)))
        .children(crate::help::menu_popover(&menu))
}

/// The rail's menu, from a right-click on one of its areas: Hide that one, and which show.
fn rail_menu(area: Option<Area>, areas: Vec<Area>, cx: &mut Context<Workspace>) -> impl Fn(&mut Window, &mut App) -> gpui::Entity<Menu> + 'static {
    let workspace = cx.entity().downgrade();
    move |_: &mut Window, cx: &mut App| {
        let appearance = crate::yours::now(cx).appearance;
        let workspace = workspace.clone();
        cx.new(|cx| {
            let show = |area: Area, on: bool| {
                let workspace = workspace.clone();
                move |window: &mut Window, cx: &mut App| {
                    workspace.update(cx, |workspace, cx| workspace.show_in_sidebar(area, on, window, cx)).ok();
                }
            };
            let mut menu = Menu::new(cx).width(px(200.));
            if let Some(area) = area {
                menu = menu.entry(MenuEntry::new(format!("Hide {}", area.name())).on_select(show(area, false))).separator();
            }
            menu = menu.header("Show in Sidebar");
            for each in areas.iter().copied() {
                let on = appearance.shows_area(each.slug());
                menu = menu.entry(MenuEntry::new(each.name()).checked(on).on_select(show(each, !on)));
            }
            menu
        })
    }
}

/// An area's dot: blue where something waits on you there, as the box counts it (`kuvo/waiting`);
/// grey where something new you haven't opened is, as its rows say.
fn area_dot(workspace: &Workspace, waiting: &Waiting, area: Area, cx: &App) -> Option<Dot> {
    let (needs_you, new) = match area {
        Area::Bots => (
            waiting.bots > 0,
            workspace.area_view(Area::Bots).is_some_and(|view| {
                let crate::areas::Reading::Ready(bots) = view.read(cx).bots() else { return false };
                bots.bots.iter().any(|bot| bot.now.state == BotState::Done)
                    || bots.elsewhere.iter().any(|bot| bot.now.as_ref().is_some_and(|now| now.state == BotState::Done))
                    || bots.groups.iter().any(|group| group.unread)
            }),
        ),
        Area::Sessions => (
            waiting.sessions > 0,
            workspace
                .listing()
                .sessions()
                .values()
                .any(|facts| (facts.kind.is_project() || facts.kind.is_chat()) && !facts.is_archived() && facts.unread.is_some()),
        ),
        Area::Queue => (workspace.queue_badge(cx) > 0, false),
        _ => (false, false),
    };
    if needs_you {
        Some(Dot::NeedsYou)
    } else {
        new.then_some(Dot::New)
    }
}

fn area_button(area: Area, selected: bool, dot: Option<Dot>, cx: &mut Context<Workspace>) -> AnyElement {
    let (name, keys) = (area.name(), area.keys());
    let icon = if selected { area.icon_filled() } else { area.icon() };
    // (A dot on it says what it means beside the area's name: "Bots · Waiting on you".)
    let said: SharedString = match dot {
        Some(dot) => format!("{name} · {}", dot.words()).into(),
        None => name.into(),
    };
    button(SharedString::from(format!("rail-{}", area.slug())), icon, selected, dot, cx)
        // (Its id says whether it's open, so a tooltip from before doesn't linger: Zed's.)
        .tooltip(move |_, cx| Tooltip::new(said.clone()).shortcut(keys).build(cx))
        .on_click(cx.listener(move |this, _, window, cx| this.rail_pressed(area, window, cx)))
        .into_any_element()
}

fn button(id: impl Into<SharedString>, icon: IconName, selected: bool, dot: Option<Dot>, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = &cx.theme().colors;
    let (hover, selected_bg) = (c.hover, c.selected);
    let id: SharedString = id.into();
    let selector = id.to_string();
    // What shows behind the icon, at rest and under the pointer: the dot's cut is drawn in it.
    let tile = if selected { c.background.blend(selected_bg) } else { c.background };
    let tile_hovered = if selected { tile } else { c.background.blend(hover) };
    let group = SharedString::from(format!("{id}-tile"));
    div()
        .id(SharedString::from(format!("{id}-{}", if selected { "open" } else { "shut" })))
        .debug_selector(move || selector)
        .group(group.clone())
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(BUTTON)
        .rounded(radius::NAV)
        .cursor_pointer()
        .when(selected, |t| t.bg(selected_bg))
        .hover(move |s| s.bg(if selected { selected_bg } else { hover }))
        // The area open: its tile, and its icon filled in.
        .child(
            div()
                .relative()
                .size(IconSize::Rail.pixels())
                .child(Icon::new(icon).size(IconSize::Rail).color(if selected { c.text } else { c.icon }))
                .children(dot.map(|dot| dot.on_icon(&id, tile, tile_hovered, group, cx))),
        )
}

// MARK: The rings

/// The accounts' rings, in the box's order (its limits' `rows`), as their own view.
pub struct Rings {
    client: BoxClient,
    /// Follow the box's limits (the app); else only read as asked (shots and tests).
    live: bool,
    accounts: Option<Vec<Account>>,
    /// The rings as the box lays them out (`rail`); none from a box before it, which rings each account.
    rail: Option<Vec<RailItem>>,
    /// The account of an agent's many the pointer last rested on in its card's strip.
    picked: Option<String>,
    /// The account whose card asks before using a reset, the reset being used, and what the box said
    /// where it wasn't.
    confirming: Option<String>,
    resetting: Option<Task<()>>,
    reset_said: Option<(String, String)>,
    /// The coding agents' state, where the last read was refused for it (PROTOCOL.md, "The coding
    /// agents' state"): restarting, the readings before stay, marked as updating; down, its
    /// sentence in their place, with the box's Try Again.
    agents: Option<Refusal>,
    /// The box's Try Again under way.
    trying: Option<Task<()>>,
    /// Now, as a window's "resets in" counts from it (fixed for shots).
    now: Option<f64>,
    _following: Option<Task<()>>,
    fallback: Option<Task<()>>,
    again: Option<Task<()>>,
    again_pending: bool,
    /// The ring whose card is open (its place among those drawn), the ring the pointer is on, and
    /// whether it's on the card; the card waiting to open.
    card: Option<usize>,
    on_ring: Option<usize>,
    on_card: bool,
    opening: Option<Task<()>>,
    closing: Option<Task<()>>,
    /// The rings past the rail's room, open in a popover beside "+N"; whether the pointer is on
    /// "+N" or that popover; how many rings the rail drew (the rest are the popover's).
    more: bool,
    on_more: bool,
    more_closing: Option<Task<()>>,
    drawn: usize,
}

impl Rings {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Rings {
        let mut rings = Rings { client, live, accounts: None, rail: None, picked: None, confirming: None, resetting: None, reset_said: None, agents: None, trying: None, now: None, _following: None, fallback: None, again: None, again_pending: false, card: None, on_ring: None, on_card: false, opening: None, closing: None, more: false, on_more: false, more_closing: None, drawn: 0 };
        if live {
            if rings.client.streams() {
                let follow = rings.client.follow_usage();
                rings._following = Some(cx.spawn(async move |this, cx| {
                    while let Ok(update) = follow.updates().recv().await {
                        if matches!(update, Followed::Now(_))
                            && this.update(cx, |this, cx| this.read_again(cx)).is_err()
                        {
                            break;
                        }
                    }
                }));
            }
            rings.read_again(cx);
        }
        rings
    }

    /// Reads the accounts now, off this thread, and schedules a fallback if no event comes.
    pub fn read_again(&mut self, cx: &mut Context<Self>) {
        if !self.live {
            return self.read_at_once(cx);
        }
        self.fallback = None;
        if self.again.is_some() {
            self.again_pending = true;
            return;
        }
        let client = self.client.clone();
        self.again = Some(cx.spawn(async move |this, cx| {
            let accounts = cx.background_executor().spawn(async move { client.usage_snapshot() }).await;
            let delay = if accounts.is_ok() { REREAD } else { RETRY };
            this.update(cx, |this, cx| {
                this.again = None;
                this.take(accounts, cx);
                if std::mem::take(&mut this.again_pending) {
                    this.read_again(cx);
                    return;
                }
                this.fallback = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    this.update(cx, |this, cx| this.read_again(cx)).ok();
                }));
            }).ok();
        }));
    }

    /// Reads the accounts at once, on this thread (shots and tests, against a stand-in).
    pub fn read_at_once(&mut self, cx: &mut Context<Self>) {
        let accounts = self.client.usage_snapshot();
        self.take(accounts, cx);
    }

    pub fn set_now(&mut self, now: f64) {
        self.now = Some(now);
    }

    /// What the box said. One that can't be read keeps what was there; where that's for the
    /// coding agents' state, it's kept with it, to say.
    fn take(&mut self, accounts: kuvo_box::Result<UsageSnapshot>, cx: &mut Context<Self>) {
        match accounts {
            Ok(snapshot) => {
                self.accounts = Some(snapshot.rows);
                self.rail = snapshot.rail;
                self.agents = None;
            }
            Err(error) => {
                if let Some(refusal) = error.refusal().filter(|refusal| refusal.about_agents()) {
                    self.agents = Some(refusal.clone());
                }
            }
        }
        cx.notify();
    }

    pub fn accounts(&self) -> Option<&[Account]> {
        self.accounts.as_deref()
    }

    /// The coding agents' state the rings show, where the box said one.
    pub fn agents(&self) -> Option<&Refusal> {
        self.agents.as_ref()
    }

    /// Whether the rings are marked as updating: the last readings, while the agents restart.
    pub fn updating(&self) -> bool {
        self.accounts.is_some() && self.agents.as_ref().is_some_and(Refusal::agents_restarting)
    }

    /// The box's Try Again for its coding agents: answered once they run (then read again), or with
    /// how they stand now.
    pub fn take_action(&mut self, action: Offered, cx: &mut Context<Self>) {
        if self.trying.is_some() {
            return;
        }
        let client = self.client.clone();
        let after = |this: &mut Rings, done: kuvo_box::Result<()>, cx: &mut Context<Rings>| {
            this.trying = None;
            match done {
                Err(error) if error.refusal().is_some_and(Refusal::about_agents) => this.agents = error.refusal().cloned(),
                // (Running, or it can't be asked: read again, which says which.)
                _ => this.read_again(cx),
            }
            cx.notify();
        };
        if !self.live {
            let done = client.take_action(&action);
            after(self, done, cx);
            return;
        }
        self.trying = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { client.take_action(&action) }).await;
            this.update(cx, |this, cx| after(this, done, cx)).ok();
        }));
        cx.notify();
    }

    fn now(&self) -> f64 {
        self.now.unwrap_or_else(time::now_ms)
    }

    /// The accounts drawn as rings: those signed in on this computer, as its box says (`boxes`,
    /// `here`: what its Accounts shows), and never a plan that ended (`ended`).
    fn ringed(&self) -> Vec<&Account> {
        self.accounts.iter().flatten().filter(|account| account.here() && !account.ended).collect()
    }

    /// The rings to draw, in order: as the box lays them out (`rail`: an account's, or one for an
    /// agent's many), else one an account as `ringed` lists them (a box before cards).
    fn shown(&self) -> Vec<Shown> {
        let rows = self.accounts.as_deref().unwrap_or_default();
        let find = |id: &str| rows.iter().find(|row| row.id.as_deref() == Some(id)).cloned();
        match &self.rail {
            Some(rail) => rail
                .iter()
                .filter_map(|item| {
                    let ring = find(&item.ring)?;
                    let members = item.rows.iter().filter_map(|id| find(id)).collect();
                    Some(Shown { item: Some(item.clone()), ring, members })
                })
                .collect(),
            None => self.ringed().into_iter().map(|account| Shown { item: None, ring: account.clone(), members: vec![account.clone()] }).collect(),
        }
    }

    /// Asks before using one of an account's resets: its card's footer opens the confirm.
    pub fn ask_reset(&mut self, row: String, cx: &mut Context<Self>) {
        self.confirming = Some(row);
        self.reset_said = None;
        cx.notify();
    }

    fn cancel_reset(&mut self, cx: &mut Context<Self>) {
        self.confirming = None;
        cx.notify();
    }

    /// Uses the reset the confirm named (the box spends the soonest to expire), then reads again.
    fn use_reset(&mut self, row: String, cx: &mut Context<Self>) {
        if self.resetting.is_some() {
            return;
        }
        let client = self.client.clone();
        let after = |this: &mut Rings, row: String, done: kuvo_box::Result<Option<String>>, cx: &mut Context<Rings>| {
            this.resetting = None;
            this.confirming = None;
            this.reset_said = match done {
                Ok(None) => None,
                Ok(Some(words)) => Some((row, words)),
                Err(error) => Some((row, error.to_string())),
            };
            this.read_again(cx);
            cx.notify();
        };
        if !self.live {
            let done = client.use_limit_reset(&row);
            after(self, row, done, cx);
            return;
        }
        self.resetting = Some(cx.spawn(async move |this, cx| {
            let asked = row.clone();
            let done = cx.background_executor().spawn(async move { client.use_limit_reset(&asked) }).await;
            this.update(cx, |this, cx| after(this, row, done, cx)).ok();
        }));
        cx.notify();
    }

    /// The pointer came onto a ring, or left it: its card opens once it rests there (at once
    /// where another's is open), and closes once the pointer is on neither ring nor card.
    fn ring_hovered(&mut self, ix: usize, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.on_ring = Some(ix);
            if self.card.is_some() {
                self.card = Some(ix);
                self.opening = None;
            } else {
                self.opening = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CARD_DELAY).await;
                    this.update(cx, |this, cx| {
                        if this.on_ring == Some(ix) {
                            this.card = Some(ix);
                            cx.notify();
                        }
                    })
                    .ok();
                }));
            }
        } else if self.on_ring == Some(ix) {
            self.on_ring = None;
        }
        self.settle(cx);
    }

    fn card_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.on_card = hovered;
        self.settle(cx);
    }

    /// Off both ring and card: the card closes, after a moment (`CARD_GRACE`) in which reaching
    /// another ring moves it there instead.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.on_ring.is_none() && !self.on_card {
            self.opening = None;
            if self.card.is_some() && self.closing.is_none() {
                self.closing = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CARD_GRACE).await;
                    this.update(cx, |this, cx| {
                        this.closing = None;
                        if this.on_ring.is_none() && !this.on_card {
                            this.card = None;
                            cx.notify();
                        }
                    })
                    .ok();
                }));
            }
        } else {
            self.closing = None;
        }
        // The rings behind "+N" stay out while the pointer is on "+N", their popover, one of them
        // or its card; off all of them, they go after the same moment.
        let drawn = self.drawn;
        if self.more && !self.on_more && !self.on_card && !self.on_ring.is_some_and(|ix| ix >= drawn) {
            if self.more_closing.is_none() {
                self.more_closing = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CARD_GRACE).await;
                    this.update(cx, |this, cx| {
                        this.more_closing = None;
                        if !this.on_more && !this.on_card && !this.on_ring.is_some_and(|ix| ix >= this.drawn) {
                            this.more = false;
                            cx.notify();
                        }
                    })
                    .ok();
                }));
            }
        } else {
            self.more_closing = None;
        }
        cx.notify();
    }

    /// The pointer came onto "+N" or its popover, or left: the rest of the rings open at once.
    fn more_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        self.on_more = hovered;
        if hovered {
            self.more = true;
        }
        self.settle(cx);
    }

    /// Opens the rings behind "+N" (a click, or shots).
    pub fn show_more(&mut self, cx: &mut Context<Self>) {
        self.more = true;
        self.more_closing = None;
        cx.notify();
    }

    /// Opens a ring's card as if the pointer rested on it (shots).
    pub fn show_card(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.on_ring = Some(ix);
        self.card = Some(ix);
        cx.notify();
    }

    fn close_card(&mut self, cx: &mut Context<Self>) {
        self.card = None;
        self.picked = None;
        if self.resetting.is_none() {
            self.confirming = None;
        }
        self.opening = None;
        self.closing = None;
        self.on_card = false;
        self.more = false;
        self.on_more = false;
        self.more_closing = None;
        cx.notify();
    }
}

impl Render for Rings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        // The coding agents down (or restarting before anything was read): one ring saying so, in
        // the box's words, where the rings would be.
        let restarting = self.agents.as_ref().is_some_and(Refusal::agents_restarting);
        if let Some(state) = self.agents.clone().filter(|_| !restarting || self.accounts.is_none()) {
            if self.card.is_some_and(|ix| ix > 0) || self.on_ring.is_some_and(|ix| ix > 0) {
                self.card = None;
                self.on_ring = None;
            }
            let ring = state_ring(&state, self.card == Some(0), self.trying.is_some(), cx);
            return div().flex().flex_col().items_center().gap(space::S2).pb(space::S2).child(ring).into_any_element();
        }
        if self.accounts.is_none() {
            return div().into_any_element();
        }
        let accounts: Vec<Shown> = self.shown();
        let now = self.now();
        // As many as the rail has room for (four at most), the rest behind "+N" (which takes a
        // ring's room itself), so Help and Settings stay in reach in a short window.
        let room = ((f32::from(window.viewport_size().height) - RAIL_REST) / RING_ROOM).floor().max(0.) as usize;
        let most = if accounts.len() <= room.min(MOST_RINGS) { accounts.len() } else { room.saturating_sub(1).min(MOST_RINGS) };
        // A ring gone since (its account left the list, or behind "+N" now) takes its card along,
        // and what the pointer was on: its card's or ring's leaving is never heard once it's gone.
        self.drawn = most;
        if accounts.len() <= most {
            self.more = false;
            self.on_more = false;
            self.more_closing = None;
        }
        if self.card.is_some_and(|ix| ix >= accounts.len()) || self.on_ring.is_some_and(|ix| ix >= accounts.len()) {
            self.card = None;
            self.on_ring = None;
            self.on_card = false;
            self.opening = None;
            self.closing = None;
        }
        let card = self.card;
        // (Restarting: each card says so, in the box's words, under what was last read.)
        let updating = self.agents.as_ref().filter(|_| restarting).map(|state| state.message.clone());
        let state = CardState { picked: self.picked.clone(), confirming: self.confirming.clone(), resetting: self.resetting.is_some(), said: self.reset_said.clone() };
        let mut rings: Vec<AnyElement> = accounts.iter().take(most).enumerate().map(|(ix, shown)| ring_button(ix, shown, now, card == Some(ix), updating.clone(), &state, cx)).collect();
        // Past the rail's room: "+N", opening the rest beside it, laid out as the rail lays them
        // out; each opens its card as a rail ring does.
        if accounts.len() > most {
            let more = accounts.len() - most;
            let hover = c.hover;
            let open = self.more;
            let rest: Vec<AnyElement> = accounts.iter().enumerate().skip(most).map(|(ix, shown)| ring_button(ix, shown, now, card == Some(ix), updating.clone(), &state, cx)).collect();
            rings.push(
                div()
                    .id("more-rings")
                    .debug_selector(|| "more-rings".into())
                    .relative()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(RING)
                    .rounded(radius::PILL)
                    .border_1()
                    .border_color(c.border)
                    .cursor_pointer()
                    .when(open, |d| d.bg(hover))
                    .hover(move |s| s.bg(hover))
                    .text_ui(TypeSize::Caption)
                    .medium()
                    .text_color(c.text_muted)
                    .child(format!("+{more}"))
                    .when(!open, |d| d.tooltip(move |_, cx| Tooltip::new(format!("{more} more")).build(cx)))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.more_hovered(*hovered, cx)))
                    .on_click(cx.listener(|this, _, _, cx| this.show_more(cx)))
                    .when(open, |d| d.child(more_beside(rest, cx)))
                    .into_any_element(),
            );
        }
        // None signed in: an empty ring that says where to sign in. (Signed in with nothing read yet: no ring.)
        if accounts.is_empty() && self.ringed().is_empty() && !self.client.gate().is_held() {
            let hover = c.hover;
            rings.push(
                div()
                    .id("no-accounts")
                    .debug_selector(|| "no-accounts".into())
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .size(RING)
                    .rounded(radius::PILL)
                    .border_1()
                    .border_color(c.border)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .child(Icon::new(IconName::Plus).color(c.icon))
                    .tooltip(|_, cx| Tooltip::new("Sign in to an account to see its limits here").build(cx))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowAccounts), cx))
                    .into_any_element(),
            );
        }
        div()
            .debug_selector(move || if restarting { "rings-updating".into() } else { "rings".into() })
            .flex()
            .flex_col()
            .items_center()
            .gap(space::S1_5)
            .pb(space::S2)
            .children(rings)
            .into_any_element()
    }
}

/// The coding agents' state where the rings would be: a ring with a warning while they're down, a
/// spinner while they restart. Resting on it opens its card, with the box's sentence and its Try
/// Again; clicking it opens Insights.
fn state_ring(state: &Refusal, open: bool, trying: bool, cx: &mut Context<Rings>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let hover = c.hover;
    let down = !state.agents_restarting();
    let inside: AnyElement = if down { Icon::new(IconName::Warning).color(c.warning).into_any_element() } else { spinner("rings-restarting-spinner", IconSize::Nav, c.text_muted).into_any_element() };
    let selector = if down { "rings-agents-down" } else { "rings-agents-restarting" };
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(RING + px(6.))
        .rounded(radius::PILL)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(div().flex().flex_none().items_center().justify_center().size(RING).rounded(radius::PILL).border_1().border_color(c.border).child(inside))
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.ring_hovered(0, *hovered, cx)))
        .on_click(cx.listener(|this, _, window, cx| {
            this.close_card(cx);
            window.dispatch_action(Box::new(ShowUsage), cx);
        }))
        .when(open, |ring| ring.child(state_card_beside(state, trying, cx)))
        .into_any_element()
}

/// The rings behind "+N": beside it, in a column as the rail has them, each opening its card.
fn more_beside(rest: Vec<AnyElement>, cx: &mut Context<Rings>) -> impl IntoElement {
    let column = div().debug_selector(|| "more-rings-popover".into()).flex().flex_col().items_center().gap(space::S2).children(rest);
    let content = div()
        .id("more-rings-card")
        .occlude()
        .pl(space::S2)
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.more_hovered(*hovered, cx)))
        .child({
            // (A ring's room each, like the rail: not a card's width.)
            let theme = cx.theme();
            div().p(space::S1_5).rounded(radius::CARD).bg(theme.colors.elevated).border_1().border_color(theme.colors.border).shadow(theme.elevated_shadow()).child(column)
        });
    Popover::new("more-rings-motion", Placement::beside().flush(), content)
}

/// The state ring's card: the box's sentence, and its Try Again where it offers one (busy while
/// it goes).
fn state_card_beside(state: &Refusal, trying: bool, cx: &mut Context<Rings>) -> impl IntoElement {
    let c = cx.theme().colors.clone();
    let again = state.action.clone().map(|action| {
        let label = action.label.clone();
        div().debug_selector(|| "rings-try-again".into()).child(
            Button::new("rings-try-again", label).size(ButtonSize::Small).disabled(trying).on_click(cx.listener(move |this, _, _, cx| this.take_action(action.clone(), cx))),
        )
    });
    let card = div()
        .flex()
        .flex_col()
        .items_start()
        .gap(space::S3)
        .child(div().debug_selector(|| "rings-agents-words".into()).text_ui(TypeSize::Small).text_color(c.text).child(state.message.clone()))
        .children(again);
    let content = div()
        .id("rings-agents-card")
        .debug_selector(|| "ring-card".into())
        .occlude()
        .pl(space::S2)
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.card_hovered(*hovered, cx)))
        .child(card_frame(card, cx));
    Popover::new("rings-agents-card-motion", Placement::beside().flush(), content)
}

/// The colour of a level, as the box says it: never a threshold of this app's.
pub fn level_color(level: Level, cx: &App) -> Hsla {
    let c = &cx.theme().colors;
    match level {
        Level::Over => c.danger,
        Level::Near => c.warning,
        Level::Calm => c.success,
        // A word this app doesn't know: quiet, never a colour of its own choosing.
        Level::Unknown => c.text_muted,
    }
}

/// The colour of a level's words ("12% left"): the level's own, with the amber for words.
pub fn level_words_color(level: Level, cx: &App) -> Hsla {
    match level {
        Level::Near => cx.theme().colors.warning_text,
        other => level_color(other, cx),
    }
}

fn ring_button(ix: usize, shown: &Shown, now: f64, open: bool, updating: Option<String>, state: &CardState, cx: &mut Context<Rings>) -> AnyElement {
    let account = &shown.ring;
    let c = cx.theme().colors.clone();
    let hover = c.hover;
    // The box's rings (`rows[].rings`): its short window outside and its long one inside, one
    // where it says one; each filled with what's left of it (a full ring, all of it), coloured by
    // the box's level. A plan with no window has an empty track. Readings the box says are all
    // old (its card's `stale`) are drawn muted, never in a level's colour.
    let rings = account.rings();
    let stale = account.card.as_ref().is_some_and(|card| card.stale);
    let arcs_drawn: Vec<AnyElement> = if rings.is_empty() {
        vec![arcs(RING, STROKE, 0., c.text_muted, c.border).into_any_element()]
    } else {
        rings
            .iter()
            .enumerate()
            .map(|(ix, (used, level))| {
                let size = RING - (STROKE + INNER_GAP) * 2. * ix as f32;
                let inset = (STROKE + INNER_GAP) * ix as f32;
                let selector = format!("ring-{}-arc-{ix}", account_key(account));
                // (How it's drawn, named for tests: "…-muted" where it's old.)
                let (color, how) = if stale { (c.text_muted, "muted") } else { (level_color(*level, cx), "level") };
                let drawn = format!("ring-{}-arc-{ix}-{how}", account_key(account));
                div()
                    .debug_selector(move || selector)
                    .absolute()
                    .top(inset)
                    .left(inset)
                    .size(size)
                    .child(div().debug_selector(move || drawn).absolute().top_0().left_0().size(size).child(arcs(size, STROKE, 1. - *used, color, c.border)))
                    .into_any_element()
            })
            .collect()
    };
    // The mark sits in the circle inside the innermost ring: the standard's share of it.
    let innermost = RING - (STROKE + INNER_GAP) * 2. * rings.len().saturating_sub(1) as f32;
    let mark: AnyElement = match kuvo_ui::icon::Mark::of_service(&account.service) {
        Some(mark) => mark.in_tile(innermost - STROKE * 2.).into_any_element(),
        // A service a newer box names, with no mark here: its first letter.
        None => div().text_ui(TypeSize::Caption).medium().text_color(c.text_muted).child(account.service.chars().next().map(|first| first.to_uppercase().to_string()).unwrap_or_default()).into_any_element(),
    };
    let selector = format!("ring-{ix}");
    let filter = UsageFilter { title: account.title.clone(), account: account.id.clone().filter(|id| !id.is_empty()), provider: account.service.clone() };
    div()
        .id(SharedString::from(format!("ring-{ix}")))
        .debug_selector(move || selector)
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(RING + px(6.))
        .rounded(radius::PILL)
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .child(
            div()
                .relative()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(RING)
                // (The last readings while the coding agents restart: quieter, its card says why.)
                .when(updating.is_some(), |d| d.opacity(UPDATING_OPACITY))
                .children(arcs_drawn)
                .child(mark)
                // An agent's many accounts: how many, beside its one ring.
                .children(shown.item.as_ref().and_then(|item| item.count).filter(|count| *count > 1).map(|count| {
                    let selector = format!("ring-{ix}-count");
                    div()
                        .debug_selector(move || selector)
                        .absolute()
                        .bottom(px(-2.))
                        .right(px(-4.))
                        .h(px(13.))
                        .min_w(px(15.))
                        .px(px(3.))
                        .rounded(radius::PILL)
                        .bg(c.elevated)
                        .border_1()
                        .border_color(c.border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.))
                        .line_height(px(11.))
                        .medium()
                        .text_color(c.text_muted)
                        .child(count.to_string())
                })),
        )
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.ring_hovered(ix, *hovered, cx)))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.close_card(cx);
            window.dispatch_action(Box::new(filter.clone()), cx);
        }))
        .when(open, |ring| ring.child(card_beside(shown, now, updating, state, cx)))
        .into_any_element()
}

/// A ring's card: to its right, top-aligned with it (by the rule in `kuvo_ui::anchor`), over
/// everything else and taking the pointer's clicks itself, so what's under it isn't reached and the
/// rings below stay in view. It starts where the ring ends (its gap is padding it takes the pointer
/// on), so the pointer moves onto it without closing it.
fn card_beside(shown: &Shown, now: f64, updating: Option<String>, state: &CardState, cx: &mut Context<Rings>) -> impl IntoElement {
    let account = &shown.ring;
    let framed = match (&shown.item, &account.card) {
        // An agent's many: their strip, and one of them in full.
        (Some(item), _) if !item.strip.is_empty() => words_frame(many_card(item, &shown.members, now, updating, state, cx), cx),
        // The box's words for the account.
        (_, Some(card)) => words_frame(one_card(account, card, now, updating, state, cx), cx),
        // A box before cards: what this app drew of its windows then.
        _ => card_frame(account_card(account, now, updating, cx), cx),
    };
    let key = account_key(account);
    let content = div()
        .id(SharedString::from(format!("ring-card-{key}")))
        .debug_selector(|| "ring-card".into())
        .occlude()
        .pl(space::S2)
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.card_hovered(*hovered, cx)))
        .child(framed);
    Popover::new(SharedString::from(format!("ring-card-motion-{key}")), Placement::beside().flush(), content)
}

/// How a ring's arcs are named in tests: the account's service and label.
fn account_key(account: &Account) -> String {
    format!("{}{}", account.service, account.label.as_deref().filter(|label| !label.is_empty()).map(|label| format!("-{label}")).unwrap_or_default())
}

/// Paints a ring: a faint track, and an arc from the top, clockwise, for `share` (0 to 1).
fn arcs(size: Pixels, stroke: Pixels, share: f32, color: Hsla, track: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let r = (size - stroke) / 2.;
            let center = point(bounds.origin.x + size / 2., bounds.origin.y + size / 2.);
            let style = || PathStyle::Stroke(StrokeOptions { line_width: f32::from(stroke), line_cap: LineCap::Round, ..Default::default() });
            let top = point(center.x, center.y - r);
            let bottom = point(center.x, center.y + r);
            let mut full = PathBuilder::stroke(stroke).with_style(style());
            full.move_to(top);
            full.arc_to(point(r, r), px(0.), false, true, bottom);
            full.arc_to(point(r, r), px(0.), false, true, top);
            if let Ok(path) = full.build() {
                window.paint_path(path, track);
            }
            let share = share.clamp(0., 1.);
            if share <= 0.005 {
                return;
            }
            let mut arc = PathBuilder::stroke(stroke).with_style(style());
            arc.move_to(top);
            if share >= 0.995 {
                arc.arc_to(point(r, r), px(0.), false, true, bottom);
                arc.arc_to(point(r, r), px(0.), false, true, top);
            } else {
                let angle = share * std::f32::consts::TAU;
                let end = point(center.x + r * angle.sin(), center.y - r * angle.cos());
                arc.arc_to(point(r, r), px(0.), share > 0.5, true, end);
            }
            if let Ok(path) = arc.build() {
                window.paint_path(path, color);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size(size)
}

/// What resting on a ring shows: the account, its plan, and what's left of each window with when
/// it resets; while it's being updated (the coding agents restarting), the box's words for that
/// at its foot.
fn account_card(account: &Account, now: f64, updating: Option<String>, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let title = account.title.clone();
    let windows = account.windows.iter().map(|window| {
        // A window that started over, as the box says: not read since, not used (PROTOCOL.md).
        let over = window.expired;
        let (color, words) = (level_color(window.level, cx), level_words_color(window.level, cx));
        // (A level this app doesn't know is drawn as quietly as a calm one.)
        let calm = matches!(window.level, Level::Calm | Level::Unknown);
        let left = 1. - window.used.clamp(0., 1.);
        let said = if over { "Not read since it reset".to_owned() } else { format!("{}% left", (left * 100.).round() as u32) };
        let resets = window.resets_at.filter(|_| !over).map(|at| format!("Resets in {}", time::until(at, now)));
        div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::S1_5)
                    .text_ui(TypeSize::Small)
                    .child(div().min_w_0().truncate().text_color(c.text).child(window.title.clone()))
                    .child(div().flex_none().text_color(if calm { c.text_muted } else { words }).when(!calm, |d| d.medium()).child(said)),
            )
            .child(
                // (What's left, as the ring has it; one that reset since it was read, all of it.)
                div().h(px(4.)).w_full().rounded(radius::PILL).bg(c.border).child(div().h_full().w(gpui::relative(left)).rounded(radius::PILL).bg(color)),
            )
            .children(resets.map(|resets| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(resets)))
    });
    div()
        .flex()
        .flex_col()
        .gap(space::S3)
        .child(
            div()
                .flex()
                .flex_col()
                .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(title))
                .children(account.plan.clone().map(|plan| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(format!("{plan} plan")))),
        )
        .children(windows)
        .children(updating.map(|words| div().debug_selector(|| "ring-card-updating".into()).flex().items_start().gap(space::S1_5).text_ui(TypeSize::Caption).text_color(c.text_muted).child(div().pt(px(1.)).child(spinner("ring-card-updating-spinner", IconSize::Nav, c.text_faint))).child(div().flex_1().min_w_0().child(words))))
        .into_any_element()
}

// MARK: The box's cards (PROTOCOL.md, "Cards and the rail")

/// A ring on the rail: the account it draws, the box's item for it where it said one, and the
/// accounts it stands for (one, or an agent's many, in the strip's order).
#[derive(Clone)]
struct Shown {
    item: Option<RailItem>,
    ring: Account,
    members: Vec<Account>,
}

/// What a card's drawing depends on besides the box's words: the account picked in a strip, the
/// confirm open, a reset under way, and what the box said of one that wasn't used.
struct CardState {
    picked: Option<String>,
    confirming: Option<String>,
    resetting: bool,
    said: Option<(String, String)>,
}

/// A tone's colour; none for `unknown` (drawn quietly, never coloured).
fn tone_color(tone: CardTone, cx: &App) -> Option<Hsla> {
    let c = &cx.theme().colors;
    match tone {
        CardTone::Calm => Some(c.success),
        CardTone::Warning => Some(c.warning),
        CardTone::Danger => Some(c.danger),
        CardTone::Unknown => None,
    }
}

/// A word as written here: its text, then its moment in this computer's time.
fn written(word: &CardWord, now: f64) -> String {
    match word.at {
        Some(at) if word.written_as.as_deref() == Some("date") => format!("{}{}", word.text, time::date(at, now)),
        Some(at) => format!("{}{}", word.text, time::moment(at, now)),
        None => word.text.clone(),
    }
}

/// The box's words, in a row, each in its tone.
fn words_row(words: &[CardWord], now: f64, cx: &App) -> gpui::Div {
    toned_words(words, now, false, cx)
}

/// The box's words, each in its tone; `muted` (an old reading), each as quiet as a muted word.
fn toned_words(words: &[CardWord], now: f64, muted: bool, cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    div().flex().items_baseline().whitespace_nowrap().children(words.iter().map(|word| {
        let color = match word.tone.as_deref() {
            Some("faint") => c.text_faint,
            _ if muted => c.text_muted,
            Some("warning") => c.warning_text,
            Some("danger") => c.danger,
            Some("muted") => c.text_muted,
            _ => c.text,
        };
        div().text_color(color).when(word.strong, |d| d.medium()).child(written(word, now))
    }))
}

/// One window: its name and the box's line, and a slim bar of what's left, coloured by how it
/// stands; a reading the box says is old, its bar and words muted.
fn card_line(key: &str, line: &CardLine, now: f64, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let selector = format!("card-{key}-line-{}", line.window);
    // (How it's drawn, named for tests: "…-muted" where it's old.)
    let (fill, how) = if line.stale { (c.text_muted, "muted") } else { (tone_color(line.tone, cx).unwrap_or(c.text_faint), "toned") };
    let drawn = format!("card-{key}-line-{}-{how}", line.window);
    let used_up = line.tone == CardTone::Danger && !line.stale;
    let left = line.left.clamp(0., 1.);
    div()
        .debug_selector(move || selector)
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(
            div()
                .flex()
                .items_baseline()
                .whitespace_nowrap()
                .text_ui(TypeSize::Small)
                .child(div().medium().text_color(c.text).child(line.title.clone()))
                .child(div().text_color(c.text_faint).child(" · "))
                .child(toned_words(&line.words, now, line.stale, cx)),
        )
        .child(
            div()
                .debug_selector(move || drawn)
                .h(px(3.))
                .w_full()
                .rounded(radius::PILL)
                .bg(if used_up { c.danger.opacity(0.24) } else { c.border })
                .when(!used_up && left > 0.005, |d| d.child(div().h_full().w(gpui::relative(left)).rounded(radius::PILL).bg(fill))),
        )
        .into_any_element()
}

/// An account in full: its windows, why there's nothing (or not all) to show, and its resets.
fn account_body(account: &Account, card: &Card, now: f64, state: &CardState, cx: &mut Context<Rings>) -> gpui::Div {
    let c = cx.theme().colors.clone();
    let key = account_key(account);
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .children(card.lines.iter().map(|line| card_line(&key, line, now, cx)))
        .children(card.note.clone().map(|note| {
            let selector = format!("card-{key}-note");
            div().debug_selector(move || selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(note)
        }))
        .children(card.resets.as_ref().zip(account.id.clone()).map(|(resets, row)| resets_footer(row, resets, now, state, cx)))
}

/// Its resets, below its windows: how many and when the next expires, with "Use a reset" at the
/// right. Asked to use one, the row itself turns into the question, in place inside the card, with
/// Cancel and the box's button (nothing opens over the card, so the pointer never leaves it).
fn resets_footer(row: String, resets: &CardResets, now: f64, state: &CardState, cx: &mut Context<Rings>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let confirming = state.confirming.as_deref() == Some(row.as_str());
    let footer = div()
        .debug_selector(|| "ring-card-resets".into())
        .pt(px(10.))
        .border_t_1()
        .border_color(c.border);
    if confirming {
        let use_row = row.clone();
        return footer
            .child(
                div()
                    .debug_selector(|| "ring-card-confirm".into())
                    .flex()
                    .flex_col()
                    .gap(space::S1_5)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(words_row(&resets.confirm.title, now, cx).text_ui(TypeSize::Small).medium().whitespace_normal())
                            .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(resets.confirm.message.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(space::S1_5)
                            .child(div().debug_selector(|| "ring-card-confirm-cancel".into()).child(Button::new("ring-card-confirm-cancel", resets.confirm.cancel.clone()).size(ButtonSize::Small).ghost().disabled(state.resetting).on_click(cx.listener(|this, _, _, cx| this.cancel_reset(cx)))))
                            .child(
                                div().debug_selector(|| "ring-card-confirm-use".into()).child(
                                    Button::new("ring-card-confirm-use", resets.confirm.button.clone())
                                        .size(ButtonSize::Small)
                                        .primary()
                                        .loading(state.resetting)
                                        .on_click(cx.listener(move |this, _, _, cx| this.use_reset(use_row.clone(), cx))),
                                ),
                            ),
                    ),
            )
            .into_any_element();
    }
    let said = state.said.as_ref().filter(|(said, _)| *said == row).map(|(_, words)| words.clone());
    let ask = row.clone();
    let left: AnyElement = match said {
        Some(words) => div().debug_selector(|| "ring-card-reset-said".into()).min_w_0().truncate().text_ui(TypeSize::Caption).text_color(c.danger).child(words).into_any_element(),
        None => {
            // (Its first words, for tests: "1 reset left".)
            let count = format!("ring-card-resets-{}", resets.words.first().map(|word| word.text.as_str()).unwrap_or_default());
            words_row(&resets.words, now, cx).debug_selector(move || count).text_ui(TypeSize::Caption).into_any_element()
        }
    };
    footer
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(space::S3)
                .child(left)
                .child(
                    div().debug_selector(|| "ring-card-use-reset".into()).flex_none().child(
                        Button::new("ring-card-use-reset", resets.action.clone()).size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.ask_reset(ask.clone(), cx))),
                    ),
                ),
        )
        .into_any_element()
}

/// "as of 14:05", where the box says its numbers aren't current.
fn as_of(card: &Card, now: f64) -> Option<String> {
    (!card.as_of.is_empty()).then(|| card.as_of.iter().map(|word| written(word, now)).collect())
}

fn card_header(service: &str, title: String, right: Option<String>, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let mark: AnyElement = match kuvo_ui::icon::Mark::of_service(service) {
        Some(mark) => mark.in_tile(px(16.)).into_any_element(),
        None => div().into_any_element(),
    };
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(space::S3)
        .child(div().flex().items_center().gap(space::S1_5).min_w_0().child(mark).child(div().debug_selector(|| "ring-card-title".into()).truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(title)))
        .children(right.map(|right| div().debug_selector(|| "ring-card-aside".into()).flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(right)))
        .into_any_element()
}

fn updating_line(updating: Option<String>, cx: &App) -> Option<AnyElement> {
    let c = cx.theme().colors.clone();
    updating.map(|words| div().debug_selector(|| "ring-card-updating".into()).flex().items_start().gap(space::S1_5).text_ui(TypeSize::Caption).text_color(c.text_muted).child(div().pt(px(1.)).child(spinner("ring-card-updating-spinner", IconSize::Nav, c.text_faint))).child(div().flex_1().min_w_0().child(words)).into_any_element())
}

/// One account's card: its name, and only its own windows, in the box's words.
fn one_card(account: &Account, card: &Card, now: f64, updating: Option<String>, state: &CardState, cx: &mut Context<Rings>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(card_header(&account.service, card.title.clone(), as_of(card, now), cx))
        .child(account_body(account, card, now, state, cx))
        .children(updating_line(updating, cx))
        .into_any_element()
}

/// A card in the box's words: framed as `card_frame` frames one, as wide as its lines (one line a
/// window, never wrapped), from its usual width.
fn words_frame(content: impl IntoElement, cx: &App) -> gpui::Div {
    let theme = cx.theme();
    div()
        .min_w(px(280.))
        .p(space::S4)
        .rounded(radius::CARD)
        .bg(theme.colors.elevated)
        .border_1()
        .border_color(theme.colors.border)
        .shadow(theme.elevated_shadow())
        .child(content)
}

/// More marks than this show as slim upright bars; up to it, each with its name.
const NAMED_MARKS: usize = 6;

/// An agent's many accounts: how many are fine, a mark of each, emptiest first (resting on one
/// shows it), and the one in use (else the emptiest) in full below.
fn many_card(item: &RailItem, members: &[Account], now: f64, updating: Option<String>, state: &CardState, cx: &mut Context<Rings>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let selected = state.picked.clone().filter(|picked| item.rows.contains(picked)).unwrap_or_else(|| item.selected.clone());
    let service = members.first().map(|member| member.service.clone()).unwrap_or_default();
    let named = item.strip.len() <= NAMED_MARKS;
    let marks = item.strip.iter().enumerate().map(|(ix, mark)| {
        let on = mark.row == selected;
        // (An account whose readings the box says are all old: its mark muted.)
        let stale = members.iter().find(|member| member.id.as_deref() == Some(mark.row.as_str())).and_then(|member| member.card.as_ref()).is_some_and(|card| card.stale);
        let (color, how) = if stale { (Some(c.text_muted), "muted") } else { (tone_color(mark.tone, cx), "toned") };
        let drawn = format!("ring-strip-{ix}-{how}");
        let used_up = mark.tone == CardTone::Danger && !stale;
        let left = mark.left.unwrap_or(0.).clamp(0., 1.);
        let row = mark.row.clone();
        let selector = format!("ring-strip-{ix}");
        let base = div()
            .id(SharedString::from(format!("ring-strip-{ix}")))
            .debug_selector(move || selector)
            .rounded(radius::SMALL)
            .when(on, |d| d.bg(c.hover))
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    this.picked = Some(row.clone());
                    cx.notify();
                }
            }));
        let track = if used_up { c.danger.opacity(0.24) } else { c.border };
        if named {
            base.flex_1()
                .min_w_0()
                .px(px(6.))
                .py(px(5.))
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(div().truncate().text_ui(TypeSize::Small).when(on, |d| d.medium()).text_color(if on { c.text } else { c.text_muted }).child(mark.name.clone()))
                .child(div().debug_selector(move || drawn).h(px(3.)).w_full().rounded(radius::PILL).bg(track).children(color.filter(|_| !used_up && left > 0.005).map(|color| div().h_full().w(gpui::relative(left)).rounded(radius::PILL).bg(color))))
                .into_any_element()
        } else {
            base.flex_1()
                .h(px(64.))
                .px(px(2.))
                .py(px(4.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .debug_selector(move || drawn)
                        .w(px(8.))
                        .h_full()
                        .rounded(radius::PILL)
                        .bg(track)
                        .flex()
                        .flex_col()
                        .justify_end()
                        .children(color.filter(|_| !used_up && left > 0.005).map(|color| div().w_full().h(gpui::relative(left)).rounded(radius::PILL).bg(color))),
                )
                .into_any_element()
        }
    });
    let shown = members.iter().find(|member| member.id.as_deref() == Some(selected.as_str()));
    let heading = item.strip.iter().find(|mark| mark.row == selected).map(|mark| mark.heading.clone()).unwrap_or_default();
    div()
        .min_w(px(330.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(card_header(&service, item.title.clone(), item.summary.clone(), cx))
        .child(div().flex().items_end().gap(px(2.)).children(marks))
        .child(div().h(px(1.)).w_full().bg(c.border))
        .when(!heading.is_empty(), |d| {
            let old = shown.and_then(|account| account.card.as_ref()).and_then(|card| as_of(card, now));
            d.child(
                div()
                    .debug_selector(|| "ring-card-heading".into())
                    .flex()
                    .items_baseline()
                    .justify_between()
                    .gap(space::S3)
                    .child(words_row(&heading, now, cx).text_ui(TypeSize::Small))
                    .children(old.map(|old| div().debug_selector(|| "ring-card-as-of".into()).flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(old))),
            )
        })
        .children(shown.and_then(|account| account.card.as_ref().map(|card| account_body(account, card, now, state, cx))))
        .children(updating_line(updating, cx))
        .into_any_element()
}
