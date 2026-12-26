//! Kuvo's theme: the type scale, the colours, radii and spacing.
//!
//! Every block reads its look from here and nowhere else, so changing a token changes every
//! screen, and a theme is only a palette ([`Palette`]): no block outside this module writes a
//! colour or asks whether the theme is dark (a test, `no_colours`, holds every file to that).
//! The rules come from the design brief:
//!
//! - SF Pro (the system font) in regular and medium only;
//! - four sizes of type: 12, 13, 14 and 24 px, all scaled together by the text size picked
//!   ([`TextSize`]);
//! - three levels of text: #1F1D1B, #5B5855 and #6F6C69 in Kuvo Light and #EDEDF0, #A8A8B0 and
//!   #7A7A83 in Kuvo Dark; contrast is measured with APCA, and text on varying backgrounds
//!   (highlighted or selected rows, the terminal, code highlights) is nudged at draw time with
//!   [`ensure_minimum_contrast`];
//! - icons at 14 px for navigation and 20 px for cards (see [`crate::icon`]);
//! - radii of 8 px for navigation, 16 px for cards, and pills for calls to action.

use std::cell::Cell;

use gpui::{
    App, BoxShadow, Context, FontWeight, Global, ListState, Pixels, Styled, Subscription, Window,
    WindowAppearance, point, px,
};

mod colors;
mod contrast;
mod palette;

pub use colors::{Art, BotTone, Colors, PagePicture, Shadows, Thumb, Viewer, look_tint, mix};
pub use contrast::{
    APCA_BODY, APCA_FAINT, APCA_MARK, APCA_MUTED, APCA_TERMINAL, apca_contrast,
    ensure_minimum_contrast,
};
pub use palette::{BUILT_IN, BuiltIn, Palette, Syntax, built_in, default_for, of_appearance};

/// Light or dark.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

impl Appearance {
    /// The appearance the system asks for in this window.
    pub fn of(window: &Window) -> Self {
        Self::of_system(window.appearance())
    }

    /// Light or dark, for an appearance the system names.
    pub fn of_system(appearance: WindowAppearance) -> Self {
        match appearance {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Dark,
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
        }
    }

    pub fn is_dark(self) -> bool {
        self == Self::Dark
    }

    /// Its name in a file's or a setting's words: "light" or "dark".
    pub fn slug(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Light => Self::Dark,
            Self::Dark => Self::Light,
        }
    }
}

/// The four sizes type comes in. Nothing else is allowed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeSize {
    /// 12 px: captions, badges, timestamps, section labels.
    Caption,
    /// 13 px: the body of dense UI: rows, menus, buttons, chat text.
    Small,
    /// 14 px: the body of reading text and fields.
    Body,
    /// 24 px: page and card titles.
    Title,
}

impl TypeSize {
    /// The size, at the text size picked ([`TextSize`]).
    pub fn size(self) -> Pixels {
        scaled(match self {
            Self::Caption => px(12.),
            Self::Small => px(13.),
            Self::Body => px(14.),
            Self::Title => px(24.),
        })
    }

    /// The line height that goes with the size: roughly 1.35 for text sizes, 1.25 for titles.
    pub fn line_height(self) -> Pixels {
        scaled(match self {
            Self::Caption => px(16.),
            Self::Small => px(18.),
            Self::Body => px(20.),
            Self::Title => px(30.),
        })
    }
}

/// Type a step past [`TypeSize::Title`], only where a page sells (Plans and its offers): the
/// headline that says what's for sale, and a price. Semibold, tight, in the UI font.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    /// 32 px: a selling page's one headline.
    Headline,
    /// 28 px: a price on a plan's card.
    Price,
}

impl Display {
    pub fn size(self) -> Pixels {
        scaled(match self {
            Self::Headline => px(32.),
            Self::Price => px(28.),
        })
    }

    pub fn line_height(self) -> Pixels {
        scaled(match self {
            Self::Headline => px(38.),
            Self::Price => px(32.),
        })
    }
}

/// How big all text is, as picked in Your settings › Appearance: four steps around the brief's
/// sizes, each a scale of every size and line height, rounded to whole pixels so text stays
/// crisp. Icons, spacing and radii stay as they are.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextSize {
    /// Body 13, captions 11.
    Small,
    /// The brief's sizes: body 14, captions 12.
    #[default]
    Default,
    /// Body 15, captions 13.
    Large,
    /// Body 17, captions 14.
    Larger,
}

