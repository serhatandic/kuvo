//! What a theme states: its 33 colours and the 10 it sets code in. Everything else the app draws
//! with is derived from these ([`super::Colors`]), so a theme is these values and nothing more.
//!
//! The built-in themes are compiled in, so the first frame has its colours before any computer
//! answers. Each names its appearance, which says how the derived colours are mixed (shadows,
//! hover steps, the tints of pictures drawn in code).

use gpui::{Hsla, rgba};

use super::Appearance;

/// The colours a theme states.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    // Surfaces, from the window back to things lifted over it.
    /// The window behind everything: the rail and the title bar sit straight on it.
    pub background: Hsla,
    /// The areas' sidebars and the Settings pages, a step off `background`.
    pub sidebar: Hsla,
    /// Main content.
    pub surface: Hsla,
    /// A card of rows on the sidebar (a Settings group), and a selected row's card.
    pub card: Hsla,
    /// Things lifted above the content: menus, popovers, hover cards, sheets.
    pub elevated: Hsla,
    /// Wells sunk into a surface: code blocks, outputs, `inline code`, icon tiles.
    pub sunken: Hsla,
    /// A control's own fill, a wash that shows on every surface: fields, chips, segmented tracks.
    pub element: Hsla,
    /// A control lifted off its track: the segment or chip that's on, glass cards.
    pub element_raised: Hsla,

    // Lines.
    /// Hairlines between and around things, and a selected row's edge.
    pub border: Hsla,
    /// A stronger edge: fields and secondary buttons.
    pub border_strong: Hsla,

    // Text.
    /// The first level: titles, labels, what you read.
    pub text: Hsla,
    /// The second level: descriptions, secondary labels.
    pub text_muted: Hsla,
    /// The third level: hints, placeholders, times, section labels.
    pub text_faint: Hsla,
    /// Words on the primary call to action.
    pub text_on_primary: Hsla,
    /// Words on the accent and on a destructive button.
    pub text_on_accent: Hsla,

    // Icons.
    /// Outline icons at rest: between muted and faint text.
    pub icon: Hsla,
    /// An icon whose place is open or on: a step up from `icon`, never the text's own.
    pub icon_on: Hsla,

    // Washes laid over a surface.
    pub hover: Hsla,
    pub selected: Hsla,
    pub pressed: Hsla,

    /// The primary call to action: inverted from the surface.
    pub primary: Hsla,

    // The accent.
    /// Fills: badges, dots, switches that are on, the caret.
    pub accent: Hsla,
    /// Links and the accent's words, readable as text (4.5:1).
    pub accent_text: Hsla,
    pub focus_ring: Hsla,
    /// Behind selected text.
    pub selection: Hsla,

    // Status.
    pub success: Hsla,
    /// What waits on you, and what holds things up, as a mark (a dot, a ring, an icon).
    pub warning: Hsla,
    /// The same amber as words ("Waiting for you"), dark enough to read.
    pub warning_text: Hsla,
    pub danger: Hsla,
    /// A destructive button's fill, dark enough for white words on it.
    pub danger_fill: Hsla,

    // A diff's added and removed lines: their signs and counts.
    pub diff_added: Hsla,
    pub diff_removed: Hsla,

    /// What dims the window behind a sheet, the panel's sheet and a picture opened.
    pub scrim: Hsla,

    pub syntax: Syntax,
}

/// The colours code is set in, chosen to sit calmly on [`Palette::sunken`].
#[derive(Clone, Debug, PartialEq)]
pub struct Syntax {
    pub plain: Hsla,
    pub comment: Hsla,
    pub keyword: Hsla,
    pub string: Hsla,
    /// Numbers and constants.
    pub number: Hsla,
    pub function: Hsla,
    pub type_name: Hsla,
    pub property: Hsla,
    pub punctuation: Hsla,
    pub line_number: Hsla,
}

/// A colour as `#RRGGBB`.
pub(super) fn hex(value: u32) -> Hsla {
    rgba((value << 8) | 0xFF).into()
}

/// A colour as `#RRGGBBAA`.
pub(super) fn hexa(value: u32) -> Hsla {
    rgba(value).into()
}

/// A built-in theme: its id (what a setting names), its name (what people read), its appearance
/// and its colours.
#[derive(Clone, Copy, Debug)]
pub struct BuiltIn {
    pub id: &'static str,
    pub name: &'static str,
    pub appearance: Appearance,
    pub palette: fn() -> Palette,
}

/// The themes Kuvo ships, light and dark. A theme not here falls back to the first of its
/// appearance.
pub const BUILT_IN: &[BuiltIn] = &[
    BuiltIn { id: "kuvo-light", name: "Kuvo Light", appearance: Appearance::Light, palette: kuvo_light },
    BuiltIn { id: "kuvo-dark", name: "Kuvo Dark", appearance: Appearance::Dark, palette: kuvo_dark },
];

