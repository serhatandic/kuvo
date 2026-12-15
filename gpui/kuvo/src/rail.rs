//! The rail: the areas' buttons at the top, with what waits on you in each on its icon; at its foot
//! a usage ring per account, then Help and Settings. Clicking the area already open folds its
//! sidebar away, or brings it back.
//!
//! The rings are their own view ([`Rings`]): a limits update redraws only the rings.

use kuvo_ui::Raised as _;
use kuvo_ui::anchor::{Placement, Popover};
use std::{cell::Cell, rc::Rc, time::Duration};

use gpui::{
    AnyElement, App, AppContext as _, Context, Hsla, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, Task, Window, canvas, div, prelude::FluentBuilder as _, px, relative,
};
use kuvo_box::areas::{Account, BotState, Waiting, Card, CardAction, CardFreshness, CardInsight, CardLine, CardResets, CardTone, CardWord, Level, RailItem, RingPinOutcome, UsageSnapshot};
use kuvo_box::error::Offered;
use kuvo_box::{BoxClient, Refusal, follow::Followed};
use kuvo_ui::{
    ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize,
    menu::{ContextMenuArea, Menu, MenuEntry, Tooltip, card_frame},
    small::{spinner, turning},
    theme::{radius, space},
};

mod pins;
mod limits;
pub use pins::PinStands;
use pins::PinAsked;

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
/// At most one read asked for on attention this often: the box's own interval between rounds of
/// reads (its `REFRESH_INTERVAL_MS`); more would only ask it to read what it just read.
pub const ATTEND_EVERY: Duration = Duration::from_secs(5 * 60);
/// How often the clock is checked for this computer having slept, and how much longer than that a
/// tick must take by the clock to say it did.
const WAKE_TICK: Duration = Duration::from_secs(30);
const WAKE_SLEPT: Duration = Duration::from_secs(60);
/// A card's words are read again no more often than this, however many of them change by the clock.
const WORDS_APART: Duration = Duration::from_secs(15);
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
        // (A dot from counts the box couldn't confirm now, a computer still starting: as last
        // checked, quieter, as the rings are while their readings wait.)
        let unconfirmed = dot == Some(Dot::NeedsYou) && workspace.waiting_unconfirmed(area, cx);
        let button = area_button(area, area == open, dot, unconfirmed, cx);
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
        .on_hover(cx.listener(|workspace, hovered: &bool, _, cx| {
            workspace.rings().update(cx, |rings, cx| {
                rings.on_rail = *hovered;
                if !hovered {
                    cx.notify();
                }
            });
        }))
        .child(div().flex_1())
        .child(workspace.rings().clone())
        .child(foot(workspace, open, cx))
        .into_any_element()
}

/// Help and Settings, with Help's menu opening beside them, its foot level with theirs.
fn foot(workspace: &Workspace, open: Area, cx: &mut Context<Workspace>) -> impl IntoElement {
    let menu = workspace.help_menu().clone();
    let help = button("rail-help", IconName::Question, menu.is_open(), None, false, cx)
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
        .children(kuvo_computers(workspace, cx))
        .child(ContextMenuArea::new("rail-settings-menu", area_button(Area::Settings, open == Area::Settings, None, false, cx), rail_menu(None, workspace.rail_areas(), cx)))
        .children(crate::help::menu_popover(&menu))
}

/// Where the pointer is on the rail's computers-from-Kuvo button and its card, and whether the card
/// is open (after [`CARD_DELAY`] on the button, kept for [`CARD_GRACE`] once it's on neither).
#[derive(Default)]
pub struct KuvoCard {
    on_button: bool,
    on_card: bool,
    open: bool,
    settle: Option<Task<()>>,
}

impl Workspace {
    /// The pointer came onto or left the button (`button`) or the card.
    fn kuvo_card_hovered(&mut self, button: bool, on: bool, cx: &mut Context<Workspace>) {
        if button {
            self.kuvo_card.on_button = on;
        } else {
            self.kuvo_card.on_card = on;
        }
        let card = &self.kuvo_card;
        let (wait, open) = match (card.on_button || card.on_card, card.open) {
            (true, false) => (CARD_DELAY, true),
            (false, true) => (CARD_GRACE, false),
            _ => {
                self.kuvo_card.settle = None;
                return;
            }
        };
        self.kuvo_card.settle = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| {
                let card = &mut this.kuvo_card;
                if (card.on_button || card.on_card) == open {
                    card.open = open;
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Opens its card at once (shots).
    pub fn open_kuvo_card(&mut self, cx: &mut Context<Workspace>) {
        self.kuvo_card.open = true;
        cx.notify();
    }

    /// The button pressed: Plans while it offers them, else its card, at once.
    fn kuvo_card_pressed(&mut self, offer: bool, window: &mut Window, cx: &mut Context<Workspace>) {
        if offer {
            self.kuvo_card.open = false;
            self.show_in_computers("plans", window, cx);
        } else {
            self.kuvo_card.open = !self.kuvo_card.open;
            self.kuvo_card.settle = None;
            cx.notify();
        }
    }
}

/// The button between Help and Settings offering computers from Kuvo, where the box rents them;
/// it stays once one's rented. Its card opens on hover.
fn kuvo_computers(workspace: &Workspace, cx: &mut Context<Workspace>) -> Option<AnyElement> {
    let rail = crate::plans::promo::rail(workspace.account().read(cx), workspace.computers_read())?;
    let open = workspace.kuvo_card.open;
    let offer = matches!(rail, crate::plans::promo::Rail::Offer { .. });
    let card = open.then(|| {
        let (plans, page) = (cx.entity().downgrade(), cx.entity().downgrade());
        let plans: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(move |window, cx| {
            plans.update(cx, |workspace, cx| {
                workspace.kuvo_card.open = false;
                workspace.show_in_computers("plans", window, cx);
            })
            .ok();
        });
        let page: Rc<dyn Fn(&str, &mut Window, &mut App)> = Rc::new(move |key, window, cx| {
            page.update(cx, |workspace, cx| {
                workspace.kuvo_card.open = false;
                workspace.show_computer(key, None, window, cx);
            })
            .ok();
        });
        let drawn = crate::plans::promo::rail_card(&rail, plans, page, cx);
        // (Its gap to the button is its own padding, so the pointer crosses no gap onto it.)
        let card = div()
            .id("rail-kuvo-computers-over")
            .pl(space::S2)
            .on_hover(cx.listener(|this, on: &bool, _, cx| this.kuvo_card_hovered(false, *on, cx)))
            .child(drawn);
        Popover::new("rail-kuvo-computers-motion", Placement::beside().align_end().flush(), card)
    });
    let button = crate::plans::promo::rail_button(BUTTON, open, cx)
        .on_hover(cx.listener(|this, on: &bool, _, cx| this.kuvo_card_hovered(true, *on, cx)))
        .on_click(cx.listener(move |this, _, window, cx| this.kuvo_card_pressed(offer, window, cx)));
    Some(div().relative().child(button).children(card).into_any_element())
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
            workspace.listing().has_unread_sessions(),
        ),
        Area::Queue => (workspace.queue_badge() > 0, false),
        _ => (false, false),
    };
    if needs_you {
        Some(Dot::NeedsYou)
    } else {
        new.then_some(Dot::New)
    }
}

fn area_button(area: Area, selected: bool, dot: Option<Dot>, unconfirmed: bool, cx: &mut Context<Workspace>) -> AnyElement {
    let (name, keys) = (area.name(), area.keys());
    let icon = if selected { area.icon_filled() } else { area.icon() };
    // (A dot on it says what it means beside the area's name: "Bots · Waiting on you".)
    let said: SharedString = match dot {
        Some(dot) if unconfirmed => format!("{name} · {} when last checked", dot.words()).into(),
        Some(dot) => format!("{name} · {}", dot.words()).into(),
        None => name.into(),
    };
    button(SharedString::from(format!("rail-{}", area.slug())), icon, selected, dot, unconfirmed, cx)
        // (Its id says whether it's open, so a tooltip from before doesn't linger.)
        .tooltip(move |_, cx| Tooltip::new(said.clone()).shortcut(keys).build(cx))
        .on_click(cx.listener(move |this, _, window, cx| this.rail_pressed(area, window, cx)))
        .into_any_element()
}

/// `unconfirmed`: its dot is as last checked, drawn quieter (found as `{id}-dot-unconfirmed`).
fn button(id: impl Into<SharedString>, icon: IconName, selected: bool, dot: Option<Dot>, unconfirmed: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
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
                .children(dot.map(|dot| {
                    let drawn = dot.on_icon(&id, tile, tile_hovered, group, cx);
                    if !unconfirmed {
                        return drawn;
                    }
                    let selector = format!("{id}-dot-unconfirmed");
                    div().debug_selector(move || selector).absolute().inset_0().opacity(UPDATING_OPACITY).child(drawn).into_any_element()
                })),
        )
}