/// The text size as a global, set only by [`TextSize::set`], which keeps it and the scale
/// ([`SCALE`]) together.
struct TextSizeNow(TextSize);

impl Global for TextSizeNow {}

thread_local! {
    /// The scale of the text size now. Text is laid out on the UI's thread only, so each app
    /// (each test, too) has its own.
    static SCALE: Cell<f32> = const { Cell::new(1.) };
}

impl TextSize {
    pub const ALL: [TextSize; 4] = [TextSize::Small, TextSize::Default, TextSize::Large, TextSize::Larger];

    pub fn scale(self) -> f32 {
        match self {
            Self::Small => 0.92,
            Self::Default => 1.,
            // (0.7's conversation text was 13, 14, 15.5 and 17.)
            Self::Large => 1.08,
            Self::Larger => 1.2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Small => "Small",
            Self::Default => "Default",
            Self::Large => "Large",
            Self::Larger => "Larger",
        }
    }

    /// The text size now.
    pub fn of(cx: &App) -> TextSize {
        cx.try_global::<TextSizeNow>().map(|now| now.0).unwrap_or_default()
    }

    /// Sets the text size for every window, redrawn at once (lists that keep their items'
    /// heights measure them again: [`remeasure_on_text_size`]).
    pub fn set(size: TextSize, cx: &mut App) {
        SCALE.with(|scale| scale.set(size.scale()));
        cx.set_global(TextSizeNow(size));
        cx.refresh_windows();
    }
}

/// What a piece of text is in the interface, and so how it's set: the type ramp, by role. Every
/// sidebar, row and the title bar set their words through these (`.text_role(..)`), so a list's
/// names, the lines under them and its headers read the same everywhere. The sizes are the
/// brief's four; a role adds the weight and a line height of its own (a row's two lines sit
/// closer than running text's).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextRole {
    /// The window's title in the title bar: the strongest words there (14 medium).
    WindowTitle,
    /// Beside the title, where it is (the area's name): 13 regular, in the faint level.
    WindowContext,
    /// A sidebar's own heading ("Bots", Settings' computer): 17 medium, a step over the names
    /// in its list (the one size outside the brief's four, as Settings' heading already had it).
    PaneTitle,
    /// The name in a two-line row (a bot, a computer, a session waiting on you): 14 medium, its
    /// line tight to the one under it.
    RowTitle,
    /// The line under a row's name: 12 regular, in the second level (its status, its job).
    RowDetail,
    /// A one-line navigation row's label (a session, a status, a settings page): 13 regular.
    RowLabel,
    /// A section's label in a sidebar, and counts and times at a row's end: 12 regular.
    Meta,
    /// What's read at length (an agent's reply, your message, a document): 14 regular, its lines
    /// a step further apart (22) than the interface's.
    Reading,
    /// A heading in what's read, from the largest: 17 medium, then 15, both on reading's lines.
    /// (The third is reading's own size, medium.)
    ReadingTitle,
    ReadingHeading,
}

impl TextRole {
    /// Its size, at the text size picked.
    pub fn size(self) -> Pixels {
        match self {
            Self::PaneTitle | Self::ReadingTitle => scaled(px(17.)),
            Self::ReadingHeading => scaled(px(15.)),
            other => other.type_size().size(),
        }
    }

    /// The size on the brief's scale it's nearest (a heading's 17 is set as its own).
    pub fn type_size(self) -> TypeSize {
        match self {
            Self::WindowTitle | Self::PaneTitle | Self::RowTitle | Self::Reading | Self::ReadingTitle | Self::ReadingHeading => TypeSize::Body,
            Self::WindowContext | Self::RowLabel => TypeSize::Small,
            Self::RowDetail | Self::Meta => TypeSize::Caption,
        }
    }

    pub fn weight(self) -> FontWeight {
        match self {
            Self::WindowTitle | Self::PaneTitle | Self::RowTitle | Self::ReadingTitle | Self::ReadingHeading => MEDIUM,
            _ => REGULAR,
        }
    }

