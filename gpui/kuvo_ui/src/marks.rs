//! The small marks: a status dot, a meter, the disclosure chevron and the frame that holds a face.
//!
//! Each is drawn here once; a screen says what it means (its colour, how full, open or not) and
//! never draws its own.

use gpui::{
    AnyElement, App, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels, RenderOnce,
    SharedString, Styled, Window, div, prelude::FluentBuilder as _, px, relative,
};

use crate::{
    icon::{Icon, IconName, IconSize},
    theme::{ActiveTheme, StyledType, TypeSize, radius},
};

/// How big a status dot is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DotSize {
    /// 5 px: a step not reached yet, a dot inside a dense line.
    XSmall,
    /// 6 px: beside a row's name (new, waits on you, a step's state).
    Small,
    /// 7 px: a status beside its words.
    #[default]
    Medium,
    /// 8 px: a legend's key, a label's colour.
    Large,
}

impl DotSize {
    pub fn pixels(self) -> Pixels {
        match self {
            Self::XSmall => px(5.),
            Self::Small => px(6.),
            Self::Medium => px(7.),
            Self::Large => px(8.),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum DotForm {
    #[default]
    Filled,
    /// Only its edge: a state that's off or not set.
    Hollow,
    /// A soft wash around it, twice its size: something live.
    Halo,
}

/// A small round status light. Its colour says what it means; the screen picks it from the theme.
///
/// Where it sits on an icon or a face, [`Self::cut`] rings it in what's behind, so it reads apart.
#[derive(IntoElement)]
pub struct StatusDot {
    color: Hsla,
    size: DotSize,
    form: DotForm,
    cut: Option<(Hsla, Pixels)>,
    cut_hover: Option<(SharedString, Hsla)>,
}

impl StatusDot {
    pub fn new(color: Hsla) -> Self {
        Self { color, size: DotSize::Medium, form: DotForm::Filled, cut: None, cut_hover: None }
    }

    pub fn size(mut self, size: DotSize) -> Self {
        self.size = size;
        self
    }

    /// Only its edge, one pixel: off, or not set.
    pub fn hollow(mut self) -> Self {
        self.form = DotForm::Hollow;
        self
    }

    /// A soft wash of its colour around it, twice as wide: live, running now.
    pub fn halo(mut self) -> Self {
        self.form = DotForm::Halo;
        self
    }

    /// A ring of `behind` (what's around it), `width` wide, so it reads apart from the icon or the
    /// face it sits on.
    pub fn cut(mut self, behind: Hsla, width: Pixels) -> Self {
        self.cut = Some((behind, width));
        self
    }

    /// The ring's colour while the pointer is over the element `group` names (a hovered tile).
    pub fn cut_hover(mut self, group: impl Into<SharedString>, behind: Hsla) -> Self {
        self.cut_hover = Some((group.into(), behind));
        self
    }
}

impl RenderOnce for StatusDot {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let size = self.size.pixels();
        let dot = div().flex_none().size(size).rounded(radius::PILL).map(|d| match self.form {
            DotForm::Filled => d.bg(self.color),
            DotForm::Hollow => d.border_1().border_color(self.color),
            DotForm::Halo => d.bg(self.color),
        });
        let dot = match self.form {
            DotForm::Halo => div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(size * 2.)
                .rounded(radius::PILL)
                .bg(self.color.opacity(0.18))
                .child(dot)
                .into_any_element(),
            _ => dot.into_any_element(),
        };
        match self.cut {
            None => dot,
            Some((behind, width)) => div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(size + width * 2.)
                .rounded(radius::PILL)
                .bg(behind)
                .when_some(self.cut_hover, |d, (group, hovered)| d.group_hover(group, move |s| s.bg(hovered)))
                .child(dot)
                .into_any_element(),
        }
    }
}

/// A small round status light, [`DotSize::Medium`].
pub fn status_dot(color: Hsla) -> StatusDot {
    StatusDot::new(color)
}

/// A meter: how full something is, 0 to 1, as a bar (an account's use, a move's progress, a
/// conversation's context). A faint track and a fill from the left.
///
/// It has no number of its own: the words beside it say the amount.
#[derive(IntoElement)]
pub struct Meter {
    share: f32,
    unknown: bool,
    raised: bool,
    color: Option<Hsla>,
    width: Option<Pixels>,
    thin: bool,
    used_up: bool,
    tick: Option<(f32, Hsla)>,
    selector: Option<SharedString>,
    steps: Option<(u32, u32)>,
}

impl Meter {
    /// A meter `share` full (clamped to 0 to 1).
    pub fn new(share: f32) -> Self {
        Self { share, unknown: false, raised: false, color: None, width: None, thin: false, used_up: false, tick: None, selector: None, steps: None }
    }

    /// How full isn't known: a broken track with no fill, never to be read as empty.
    pub fn unknown() -> Self {
        Self { unknown: true, ..Self::new(0.) }
    }

    /// On a popover or another raised surface, where the usual track can't be seen: a stronger one.
    pub fn raised(mut self) -> Self {
        self.raised = true;
        self
    }

    /// In whole steps rather than a bar: `filled` of `of` short blocks lit, like a signal (a
    /// plan's power beside the others'). Its width is its blocks'.
    pub fn steps(filled: u32, of: u32) -> Self {
        let of = of.max(1);
        let mut meter = Self::new(filled.min(of) as f32 / of as f32);
        meter.steps = Some((filled.min(of), of));
        meter
    }

    /// The fill's colour: the theme's accent unless the screen says what it means.
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }

    /// A set width; else it fills its row.
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width);
        self
    }

    /// 3 px high, for a meter inside a dense row; 4 px otherwise.
    pub fn thin(mut self) -> Self {
        self.thin = true;
        self
    }

    /// Nothing is left: the whole track in the danger colour's wash, and no fill.
    pub fn used_up(mut self, used_up: bool) -> Self {
        self.used_up = used_up;
        self
    }

    /// A mark across the track at `at` (0 to 1): where something happens on the way (a
    /// conversation is summarised there).
    pub fn tick(mut self, at: Option<f32>, color: Hsla) -> Self {
        self.tick = at.filter(|at| *at > 0. && *at < 1.).map(|at| (at, color));
        self
    }

    /// Tests find the meter by it, and its tick as `{selector}-tick`.
    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }
}

