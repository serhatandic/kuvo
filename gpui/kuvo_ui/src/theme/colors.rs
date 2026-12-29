//! Every colour the app draws with: a theme's palette ([`Palette`]) and what's derived from it.
//!
//! Derived, never stated by a theme: every hover and pressed step, a diff's washes, shadows, the
//! backdrop's dots, a terminal's 16 colours, and the tints of what's drawn in code (bots, charts,
//! the library's pictures). They're mixed here, by the theme's appearance, so no block
//! outside the theme ever picks a colour for light or dark itself.

use gpui::{Hsla, Rgba, hsla};

use super::Appearance;
use super::palette::{Palette, Syntax, hex, hexa};

/// Every colour a block may use. Blocks never write a colour literal of their own.
#[derive(Clone, Debug)]
pub struct Colors {
    // The theme's own (see [`Palette`] for what each is for).
    pub background: Hsla,
    pub sidebar: Hsla,
    pub surface: Hsla,
    pub card: Hsla,
    pub elevated: Hsla,
    pub sunken: Hsla,
    /// Behind your own message in a conversation: a selected row's fill on the page, solid.
    pub bubble: Hsla,
    pub element: Hsla,
    pub element_raised: Hsla,
    pub border: Hsla,
    pub border_strong: Hsla,
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_faint: Hsla,
    pub text_on_primary: Hsla,
    pub text_on_accent: Hsla,
    pub icon: Hsla,
    pub icon_on: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub pressed: Hsla,
    pub primary: Hsla,
    pub accent: Hsla,
    pub accent_text: Hsla,
    pub focus_ring: Hsla,
    pub selection: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub warning_text: Hsla,
    pub danger: Hsla,
    pub danger_fill: Hsla,
    pub diff_added: Hsla,
    pub diff_removed: Hsla,
    pub scrim: Hsla,
    pub syntax: Syntax,

    // Derived.
    /// The primary call to action under the pointer and pressed.
    pub primary_hover: Hsla,
    pub primary_pressed: Hsla,
    /// The accent's fill under the pointer and pressed, each keeping its words readable.
    pub accent_hover: Hsla,
    pub accent_pressed: Hsla,
    /// A destructive button under the pointer and pressed, each dark enough for white words.
    pub danger_hover: Hsla,
    pub danger_pressed: Hsla,
    /// A button that takes something away, outlined: its red wash under the pointer and pressed,
    /// and its red-tinted edge.
    pub removal: Removal,
    /// Behind a diff's added and removed lines.
    pub diff_added_wash: Hsla,
    pub diff_removed_wash: Hsla,
    /// The dots of the dotted backdrop.
    pub backdrop_dot: Hsla,
    /// Fills for avatars without a picture, picked by name so a person keeps theirs.
    pub avatars: [Hsla; 6],
    /// A terminal's 16 colours: black, red, green, yellow, blue, magenta, cyan, white, then bright.
    pub ansi: [Hsla; 16],
    /// What's drawn in code rather than laid out: charts, bots, the library's pictures.
    pub art: Art,
    /// A picture opened over the window: dark chrome, whatever the theme.
    pub viewer: Viewer,
    /// The shadows' colours (see [`super::Theme::elevated_shadow`] and the others).
    pub shadows: Shadows,
}

/// An outlined button that takes something away: clear at rest, a red wash under the pointer and a
/// deeper one pressed, a red-tinted edge. A little stronger on dark, where red reads softer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Removal {
    pub hover: Hsla,
    pub pressed: Hsla,
    pub edge: Hsla,
}

/// The colours of shadows: under what's lifted, under a selected row's card, under a card.
#[derive(Clone, Debug)]
pub struct Shadows {
    pub elevated_near: Hsla,
    pub elevated_far: Hsla,
    pub selected: Hsla,
    pub card: Hsla,
}

/// The tints of what's drawn in code.
#[derive(Clone, Debug)]
pub struct Art {
    /// The parts of a whole (a storage bar), in order: blue, green, amber, violet, rose, teal,
    /// olive, each its own. (The last part of several, what's left, is `text_faint`.)
    pub parts: [Hsla; 7],
    /// A chart's line and its points: the accent's hue, softened to sit among words.
    pub chart: Hsla,
    /// The wash under a chart's line.
    pub chart_area: Hsla,
    /// A bar's share filled in.
    pub chart_bar: Hsla,
    /// A chart's grid lines.
    pub chart_grid: Hsla,
    /// How bots are painted: their colours' lightness and chroma.
    pub bot: BotTone,
    /// The library's pictures of an item with no thumbnail.
    pub thumb: Thumb,
    /// A small picture of a web page.
    pub page: PagePicture,
    /// The plate a service's logo sits on: white, as its maker drew it for, in every theme.
    pub logo_plate: Hsla,
}