    /// Its line height: a row's two lines (name 18, detail 15) closer than running text's.
    pub fn line_height(self) -> Pixels {
        match self {
            Self::RowTitle => scaled(px(18.)),
            Self::RowDetail => scaled(px(15.)),
            Self::PaneTitle | Self::Reading | Self::ReadingTitle | Self::ReadingHeading => scaled(px(22.)),
            other => other.type_size().line_height(),
        }
    }
}

/// A size the type scale doesn't name (a page's 17 px heading), at the text size picked.
pub fn scaled(size: Pixels) -> Pixels {
    let scale = SCALE.with(Cell::get);
    if scale == 1. { size } else { px((f32::from(size) * scale).round()) }
}

/// Measures `list`'s items again whenever the text size changes, while the subscription is kept
/// (keep it with the view, so a closed view's list goes with it).
pub fn remeasure_on_text_size<V: 'static>(list: &ListState, cx: &mut Context<V>) -> Subscription {
    let list = list.clone();
    cx.observe_global::<TextSizeNow>(move |_, _| list.remeasure())
}

/// The two weights type comes in.
pub const REGULAR: FontWeight = FontWeight::NORMAL;
/// Medium. On macOS GPUI reads SF's Medium instance as about 520 rather than 500, and CSS
/// matching sends a request for 500 down to Regular; asking for 520 lands on Medium.
#[cfg(target_os = "macos")]
pub const MEDIUM: FontWeight = FontWeight(520.);
#[cfg(not(target_os = "macos"))]
pub const MEDIUM: FontWeight = FontWeight::MEDIUM;

/// The font families. `.SystemUIFont` is SF Pro on macOS and the system's UI font elsewhere.
pub const UI_FONT: &str = ".SystemUIFont";
/// Monospaced text: SF Mono on macOS, Consolas on Windows, DejaVu Sans Mono on Linux (the
/// one most Linux systems carry). A family is found by its own name only: "monospace", an
/// alias, named none, and a code block and the terminal fell back to a proportional font.
#[cfg(target_os = "macos")]
pub const MONO_FONT: &str = ".AppleSystemUIFontMonospaced";
#[cfg(windows)]
pub const MONO_FONT: &str = "Consolas";
#[cfg(not(any(target_os = "macos", windows)))]
pub const MONO_FONT: &str = "DejaVu Sans Mono";

/// The letter spacing the brief asks for. GPUI has no tracking control yet, so this is
/// recorded here and not applied; see `gpui/README.md`, "Drawing contracts".
pub const LETTER_SPACING: Pixels = px(-0.15);

/// Corner radii.
pub mod radius {
    use gpui::{Pixels, px};
    /// Small things: chips, keycaps, checkboxes.
    pub const SMALL: Pixels = px(6.);
    /// Navigation: sidebar rows, menu items, plain buttons, fields.
    pub const NAV: Pixels = px(8.);
    /// Menus and popovers: a row's 8 plus the menu's 4 px padding, so the corners nest.
    /// (An addition to the brief's three radii, for the user to confirm.)
    pub const POPOVER: Pixels = px(12.);
    /// Cards, hover cards, code blocks, the composer.
    pub const CARD: Pixels = px(16.);
    /// Calls to action, switches, badges and avatars: fully rounded.
    pub const PILL: Pixels = px(999.);
}

/// Spacing, on a 4 px grid (with 2 and 6 for the tight spots).
pub mod space {
    use gpui::{Pixels, px};
    pub const S0_5: Pixels = px(2.);
    pub const S1: Pixels = px(4.);
    pub const S1_5: Pixels = px(6.);
    pub const S2: Pixels = px(8.);
    pub const S3: Pixels = px(12.);
    pub const S4: Pixels = px(16.);
    pub const S5: Pixels = px(20.);
    pub const S6: Pixels = px(24.);
    pub const S8: Pixels = px(32.);
    pub const S10: Pixels = px(40.);
}

/// The theme: which one it is, its appearance and its colours. Kept as a GPUI global; switching
/// it is replacing the global and refreshing the windows.
#[derive(Clone, Debug)]
pub struct Theme {
    /// Its id, as a setting names it ("kuvo-dark").
    pub id: &'static str,
    /// Its name, as people read it ("Kuvo Dark").
    pub name: &'static str,
    pub appearance: Appearance,
    pub colors: Colors,
}