impl RenderOnce for Meter {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let share = if self.share.is_finite() { self.share.clamp(0., 1.) } else { 0. };
        let fill = self.color.unwrap_or(c.accent);
        let track = if self.used_up { c.danger.opacity(0.24) } else if self.raised { c.border_strong } else { c.border };
        if let Some((filled, of)) = self.steps {
            return div()
                .when_some(self.selector, |d, selector| d.debug_selector(move || selector.to_string()))
                .flex()
                .flex_none()
                .gap(px(3.))
                .children((0..of).map(|ix| div().w(px(10.)).h(px(6.)).rounded(px(2.)).bg(if ix < filled { fill } else { c.text.opacity(0.10) })))
                .into_any_element();
        }
        let tick_selector = self.selector.as_ref().map(|selector| format!("{selector}-tick"));
        let height = px(if self.thin { 3. } else { 4. });
        // (A tick stands 9 px tall across the track, centred on it.)
        let tick_height = px(9.);
        if self.unknown {
            return div()
                .when_some(self.selector, |d, selector| d.debug_selector(move || selector.to_string()))
                .flex_none()
                .map(|d| match self.width {
                    Some(width) => d.w(width),
                    None => d.w_full(),
                })
                .h(height)
                .child(broken_track(height, track))
                .into_any_element();
        }
        div()
            .when_some(self.selector, |d, selector| d.debug_selector(move || selector.to_string()))
            .relative()
            .flex_none()
            .map(|d| match self.width {
                Some(width) => d.w(width),
                None => d.w_full(),
            })
            .h(height)
            .rounded(radius::PILL)
            .bg(track)
            .when(!self.used_up && share > 0.005, |d| d.child(div().h_full().w(relative(share)).rounded(radius::PILL).bg(fill)))
            .children(self.tick.map(|(at, color)| {
                div()
                    .when_some(tick_selector, |d, selector| d.debug_selector(move || selector))
                    .absolute()
                    .top((height - tick_height) / 2.)
                    .h(tick_height)
                    .w(px(1.))
                    .rounded(px(1.))
                    .left(relative(at))
                    .bg(color)
            }))
            .into_any_element()
    }
}