/// The built-in theme `id`, if there is one.
pub fn built_in(id: &str) -> Option<&'static BuiltIn> {
    BUILT_IN.iter().find(|theme| theme.id == id)
}

/// The default theme of an appearance: Kuvo Light or Kuvo Dark.
pub fn default_for(appearance: Appearance) -> &'static BuiltIn {
    BUILT_IN.iter().find(|theme| theme.appearance == appearance).expect("a built-in theme for each appearance")
}

/// Kuvo Light: faintly cool greys, the calm blue accent, and one amber.
pub fn kuvo_light() -> Palette {
    Palette {
        background: hex(0xF1F1F3),
        sidebar: hex(0xF8F8F9),
        surface: hex(0xFFFFFF),
        card: hex(0xFFFFFF),
        elevated: hex(0xFFFFFF),
        sunken: hex(0xF5F5F7),
        element: hexa(0x16161D0B),
        element_raised: hex(0xFFFFFF),
        border: hex(0xE6E6EA),
        border_strong: hex(0xD5D5DB),
        text: hex(0x1D1D21),
        text_muted: hex(0x5A5A62),
        text_faint: hex(0x7E7E87),
        text_on_primary: hex(0xFFFFFF),
        text_on_accent: hex(0xFFFFFF),
        icon: hex(0x74747C),
        icon_on: hex(0x45454C),
        hover: hexa(0x16161D08),
        selected: hexa(0x16161D11),
        pressed: hexa(0x16161D1C),
        primary: hex(0x1D1D21),
        accent: hex(0x3A64D8),
        accent_text: hex(0x2F59C9),
        focus_ring: hexa(0x3A64D859),
        selection: hexa(0x3A64D82E),
        success: hex(0x23884F),
        warning: hex(0xB7780B),
        warning_text: hex(0x8C5800),
        danger: hex(0xCC3137),
        danger_fill: hex(0xCC3137),
        diff_added: hex(0x1E7444),
        diff_removed: hex(0xB3282E),
        scrim: hexa(0x0000001F),
        syntax: Syntax {
            plain: hex(0x1D1D21),
            comment: hex(0x7E7E87),
            keyword: hex(0xA33A72),
            string: hex(0x2C7A4E),
            number: hex(0xAC5A16),
            function: hex(0x3157B0),
            type_name: hex(0x7247AA),
            property: hex(0x3B6A88),
            punctuation: hex(0x74747C),
            line_number: hex(0xA0A0A8),
        },
    }
}

/// Kuvo Dark: even steps between the surfaces, quieter rings, and links in a softer blue.
pub fn kuvo_dark() -> Palette {
    Palette {
        background: hex(0x0F0F11),
        sidebar: hex(0x151517),
        surface: hex(0x1A1A1D),
        card: hex(0x202024),
        elevated: hex(0x26262B),
        sunken: hex(0x141416),
        element: hexa(0xFFFFFF0D),
        element_raised: hexa(0xFFFFFF1A),
        border: hex(0x2B2B30),
        border_strong: hex(0x3A3A41),
        text: hex(0xEDEDF0),
        text_muted: hex(0xA8A8B0),
        text_faint: hex(0x7A7A83),
        text_on_primary: hex(0x1A1A1D),
        text_on_accent: hex(0xFFFFFF),
        icon: hex(0x8F8F98),
        icon_on: hex(0xD3D3D9),
        hover: hexa(0xFFFFFF0A),
        selected: hexa(0xFFFFFF14),
        pressed: hexa(0xFFFFFF1F),
        primary: hex(0xEDEDF0),
        accent: hex(0x4170E2),
        accent_text: hex(0x8EABF7),
        focus_ring: hexa(0x6F95F580),
        selection: hexa(0x4F7CEB52),
        success: hex(0x49A876),
        warning: hex(0xDFA244),
        warning_text: hex(0xE8B562),
        danger: hex(0xEE6E71),
        danger_fill: hex(0xC4383D),
        diff_added: hex(0x6CC995),
        diff_removed: hex(0xF2898C),
        scrim: hexa(0x00000073),
        syntax: Syntax {
            plain: hex(0xE2E2E7),
            comment: hex(0x7F7F88),
            keyword: hex(0xE58BB8),
            string: hex(0x8FCDA3),
            number: hex(0xEDAA72),
            function: hex(0x8AB0F2),
            type_name: hex(0xC2A4EE),
            property: hex(0x90C3DC),
            punctuation: hex(0x8C8C95),
            line_number: hex(0x5F5F68),
        },
    }
}