/// The saved colours in picker order, with Sky on Loaf before white and black.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BotTone {
    pub palette: [Hsla; 13],
    /// The shade along a flat white body: what it stands out by where the page is as light as it is.
    pub white_edge: Hsla,
    /// The light along a flat black body, and the eyes on it.
    pub black_edge: Hsla,
    pub light_eye: Hsla,
    pub eye: Hsla,
    pub offline_lightness: f32,
    pub selected_row: Hsla,
}

/// The library's picture of an item with no thumbnail: a page of a document, a page's window, a
/// file, on a stage tinted by the item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Thumb {
    /// The stage's lightness and chroma (OKLCH), its hue the item's.
    pub stage_lightness: f32,
    pub stage_chroma: f32,
    /// A picture's stage, behind the picture.
    pub picture_stage: Hsla,
    /// The item's mark (a page's button, a file): its hue, at this lightness.
    pub mark_lightness: f32,
    /// A file's body, the mark at this strength.
    pub file_alpha: f32,
    /// A document's paper and the ink on it.
    pub paper: Hsla,
    pub ink: Hsla,
    pub ink_soft: Hsla,
    /// A page's window and its bar.
    pub frame: Hsla,
    pub bar: Hsla,
    /// The lines and blocks drawn on a page.
    pub line: Hsla,
    /// The lines on a file's body.
    pub file_lines: [Hsla; 2],
}

/// A picture of a page that has a light and a dark look of its own: both the same in every theme.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PagePicture {
    pub light: Hsla,
    pub on_light: Hsla,
    pub dark: Hsla,
    pub on_dark: Hsla,
    /// What stands out on it (a calendar's day).
    pub mark: Hsla,
    pub on_mark: Hsla,
}

/// A picture opened over the window: its chrome stays dark in every theme, so the picture is
/// what you see.
#[derive(Clone, Debug)]
pub struct Viewer {
    pub scrim: Hsla,
    /// The floating pills (the picture's name, its actions) and a pill's lighter steps.
    pub pill: Hsla,
    pub pill_hover: Hsla,
    pub pill_pressed: Hsla,
    /// A caption laid on a picture.
    pub caption: Hsla,
    /// The chrome's words and icons, in three levels.
    pub text: Hsla,
    pub text_muted: Hsla,
    pub text_faint: Hsla,
    /// What the chrome's washes and edges are made of, at a strength the caller picks.
    pub ink: Hsla,
}

/// Mixes `color` towards `toward` by `amount` (0 to 1), in RGB.
pub fn mix(color: Hsla, toward: Hsla, amount: f32) -> Hsla {
    let (a, b): (Rgba, Rgba) = (color.into(), toward.into());
    let t = amount.clamp(0., 1.);
    Rgba { r: a.r + (b.r - a.r) * t, g: a.g + (b.g - a.g) * t, b: a.b + (b.b - a.b) * t, a: a.a }.into()
}

/// A look's colour, by the box's name for it (graphite for one this doesn't know): a label's or a
/// bot's own colour, picked by a person, the same in every theme.
pub fn look_tint(color: &str) -> Hsla {
    hex(match color {
        "mint" => 0x5EC7B8,
        "sky" => 0x4F9CF5,
        "indigo" => 0x5C5CF0,
        "violet" => 0x8A5CF5,
        "pink" => 0xED70B5,
        "coral" => 0xF2735C,
        "orange" => 0xF5993D,
        "amber" => 0xF2C24F,
        "lime" => 0x8CCC4F,
        _ => 0x6E7380,
    })
}

/// A fill's step under the pointer or pressed: `fill` mixed towards `toward`, or, where that
/// changes nothing (a white fill lightened, a black one darkened), a small step the other way, so
/// every step shows and its words still read (High Contrast's white primary).
fn step(fill: Hsla, toward: Hsla, amount: f32) -> Hsla {
    let stepped = mix(fill, toward, amount);
    let (a, b): (Rgba, Rgba) = (fill.into(), stepped.into());
    let moved = (a.r - b.r).abs() + (a.g - b.g).abs() + (a.b - b.b).abs();
    if moved > 0.02 {
        return stepped;
    }
    let other = if toward.l > 0.5 { black() } else { white() };
    mix(fill, other, amount.clamp(0.08, 0.16))
}

fn white() -> Hsla {
    hex(0xFFFFFF)
}

fn black() -> Hsla {
    hex(0x000000)
}

impl Colors {
    /// Kuvo Light's colours (for tests: the app reads the theme's).
    #[cfg(test)]
    pub fn light() -> Self {
        Self::of(Appearance::Light, &super::palette::kuvo_light())
    }