/// A track of short dashes, as long as each gap.
fn broken_track(height: Pixels, color: Hsla) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let dash = px(4.);
            let mut x = bounds.left();
            while x < bounds.right() {
                let size = gpui::size(dash.min(bounds.right() - x), height);
                window.paint_quad(gpui::fill(gpui::Bounds::new(gpui::point(x, bounds.top()), size), color));
                x += dash * 2.;
            }
        },
    )
    .size_full()
}

/// The disclosure chevron: › while what it opens is folded, ⌄ while it's open.
///
/// A mark, not a button: the whole row or header it's on is what's clicked, so it has no hover or
/// focus of its own. A row or line that folds has it at its end, after its words, as
/// [`Self::vertical`] (⌄, then ⌃), its title flush left ([`crate::ListRow::toggle`] draws it so);
/// only a tree (projects in the sidebar, files) leads with it, as › and ⌄. [`Self::opens_up`] is for
/// a control whose list opens above it.
#[derive(IntoElement)]
pub struct Disclosure {
    open: bool,
    size: IconSize,
    color: Tint,
    turn: Turn,
}

#[derive(Clone, Copy)]
enum Tint {
    Faint,
    Icon,
    Own(Hsla),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Turn {
    Side,
    Vertical,
    Up,
    Above,
}

impl Disclosure {
    pub fn new(open: bool) -> Self {
        Self { open, size: IconSize::XSmall, color: Tint::Faint, turn: Turn::Side }
    }

    /// 14 px, for a header or a row whose other icons are 14 px (Settings' sections, the sidebar);
    /// 12 px otherwise.
    pub fn nav(mut self) -> Self {
        self.size = IconSize::Nav;
        self
    }

    /// The icon colour, for a header that sets its icons stronger than the quiet default; else
    /// the faint text colour.
    pub fn strong(mut self) -> Self {
        self.color = Tint::Icon;
        self
    }

    /// In a callout's own colour (a warning's).
    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Tint::Own(color);
        self
    }

    /// ⌄ while closed, ⌃ while open: a list opens under it.
    pub fn vertical(mut self) -> Self {
        self.turn = Turn::Vertical;
        self
    }

    /// ⌃ while closed, ⌄ while open: its list opens above it.
    pub fn opens_up(mut self) -> Self {
        self.turn = Turn::Up;
        self
    }

    /// › while closed, ⌃ while open: a line whose list opens right above it.
    pub fn above(mut self) -> Self {
        self.turn = Turn::Above;
        self
    }
}

impl RenderOnce for Disclosure {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let icon = match (self.turn, self.open) {
            (Turn::Side, true) | (Turn::Up, true) => IconName::ChevronDown,
            (Turn::Side | Turn::Above, false) => IconName::ChevronRight,
            (Turn::Vertical, false) => IconName::ChevronDown,
            (Turn::Vertical | Turn::Above, true) | (Turn::Up, false) => IconName::ChevronUp,
        };
        let color = match self.color {
            Tint::Faint => c.text_faint,
            Tint::Icon => c.icon,
            Tint::Own(color) => color,
        };
        Icon::new(icon).size(self.size).color(color)
    }
}

/// The "opens" mark, ›: after the words of a row, a link or a list's line that opens a page or a
/// list under it (a folder in a folder browser, "See all", "Show all 12"), and between the parts of
/// a breadcrumb (Insights › Claude Code › This week). Always the same mark in the same faint colour,
/// so the eye learns it; a button that opens a page says so with [`crate::Button::opens`].
///
/// A mark, not a button: what's clicked is the row, the link or the crumb it follows.
#[derive(IntoElement)]
pub struct OpensMark {
    size: IconSize,
}

impl Default for OpensMark {
    fn default() -> Self {
        Self::new()
    }
}

impl OpensMark {
    /// 14 px: after a row's words, between a breadcrumb's parts.
    pub fn new() -> Self {
        Self { size: IconSize::Nav }
    }