// MARK: The rings

/// Where a usage notice opens if its plan is no longer on the rail.
pub(crate) struct Accounts {
    pub computer: String,
    pub account: String,
}

impl gpui::EventEmitter<Accounts> for Rings {}

/// The accounts' rings, in the box's order (its limits' `rows`), as their own view.
pub struct Rings {
    controls: limits::Controls,
    client: BoxClient,
    /// Follow the box's limits (the app); else only read as asked (shots and tests).
    live: bool,
    accounts: Option<Vec<Account>>,
    waiting_for_row: Option<(String, Accounts)>,
    rail: Vec<RailItem>,
    on_rail: bool,
    /// Keep the targets still while pointing, even as their readings and pins change.
    drawn_keys: Vec<String>,
    /// The plan picked in an agent's card to show its details (its row's id); none: the one its
    /// ring shows, as the box says. Only while the card is open: never kept.
    selected: Option<String>,
    /// An agent's plans' list, scrolled to the selected one as its card opens (`reveal`).
    plans: ScrollHandle,
    reveal: bool,
    /// The tallest the open card has been drawn: it never grows shorter while it's open (a plan's
    /// last reset used, a reading that comes back with less), so it never leaves the pointer.
    tallest: Rc<Cell<Pixels>>,
    /// Which saved pins the last reading saw (`ringPinsVersion`), sent with a pin as `based`.
    ring_pins_version: Option<String>,
    pin_task: Option<Task<()>>,
    /// The last pin asked for, followed until it's known how it went: past the first 30 seconds, and
    /// with its card closed.
    pin_wait: Option<PinAsked>,
    /// A plan's line drawn as if the pointer were on it (shots).
    pointed: Option<String>,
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
    /// A card's ↻ under way (the box reading every account's limits again); `refresh_held`: shown
    /// turning, for shots.
    refreshing: Option<Task<()>>,
    refresh_held: bool,
    /// The box still reading after it answered a ↻ (`refreshPending`): Antigravity opened just to
    /// read it takes longer than the answer waits. The ↻ turns until it's done.
    box_reading: bool,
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
    /// Redraws the rings when the next one's reading stops being current (its `freshUntil`), so it
    /// greys then, with or without word from the box.
    greying: Option<Task<()>>,
    /// When the first of the cards' words changes, as the box said (`wordsChangeAt`), and the read
    /// waiting for it while a card is open: the moment it was set for, and its timer.
    words_change_at: Option<f64>,
    wording: Option<(f64, Task<()>)>,
    /// The last read asked for on attention (`limits/attention`), and the one under way; watching
    /// for this computer waking from sleep.
    attended: Option<std::time::Instant>,
    attending: Option<Task<()>>,
    _waking: Option<Task<()>>,
}

