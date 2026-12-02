//! Every built-in theme passes the contrast floors: text people read on every surface it sits on,
//! marks that must show, and the pairs that once failed (faint text on a selected row, the search
//! field on the sidebar, links, white on the accent).

use gpui::Hsla;

use super::*;

/// The brief's three text levels in Kuvo Light, as corrected (11-30) to pass contrast.
#[test]
fn light_text_levels_are_the_briefs() {
    let colors = Colors::light();
    assert_eq!(colors.text, palette::hex(0x1D1D21));
    assert_eq!(colors.text_muted, palette::hex(0x5A5A62));
    assert_eq!(colors.text_faint, palette::hex(0x7E7E87));
}

fn luminance(color: Hsla) -> f32 {
    let rgba = color.to_rgb();
    let channel = |c: f32| if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    0.2126 * channel(rgba.r) + 0.7152 * channel(rgba.g) + 0.0722 * channel(rgba.b)
}

/// WCAG's contrast of `a` laid over `b` (a translucent colour is blended first).
fn contrast(a: Hsla, b: Hsla) -> f32 {
    let a = b.blend(a);
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

fn themes() -> Vec<Theme> {
    BUILT_IN.iter().map(|theme| Theme::named(theme.id, theme.appearance)).collect()
}

/// Each built-in theme states its appearance, and an unknown id falls back to the default of the
/// appearance asked for.
#[test]
fn built_in_themes_are_found_by_id_and_unknown_ones_fall_back() {
    assert_eq!(Theme::new(Appearance::Light).id, "kuvo-light");
    assert_eq!(Theme::new(Appearance::Dark).id, "kuvo-dark");
    assert_eq!(Theme::named("kuvo-dark", Appearance::Light).appearance, Appearance::Dark);
    assert_eq!(Theme::named("a-newer-computers-theme", Appearance::Dark).id, "kuvo-dark");
    assert_eq!(Theme::named("a-newer-computers-theme", Appearance::Light).id, "kuvo-light");
}

#[test]
fn text_levels_pass_on_every_surface_and_selected_row() {
    for theme in themes() {
        let c = &theme.colors;
        let name = theme.name;
        let surfaces = [c.background, c.sidebar, c.surface, c.card, c.elevated, c.sunken];
        // A sidebar's rows, hovered and selected: where faint words (times, counts) sit.
        let rows = [c.sidebar.blend(c.hover), c.sidebar.blend(c.selected)];
        for surface in surfaces {
            assert!(contrast(c.text, surface) >= 7.0, "{name}: text on {surface:?}: {:.2}", contrast(c.text, surface));
        }
        for surface in surfaces.into_iter().chain(rows) {
            assert!(contrast(c.text_muted, surface) >= 4.5, "{name}: muted on {surface:?}: {:.2}", contrast(c.text_muted, surface));
            assert!(contrast(c.text_faint, surface) >= 3.3, "{name}: faint on {surface:?}: {:.2}", contrast(c.text_faint, surface));
            // An icon is a graphic: 3:1 (WCAG 1.4.11), and lighter than muted text.
            assert!(contrast(c.icon, surface) >= 3.0, "{name}: icon on {surface:?}: {:.2}", contrast(c.icon, surface));
            assert!(contrast(c.icon, surface) < contrast(c.text_muted, surface), "{name}: icon louder than muted text");
        }
        // Rows elsewhere, hovered or picked: a menu's or a picker's highlighted row, a list's on
        // content or a card. Their words keep 4.5:1, and a hint on them (a shortcut, a detail
        // line) 3:1. (Kuvo Dark's faint level on a menu's highlighted row is 3.15:1, under the
        // 3.3 the sidebar's rows get; and on a selected row of a menu, 2.78:1, which no row
        // uses today: both are the approved palette's, left for the user.)
        let highlighted = [c.background.blend(c.selected), c.surface.blend(c.hover), c.surface.blend(c.selected), c.card.blend(c.hover), c.card.blend(c.selected), c.elevated.blend(c.hover)];
        for row in highlighted {
            assert!(contrast(c.text_muted, row) >= 4.5, "{name}: muted on a highlighted row {row:?}: {:.2}", contrast(c.text_muted, row));
            assert!(contrast(c.text_faint, row) >= 3.0, "{name}: faint on a highlighted row {row:?}: {:.2}", contrast(c.text_faint, row));
            assert!(contrast(c.icon, row) >= 3.0, "{name}: icon on a highlighted row {row:?}: {:.2}", contrast(c.icon, row));
        }
        // Links and the accent's words, on what they're written on.
        for surface in [c.surface, c.sidebar, c.card, c.elevated, c.background] {
            assert!(contrast(c.accent_text, surface) >= 4.5, "{name}: link on {surface:?}: {:.2}", contrast(c.accent_text, surface));
            assert!(contrast(c.warning_text, surface) >= 4.5, "{name}: amber words on {surface:?}: {:.2}", contrast(c.warning_text, surface));
        }
        // Code's own colours on its well.
        let s = &c.syntax;
        for (what, color) in [("plain", s.plain), ("keyword", s.keyword), ("string", s.string), ("number", s.number), ("function", s.function), ("type", s.type_name), ("property", s.property)] {
            assert!(contrast(color, c.sunken) >= 4.5, "{name}: {what} on code: {:.2}", contrast(color, c.sunken));
        }
        assert!(contrast(s.comment, c.sunken) >= 3.0, "{name}: comments");
        assert!(contrast(s.line_number, c.sunken) >= 2.0, "{name}: line numbers");
    }
}

#[test]
fn words_on_fills_stay_readable() {
    for theme in themes() {
        let c = &theme.colors;
        let name = theme.name;
        assert!(contrast(c.text_on_primary, c.primary) >= 7.0, "{name}: on primary");
        for fill in [c.primary_hover, c.primary_pressed] {
            assert!(contrast(c.text_on_primary, fill) >= 7.0, "{name}: on primary {fill:?}");
        }
        // White on the accent (a badge, an accent button) and on a destructive button, at rest,
        // under the pointer and pressed.
        for fill in [c.accent, c.accent_hover, c.accent_pressed, c.danger_fill, c.danger_hover, c.danger_pressed] {
            assert!(contrast(c.text_on_accent, fill) >= 4.5, "{name}: on {fill:?}: {:.2}", contrast(c.text_on_accent, fill));
        }
    }
}

#[test]
fn marks_show_on_what_they_sit_on() {
    for theme in themes() {
        let c = &theme.colors;
        let name = theme.name;
        for surface in [c.background, c.sidebar, c.surface, c.card] {
            // The rings, dots and status icons: 3:1, a graphic's floor.
            for (what, mark) in [("accent", c.accent), ("success", c.success), ("warning", c.warning), ("danger", c.danger)] {
                assert!(contrast(mark, surface) >= 3.0, "{name}: {what} on {surface:?}: {:.2}", contrast(mark, surface));
            }
        }
        // The wake-up and unread dots on a sidebar row, hovered and selected too.
        for row in [c.sidebar, c.sidebar.blend(c.hover), c.sidebar.blend(c.selected)] {
            assert!(contrast(c.accent, row) >= 3.0, "{name}: dot on a row");
        }
        // The rings are calmer than the words: never louder than the first level of text.
        for ring in [c.success, c.warning] {
            assert!(contrast(ring, c.background) < contrast(c.text, c.background), "{name}: a ring louder than text");
        }
        // A field shows on every surface it sits on (the sidebar's search was 1.02:1).
        for surface in [c.background, c.sidebar, c.surface, c.card, c.elevated] {
            let field = surface.blend(c.element);
            assert!(contrast(field, surface) >= 1.06, "{name}: a field on {surface:?}: {:.3}", contrast(field, surface));
        }
    }
}

/// One amber: what waits on you is the warning's amber as a mark, and its words the same hue,
/// darker or lighter to read. Both told from the accent's blue.
#[test]
fn one_amber_told_from_the_accent() {
    for theme in themes() {
        let c = &theme.colors;
        for warm in [c.warning, c.warning_text] {
            assert!(warm.h > 0.08 && warm.h < 0.14 && (warm.h - c.accent.h).abs() > 0.3, "{}: {warm:?}", theme.name);
        }
        assert!((c.warning.h - c.warning_text.h).abs() < 0.03, "{}: two ambers", theme.name);
    }
}

/// Kuvo's own two themes' style, beyond the floors every theme meets: the surfaces step evenly
/// and in order, the washes step in order, and an open place's icon is told from those at rest
/// without the text's own colour. (A high-contrast theme may set these otherwise.)
#[test]
fn kuvo_themes_step_in_order() {
    for theme in themes().into_iter().filter(|theme| theme.id.starts_with("kuvo-")) {
        let c = &theme.colors;
        let name = theme.name;
        if theme.appearance == Appearance::Dark {
            // Darkest to lightest: the window, a well, the sidebar, content, a card, what's lifted.
            let steps = [c.background, c.sunken, c.sidebar, c.surface, c.card, c.elevated];
            for pair in steps.windows(2) {
                assert!(luminance(pair[1]) > luminance(pair[0]), "{name}: {:?} not above {:?}", pair[1], pair[0]);
            }
            // Even steps of about 2.5 L*: the sidebar told from the content beside it.
            assert!(contrast(c.surface, c.sidebar) >= 1.04, "{name}: sidebar against content: {:.3}", contrast(c.surface, c.sidebar));
        } else {
            assert!(luminance(c.sidebar) > luminance(c.background), "{name}: sidebar on the window");
            assert!(luminance(c.surface) > luminance(c.sidebar), "{name}: content on the sidebar");
        }
        assert!(contrast(c.icon_on, c.icon) >= 1.4, "{name}: icon_on {:.2}", contrast(c.icon_on, c.icon));
        assert!(c.icon_on != c.text, "{name}");
    }
}

/// Every theme's washes step in order, a selected row is told from the surface and from a hovered
/// row beside it, and every hover and pressed step of a fill shows.
#[test]
fn washes_and_steps_show() {
    for theme in themes() {
        let c = &theme.colors;
        let name = theme.name;
        assert!(c.hover.a < c.selected.a && c.selected.a < c.pressed.a, "{name}: washes");
        for surface in [c.background, c.sidebar] {
            let (selected, hover) = (surface.blend(c.selected), surface.blend(c.hover));
            assert!(contrast(selected, surface) >= 1.1, "{name}: selected on {surface:?}: {:.3}", contrast(selected, surface));
            assert!(contrast(selected, hover) >= 1.04, "{name}: selected beside hover on {surface:?}: {:.3}", contrast(selected, hover));
        }
        for (fill, hover, pressed) in [(c.primary, c.primary_hover, c.primary_pressed), (c.accent, c.accent_hover, c.accent_pressed), (c.danger_fill, c.danger_hover, c.danger_pressed)] {
            for step in [hover, pressed] {
                assert!(contrast(step, fill) >= 1.05, "{name}: a step of {fill:?} doesn't show: {:.3}", contrast(step, fill));
            }
        }
    }
}

/// A fill that's already white or black still steps (High Contrast's primary, in step 2).
#[test]
fn a_white_or_black_fill_still_steps() {
    for fill in [palette::hex(0xFFFFFF), palette::hex(0x000000)] {
        for appearance in [Appearance::Light, Appearance::Dark] {
            let colors = Colors::of(appearance, &Palette { primary: fill, accent: fill, danger_fill: fill, ..palette::kuvo_light() });
            for step in [colors.primary_hover, colors.primary_pressed, colors.accent_hover, colors.accent_pressed] {
                assert!(contrast(step, fill) >= 1.05, "{fill:?} in {appearance:?}: {:.3}", contrast(step, fill));
            }
        }
    }
}

/// Light and dark each have Kuvo's own first, then the others, every id told apart.
#[test]
fn each_appearance_offers_its_themes_with_kuvos_first() {
    let ids = |appearance| of_appearance(appearance).map(|theme| theme.id).collect::<Vec<_>>();
    assert_eq!(ids(Appearance::Light), ["kuvo-light", "paper", "high-contrast-light"]);
    assert_eq!(ids(Appearance::Dark), ["kuvo-dark", "dusk", "high-contrast-dark"]);
}

/// The system (or ⌘⇧L) turning light or dark shows the theme picked for it, not the default; a
/// theme tried is put back; a theme this app doesn't know is the default.
#[gpui::test]
fn turning_light_or_dark_shows_the_theme_picked_for_it(cx: &mut gpui::TestAppContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        Theme::set_picks(ThemePicks { light: Some("paper".into()), dark: Some("dusk".into()) }, cx);
        assert_eq!(cx.theme().id, "paper");
        Theme::set_appearance(Appearance::Dark, cx);
        assert_eq!(cx.theme().id, "dusk");
        Theme::set_appearance(Appearance::Light, cx);
        assert_eq!(cx.theme().id, "paper");
        Theme::preview(Some("high-contrast-light"), cx);
        assert_eq!(cx.theme().id, "high-contrast-light");
        Theme::preview(None, cx);
        assert_eq!(cx.theme().id, "paper");
        Theme::set_picks(ThemePicks { light: Some("a-newer-apps-theme".into()), dark: None }, cx);
        assert_eq!(cx.theme().id, "kuvo-light");
        // A dark theme kept as the light one (a hand edit) is no pick: light stays light.
        Theme::set_picks(ThemePicks { light: Some("dusk".into()), dark: None }, cx);
        assert_eq!((cx.theme().id, cx.theme().appearance), ("kuvo-light", Appearance::Light));
        Theme::set_appearance(Appearance::Dark, cx);
        assert_eq!(cx.theme().id, "kuvo-dark");
    });
}

/// High Contrast Dark's white primary can't lighten under the pointer: it darkens a step, and
/// pressed, a step more (never back towards rest).
#[test]
fn a_white_primary_darkens_under_the_pointer_and_more_pressed() {
    let c = Theme::named("high-contrast-dark", Appearance::Dark).colors;
    assert!(c.primary_hover.l < c.primary.l && c.primary_pressed.l < c.primary_hover.l, "{:?} {:?}", c.primary_hover, c.primary_pressed);
}
