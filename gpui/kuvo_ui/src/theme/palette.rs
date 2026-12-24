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
    /// The window behind everything: the title bar sits straight on it.
    pub background: Hsla,
    /// The sidebar and the Settings pages, a step off `background`.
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
    /// Links and the accent's words, readable as text (APCA muted floor).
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
    BuiltIn { id: "paper", name: "Paper", appearance: Appearance::Light, palette: paper },
    BuiltIn { id: "dusk", name: "Dusk", appearance: Appearance::Dark, palette: dusk },
    BuiltIn { id: "high-contrast-light", name: "High Contrast Light", appearance: Appearance::Light, palette: high_contrast_light },
    BuiltIn { id: "high-contrast-dark", name: "High Contrast Dark", appearance: Appearance::Dark, palette: high_contrast_dark },
];

/// The built-in themes of one appearance, in the order they're offered.
pub fn of_appearance(appearance: Appearance) -> impl Iterator<Item = &'static BuiltIn> {
    BUILT_IN.iter().filter(move |theme| theme.appearance == appearance)
}

/// The built-in theme `id`, if there is one.
pub fn built_in(id: &str) -> Option<&'static BuiltIn> {
    BUILT_IN.iter().find(|theme| theme.id == id)
}

/// The default theme of an appearance: Kuvo Light or Kuvo Dark.
pub fn default_for(appearance: Appearance) -> &'static BuiltIn {
    BUILT_IN.iter().find(|theme| theme.appearance == appearance).expect("a built-in theme for each appearance")
}

/// Kuvo Light: greys with a breath of warmth (far less than Paper's), a soft off-white page the
/// sidebar sits close to, pure white only for what lifts off it, the calm blue accent, and one amber.
pub(crate) fn kuvo_light() -> Palette {
    Palette {
        background: hex(0xF5F4F2),
        sidebar: hex(0xFAF9F8),
        surface: hex(0xFDFCFB),
        card: hex(0xFFFFFF),
        elevated: hex(0xFFFFFF),
        sunken: hex(0xF6F5F4),
        element: hexa(0x1F1A160B),
        element_raised: hex(0xFFFFFF),
        border: hex(0xEBE9E7),
        border_strong: hex(0xD8D5D2),
        text: hex(0x1F1D1B),
        text_muted: hex(0x5B5855),
        text_faint: hex(0x6F6C69),
        text_on_primary: hex(0xFFFFFF),
        text_on_accent: hex(0xFFFFFF),
        icon: hex(0x75726F),
        icon_on: hex(0x464341),
        hover: hexa(0x1F1A1606),
        selected: hexa(0x1F1A160F),
        pressed: hexa(0x1F1A1619),
        primary: hex(0x1F1D1B),
        accent: hex(0x3A64D8),
        accent_text: hex(0x2F59C9),
        focus_ring: hexa(0x3A64D859),
        selection: hexa(0x3A64D82E),
        success: hex(0x23884F),
        warning: hex(0xD98A00),
        warning_text: hex(0xA05E00),
        danger: hex(0xCC3137),
        danger_fill: hex(0xCC3137),
        diff_added: hex(0x1E7444),
        diff_removed: hex(0xB3282E),
        scrim: hexa(0x0000001F),
        syntax: Syntax {
            plain: hex(0x1F1D1B),
            comment: hex(0x7F7C79),
            keyword: hex(0xA33A72),
            string: hex(0x2C7A4E),
            number: hex(0xAC5A16),
            function: hex(0x3157B0),
            type_name: hex(0x7247AA),
            property: hex(0x3B6A88),
            punctuation: hex(0x75726F),
            line_number: hex(0xA29F9C),
        },
    }
}