    /// Kuvo Dark's colours (for tests: the app reads the theme's).
    #[cfg(test)]
    pub fn dark() -> Self {
        Self::of(Appearance::Dark, &super::palette::kuvo_dark())
    }

    /// A palette's colours, with everything derived from it for its appearance.
    pub fn of(appearance: Appearance, p: &Palette) -> Self {
        let dark = appearance == Appearance::Dark;
        // A fill with words on it darkens under the pointer and more when pressed, so its words
        // stay readable; the primary lightens (it's dark in light themes, light in dark ones,
        // and lighter reads as "on" either way).
        let (primary_hover, primary_pressed) = if dark {
            let hover = step(p.primary, white(), 0.6);
            // A white primary can't lighten: it darkens a step under the pointer, and pressed, a
            // step more.
            let pressed = if hover.l < p.primary.l { mix(p.primary, black(), 0.24) } else { step(p.primary, black(), 0.1) };
            (hover, pressed)
        } else {
            (step(p.primary, white(), 0.08), step(p.primary, black(), 0.3))
        };
        let steps = |fill: Hsla| (step(fill, black(), 0.08), step(fill, black(), 0.16));
        let (accent_hover, accent_pressed) = steps(p.accent);
        let (danger_hover, danger_pressed) = steps(p.danger_fill);
        Self {
            background: p.background,
            sidebar: p.sidebar,
            surface: p.surface,
            card: p.card,
            elevated: p.elevated,
            sunken: p.sunken,
            bubble: p.surface.blend(p.selected),
            element: p.element,
            element_raised: p.element_raised,
            border: p.border,
            border_strong: p.border_strong,
            text: p.text,
            text_muted: p.text_muted,
            text_faint: p.text_faint,
            text_on_primary: p.text_on_primary,
            text_on_accent: p.text_on_accent,
            icon: p.icon,
            icon_on: p.icon_on,
            hover: p.hover,
            selected: p.selected,
            pressed: p.pressed,
            primary: p.primary,
            accent: p.accent,
            accent_text: p.accent_text,
            focus_ring: p.focus_ring,
            selection: p.selection,
            success: p.success,
            warning: p.warning,
            warning_text: p.warning_text,
            danger: p.danger,
            danger_fill: p.danger_fill,
            diff_added: p.diff_added,
            diff_removed: p.diff_removed,
            scrim: p.scrim,
            syntax: p.syntax.clone(),

            primary_hover,
            primary_pressed,
            accent_hover,
            accent_pressed,
            danger_hover,
            danger_pressed,
            removal: Removal {
                hover: p.danger.opacity(if dark { 0.16 } else { 0.08 }),
                pressed: p.danger.opacity(if dark { 0.24 } else { 0.13 }),
                edge: p.danger.opacity(if dark { 0.5 } else { 0.38 }),
            },
            diff_added_wash: p.success.opacity(if dark { 0.12 } else { 0.10 }),
            diff_removed_wash: p.danger.opacity(if dark { 0.14 } else { 0.09 }),
            backdrop_dot: if dark { white().opacity(0.10) } else { p.text.opacity(0.12) },
            avatars: if dark {
                [hex(0x2B3A52), hex(0x4A3528), hex(0x2A4232), hex(0x3E2F4A), hex(0x463D24), hex(0x24404A)]
            } else {
                [hex(0xD9E4F5), hex(0xF5E1D3), hex(0xDCEFDF), hex(0xEDDDF3), hex(0xF3E9C9), hex(0xD7ECEE)]
            },
            ansi: ansi(dark, p),
            art: art(dark, p),
            viewer: viewer(dark),
            shadows: if dark {
                Shadows { elevated_near: black().opacity(0.40), elevated_far: black().opacity(0.35), selected: black().opacity(0.35), card: black().opacity(0.30) }
            } else {
                Shadows { elevated_near: black().opacity(0.06), elevated_far: black().opacity(0.08), selected: black().opacity(0.05), card: black().opacity(0.04) }
            },
        }
    }
}

/// A terminal's 16 colours, from the theme's own calm ones (no palette of the terminal's own).
fn ansi(dark: bool, p: &Palette) -> [Hsla; 16] {
    let s = &p.syntax;
    // Black is the theme's text on light; on dark, a step above the surface, so a block drawn in
    // it still shows. White is the muted text on light (white on white wouldn't read).
    let (black, white, bright_white) = if dark { (p.border_strong, p.text, p.text) } else { (p.text, p.text_muted, p.text_faint) };
    [
        black,
        p.diff_removed,
        p.diff_added,
        p.warning,
        s.function,
        s.keyword,
        s.property,
        white,
        p.text_faint,
        p.danger,
        p.success,
        s.number,
        p.accent,
        s.type_name,
        s.property,
        bright_white,
    ]
}