impl Rings {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Rings {
        let mut rings = Rings { controls: Default::default(), client, live, accounts: None, waiting_for_row: None, rail: Vec::new(), on_rail: false, drawn_keys: Vec::new(), selected: None, plans: ScrollHandle::new(), reveal: false, tallest: Rc::default(), ring_pins_version: None, pin_task: None, pin_wait: None, pointed: None, confirming: None, resetting: None, reset_said: None, agents: None, trying: None, refreshing: None, refresh_held: false, box_reading: false, now: None, _following: None, fallback: None, again: None, again_pending: false, card: None, on_ring: None, on_card: false, opening: None, closing: None, more: false, on_more: false, more_closing: None, drawn: 0, greying: None, words_change_at: None, wording: None, attended: None, attending: None, _waking: None };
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
            rings._waking = Some(cx.spawn(async move |this, cx| {
                // (Timers stand still while a computer sleeps; the clock doesn't. A tick that took
                // far longer by the clock than it waited: the computer slept, and woke.)
                let mut before = time::now_ms();
                loop {
                    cx.background_executor().timer(WAKE_TICK).await;
                    let after = time::now_ms();
                    let slept = after - before > (WAKE_TICK + WAKE_SLEPT).as_millis() as f64;
                    before = after;
                    if slept && this.update(cx, |this, cx| this.woke(cx)).is_err() {
                        break;
                    }
                }
            }));
        }
        rings
    }

    /// This computer woke from sleep: rings gone old while it slept grey now, and the box is asked
    /// for a read.
    fn woke(&mut self, cx: &mut Context<Self>) {
        self.grey_on_time(cx);
        self.attend(cx);
        cx.notify();
    }

    /// The app was brought forward, its window focused or this computer woke: asks the box for a
    /// read without starting coding agents (`limits/attention`), no more often than the box reads
    /// on its own (`ATTEND_EVERY`). An older computer answers 404: then nothing, never a ↻.
    pub fn attend(&mut self, cx: &mut Context<Self>) {
        let at = cx.background_executor().now();
        if self.attending.is_some() || self.attended.is_some_and(|then| at.saturating_duration_since(then) < ATTEND_EVERY) {
            return;
        }
        self.attended = Some(at);
        let client = self.client.clone();
        if !self.live {
            if let Ok(read) = client.attend_limits() {
                self.take(Ok(read), cx);
            }
            return;
        }
        self.attending = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { client.attend_limits() }).await;
            this.update(cx, |this, cx| {
                this.attending = None;
                if let Ok(read) = read {
                    this.take(Ok(read), cx);
                }
            })
            .ok();
        }));
    }

    /// Redraws once the next reading stops being current, whether or not the box says anything by
    /// then: a ring's arc (its `meter.freshUntil`; from a box before it, its rings'), or a window's
    /// line in its card. A fixed clock (shots, tests) moves on to that moment.
    fn grey_on_time(&mut self, cx: &mut Context<Self>) {
        let now = self.now();
        let arcs = self.rail.iter().filter_map(|item| item.meter.as_ref()?.fresh_until).filter(|until| *until > now);
        let deadlines = self.accounts.iter().flatten().filter_map(|account| account.next_old_at(now));
        // While the card is open, tick the ages even when no more answers arrive.
        let ages = self.card.and_then(|ix| self.rail.get(ix)).into_iter()
            .flat_map(|item| &item.rows)
            .filter_map(|id| self.accounts.as_ref()?.iter().find(|row| row.id.as_ref() == Some(id)))
            .map(|account| &account.card)
            .flat_map(|card| &card.lines)
            .filter(|line| line.fresh_until.is_none_or(|until| until <= now))
            .filter_map(|line| time::relative(line.age.as_ref()?.at?, now, time::Direction::Past).changes_at)
            .map(|at| at as f64);
        let next = arcs.chain(deadlines).chain(ages).min_by(f64::total_cmp);
        self.greying = next.map(|until| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis((until - now).ceil() as u64)).await;
                this.update(cx, |this, cx| {
                    if let Some(fixed) = this.now.as_mut() {
                        *fixed = fixed.max(until);
                    }
                    this.grey_on_time(cx);
                    cx.notify();
                })
                .ok();
            })
        });
    }

    /// Reads the limits again when the first of the cards' words changes, as the box says, while a
    /// card is open to show them. Asked for as it's drawn.
    fn keep_words(&mut self, cx: &mut Context<Self>) {
        let Some(due) = self.words_change_at.filter(|_| self.live && self.card.is_some()) else {
            self.wording = None;
            return;
        };
        if self.wording.as_ref().is_some_and(|(set, _)| *set == due) {
            return;
        }
        let wait = Duration::from_millis((due - self.now()).max(0.).ceil() as u64).max(WORDS_APART);
        let timer = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update(cx, |this, cx| this.read_again(cx)).ok();
        });
        self.wording = Some((due, timer));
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
                self.read_caps(cx);
                self.accounts = Some(snapshot.rows);
                self.rail = snapshot.rail;
                self.box_reading = snapshot.refresh_pending;
                self.ring_pins_version = snapshot.ring_pins_version;
                self.words_change_at = snapshot.words_change_at;
                self.agents = None;
                let rail = &self.rail;
                if let Some(asked) = self.pin_wait.as_mut() {
                    asked.limits_read(rail);
                }
                self.grey_on_time(cx);
            }
            Err(error) => {
                if let Some(refusal) = error.refusal().filter(|refusal| refusal.about_agents()) {
                    self.agents = Some(refusal.clone());
                }
            }
        }
        self.read_pin_receipt(cx);
        if let Some((row, fallback)) = self.waiting_for_row.take()
            && !self.show_row(&row, cx)
        {
            cx.emit(fallback);
        }
        cx.notify();
    }

    /// How the last pin asked for stands, as far as it's known; none before the first.
    pub fn pin_stands(&self) -> Option<&PinStands> {
        self.pin_wait.as_ref().map(|asked| &asked.stands)
    }

    /// Reads how a pin waiting for the main computer stands. The limits' events don't say one was
    /// refused, so it's read beside the limits each time they are, and as a card opens: no timer of
    /// its own.
    fn read_pin_receipt(&mut self, cx: &mut Context<Self>) {
        let Some(asked) = self.pin_wait.as_mut() else { return };
        let Some(operation) = asked.receipt_to_read() else { return };
        let client = self.client.clone();
        if !self.live {
            let read = client.ring_pin_receipt(&operation);
            asked.receipt_read(&operation, read);
            return;
        }
        asked.reading = Some(cx.spawn(async move |this, cx| {
            let (operation, read) = cx
                .background_executor()
                .spawn(async move {
                    let read = client.ring_pin_receipt(&operation);
                    (operation, read)
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(asked) = this.pin_wait.as_mut() {
                    asked.receipt_read(&operation, read);
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    /// Pins `row` to an agent's ring (its rail `key`), or (`None`) lets the box choose again, as of
    /// the pins last read. Saved, the card shows it at once; waiting for the main computer, its pin
    /// turns until a reading has it; changed since it was read, it's read again; refused, its head
    /// says why. What's selected in the card stays as it was.
    pub fn pin(&mut self, agent: String, key: String, row: Option<String>, cx: &mut Context<Self>) {
        if self.pin_task.is_some() || self.pin_stands() == Some(&PinStands::Waiting) {
            return;
        }
        // (An older pin's wait and its receipt go with it: neither may speak for this one.)
        self.pin_wait = Some(PinAsked::new(key, row.clone()));
        let based = self.ring_pins_version.clone();
        let client = self.client.clone();
        let after = |this: &mut Rings, done: kuvo_box::Result<RingPinOutcome>, cx: &mut Context<Rings>| {
            this.pin_task = None;
            if let Some(asked) = this.pin_wait.as_mut() {
                asked.answered(&done);
            }
            match done {
                Ok(RingPinOutcome::Saved(snapshot)) => {
                    this.take(Ok(*snapshot), cx);
                }
                Ok(RingPinOutcome::Pending { .. }) => {
                    let turning = cx.spawn(async move |this, cx| {
                        loop {
                            cx.background_executor().timer(PIN_WAIT).await;
                            if !this.update(cx, |this, cx| {
                                let Some(asked) = this.pin_wait.as_mut() else { return false };
                                if asked.stands != PinStands::Waiting {
                                    return false;
                                }
                                let first = !asked.delayed;
                                asked.delayed = true;
                                if first || this.card.is_some() {
                                    this.read_again(cx);
                                    cx.notify();
                                }
                                true
                            }).unwrap_or(false) {
                                break;
                            }
                        }
                    });
                    if let Some(asked) = this.pin_wait.as_mut() {
                        asked.turning = Some(turning);
                    }
                    this.read_again(cx);
                }
                Ok(RingPinOutcome::Changed(_)) | Err(_) => this.read_again(cx),
            }
            cx.notify();
        };
        if !self.live {
            let done = client.set_ring_pin(&agent, row.as_deref(), based.as_deref());
            after(self, done, cx);
            return;
        }
        self.pin_task = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { client.set_ring_pin(&agent, row.as_deref(), based.as_deref()) }).await;
            this.update(cx, |this, cx| after(this, done, cx)).ok();
        }));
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

    /// Use the latest order once the pointer and any open cards have left.
    fn shown(&self) -> Vec<Shown> {
        let rows = self.accounts.as_deref().unwrap_or_default();
        let find = |id: &str| rows.iter().find(|row| row.id.as_deref() == Some(id)).cloned();
        let mut shown: Vec<_> = self.rail.iter().filter_map(|item| {
            let ring = find(&item.ring)?;
            let members = item.rows.iter().filter_map(|id| find(id)).collect();
            Some(Shown { item: item.clone(), ring, members })
        }).collect();
        if self.on_rail || self.on_ring.is_some() || self.card.is_some() || self.more {
            shown.sort_by_key(|ring| self.drawn_keys.iter().position(|key| key == &ring.item.key).unwrap_or(usize::MAX));
        }
        shown
    }

    /// A card's ↻: the box reads every account's limits again now, once a click (another click
    /// while it does is the same refresh), and the rings take what it read.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing.is_some() {
            return;
        }
        let client = self.client.clone();
        if !self.live {
            let read = client.refresh_limits();
            self.take(read, cx);
            return;
        }
        self.refreshing = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { client.refresh_limits() }).await;
            this.update(cx, |this, cx| {
                this.refreshing = None;
                this.take(read, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    /// Draws a plan's line as if the pointer were on it, its pin in sight (shots).
    pub fn point_at_plan(&mut self, row: String, cx: &mut Context<Self>) {
        self.pointed = Some(row);
        cx.notify();
    }

    /// Shows the ↻ turning, as while the box refreshes (shots).
    pub fn hold_refreshing(&mut self, cx: &mut Context<Self>) {
        self.refresh_held = true;
        cx.notify();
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
        if self.controls.pinned {
            if hovered { self.on_ring = Some(ix); }
            else if self.on_ring == Some(ix) { self.on_ring = None; }
            return;
        }
        if hovered {
            self.on_ring = Some(ix);
            if self.card.is_some() {
                if self.card != Some(ix) {
                    self.card = Some(ix);
                    self.grey_on_time(cx);
                    self.forget_selection();
                    self.read_pin_receipt(cx);
                }
                self.opening = None;
            } else {
                self.opening = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CARD_DELAY).await;
                    this.update(cx, |this, cx| {
                        if this.on_ring == Some(ix) {
                            this.card = Some(ix);
                            this.grey_on_time(cx);
                            this.forget_selection();
                            this.read_pin_receipt(cx);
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
        if self.controls.pinned { return; }
        if self.on_ring.is_none() && !self.on_card {
            self.opening = None;
            if self.card.is_some() && self.closing.is_none() {
                self.closing = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(CARD_GRACE).await;
                    this.update(cx, |this, cx| {
                        this.closing = None;
                        if this.on_ring.is_none() && !this.on_card {
                            // (Gone, it opens again as it first did: its accounts closed.)
                            this.card = None;
                            this.forget_selection();
                            if this.resetting.is_none() {
                                this.confirming = None;
                            }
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

    /// Picks one of an agent's plans in its card: its details show under the list, in the same
    /// room, so the card keeps its height. The ring isn't changed by it.
    pub fn select_account(&mut self, row: String, cx: &mut Context<Self>) {
        self.selected = Some(row);
        cx.notify();
    }

    /// A card opened afresh (or moved to another ring) starts at the plan its ring shows.
    fn forget_selection(&mut self) {
        self.selected = None;
        self.reveal = true;
        self.tallest.set(px(0.));
        if matches!(self.pin_stands(), Some(PinStands::Refused(_))) {
            self.pin_wait = None;
        }
    }

    /// A notification may arrive before the first reading, or ahead of a
    /// peer's new row. Ask once before using the supplied Accounts destination.
    pub(crate) fn open_usage(&mut self, row: &str, fallback: Accounts, cx: &mut Context<Self>) {
        self.waiting_for_row = None;
        self.close_card(cx);
        if !self.show_row(row, cx) {
            self.waiting_for_row = Some((row.to_owned(), fallback));
            self.read_again(cx);
        }
    }

    fn show_row(&mut self, row: &str, cx: &mut Context<Self>) -> bool {
        if self.agents.as_ref().is_some_and(|state| !state.agents_restarting()) {
            return false;
        }
        let Some(ix) = self.shown().iter().position(|ring| ring.members.iter().any(|member| member.id.as_deref() == Some(row))) else {
            return false;
        };
        self.forget_selection();
        self.on_ring = None;
        self.card = Some(ix);
        self.grey_on_time(cx);
        self.more = ix >= self.drawn;
        self.select_account(row.to_owned(), cx);
        true
    }

    /// Opens a ring's card as if the pointer rested on it (shots).
    pub fn show_card(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.on_ring = Some(ix);
        self.card = Some(ix);
        self.forget_selection();
        self.read_pin_receipt(cx);
        cx.notify();
    }

    fn close_card(&mut self, cx: &mut Context<Self>) {
        self.controls = Default::default();
        self.card = None;
        self.forget_selection();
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
        let accounts = self.shown();
        self.drawn_keys = accounts.iter().map(|ring| ring.item.key.clone()).collect();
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
            self.controls = Default::default();
            self.card = None;
            self.on_ring = None;
            self.on_card = false;
            self.opening = None;
            self.closing = None;
        }
        let card = self.card;
        self.keep_words(cx);
        // An open card keeps the plan it opened at, the ring's then: pinning another to the ring
        // (or the box choosing another) doesn't change what's being read.
        if self.selected.is_none()
            && let Some(ring) = card.and_then(|ix| accounts.get(ix)).map(|shown| shown.item.ring.clone())
        {
            self.selected = Some(ring);
        }
        // (Restarting: each card says so, in the box's words, under what was last read.)
        let updating = self.agents.as_ref().filter(|_| restarting).map(|state| state.message.clone());
        let state = CardState { controls: &self.controls, selected: self.selected.clone(), plans: self.plans.clone(), reveal: std::mem::take(&mut self.reveal), tallest: self.tallest.clone(), most: kuvo_ui::anchor::most_height(window), pinning: self.pin_wait.as_ref().and_then(PinAsked::pending), pin_wait: self.pin_wait.as_ref(), pointed: self.pointed.clone(), confirming: self.confirming.clone(), resetting: self.resetting.is_some(), said: self.reset_said.clone(), refreshing: self.refreshing.is_some() || self.refresh_held || self.box_reading };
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
        if accounts.is_empty() && !self.client.gate().is_held() {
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
            div().p(space::S1_5).popover_surface(cx).child(column)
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
pub(crate) fn level_words_color(level: Level, cx: &App) -> Hsla {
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
    // the box's level. A plan with no window has an empty track. Each ring whose reading the box
    // says is old (its own `state`, or past its `freshUntil` even with no word since; from a box
    // before that, its card's `stale`) is drawn muted, never in a level's colour.
    let rings: Vec<_> = account.each_ring().collect();
    // The box's arc (`meter`): what's left of the window that stops the account, in its tone,
    // while it's current; else unknown, a bare track. (A box before it: the account's rings.)
    let meter = shown.item.meter.as_ref();
    let drawn_arcs = if meter.is_some() { 1 } else { rings.len() };
    let arcs_drawn: Vec<AnyElement> = if let Some(meter) = meter {
        let left = meter.left_at(now);
        let (color, how, track) = match (left, tone_color(meter.tone, cx)) {
            (Some(_), _) if meter.tone == CardTone::Danger => (c.danger, "used-up", c.danger.opacity(0.48)),
            (Some(_), Some(color)) => (color, "level", c.border),
            _ => (c.text_muted, "muted", c.border),
        };
        let selector = format!("ring-{}-arc-0", account_key(account));
        let drawn = format!("ring-{}-arc-0-{how}", account_key(account));
        vec![
            div()
                .debug_selector(move || selector)
                .absolute()
                .top_0()
                .left_0()
                .size(RING)
                .child(div().debug_selector(move || drawn).absolute().top_0().left_0().size(RING).child(arcs(RING, STROKE, left.unwrap_or(0.), color, track)))
                .into_any_element(),
        ]
    } else if rings.is_empty() {
        vec![arcs(RING, STROKE, 0., c.text_muted, c.border).into_any_element()]
    } else {
        rings
            .iter()
            .enumerate()
            .map(|(ix, ring)| {
                let (used, level) = (&ring.used, &ring.level);
                let size = RING - (STROKE + INNER_GAP) * 2. * ix as f32;
                let inset = (STROKE + INNER_GAP) * ix as f32;
                let selector = format!("ring-{}-arc-{ix}", account_key(account));
                // (How it's drawn, named for tests: "…-muted" where it's old.)
                let (color, how) = if account.ring_old_at(ring, now) { (c.text_muted, "muted") } else { (level_color(*level, cx), "level") };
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
    let innermost = RING - (STROKE + INNER_GAP) * 2. * drawn_arcs.saturating_sub(1) as f32;
    let mark: AnyElement = match kuvo_ui::icon::Mark::of_service(&account.service) {
        Some(mark) => mark.in_tile(innermost - STROKE * 2.).into_any_element(),
        // A service a newer box names, with no mark here: its first letter.
        None => div().text_ui(TypeSize::Caption).medium().text_color(c.text_muted).child(account.service.chars().next().map(|first| first.to_uppercase().to_string()).unwrap_or_default()).into_any_element(),
    };
    let selector = format!("ring-{ix}");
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
                .children(shown.item.count.filter(|count| *count > 1).map(|count| {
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
        .on_click(cx.listener(move |this, _, _, cx| {
            if !this.on_card { this.pin_card(ix, cx); }
        }))
        .when(open, |ring| ring.child(card_beside(shown, now, updating, state, cx)))
        .into_any_element()
}

/// A ring's card: to its right, top-aligned with it (by the rule in `kuvo_ui::anchor`), over
/// everything else and taking the pointer's clicks itself, so what's under it isn't reached and the
/// rings below stay in view. It starts where the ring ends (its gap is padding it takes the pointer
/// on), so the pointer moves onto it without closing it. Nothing done in it changes its height
/// (#5916), so it's placed once, on its first frame, and stays there while it's open.
fn card_beside(shown: &Shown, now: f64, updating: Option<String>, state: &CardState, cx: &mut Context<Rings>) -> impl IntoElement {
    let account = &shown.ring;
    let framed = if shown.item.strip.is_empty() {
        ledger_frame(one_card(&shown.item, account, &account.card, now, updating, state, cx), cx)
    } else {
        ledger_frame(many_card(&shown.item, &shown.members, now, updating, state, cx), cx).flex().flex_col().max_h(state.most)
    };
    // (Never shorter than it's been while open: measured as it's drawn, kept until it closes;
    // but never taller than a window made shorter since.)
    let tallest = state.tallest.clone();
    // (Measured from outside its frame, so its edge is counted too.)
    let framed = div().relative().child(framed.min_h(state.tallest.get().min(state.most))).child(
        canvas(
            move |bounds, _, _| {
                if bounds.size.height > tallest.get() {
                    tallest.set(bounds.size.height);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    );
    // Pinning a different plan keeps the same popover and its opening animation.
    let key = &shown.item.key;
    let content = div()
        .id(SharedString::from(format!("ring-card-{key}")))
        .debug_selector(|| "ring-card".into())
        // A card opened from a notice has no ring hover to end it.
        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
            if this.on_ring.is_none() {
                this.close_card(cx);
            }
        }))
        .occlude()
        .pl(space::S2)
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| this.card_hovered(*hovered, cx)))
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(framed);
    Popover::new(SharedString::from(format!("ring-card-motion-{key}")), Placement::beside().flush(), content)
}

/// How a ring's arcs are named in tests: the account's service and label.
fn account_key(account: &Account) -> String {
    format!("{}{}", account.service, account.label.as_deref().filter(|label| !label.is_empty()).map(|label| format!("-{label}")).unwrap_or_default())
}

/// Paints a ring: a faint track, and an arc from the top, clockwise, for `share` (0 to 1).
fn arcs(size: Pixels, stroke: Pixels, share: f32, color: Hsla, track: Hsla) -> impl IntoElement {
    kuvo_ui::small::ring(size, stroke, share, color, track)
}

// MARK: The box's cards (PROTOCOL.md, "Cards and the rail")

/// A ring on the rail: the account it draws, its item, and the
/// accounts it stands for (one, or an agent's many, in the strip's order).
#[derive(Clone)]
struct Shown {
    item: RailItem,
    ring: Account,
    members: Vec<Account>,
}

/// What a card's drawing depends on besides the box's words: the plan picked in it, the confirm
/// open, a reset under way, and what the box said of one that wasn't used.
struct CardState<'a> {
    controls: &'a limits::Controls,
    /// The plan picked (see [`Rings`]'s); none: the one the ring shows.
    selected: Option<String>,
    /// The plans' list's scroll, and whether to bring the selected one into view (just opened).
    plans: ScrollHandle,
    reveal: bool,
    /// The tallest the open card has been (see [`Rings`]'s).
    tallest: Rc<Cell<Pixels>>,
    /// The tallest a card can be in this window.
    most: Pixels,
    /// A pin under way, and what the box said of one it didn't take (see [`Rings`]'s).
    pinning: Option<(String, Option<String>)>,
    pin_wait: Option<&'a PinAsked>,
    /// A plan's line drawn as if the pointer were on it (shots).
    pointed: Option<String>,
    confirming: Option<String>,
    resetting: bool,
    said: Option<(String, String)>,
    /// The box is reading the limits again (the head's ↻ turns).
    refreshing: bool,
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

/// Age words put the duration before the suffix.
///
/// The box's words whole, where it sends them. Once a countdown or an age has changed since, it's
/// counted on from its moment by the same rule until the box is read again.
pub(crate) fn written(word: &CardWord, now: f64) -> String {
    let passed = word.words_change_at.is_some_and(|at| now >= at);
    if let Some(words) = word.words.as_ref().filter(|_| !passed || !matches!(word.written_as.as_deref(), Some("in" | "ago"))) {
        return words.clone();
    }
    match word.at {
        Some(at) if word.written_as.as_deref() == Some("date") => format!("{}{}", word.text, time::date(at, now)),
        Some(at) if word.written_as.as_deref() == Some("in") => format!("{}{}", word.text, time::relative(at, now, time::Direction::Future).short),
        Some(at) if word.written_as.as_deref() == Some("age") => {
            let age = time::relative(at, now, time::Direction::Past);
            let short = if now - at < 60_000. { "<1m" } else { &age.short };
            format!("{short}{}", word.text)
        }
        Some(at) if word.written_as.as_deref() == Some("ago") => format!("{}{}", word.text, time::relative(at, now, time::Direction::Past).words),
        Some(at) if word.written_as.as_deref() == Some("day") => format!("{}{}", word.text, time::day_at(at, now)),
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

/// An account's rest, under its windows: why there's nothing (or not all) to show, what the box
/// offers to do about it (where `action`: a plan's line already carries it in an agent's card), and
/// its resets.
fn account_rest(account: &Account, card: &Card, now: f64, state: &CardState, cx: &mut Context<Rings>) -> Vec<AnyElement> {
    let c = cx.theme().colors.clone();
    let key = account_key(account);
    let note = card.note.clone().map(|note| {
        let selector = format!("card-{key}-note");
        div().debug_selector(move || selector).py(space::S1_5).px(LEDGER_PAD).text_ui(TypeSize::Small).text_color(c.text_muted).child(note).into_any_element()
    });
    // (What the box offers to do about it, Sign In, at the right of a row of its own.)
    let action = card.action.as_ref().and_then(|action| action_button(&key, action)).map(|button| ledger_row().justify_end().child(button).into_any_element());
    let resets = card.resets.as_ref().zip(account.id.clone()).map(|(resets, row)| {
        // (Its question and its row in one place, as tall as the question: asking never changes
        // the card's height.)
        let asking = state.confirming.as_deref() == Some(row.as_str());
        let both = vec![resets_footer(row.clone(), resets, now, state, false, cx), resets_footer(row, resets, now, state, true, cx)];
        div().px(LEDGER_PAD).pt(space::S1_5).pb(space::S1).child(one_place(both, usize::from(asking))).into_any_element()
    });
    note.into_iter().chain(action).chain(resets).collect()
}

/// Several things in one place, only `shown` drawn: as tall as the tallest, whichever is shown,
/// so moving between them never changes the card's height (#5916). The others are laid out, unseen
/// and untouchable, under it.
fn one_place(layers: Vec<AnyElement>, shown: usize) -> gpui::Div {
    div().flex().min_h_0().w_full().children(layers.into_iter().enumerate().map(|(ix, layer)| {
        div().flex_none().flex().flex_col().min_h_0().w_full().when(ix > 0, |d| d.ml(relative(-1.))).when(ix != shown, |d| d.invisible()).child(layer)
    }))
}

/// What the box offers to do about an account, as its button: Sign In opens Accounts. None for an
/// offer this app doesn't know.
fn action_button(key: &str, action: &CardAction) -> Option<AnyElement> {
    (action.id == "sign-in").then(|| {
        let id = format!("card-{key}-action");
        let selector = id.clone();
        div()
            .debug_selector(move || selector)
            .flex_none()
            .child(Button::new(SharedString::from(id), action.label.clone()).size(ButtonSize::Small).on_click(|_, window, cx| {
                // (Not the row's own click, which opens or closes it.)
                cx.stop_propagation();
                window.dispatch_action(Box::new(ShowAccounts), cx);
            }))
            .into_any_element()
    })
}

/// Its resets, below its windows: how many and when the next expires, with "Use a reset" at the
/// right. Asked to use one, the row itself turns into the question, in place inside the card, with
/// Cancel and the box's button (nothing opens over the card, so the pointer never leaves it).
fn resets_footer(row: String, resets: &CardResets, now: f64, state: &CardState, confirming: bool, cx: &mut Context<Rings>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let footer = div()
        .debug_selector(|| "ring-card-resets".into())
        .flex()
        .flex_col()
        .child(kuvo_ui::Divider::horizontal().strong().mb(px(10.)));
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

// MARK: The Ledger (#5283): one line a row, in four columns (name · bar · % · reset)

/// The card's width and inset, and a row's height, padding and columns: the same everywhere (the
/// widths and the height grow with the text size, `scaled`).
const LEDGER_WIDTH: Pixels = px(340.);
const LEDGER_INSET: Pixels = px(6.);
const LEDGER_PAD: Pixels = space::S3;
const ROW_HEIGHT: Pixels = kuvo_ui::row::COLUMN_ROW;
const COLUMN_GAP: Pixels = space::S2;
const BAR_WIDTH: Pixels = px(56.);
const PERCENT_WIDTH: Pixels = px(40.);
const WHEN_WIDTH: Pixels = px(72.);
/// How long a pin waiting for the main computer turns before it's read again as it stands.
pub const PIN_WAIT: Duration = Duration::from_secs(30);
/// The pin at a plan line's end: a small square button.
const PIN_SLOT: Pixels = px(24.);
/// How many of an agent's plans its list shows before it scrolls (Antigravity's twenty).
const MOST_PLAN_LINES: f32 = 6.;
/// The details' heading: the plan they're about.
const DETAILS_HEADING: Pixels = px(28.);

/// A column's width, or the row's height, at the text size picked.
fn sized(size: Pixels) -> Pixels {
    kuvo_ui::theme::scaled(size)
}

/// The bar, % and time columns together, with their gaps: where a row's words stand in for them.
fn numbers_width() -> Pixels {
    sized(BAR_WIDTH) + sized(PERCENT_WIDTH) + sized(WHEN_WIDTH) + COLUMN_GAP * 2.
}
/// Windows under a heading of what leads their names are set in from it.
const GROUP_INDENT: Pixels = px(10.);

/// A ring's card, framed as the rail's cards are, at the Ledger's width.
fn ledger_frame(content: impl IntoElement, cx: &App) -> gpui::Div {
    div().w(sized(LEDGER_WIDTH)).p(LEDGER_INSET).popover_surface(cx).child(content)
}

/// A row of the Ledger: kuvo_ui's row with columns.
fn ledger_row() -> gpui::Div {
    kuvo_ui::column_row()
}

/// The card's head: the agent's mark and its name; at its right, when its numbers were read, as
/// the box says it ("Updated 3m ago" or "1 of 4 limits current"), and its ↻, which reads
/// them again (turning while it does).
fn ledger_head(selected: Option<&Account>, pin: Option<AnyElement>, service: &str, title: String, old: Option<String>, updated: Option<String>, said: Option<(&'static str, String, bool)>, refreshing: bool, cx: &mut Context<Rings>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let mark: AnyElement = match kuvo_ui::icon::Mark::of_service(service) {
        Some(mark) => mark.in_tile(px(14.)).into_any_element(),
        None => div().into_any_element(),
    };
    let hover = c.hover;
    let icon: AnyElement = if refreshing {
        turning("ring-card-refreshing", IconName::Refresh, IconSize::XSmall, c.text_muted).into_any_element()
    } else {
        Icon::new(IconName::Refresh).size(IconSize::XSmall).color(c.text_faint).into_any_element()
    };
    let tip = match (&updated, refreshing, selected.is_some()) {
        (_, true, _) => "Refreshing limits…".to_owned(),
        (Some(time), false, true) => format!("Refresh usage · {time}"),
        _ => "Refresh limits".to_owned(),
    };
    let insights = selected.map(|account| {
        let filter = UsageFilter { title: account.title.clone(), account: account.id.clone().filter(|id| !id.is_empty()), provider: account.service.clone() };
        div().debug_selector(|| "usage-insights".into()).flex_none().child(
            Button::new("usage-insights", "Insights").ghost().quiet().size(ButtonSize::Small).opens()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.close_card(cx);
                    window.dispatch_action(Box::new(filter.clone()), cx);
                    cx.stop_propagation();
                }))
        )
    });
    let refresh = div()
        .id("ring-card-refresh")
        .debug_selector(move || if refreshing { "ring-card-refresh-turning".into() } else { "ring-card-refresh".into() })
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .size(px(20.))
        .rounded(radius::NAV)
        .map(|d| if refreshing { d.bg(hover) } else { d.cursor_pointer().hover(move |s| s.bg(hover)) })
        .child(icon)
        .tooltip(move |_, cx| Tooltip::new(tip.clone()).build(cx))
        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)));
    let full_title = selected.map(|account| {
        let computers = computers_of(account);
        if computers.is_empty() { title.clone() } else { format!("{title} · {computers}") }
    });
    ledger_row()
        .group("usage-head")
        .gap(space::S2)
        .child(mark)
        .child(div().id("usage-title").debug_selector(|| "ring-card-title".into()).flex_1().min_w_0().truncate().medium().text_color(c.text)
            .child(title).when_some(full_title, |d, title| d.tooltip(move |_, cx| Tooltip::new(title.clone()).build(cx))))
        .children(pin)
        .children(old.map(|old| div().debug_selector(|| "ring-card-aside".into()).flex_none().text_color(c.text_faint).child(old)))
        .children(said.clone().map(|(words, tip, refused)| {
            div().id("pin-notice").debug_selector(|| "ring-card-pin-said".into()).min_w_0().truncate().text_ui(TypeSize::Caption)
                .text_color(if refused { c.danger } else { c.text_muted })
                .child(div().debug_selector(move || format!("pin-notice-{words}")).child(words))
                .tooltip(move |_, cx| Tooltip::new(tip.clone()).build(cx))
        }))
        .children(updated.filter(|_| selected.is_none() && said.is_none()).map(|updated| {
            // (Named for tests with its words too: "ring-card-updated-Updated 2m ago".)
            let selector = format!("ring-card-updated-{updated}");
            div().debug_selector(|| "ring-card-updated".into()).flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(div().debug_selector(move || selector).child(updated))
        }))
        .child(refresh)
        .children(insights)
        .into_any_element()
}

/// When an account's numbers are from, where the box says they aren't current (`asOf`): its moment
/// alone, in this computer's time.
fn bare_time(card: &Card, now: f64) -> Option<String> {
    card.as_of.iter().find_map(|word| word.at.map(|at| if word.written_as.as_deref() == Some("date") { time::date(at, now) } else { time::moment(at, now) }))
}

/// The box's words, written here in a line ("Updated 3m ago"); none where it said none.
fn first_written(words: &[CardWord], now: f64) -> Option<String> {
    (!words.is_empty()).then(|| words.iter().map(|word| written(word, now)).collect())
}

/// When a window resets, as the box writes it short (`resets`: "2h 10m", "Sat 08:00", "12d"), in
/// this computer's time.
fn resets_of(line: &CardLine, now: f64) -> Option<String> {
    line.resets.as_ref().map(|word| written(word, now))
}

fn freshness(card: &Card, now: f64) -> Option<&CardFreshness> {
    card.freshness.iter().rev().find(|words| words.at <= now)
}

fn line_stale(account: &Account, line: &CardLine, now: f64) -> bool {
    if !account.card.freshness.is_empty() {
        return line.stale || line.fresh_until.is_none_or(|until| now >= until);
    }
    // Before per-line deadlines, only the two ring windows had one.
    line.stale || account.each_ring().any(|ring| ring.window == line.window && ring.current_at(now) == Some(false))
}

/// A window's bar, % and reset columns, coloured as the box says it stands; an old reading muted.
/// Named for tests from `prefix`: its bar "…-muted" or "…-toned", its % "…-percent-<how>".
fn window_columns(account: &Account, line: &CardLine, prefix: &str, now: f64, cx: &App) -> Vec<AnyElement> {
    let c = cx.theme().colors.clone();
    let stale = line_stale(account, line, now);
    let bar_selector = format!("{prefix}-{}", if stale { "muted" } else { "toned" });
    // (Started over since it was read: the box's words in the numbers' place.)
    if account.windows.iter().any(|window| window.id == line.window && window.expired) {
        return vec![div().debug_selector(move || bar_selector).w(numbers_width()).flex_none().flex().justify_end().overflow_hidden().child(toned_words(&line.words, now, true, cx)).into_any_element()];
    }
    let used_up = line.tone == CardTone::Danger && !stale;
    let left = line.left.clamp(0., 1.);
    let fill = if stale { c.text_faint } else { tone_color(line.tone, cx).unwrap_or(c.text_faint) };
    let (percent_color, how) = match line.tone {
        _ if stale => (c.text_faint, "muted"),
        CardTone::Danger => (c.danger, "danger"),
        CardTone::Warning => (c.warning_text, "warning"),
        _ => (c.text, "calm"),
    };
    let percent_selector = format!("{prefix}-percent-{how}");
    let bar = kuvo_ui::Meter::new(left).selector(bar_selector).width(sized(BAR_WIDTH)).thin().used_up(used_up).color(fill);
    let percent = kuvo_ui::column(PERCENT_WIDTH, kuvo_ui::ColumnAlign::End).debug_selector(move || percent_selector).text_color(percent_color).child(format!("{}%", (left * 100.).round() as u32));
    let when_selector = format!("{prefix}-when");
    // (Named for tests with its words too: "…-when-2h 10m".)
    let when = kuvo_ui::column(WHEN_WIDTH, kuvo_ui::ColumnAlign::End).debug_selector(move || when_selector).text_color(if stale { c.text_faint } else { c.text_muted }).children(resets_of(line, now).map(|words| {
        let selector = format!("{prefix}-when-{words}");
        div().debug_selector(move || selector).truncate().child(words)
    }));
    vec![bar.into_any_element(), percent.into_any_element(), when.into_any_element()]
}

/// An account's windows, in the box's order: where it puts lines under a heading of what leads
/// their names (`grouped`: "Claude and GPT", then "5-hour" and "Weekly"), the heading first.
fn window_rows(account: &Account, lines: &[CardLine], now: f64, state: &CardState, cx: &mut Context<Rings>) -> Vec<AnyElement> {
    let mut rows = Vec::new();
    let mut heading: Option<&str> = None;
    for line in lines {
        let lead = line.lead.as_deref().filter(|_| line.grouped);
        if let Some(lead) = lead.filter(|lead| heading != Some(*lead)) {
            rows.push(group_heading(account, lead, line, cx));
        }
        heading = lead;
        rows.push(limits::track(account, line, now, state.controls, cx).unwrap_or_else(|| window_row(account, line, now, cx)));
    }
    rows
}

/// What leads the names of the windows under it ("Claude and GPT"), quiet, in a row of its own.
fn group_heading(account: &Account, lead: &str, first: &CardLine, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let selector = format!("card-{}-group-{}", account_key(account), first.window);
    ledger_row()
        .debug_selector(move || selector)
        .child(div().flex_1().min_w_0().truncate().text_color(c.text_muted).child(lead.to_owned()))
        .into_any_element()
}

/// A window's name as its row says it: under a heading, its span alone, set in from it; else its
/// lead and its span, the lead shortened first where the row is too narrow for both, so the span
/// always shows ("Claude and… · 5-hour"); else its title.
fn window_name(line: &CardLine, stale: bool, cx: &App) -> gpui::Div {
    let c = cx.theme().colors.clone();
    let color = if stale { c.text_muted } else { c.text };
    let name = div().flex_1().min_w_0().overflow_hidden().text_color(color);
    match (line.lead.as_deref(), line.span.as_deref()) {
        (Some(_), Some(span)) if line.grouped => name.child(div().pl(GROUP_INDENT).truncate().child(span.to_owned())),
        (Some(lead), Some(span)) => name
            .flex()
            .child(div().min_w_0().truncate().child(lead.to_owned()))
            .child(div().flex_none().max_w(gpui::relative(0.6)).truncate().child(format!(" · {span}"))),
        _ => name.truncate().child(line.title.clone()),
    }
}

/// One window: its name, then its columns.
fn window_row(account: &Account, line: &CardLine, now: f64, cx: &App) -> AnyElement {
    let prefix = format!("card-{}-line-{}", account_key(account), line.window);
    let selector = prefix.clone();
    let stale = line_stale(account, line, now);
    let label = freshness(&account.card, now).and_then(|words| {
        if stale {
            line.age.as_ref().map(|age| written(age, now))
        } else {
            words.current.clone()
        }
    });
    let c = cx.theme().colors.clone();
    ledger_row()
        .debug_selector(move || selector)
        .child(window_name(line, stale, cx))
        .children(label.map(|text| {
            let selector = format!("{prefix}-freshness-{text}");
            div().debug_selector(move || selector).flex_none().text_ui(TypeSize::Caption)
                .text_color(if stale { c.text_muted } else { c.text }).child(text)
        }))
        .children(window_columns(account, line, &prefix, now, cx))
        .into_any_element()
}

/// Pick an account here. Its windows, status and actions belong below the list.
fn account_row(account: &Account, card: &Card, selected: bool, pin: Option<Pin>, now: f64, cx: &mut Context<Rings>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let key = account_key(account);
    let row = account.id.clone().unwrap_or_default();
    let prefix = format!("ledger-{key}");
    let selector = prefix.clone();
    let state = format!("{prefix}-{}", if selected { "selected" } else { "unselected" });
    let computers = computers_of(account);
    let name = div()
        .debug_selector(move || state)
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .gap(space::S2)
        .child(div().min_w_0().truncate().text_color(if card.stale { c.text_muted } else { c.text }).child(card.name.clone()))
        .when(!computers.is_empty(), |d| d.child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(computers)));
    let tip: Option<String> = (!card.tip.is_empty()).then(|| card.tip.iter().map(|word| written(word, now)).collect());
    let group = SharedString::from(format!("ledger-line-{row}"));
    let pointed = pin.as_ref().is_some_and(|pin| pin.pointed) && !selected;
    let pin = pin.map(|pin| pin_slot(pin, &key, group.clone(), cx));
    kuvo_ui::selectable_column_row(SharedString::from(format!("ledger-row-{row}")), selected, cx)
        .when(pointed, |d| d.bg(c.hover))
        .group(group)
        .debug_selector(move || selector)
        .child(name)
        .children(pin)
        .when_some(tip, |d, tip| d.tooltip(move |_, cx| Tooltip::new(tip.clone()).build(cx)))
        .on_click(cx.listener(move |this, _, _, cx| this.select_account(row.clone(), cx)))
        .into_any_element()
}

/// A plan's pin to its agent's ring, as the box offers it (`card.ringPin`, `rail[].pinned`).
struct Pin {
    agent: String,
    key: String,
    row: String,
    allowed: bool,
    pinned: bool,
    /// Being saved, or waiting for the main computer.
    pending: bool,
    /// The box's words: where it's pinned, what that is; then what pressing it does.
    tip: String,
    /// Drawn as under the pointer (shots).
    pointed: bool,
}

fn pin_of(item: &RailItem, account: &Account, card: &Card, state: &CardState) -> Pin {
    let row = account.id.clone().unwrap_or_default();
    let offer = card.ring_pin.as_ref();
    let allowed = offer.is_some_and(|offer| offer.allowed) && item.pin_options.contains(&row);
    let pinned = item.pinned.as_deref() == Some(row.as_str());
    let pending = state.pinning.as_ref().is_some_and(|(key, target)| *key == item.key && (target.as_deref() == Some(row.as_str()) || (target.is_none() && pinned)));
    let tip = offer.map(|offer| [offer.status.clone(), offer.label.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ")).unwrap_or_default();
    let pointed = state.pointed.as_deref() == Some(row.as_str());
    let allowed = allowed && (pending || state.pinning.is_none());
    Pin { agent: account.agent.clone().unwrap_or_else(|| account.service.clone()), key: item.key.clone(), row, allowed, pinned, pending, tip, pointed }
}

/// The pin at a plan line's end: under the pointer, and always on the pinned plan; turning while
/// it's saved. Pressing it pins the plan, or, pinned, lets the box choose again; it never selects
/// the line. Where the plan can't be pinned, its room stays empty.
fn pin_slot(pin: Pin, key: &str, group: SharedString, cx: &mut Context<Rings>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let slot = div().flex_none().size(PIN_SLOT).flex().items_center().justify_center();
    if !pin.allowed {
        return slot.into_any_element();
    }
    let selector = format!("ledger-{key}-pin-{}", if pin.pending { "pending" } else if pin.pinned { "pinned" } else { "unpinned" });
    if pin.pending {
        return slot.child(div().debug_selector(move || selector).child(spinner(SharedString::from(format!("ledger-{key}-pin-spinner")), IconSize::XSmall, c.text_muted))).into_any_element();
    }
    let Pin { agent, key: ring, row, pinned, tip, pointed, .. } = pin;
    let target = (!pinned).then_some(row);
    let button = Button::icon_only(SharedString::from(format!("ledger-{key}-pin")), IconName::Pin, tip)
        .size(ButtonSize::Small)
        .icon_color(if pinned { c.text } else { c.text_muted })
        .on_click(cx.listener(move |this, _, _, cx| {
            // (Not the line's own click, which selects it.)
            cx.stop_propagation();
            this.pin(agent.clone(), ring.clone(), target.clone(), cx);
        }));
    slot.child(div().debug_selector(move || selector).when(!pinned && !pointed, |d| d.invisible().group_hover(group, |s| s.visible())).child(button)).into_any_element()
}

/// The computers an account is signed in on, as its line and its details' heading name them.
fn computers_of(account: &Account) -> String {
    account.boxes.iter().map(|each| each.name.as_str()).filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ")
}

/// A plan's details, under an agent's list when it's the one selected: a heading naming it, its
/// windows, why there's nothing (or not all) to show, its resets, and what needs you on it, in the
/// box's words (its own `insights`).
fn plan_details(account: &Account, card: &Card, now: f64, state: &CardState, cx: &mut Context<Rings>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let key = account_key(account);
    let computers = computers_of(account);
    let heading_selector = format!("ledger-details-{key}");
    let heading = div()
        .debug_selector(move || heading_selector)
        .h(sized(DETAILS_HEADING))
        .px(LEDGER_PAD)
        .pb(px(2.))
        .flex()
        .items_end()
        .gap(space::S1)
        .text_ui(TypeSize::Caption)
        .whitespace_nowrap()
        .child(div().min_w_0().truncate().medium().text_color(c.text_muted).child(card.name.clone()))
        .when(!computers.is_empty(), |d| d.child(div().min_w_0().truncate().text_color(c.text_faint).child(format!("· {computers}"))));
    let foot: Vec<AnyElement> = card
        .insights
        .iter()
        .map(|insight| {
            let selector = format!("ledger-foot-{key}-{}", insight.window);
            div().debug_selector(move || selector).px(LEDGER_PAD).py(space::S1_5).overflow_hidden().text_ui(TypeSize::Small).child(toned_words(&insight.words, now, false, cx)).into_any_element()
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .min_h_0()
        .child(heading.flex_none())
        .child(
            div()
                .id(SharedString::from(format!("plan-windows-{key}")))
                .min_h_0()
                .overflow_y_scroll()
                .children(window_rows(account, &card.lines, now, state, cx))
                .children(foot),
        )
        .children(account_rest(account, card, now, state, cx))
        .into_any_element()
}

/// What needs you, at the foot, in the box's words (`insights`: at most two, each naming its
/// account where there are several). None where nothing does. Each is named for tests by its
/// account and window.
fn ledger_foot(insights: &[CardInsight], accounts: &[(&Account, &Card)], now: f64, cx: &App) -> Option<AnyElement> {
    let entries: Vec<AnyElement> = insights
        .iter()
        .map(|insight| {
            let account = match &insight.row {
                Some(row) => accounts.iter().find(|(account, _)| account.id.as_deref() == Some(row.as_str())),
                None => accounts.first(),
            };
            let selector = format!("ledger-foot-{}-{}", account.map(|(account, _)| account_key(account)).unwrap_or_default(), insight.window);
            div().debug_selector(move || selector).overflow_hidden().child(toned_words(&insight.words, now, false, cx)).into_any_element()
        })
        .collect();
    (!entries.is_empty()).then(|| {
        div()
            .debug_selector(|| "ledger-foot".into())
            .mt(space::S1)
            .flex()
            .flex_col()
            .child(kuvo_ui::Divider::horizontal().strong().mx(LEDGER_PAD))
            .child(div().px(LEDGER_PAD).py(space::S2).flex().flex_col().gap(space::S1_5).text_ui(TypeSize::Small).children(entries))
            .into_any_element()
    })
}

fn updating_line(updating: Option<String>, cx: &App) -> Option<AnyElement> {
    let c = cx.theme().colors.clone();
    updating.map(|words| div().debug_selector(|| "ring-card-updating".into()).flex_none().px(LEDGER_PAD).py(space::S1_5).flex().items_start().gap(space::S1_5).text_ui(TypeSize::Caption).text_color(c.text_muted).child(div().pt(px(1.)).child(spinner("ring-card-updating-spinner", IconSize::Nav, c.text_faint))).child(div().flex_1().min_w_0().child(words)).into_any_element())
}

/// One account's card: its name, then its windows, open; its note and resets under them, and the
/// foot naming what needs you.
fn one_card(item: &RailItem, account: &Account, card: &Card, now: f64, updating: Option<String>, state: &CardState, cx: &mut Context<Rings>) -> AnyElement {
    let rows = window_rows(account, &card.lines, now, state, cx);
    let status = freshness(card, now);
    let old = if status.is_none() { bare_time(card, now) } else { None };
    let updated = status.map(|words| words.header.clone()).or_else(|| {
        // Older boxes dated mixed cards from their newest reading.
        if card.lines.iter().any(|line| line_stale(account, line, now)) {
            None
        } else {
            first_written(&card.updated, now)
        }
    });
    let rest = account_rest(account, card, now, state, cx);
    let pin = (state.controls.pinned && !item.pin_options.is_empty()).then(|| {
        pin_slot(pin_of(item, account, card, state), &account_key(account), "usage-head".into(), cx)
    });
    let title = if state.controls.pinned && !card.name.is_empty() && !card.title.contains(&card.name) {
        format!("{} · {}", card.title, card.name)
    } else { card.title.clone() };
    let choice = (!state.controls.pinned && !item.pin_options.is_empty()).then(|| {
        account_row(account, card, true, Some(pin_of(item, account, card, state)), now, cx)
    });
    div()
        .flex()
        .flex_col()
        .child(ledger_head(state.controls.pinned.then_some(account), pin, &account.service, title, old, updated, state.pin_wait.and_then(|asked| asked.notice(&item.key)), state.refreshing, cx))
        .children(choice)
        .children(rows)
        .children(rest)
        .children(ledger_foot(&card.insights, &[(account, card)], now, cx))
        .children(state.controls.failure.clone().map(|why| kuvo_ui::Notice::said("usage-cap-failure", kuvo_ui::Tone::Error, why)))
        .children(updating_line(updating, cx))
        .into_any_element()
}

/// An agent's many plans (#5916): a line each, in the box's order; under them, the selected
/// one's details: at first the plan its ring shows, as the box says (`ring`), then whichever line
/// is clicked. Every plan's details take the same place, as tall as the tallest, so selecting
/// another never changes the card's height, and the card never moves from under the pointer. In a
/// short window the list and the usage windows scroll independently, leaving the heading
/// and reset controls in view.
fn many_card(item: &RailItem, members: &[Account], now: f64, updating: Option<String>, state: &CardState, cx: &mut Context<Rings>) -> AnyElement {
    let service = members.first().map(|member| member.service.clone()).unwrap_or_default();
    let marked: Vec<(&Account, &Card)> = item.strip.iter()
        .filter_map(|mark| members.iter().find(|member| member.id.as_deref() == Some(mark.row.as_str())))
        .map(|account| (account, &account.card))
        .collect();
    let at = |row: &str| marked.iter().position(|(account, _)| account.id.as_deref() == Some(row));
    let selected = state.selected.as_deref().and_then(at).or_else(|| at(&item.ring)).unwrap_or(0);
    // (Where any can be pinned to the ring, each line keeps room for its pin, so they line up.)
    let pins = !item.pin_options.is_empty();
    let rows: Vec<AnyElement> = marked
        .iter()
        .enumerate()
        .map(|(ix, (account, card))| {
            let pin = pins.then(|| pin_of(item, account, card, state));
            account_row(account, card, ix == selected, pin, now, cx)
        })
        .collect();
    // (Just opened: from the list's top, the selected one in view, in the height the list has in
    // this window. Prepainted before the list, so its first frame is already there.)
    let reveal = state.reveal.then(|| {
        let (plans, foot) = (state.plans.clone(), sized(ROW_HEIGHT) * (selected + 1) as f32);
        canvas(move |bounds, _, _| plans.set_offset(gpui::point(px(0.), -(foot - bounds.size.height).max(px(0.)))), |_, _, _, _| {}).absolute().top_0().left_0().size_full()
    });
    let details: Vec<AnyElement> = marked.iter().map(|(account, card)| plan_details(account, card, now, state, cx)).collect();
    let scroll = format!("ledger-rows-{}", item.key);
    let updated = marked.get(selected).and_then(|(_, card)| freshness(card, now))
        .map(|words| words.header.clone()).or_else(|| {
            if marked.iter().any(|(account, card)| card.lines.iter().any(|line| line_stale(account, line, now))) {
                None
            } else {
                first_written(&item.updated, now)
            }
        });
    div()
        .min_h_0()
        .flex()
        .flex_col()
        .child(ledger_head(marked.get(selected).filter(|_| state.controls.pinned).map(|(a, _)| *a), None, &service, item.title.clone(), None, updated, state.pin_wait.and_then(|asked| asked.notice(&item.key)), state.refreshing, cx))
        // (Past six, or past the window's room, the list scrolls: its height is the same whichever
        // is selected, as all the rest's is.)
        .child(
            div()
                .relative()
                .min_h(sized(ROW_HEIGHT))
                .max_h(sized(ROW_HEIGHT) * MOST_PLAN_LINES)
                .flex()
                .flex_col()
                .children(reveal)
                .child(
                    div()
                        .id(SharedString::from(scroll))
                        .debug_selector(|| "ledger-rows".into())
                        .track_scroll(&state.plans)
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                ),
        )
        .child(div().flex_none().mt(space::S1).child(kuvo_ui::Divider::horizontal().strong().mx(LEDGER_PAD)))
        .child(div().debug_selector(|| "ledger-details".into()).flex().flex_col().min_h_0().pb(space::S1).child(one_place(details, selected)))
        .children(state.controls.failure.clone().map(|why| kuvo_ui::Notice::said("usage-cap-failure", kuvo_ui::Tone::Error, why)))
        .children(updating_line(updating, cx))
        .into_any_element()
}