impl Global for Theme {}

/// The theme picked for light and the one for dark, by their ids (none: Kuvo Light or Kuvo
/// Dark). Kept as a global, so whatever switches light and dark (the system, ⌘⇧L) shows the one
/// picked for it. An id this app doesn't know (a newer app's theme) shows the default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThemePicks {
    pub light: Option<String>,
    pub dark: Option<String>,
}

impl Global for ThemePicks {}

impl ThemePicks {
    /// The id picked for `appearance`, if one was.
    pub fn of(&self, appearance: Appearance) -> Option<&str> {
        match appearance {
            Appearance::Light => self.light.as_deref(),
            Appearance::Dark => self.dark.as_deref(),
        }
    }

    /// The built-in theme shown for `appearance`: the one picked, else (none, one this app doesn't
    /// know, or one of the other appearance) its default.
    pub fn theme_for(&self, appearance: Appearance) -> &'static BuiltIn {
        self.of(appearance).and_then(palette::built_in).filter(|theme| theme.appearance == appearance).unwrap_or_else(|| palette::default_for(appearance))
    }

    /// Picks the theme `id` for `appearance`.
    pub fn set(&mut self, appearance: Appearance, id: String) {
        match appearance {
            Appearance::Light => self.light = Some(id),
            Appearance::Dark => self.dark = Some(id),
        }
    }
}

/// The appearance shown when no theme is being tried (see [`Theme::preview`]).
struct Shown(Appearance);

impl Global for Shown {}

impl Theme {
    /// The default theme of an appearance: Kuvo Light or Kuvo Dark.
    pub fn new(appearance: Appearance) -> Self {
        Self::built_in(palette::default_for(appearance))
    }

    /// The built-in theme `id`, or the default of `appearance` for one this app doesn't know.
    pub fn named(id: &str, appearance: Appearance) -> Self {
        Self::built_in(palette::built_in(id).unwrap_or_else(|| palette::default_for(appearance)))
    }

    /// The theme picked for `appearance` ([`ThemePicks`]), else its default.
    pub fn picked(appearance: Appearance, cx: &App) -> Self {
        Self::built_in(cx.try_global::<ThemePicks>().cloned().unwrap_or_default().theme_for(appearance))
    }

    fn built_in(theme: &BuiltIn) -> Self {
        Self { id: theme.id, name: theme.name, appearance: theme.appearance, colors: Colors::of(theme.appearance, &(theme.palette)()) }
    }

    /// Installs the theme picked for the given appearance.
    pub fn init(appearance: Appearance, cx: &mut App) {
        cx.set_global(Shown(appearance));
        cx.set_global(Self::picked(appearance, cx));
    }

    /// Switches every window to `appearance`, in the theme picked for it (a theme being tried is
    /// put away).
    pub fn set_appearance(appearance: Appearance, cx: &mut App) {
        cx.set_global(Shown(appearance));
        cx.set_global(Self::picked(appearance, cx));
        cx.refresh_windows();
    }

    /// Keeps the themes picked for light and dark, and shows the one for the appearance shown.
    pub fn set_picks(picks: ThemePicks, cx: &mut App) {
        cx.set_global(picks);
        Self::set_appearance(Self::shown(cx), cx);
    }

    /// The appearance shown when no theme is being tried.
    pub fn shown(cx: &App) -> Appearance {
        cx.try_global::<Shown>().map(|shown| shown.0).or_else(|| cx.try_global::<Theme>().map(|theme| theme.appearance)).unwrap_or_default()
    }

    /// Tries the theme `id` in every window at once, nothing kept; none puts back the one picked
    /// for the appearance shown.
    pub fn preview(id: Option<&str>, cx: &mut App) {
        let shown = Self::shown(cx);
        let theme = match id {
            Some(id) => Self::named(id, shown),
            None => Self::picked(shown, cx),
        };
        if cx.try_global::<Theme>().map(|now| now.id) != Some(theme.id) {
            cx.set_global(theme);
            cx.refresh_windows();
        }
    }