fn art(dark: bool, p: &Palette) -> Art {
    // The parts of a whole: even hues at one lightness for the appearance.
    let (lightness, saturation) = if dark { (0.62, 0.70) } else { (0.52, 0.72) };
    let chart = Hsla { h: p.accent.h, s: if dark { 0.56 } else { 0.62 }, l: if dark { 0.66 } else { 0.50 }, a: 1. };
    Art {
        parts: [
            hsla(214. / 360., saturation, lightness, 1.),
            hsla(146. / 360., saturation - 0.15, lightness - 0.06, 1.),
            hsla(38. / 360., 0.88, lightness + 0.04, 1.),
            hsla(268. / 360., saturation - 0.12, lightness + 0.04, 1.),
            hsla(340. / 360., saturation - 0.10, lightness + 0.02, 1.),
            hsla(180. / 360., saturation - 0.12, lightness - if dark { 0.08 } else { 0.12 }, 1.),
            hsla(84. / 360., saturation - 0.22, lightness - if dark { 0.06 } else { 0.14 }, 1.),
        ],
        chart,
        chart_area: chart.opacity(if dark { 0.13 } else { 0.095 }),
        chart_bar: chart.opacity(if dark { 0.72 } else { 0.62 }),
        chart_grid: if dark { white().opacity(0.06) } else { black().opacity(0.055) },
        bot: BotTone {
            palette: if dark {
                [0x25dba1, 0x32bfff, 0x8292ff, 0xbb88ff, 0xff77b9, 0xff7661, 0xff963a, 0xf7c12e, 0xa2d640, 0x9ca9be, 0x5c9fff, 0xe7eaf1, 0x23252b]
            } else {
                [0x10b181, 0x00a9ec, 0x6675fc, 0xac6bee, 0xef509c, 0xff614f, 0xf57b1d, 0xd89500, 0x7bb426, 0x868fa0, 0x388afa, 0xfcfcfe, 0x1c1d23]
            }.map(hex),
            black_edge: hex(if dark { 0x8b90a0 } else { 0x565a68 }),
            light_eye: hex(if dark { 0xeceef4 } else { 0xf6f7fa }),
            white_edge: hex(if dark { 0xaab2c3 } else { 0xb4bccb }),
            eye: hex(0x150f21),
            offline_lightness: if dark { 0.69 } else { 0.65 },
            selected_row: p.sidebar.blend(p.selected),
        },
        thumb: if dark {
            Thumb {
                stage_lightness: 0.21,
                stage_chroma: 0.014,
                picture_stage: white().opacity(0.04),
                mark_lightness: 0.66,
                file_alpha: 0.5,
                paper: hsla(60. / 360., 0.07, 0.95, 1.),
                ink: hsla(0., 0., 0.16, 0.7),
                ink_soft: hsla(0., 0., 0.16, 0.16),
                frame: hsla(220. / 360., 0.12, 0.11, 1.),
                bar: hsla(220. / 360., 0.12, 0.15, 1.),
                line: white().opacity(0.12),
                file_lines: [white().opacity(0.55), white().opacity(0.4)],
            }
        } else {
            Thumb {
                stage_lightness: 0.94,
                stage_chroma: 0.014,
                picture_stage: black().opacity(0.03),
                mark_lightness: 0.56,
                file_alpha: 0.4,
                paper: white(),
                ink: hsla(0., 0., 0.16, 0.7),
                ink_soft: hsla(0., 0., 0.16, 0.16),
                frame: white(),
                bar: hsla(220. / 360., 0.14, 0.96, 1.),
                line: black().opacity(0.10),
                file_lines: [white().opacity(0.55), white().opacity(0.4)],
            }
        },
        page: PagePicture { light: hex(0xF4F4F6), on_light: hex(0x24242A), dark: hex(0x23232A), on_dark: hex(0xD9D9E0), mark: hex(0x7C8CFF), on_mark: hex(0x101018) },
        logo_plate: white(),
    }
}

fn viewer(dark: bool) -> Viewer {
    Viewer {
        scrim: if dark { hexa(0x0B0C0EE8) } else { hexa(0x121318DE) },
        pill: hexa(0x1E2026EB),
        pill_hover: hexa(0x2A2D36F2),
        pill_pressed: hexa(0x2D303AF2),
        caption: hexa(0x14161ACC),
        text: white().opacity(0.94),
        text_muted: white().opacity(0.66),
        text_faint: white().opacity(0.45),
        ink: white(),
    }
}