/// Kuvo Dark: even steps between the surfaces, quieter rings, and links in a softer blue.
pub(crate) fn kuvo_dark() -> Palette {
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

/// Paper: a warm off-white with ink-blue links, for long reading. Kuvo Light's structure in warm
/// greys.
pub fn paper() -> Palette {
    Palette {
        background: hex(0xEEEBE5),
        sidebar: hex(0xF5F3EE),
        surface: hex(0xFCFBF8),
        card: hex(0xFFFEFB),
        elevated: hex(0xFFFEFB),
        sunken: hex(0xF3F0EA),
        element: hexa(0x3A30200C),
        element_raised: hex(0xFFFEFB),
        border: hex(0xE4DFD5),
        border_strong: hex(0xD4CDC0),
        text: hex(0x2A2722),
        text_muted: hex(0x5F594F),
        text_faint: hex(0x857E72),
        text_on_primary: hex(0xFCFBF8),
        text_on_accent: hex(0xFFFFFF),
        icon: hex(0x7A7367),
        icon_on: hex(0x4E483F),
        hover: hexa(0x3A302008),
        selected: hexa(0x3A302012),
        pressed: hexa(0x3A30201D),
        primary: hex(0x2A2722),
        accent: hex(0x33609F),
        accent_text: hex(0x2E5791),
        focus_ring: hexa(0x33609F59),
        selection: hexa(0x33609F2B),
        success: hex(0x3A7D4C),
        warning: hex(0xA8730F),
        warning_text: hex(0x85570A),
        danger: hex(0xB93A2E),
        danger_fill: hex(0xB93A2E),
        diff_added: hex(0x33703F),
        diff_removed: hex(0xA8352A),
        scrim: hexa(0x0000001F),
        syntax: Syntax {
            plain: hex(0x2A2722),
            comment: hex(0x857E72),
            keyword: hex(0x9B3A5E),
            string: hex(0x3F7448),
            number: hex(0xA35A1F),
            function: hex(0x33609F),
            type_name: hex(0x6E4D98),
            property: hex(0x3E6B78),
            punctuation: hex(0x7A7367),
            line_number: hex(0xA69F92),
        },
    }
}

/// Dusk: a softer slate dark, for a lit room or eyes that find near-black harsh. Its surfaces sit
/// higher than Kuvo Dark's, its text a touch dimmer.
pub fn dusk() -> Palette {
    Palette {
        background: hex(0x16191F),
        sidebar: hex(0x1B1F26),
        surface: hex(0x21252D),
        card: hex(0x272B34),
        elevated: hex(0x2D323B),
        sunken: hex(0x1B1E25),
        element: hexa(0xFFFFFF0F),
        element_raised: hexa(0xFFFFFF1C),
        border: hex(0x313640),
        border_strong: hex(0x414754),
        text: hex(0xE3E6EC),
        text_muted: hex(0xA4ABB7),
        text_faint: hex(0x7D8491),
        text_on_primary: hex(0x21252D),
        text_on_accent: hex(0xFFFFFF),
        icon: hex(0x8E96A3),
        icon_on: hex(0xCDD2DB),
        hover: hexa(0xFFFFFF0A),
        selected: hexa(0xFFFFFF14),
        pressed: hexa(0xFFFFFF1F),
        primary: hex(0xE3E6EC),
        accent: hex(0x4670D9),
        accent_text: hex(0x94B1F4),
        focus_ring: hexa(0x7598F080),
        selection: hexa(0x5B83E852),
        success: hex(0x5CB98A),
        warning: hex(0xE2AA4E),
        warning_text: hex(0xEBBC6B),
        danger: hex(0xEF7B7D),
        danger_fill: hex(0xC4434A),
        diff_added: hex(0x76C99D),
        diff_removed: hex(0xF2939A),
        scrim: hexa(0x00000073),
        syntax: Syntax {
            plain: hex(0xDCE0E7),
            comment: hex(0x7F8794),
            keyword: hex(0xE293BC),
            string: hex(0x94CDA8),
            number: hex(0xEBB07C),
            function: hex(0x90B4F0),
            type_name: hex(0xC4A9EC),
            property: hex(0x95C5DC),
            punctuation: hex(0x8E96A3),
            line_number: hex(0x646B78),
        },
    }
}

/// High Contrast Light: black text, borders you can see, stronger washes, crisp faint text.
pub(crate) fn high_contrast_light() -> Palette {
    Palette {
        background: hex(0xEBEBEB),
        sidebar: hex(0xF5F5F5),
        surface: hex(0xFFFFFF),
        card: hex(0xFFFFFF),
        elevated: hex(0xFFFFFF),
        sunken: hex(0xF2F2F2),
        element: hexa(0x00000012),
        element_raised: hex(0xFFFFFF),
        border: hex(0x9E9E9E),
        border_strong: hex(0x6B6B6B),
        text: hex(0x000000),
        text_muted: hex(0x2E2E2E),
        text_faint: hex(0x575757),
        text_on_primary: hex(0xFFFFFF),
        text_on_accent: hex(0xFFFFFF),
        icon: hex(0x454545),
        icon_on: hex(0x000000),
        hover: hexa(0x00000010),
        selected: hexa(0x0000001F),
        pressed: hexa(0x0000002B),
        primary: hex(0x000000),
        accent: hex(0x1F4FC9),
        accent_text: hex(0x1A45B3),
        focus_ring: hex(0x1F4FC9),
        selection: hexa(0x1F4FC940),
        success: hex(0x146B3A),
        warning: hex(0x9E6400),
        warning_text: hex(0x7A4C00),
        danger: hex(0xB0141B),
        danger_fill: hex(0xB0141B),
        diff_added: hex(0x105C31),
        diff_removed: hex(0xA01218),
        scrim: hexa(0x0000001F),
        syntax: Syntax {
            plain: hex(0x000000),
            comment: hex(0x575757),
            keyword: hex(0x8A1F57),
            string: hex(0x185E36),
            number: hex(0x8A4100),
            function: hex(0x1D47A8),
            type_name: hex(0x5A2D99),
            property: hex(0x1F5470),
            punctuation: hex(0x454545),
            line_number: hex(0x6B6B6B),
        },
    }
}

/// High Contrast Dark: black, white text, visible borders, stronger washes, crisp faint text.
pub(crate) fn high_contrast_dark() -> Palette {
    Palette {
        background: hex(0x000000),
        sidebar: hex(0x080808),
        surface: hex(0x0D0D0D),
        card: hex(0x141414),
        elevated: hex(0x1A1A1A),
        sunken: hex(0x000000),
        element: hexa(0xFFFFFF17),
        element_raised: hexa(0xFFFFFF2B),
        border: hex(0x4D4D4D),
        border_strong: hex(0x7A7A7A),
        text: hex(0xFFFFFF),
        text_muted: hex(0xD4D4D4),
        text_faint: hex(0xADADAD),
        text_on_primary: hex(0x000000),
        text_on_accent: hex(0xFFFFFF),
        icon: hex(0xC2C2C2),
        icon_on: hex(0xFFFFFF),
        hover: hexa(0xFFFFFF14),
        selected: hexa(0xFFFFFF26),
        pressed: hexa(0xFFFFFF33),
        primary: hex(0xFFFFFF),
        accent: hex(0x3E6EE7),
        accent_text: hex(0x9DB9FF),
        focus_ring: hex(0x9DB9FF),
        selection: hexa(0x5C8AFF66),
        success: hex(0x5FD394),
        warning: hex(0xF2BD55),
        warning_text: hex(0xF5C770),
        danger: hex(0xFF8A8C),
        danger_fill: hex(0xC62F35),
        diff_added: hex(0x7FE0A9),
        diff_removed: hex(0xFF9EA0),
        scrim: hexa(0x00000073),
        syntax: Syntax {
            plain: hex(0xFFFFFF),
            comment: hex(0xADADAD),
            keyword: hex(0xFF9FCF),
            string: hex(0x9FE3B4),
            number: hex(0xFFBE86),
            function: hex(0xA2C2FF),
            type_name: hex(0xD8B9FF),
            property: hex(0xA6DCF2),
            punctuation: hex(0xC2C2C2),
            line_number: hex(0x8F8F8F),
        },
    }
}