    /// 12 px: after a link's or a caption's small words.
    pub fn small(mut self) -> Self {
        self.size = IconSize::XSmall;
        self
    }
}

impl RenderOnce for OpensMark {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        div().flex().flex_none().items_center().child(Icon::new(IconName::ChevronRight).size(self.size).color(cx.theme().colors.text_faint))
    }
}

/// What a [`StatusMark`] says of the thing beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusKind {
    /// It worked: a check on a green tint.
    Done,
    /// It failed: a cross on a red tint.
    Failed,
}

/// A small round mark that says how one thing ended, before its words: a check on a green tint for
/// one done, a cross on a red tint for one that failed (a bot brought in, a step of a list). 16 px.
/// For a state that's still going, use a [`StatusDot`] or a spinner instead.
#[derive(IntoElement)]
pub struct StatusMark {
    kind: StatusKind,
}

impl StatusMark {
    pub fn new(kind: StatusKind) -> Self {
        Self { kind }
    }

    pub fn done() -> Self {
        Self::new(StatusKind::Done)
    }

    pub fn failed() -> Self {
        Self::new(StatusKind::Failed)
    }
}

impl RenderOnce for StatusMark {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let (icon, color) = match self.kind {
            StatusKind::Done => (IconName::Check, c.success),
            StatusKind::Failed => (IconName::Close, c.danger),
        };
        div()
            .size(px(16.))
            .flex_none()
            .rounded_full()
            .bg(color.opacity(0.14))
            .flex()
            .items_center()
            .justify_center()
            .child(Icon::new(icon).size(IconSize::XSmall).color(color))
    }
}

/// Sizes a face or an avatar is drawn at. The bot faces are drawn at many sizes; each one in use
/// is named here, so a new place picks one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AvatarSize {
    /// 16 px: inside a chip, a dense line.
    Tiny,
    /// 18 px: a chart's row, a picked answer.
    XSmall,
    /// 20 px: a list's leading mark, a group chat's faces.
    Small,
    /// 22 px: the title bar's bot.
    Title,
    /// 24 px: a message's author, a setting's tile.
    Medium,
    /// 28 px: a picker's row, an initial.
    Large,
    /// 32 px: a look to choose.
    XLarge,
    /// 44 px: a card's head.
    Card,
    /// 72 px: the look being edited.
    Preview,
}

impl AvatarSize {
    pub fn pixels(self) -> Pixels {
        px(match self {
            Self::Tiny => 16.,
            Self::XSmall => 18.,
            Self::Small => 20.,
            Self::Title => 22.,
            Self::Medium => 24.,
            Self::Large => 28.,
            Self::XLarge => 32.,
            Self::Card => 44.,
            Self::Preview => 72.,
        })
    }
}

impl From<AvatarSize> for Pixels {
    fn from(size: AvatarSize) -> Pixels {
        size.pixels()
    }
}

/// What holds a face, an initial or a mark in an avatar's place: its square, centred; a quiet
/// round disc behind it where it has none of its own ([`Self::disc`]); a ring in the row's colour
/// where faces overlap ([`Self::ring`]); and a status dot on its corner ([`Self::status`]).
///
/// The face itself (a bot's creature, a service's mark) is the screen's: this only frames it.
#[derive(IntoElement)]
pub struct AvatarFrame {
    size: Pixels,
    disc: bool,
    edge: bool,
    tile: bool,
    ring: Option<Hsla>,
    status: Option<Hsla>,
    selector: Option<SharedString>,
    child: Option<AnyElement>,
}

impl AvatarFrame {
    pub fn new(size: impl Into<Pixels>) -> Self {
        Self { size: size.into(), disc: false, edge: false, tile: false, ring: None, status: None, selector: None, child: None }
    }

    /// The face for a bot no list knows: a quiet disc with a bot in it.
    pub fn blank(size: impl Into<Pixels>) -> Self {
        Self::new(size).disc().child(BlankFace)
    }

    /// A quiet round disc behind what it holds (a mark, an initial).
    pub fn disc(mut self) -> Self {
        self.disc = true;
        self
    }