    /// The soft shadow under things lifted above the content (menus, popovers, hover cards).
    pub fn elevated_shadow(&self) -> Vec<BoxShadow> {
        let shadows = &self.colors.shadows;
        vec![
            BoxShadow {
                color: shadows.elevated_near,
                offset: point(px(0.), px(1.)),
                blur_radius: px(2.),
                spread_radius: px(0.),
                inset: false,
            },
            BoxShadow {
                color: shadows.elevated_far,
                offset: point(px(0.), px(8.)),
                blur_radius: px(24.),
                spread_radius: px(-4.),
                inset: false,
            },
        ]
    }

    /// What lifts a selected row's card ([`Colors::card`]) off a sidebar: a hairline in the
    /// border's colour and a soft shadow under it.
    pub fn selected_shadow(&self) -> Vec<BoxShadow> {
        vec![
            BoxShadow { color: self.colors.border, offset: point(px(0.), px(0.)), blur_radius: px(0.), spread_radius: px(1.), inset: false },
            BoxShadow { color: self.colors.shadows.selected, offset: point(px(0.), px(1.)), blur_radius: px(3.), spread_radius: px(0.), inset: false },
        ]
    }

    /// The faint shadow that sets a card off a surface of the same colour.
    pub fn card_shadow(&self) -> Vec<BoxShadow> {
        vec![BoxShadow {
            color: self.colors.shadows.card,
            offset: point(px(0.), px(1.)),
            blur_radius: px(3.),
            spread_radius: px(0.),
            inset: false,
        }]
    }
}

/// Reads the theme from anything that can see the app.
pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.global::<Theme>()
    }
}

/// Type helpers every styled element gets: `.text_ui(TypeSize::Small)`, `.medium()`.
pub trait StyledType: Styled + Sized {
    /// Sets the size and the line height that goes with it, in the UI font.
    fn text_ui(self, size: TypeSize) -> Self {
        self.font_family(UI_FONT)
            .text_size(size.size())
            .line_height(size.line_height())
    }

    /// Monospaced text. SF Mono runs larger than SF Pro, so it's set a step down (14 → 13,
    /// 13 → 12), never below 12.
    fn text_mono(self, size: TypeSize) -> Self {
        let mono = match size {
            TypeSize::Body => TypeSize::Small.size(),
            TypeSize::Small | TypeSize::Caption => TypeSize::Caption.size(),
            TypeSize::Title => TypeSize::Title.size(),
        };
        self.font_family(MONO_FONT).text_size(mono).line_height(size.line_height())
    }

    /// Sets the words as their role in the interface says ([`TextRole`]): size, line height and
    /// weight, in the UI font. The colour stays the caller's (selected, muted, faint).
    fn text_role(self, role: TextRole) -> Self {
        self.font_family(UI_FONT)
            .text_size(role.size())
            .line_height(role.line_height())
            .font_weight(role.weight())
    }

    /// A selling page's display type ([`Display`]): size, line height, semibold; a price with
    /// even-width numerals, so side-by-side cards line up.
    fn text_display(self, display: Display) -> Self {
        let this = self.font_family(UI_FONT).text_size(display.size()).line_height(display.line_height()).font_weight(gpui::FontWeight::SEMIBOLD);
        match display {
            Display::Headline => this,
            Display::Price => this.tabular(),
        }
    }

    /// Even-width numerals: figures that are compared down a column or across cards (a plan's
    /// specs) line up digit under digit.
    fn tabular(self) -> Self {
        self.font_features(gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
    }

    /// A value or label that has to stand out in a small size (a plan's specs, a card's band).
    fn semibold(self) -> Self {
        self.font_weight(gpui::FontWeight::SEMIBOLD)
    }

    fn medium(self) -> Self {
        self.font_weight(MEDIUM)
    }

    fn regular(self) -> Self {
        self.font_weight(REGULAR)
    }
}

impl<T: Styled> StyledType for T {}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod no_colours;

/// System metrics for a Windows 11 caption and the compact application menu.
pub mod caption {
    use gpui::{Hsla, Pixels, px, rgb, white};

    pub const WIDTH: Pixels = px(46.);
    pub const MARK: Pixels = px(10.);
    pub const MENU_WIDTH: Pixels = px(252.);

    pub fn close_hover() -> (Hsla, Hsla) {
        (rgb(0xC42B1C).into(), white())
    }
}