    /// The disc with an edge, where it sits on a card of the same colour.
    pub fn edge(mut self) -> Self {
        self.disc = true;
        self.edge = true;
        self
    }

    /// A square with soft corners and an edge behind what it holds: a thing's icon, at the start of
    /// its card.
    pub fn tile(mut self) -> Self {
        self.tile = true;
        self
    }

    /// A two-pixel ring of `row` around it, where it overlaps the next face.
    pub fn ring(mut self, row: Hsla) -> Self {
        self.ring = Some(row);
        self
    }

    /// A status dot at its bottom right, cut out of what's behind it.
    pub fn status(mut self, color: Hsla) -> Self {
        self.status = Some(color);
        self
    }

    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.child = Some(child.into_any_element());
        self
    }
}

/// The bot drawn in a blank face, sized by its frame.
#[derive(IntoElement)]
struct BlankFace;

impl RenderOnce for BlankFace {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        Icon::new(IconName::Bot).size(IconSize::Nav).color(cx.theme().colors.icon)
    }
}

impl RenderOnce for AvatarFrame {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        let size = self.size;
        let surface = c.surface;
        let frame = div()
            .when_some(self.selector, |d, selector| d.debug_selector(move || selector.to_string()))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(size)
            .when(self.disc, |d| d.rounded(radius::PILL).bg(c.sunken))
            .when(self.tile, |d| d.rounded(radius::NAV).bg(c.sunken))
            .when(self.edge || self.tile, |d| d.border_1().border_color(c.border))
            .children(self.child)
            .children(self.status.map(|status| {
                div().absolute().bottom(px(-2.)).right(px(-2.)).child(StatusDot::new(status).cut(surface, px(2.)))
            }));
        match self.ring {
            Some(row) => div().flex_none().p(px(2.)).rounded(radius::PILL).bg(row).child(frame).into_any_element(),
            None => frame.into_any_element(),
        }
    }
}

/// An avatar for someone or something with no face of its own: its first letter on a quiet disc
/// (an account, a service a newer box names, a coding agent with no mark).
#[derive(IntoElement)]
pub struct Avatar {
    name: SharedString,
    size: Pixels,
    status: Option<Hsla>,
    edge: bool,
    colored: bool,
    selector: Option<SharedString>,
}

impl Avatar {
    pub fn new(name: impl Into<SharedString>) -> Self {
        Self { name: name.into(), size: AvatarSize::Large.pixels(), status: None, edge: false, colored: false, selector: None }
    }

    pub fn size(mut self, size: impl Into<Pixels>) -> Self {
        self.size = size.into();
        self
    }

    /// A status dot at the bottom right (online, busy).
    pub fn status(mut self, color: Hsla) -> Self {
        self.status = Some(color);
        self
    }

    /// The disc with an edge, where it sits on a card or a row of the same colour.
    pub fn edge(mut self) -> Self {
        self.edge = true;
        self
    }

    /// On a fill picked by the name, from the theme's avatar colours, so people tell each other
    /// apart in a long list.
    pub fn colored(mut self) -> Self {
        self.colored = true;
        self
    }

    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// The letter shown: the name's first, in capitals.
    pub fn initial(name: &str) -> String {
        name.trim().chars().next().map(|first| first.to_uppercase().collect()).unwrap_or_default()
    }
}

impl RenderOnce for Avatar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let c = &cx.theme().colors;
        // The letter in one of the type sizes, by how big the avatar is.
        let type_size = if self.size < px(28.) {
            TypeSize::Caption
        } else if self.size < px(36.) {
            TypeSize::Small
        } else {
            TypeSize::Body
        };
        let fill = self.colored.then(|| {
            let hash = self.name.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ b as u32);
            c.avatars[hash as usize % c.avatars.len()]
        });
        let letter = div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::PILL)
            .when_some(fill, |d, fill| d.bg(fill))
            .text_ui(type_size)
            .medium()
            .text_color(if fill.is_some() { c.text } else { c.text_muted })
            .child(Self::initial(&self.name));
        let mut frame = AvatarFrame::new(self.size).child(letter);
        if fill.is_none() {
            frame = if self.edge { frame.edge() } else { frame.disc() };
        }
        if let Some(selector) = self.selector {
            frame = frame.selector(selector);
        }
        match self.status {
            Some(status) => frame.status(status),
            None => frame,
        }
    }
}

/// How far a scrolling region goes on past its edge: a fade into its background there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FadeEdge {
    Top,
    Bottom,
    Left,
    Right,
}

/// A fade over the edge of a region that scrolls or is cut short, into `color` (the region's
/// background), so what's cut off reads as more to come. Absolute: put it in the region, which is
/// `relative`.
#[derive(IntoElement)]
pub struct ScrollFade {
    edge: FadeEdge,
    color: Hsla,
    size: Pixels,
    corners: Option<Pixels>,
    selector: Option<SharedString>,
    over: Option<gpui::ScrollHandle>,
}

impl ScrollFade {
    pub fn new(edge: FadeEdge, color: Hsla) -> Self {
        Self { edge, color, size: px(24.), corners: None, selector: None, over: None }
    }

    pub fn bottom(color: Hsla) -> Self {
        Self::new(FadeEdge::Bottom, color)
    }

    pub fn right(color: Hsla) -> Self {
        Self::new(FadeEdge::Right, color)
    }

    /// How deep the fade is; 24 px unless the region's lines want it deeper.
    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }

    /// The region's corners on its faded edge, where the region is rounded (a popover).
    pub fn corners(mut self, radius: Pixels) -> Self {
        self.corners = Some(radius);
        self
    }

    pub fn selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    /// Only while there's more below in what `scroll` scrolls (drawn before this).
    pub fn while_more(mut self, scroll: gpui::ScrollHandle) -> Self {
        self.over = Some(scroll);
        self
    }
}

impl RenderOnce for ScrollFade {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        use gpui::{linear_color_stop, linear_gradient};
        // (The angle points from clear to full: 180° runs downward, 90° to the right.)
        let angle = match self.edge {
            FadeEdge::Bottom => 180.,
            FadeEdge::Top => 0.,
            FadeEdge::Right => 90.,
            FadeEdge::Left => 270.,
        };
        let gradient = linear_gradient(angle, linear_color_stop(self.color.opacity(0.), 0.), linear_color_stop(self.color, 1.));
        let size = self.size;
        let over = self.over;
        let always = over.is_none();
        div()
            .when_some(self.selector, |d, selector| d.debug_selector(move || selector.to_string()))
            .absolute()
            .map(|d| match self.edge {
                FadeEdge::Bottom => d.left_0().right_0().bottom_0().h(size),
                FadeEdge::Top => d.left_0().right_0().top_0().h(size),
                FadeEdge::Right => d.top_0().bottom_0().right_0().w(size),
                FadeEdge::Left => d.top_0().bottom_0().left_0().w(size),
            })
            .when_some(self.corners, |d, radius| match self.edge {
                FadeEdge::Bottom => d.rounded_b(radius),
                FadeEdge::Top => d.rounded_t(radius),
                FadeEdge::Right => d.rounded_r(radius),
                FadeEdge::Left => d.rounded_l(radius),
            })
            .when(always, |d| d.bg(gradient))
            // (Asked as it's painted: what it scrolls has its height by then, the first time too.)
            .when_some(over, |d, scroll| {
                d.child(gpui::canvas(|_, _, _| (), move |bounds, (), window, _| {
                    if scroll.max_offset().y + scroll.offset().y > px(1.) {
                        window.paint_quad(gpui::fill(bounds, gradient));
                    }
                }).size_full())
            })
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_avatar_shows_the_first_letter_of_the_name() {
        assert_eq!(Avatar::initial("mira"), "M");
        assert_eq!(Avatar::initial("Sam Rivera"), "S");
        assert_eq!(Avatar::initial("  ölçü"), "Ö");
        assert_eq!(Avatar::initial(""), "");
    }

    #[test]
    fn a_face_size_is_one_of_the_named_ones() {
        assert_eq!(AvatarSize::Small.pixels(), px(20.));
        assert_eq!(Pixels::from(AvatarSize::Preview), px(72.));
    }
}
