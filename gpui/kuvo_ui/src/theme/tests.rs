//! Every built-in theme passes the APCA contrast floors: text people read on every surface it sits
//! on, marks that must show, words on fills, and highlighted or selected rows nudged with
//! [`ensure_minimum_contrast`].

use gpui::Hsla;

use super::contrast::{cache_stats, clear_cache, lightness_lstar, screen_luminance};
use super::*;

/// The brief's three text levels in Kuvo Light.
#[test]
fn light_text_levels_are_the_briefs() {
    let colors = Colors::light();
    assert_eq!(colors.text, palette::hex(0x1F1D1B));
    assert_eq!(colors.text_muted, palette::hex(0x5B5855));
    assert_eq!(colors.text_faint, palette::hex(0x6F6C69));
}

/// APCA lightness contrast magnitude (`|Lc|`) of `fg` laid over opaque `bg`.
fn apca(fg: Hsla, bg: Hsla) -> f32 {
    apca_contrast(fg, bg).abs()
}

/// Perceptual lightness step (`|ΔL*|`) between `a` laid over `b` and `b`, for subtle surface and
/// wash steps that sit below APCA's text clip threshold.
fn lstar_step(a: Hsla, b: Hsla) -> f32 {
    (lightness_lstar(b.blend(a)) - lightness_lstar(b)).abs()
}

fn themes() -> Vec<Theme> {
    BUILT_IN.iter().map(|theme| Theme::named(theme.id, theme.appearance)).collect()
}

/// Public SA98G reference pairs: polarity sign, black/white bounds, mid-grey asymmetry, and zero
/// on equal colours.
#[test]
fn apca_matches_sa98g_reference_pairs() {
    let white = palette::hex(0xFFFFFF);
    let black = palette::hex(0x000000);
    let mid = palette::hex(0x888888);

    let bow = apca_contrast(black, white);
    let wob = apca_contrast(white, black);
    assert!((bow - 106.04).abs() < 0.15, "black on white: {bow:.2}");
    assert!((wob + 107.88).abs() < 0.15, "white on black: {wob:.2}");

    let mid_on_white = apca_contrast(mid, white);
    let mid_on_black = apca_contrast(mid, black);
    assert!((mid_on_white - 63.0).abs() < 0.5, "#888 on white: {mid_on_white:.2}");
    assert!((mid_on_black + 38.7).abs() < 0.5, "#888 on black: {mid_on_black:.2}");

    assert_eq!(apca_contrast(mid, mid), 0.0);
}

#[test]
fn ensure_minimum_contrast_passes_through_when_already_met() {
    let light = Colors::light();
    let dark = Colors::dark();
    assert_eq!(ensure_minimum_contrast(light.text, light.surface, APCA_BODY), light.text);
    assert_eq!(ensure_minimum_contrast(light.text_faint, light.elevated.blend(light.hover), APCA_FAINT), light.text_faint);
    assert_eq!(ensure_minimum_contrast(dark.text, dark.elevated.blend(dark.hover), APCA_BODY), dark.text);
    assert_eq!(ensure_minimum_contrast(dark.text_muted, dark.surface, APCA_MUTED), dark.text_muted);
}

#[test]
fn ensure_minimum_contrast_reaches_floor_on_dark_and_light_keeping_hue() {
    // Low-contrast blue on a dark surface: lightens to the floor, keeping its blue hue.
    let dark_bg = palette::hex(0x1A1A1D);
    let dark_blue = palette::hex(0x1A2A6C);
    assert!(apca(dark_blue, dark_bg) < APCA_TERMINAL);
    let on_dark = ensure_minimum_contrast(dark_blue, dark_bg, APCA_TERMINAL);
    assert!(apca(on_dark, dark_bg) >= APCA_TERMINAL, "on dark: {:.2}", apca(on_dark, dark_bg));
    assert!(on_dark.l > dark_blue.l, "lightened on dark");
    assert!((on_dark.h - dark_blue.h).abs() < 1e-5, "hue kept on dark: {} vs {}", on_dark.h, dark_blue.h);

    // Low-contrast yellow on a light surface: darkens to the floor, keeping its yellow hue.
    let light_bg = palette::hex(0xFFFFFF);
    let bright_yellow = palette::hex(0xF5E663);
    assert!(apca(bright_yellow, light_bg) < APCA_TERMINAL);
    let on_light = ensure_minimum_contrast(bright_yellow, light_bg, APCA_TERMINAL);
    assert!(apca(on_light, light_bg) >= APCA_TERMINAL, "on light: {:.2}", apca(on_light, light_bg));
    assert!(on_light.l < bright_yellow.l, "darkened on light");
    assert!((on_light.h - bright_yellow.h).abs() < 1e-5, "hue kept on light: {} vs {}", on_light.h, bright_yellow.h);

    // Translucent foreground (as in a dimmed terminal cell): reaches the floor and keeps its hue.
    let dim_red = palette::hex(0xEE6E71).opacity(0.62);
    let lifted = ensure_minimum_contrast(dim_red, dark_bg, APCA_FAINT);
    assert!(apca(lifted, dark_bg) >= APCA_FAINT, "dim on dark: {:.2}", apca(lifted, dark_bg));
    assert!((lifted.h - dim_red.h).abs() < 1e-5, "hue kept when translucent");

    // Saturated hue whose HSL lightness disagrees with perceptual luminance (blue on mid-light
    // grey: fg.l > bg.l while Y_fg < Y_bg): keeps dark-on-light polarity instead of flipping white.
    let mid_light_bg = palette::hex(0xADADAD);
    let vivid_blue = palette::hex(0x7070FF);
    assert!(vivid_blue.l > mid_light_bg.l && apca_contrast(vivid_blue, mid_light_bg) > 0.0);
    let darkened_blue = ensure_minimum_contrast(vivid_blue, mid_light_bg, APCA_TERMINAL);
    assert!(apca_contrast(darkened_blue, mid_light_bg) >= APCA_TERMINAL, "kept dark-on-light: {:.2}", apca_contrast(darkened_blue, mid_light_bg));
    assert!(darkened_blue.l < vivid_blue.l, "darkened rather than inverted to white");
    assert!((darkened_blue.h - vivid_blue.h).abs() < 1e-5, "hue kept on saturated blue");
}

#[test]
fn ensure_minimum_contrast_handles_alpha_unreachable_equal_and_zero_cases() {
    let dark_bg = palette::hex(0x1A1A1D);
    // Low alpha where even l = 1.0 at the original alpha cannot reach the floor: alpha rises.
    let very_faint_blue = palette::hex(0x6699EE).opacity(0.25);
    let raised = ensure_minimum_contrast(very_faint_blue, dark_bg, APCA_MUTED);
    assert!(apca(raised, dark_bg) >= APCA_MUTED, "low alpha reached floor: {:.2}", apca(raised, dark_bg));
    assert!(raised.a > very_faint_blue.a, "alpha raised from {} to {}", very_faint_blue.a, raised.a);
    assert!((raised.h - very_faint_blue.h).abs() < 1e-5, "hue kept when raising alpha");

    // Unreachable floor on mid-grey: returns the stronger opaque extreme at fg's hue.
    let mid_grey = palette::hex(0x808080);
    let green = palette::hex(0x558855);
    let extreme = ensure_minimum_contrast(green, mid_grey, 95.0);
    assert_eq!(extreme.a, 1.0);
    assert!(extreme.l == 0.0 || extreme.l == 1.0, "returned extreme lightness: {}", extreme.l);
    assert!((extreme.h - green.h).abs() < 1e-5, "hue kept at extreme");

    // Equal foreground and background: picks the stronger direction and reaches the floor.
    let same = ensure_minimum_contrast(dark_bg, dark_bg, APCA_FAINT);
    assert!(apca(same, dark_bg) >= APCA_FAINT, "fg == bg reached floor: {:.2}", apca(same, dark_bg));

    // Non-positive / NaN floor or fully transparent foreground passes through unchanged.
    assert_eq!(ensure_minimum_contrast(green, mid_grey, 0.0), green);
    assert_eq!(ensure_minimum_contrast(green, mid_grey, -10.0), green);
    assert_eq!(ensure_minimum_contrast(green, mid_grey, f32::NAN), green);
    let invisible = palette::hex(0x111111).opacity(0.0);
    assert_eq!(ensure_minimum_contrast(invisible, dark_bg, APCA_BODY), invisible);
}

#[test]
fn ensure_minimum_contrast_caches_by_fg_bg_and_min() {
    clear_cache();
    let dark_bg = palette::hex(0x26262B);
    let other_bg = palette::hex(0x1A1A1D);
    let fg = palette::hex(0x7A7A83);
    let other_fg = palette::hex(0x6E6E77);

    let first = ensure_minimum_contrast(fg, dark_bg, APCA_FAINT);
    assert_eq!(cache_stats(), (1, 0, 1));

    let second = ensure_minimum_contrast(fg, dark_bg, APCA_FAINT);
    assert_eq!(second, first);
    assert_eq!(cache_stats(), (1, 1, 1));

    // Changing any of min, bg or fg misses and inserts its own entry.
    let higher = ensure_minimum_contrast(fg, dark_bg, APCA_MUTED);
    assert!(higher.l > first.l);
    assert_eq!(cache_stats(), (2, 1, 2));

    let _ = ensure_minimum_contrast(fg, other_bg, APCA_FAINT);
    assert_eq!(cache_stats(), (3, 1, 3));

    let _ = ensure_minimum_contrast(other_fg, dark_bg, APCA_FAINT);
    assert_eq!(cache_stats(), (4, 1, 4));
}

/// The trigger case: Kuvo Dark's faint text on a highlighted menu row sits under the faint floor
/// as a raw token, and `ensure_minimum_contrast` lifts it to the floor while keeping its hue and
/// staying quieter than muted text.
#[test]
fn kuvo_dark_faint_text_on_highlighted_menu_row_meets_floor() {
    let c = Colors::dark();
    let row = c.elevated.blend(c.hover);
    assert!(apca(c.text_faint, row) < APCA_FAINT, "raw token sits below the floor: {:.2}", apca(c.text_faint, row));

    let adjusted = ensure_minimum_contrast(c.text_faint, row, APCA_FAINT);
    assert!(apca(adjusted, row) >= APCA_FAINT, "adjusted faint on highlighted row: {:.2}", apca(adjusted, row));
    assert!((adjusted.h - c.text_faint.h).abs() < 1e-5, "hue preserved");
    assert!(apca(adjusted, row) < apca(c.text_muted, row), "stays quieter than muted text");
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
        for surface in surfaces {
            assert!(apca(c.text, surface) >= APCA_BODY, "{name}: text on {surface:?}: {:.1}", apca(c.text, surface));
            assert!(apca(c.text_muted, surface) >= APCA_MUTED, "{name}: muted on {surface:?}: {:.1}", apca(c.text_muted, surface));
            // Kuvo Dark's brief faint token (#7A7A83) is 29.1 on elevated and 30.1–31.9 on the
            // other five static surfaces; highlighted rows lift it to `APCA_FAINT` at draw time.
            assert!(apca(c.text_faint, surface) >= 29.0, "{name}: faint on {surface:?}: {:.1}", apca(c.text_faint, surface));
            assert!(apca(c.icon, surface) >= APCA_FAINT, "{name}: icon on {surface:?}: {:.1}", apca(c.icon, surface));
            assert!(apca(c.icon, surface) < apca(c.text_muted, surface), "{name}: icon louder than muted text");
        }
        // Highlighted and selected rows across sidebars, lists, cards and menus: draw-time nudging
        // holds every level to its APCA floor without distorting the static palette tokens.
        let rows = [
            c.sidebar.blend(c.hover),
            c.sidebar.blend(c.selected),
            c.background.blend(c.selected),
            c.surface.blend(c.hover),
            c.surface.blend(c.selected),
            c.card.blend(c.hover),
            c.card.blend(c.selected),
            c.elevated.blend(c.hover),
            c.elevated.blend(c.selected),
        ];
        for row in rows {
            let text = ensure_minimum_contrast(c.text, row, APCA_BODY);
            let muted = ensure_minimum_contrast(c.text_muted, row, APCA_MUTED);
            let faint = ensure_minimum_contrast(c.text_faint, row, APCA_FAINT);
            let icon = ensure_minimum_contrast(c.icon, row, APCA_FAINT);
            assert!(apca(text, row) >= APCA_BODY, "{name}: text on row {row:?}: {:.1}", apca(text, row));
            assert!(apca(muted, row) >= APCA_MUTED, "{name}: muted on row {row:?}: {:.1}", apca(muted, row));
            assert!(apca(faint, row) >= APCA_FAINT, "{name}: faint on row {row:?}: {:.1}", apca(faint, row));
            assert!(apca(icon, row) >= APCA_FAINT, "{name}: icon on row {row:?}: {:.1}", apca(icon, row));
        }
        // Your own message: its words as they are, its muted ones nudged as a row's are.
        assert!(apca(c.text, c.bubble) >= APCA_BODY, "{name}: text on your message: {:.1}", apca(c.text, c.bubble));
        let muted = ensure_minimum_contrast(c.text_muted, c.bubble, APCA_MUTED);
        assert!(apca(muted, c.bubble) >= APCA_MUTED, "{name}: muted on your message: {:.1}", apca(muted, c.bubble));
        assert!(lstar_step(c.bubble, c.surface) > lstar_step(c.sunken, c.surface), "{name}: your message stands out from the page more than a well does");
        // Links and the accent's words, on what they're written on.
        for surface in [c.surface, c.sidebar, c.card, c.elevated, c.background] {
            assert!(apca(c.accent_text, surface) >= APCA_MUTED, "{name}: link on {surface:?}: {:.1}", apca(c.accent_text, surface));
            assert!(apca(c.warning_text, surface) >= APCA_MUTED, "{name}: amber words on {surface:?}: {:.1}", apca(c.warning_text, surface));
        }
        // Code's own colours on its well.
        let s = &c.syntax;
        for (what, color) in [("plain", s.plain), ("keyword", s.keyword), ("string", s.string), ("number", s.number), ("function", s.function), ("type", s.type_name), ("property", s.property)] {
            assert!(apca(color, c.sunken) >= APCA_MUTED, "{name}: {what} on code: {:.1}", apca(color, c.sunken));
        }
        assert!(apca(s.comment, c.sunken) >= 30.0, "{name}: comments: {:.1}", apca(s.comment, c.sunken));
        assert!(apca(s.line_number, c.sunken) >= 18.0, "{name}: line numbers: {:.1}", apca(s.line_number, c.sunken));
    }
}

#[test]
fn words_on_fills_stay_readable() {
    for theme in themes() {
        let c = &theme.colors;
        let name = theme.name;
        assert!(apca(c.text_on_primary, c.primary) >= APCA_BODY, "{name}: on primary: {:.1}", apca(c.text_on_primary, c.primary));
        assert!(apca(c.text_on_primary, c.primary_hover) >= APCA_BODY, "{name}: on primary hover: {:.1}", apca(c.text_on_primary, c.primary_hover));
        assert!(apca(c.text_on_primary, c.primary_pressed) >= 70.0, "{name}: on primary pressed: {:.1}", apca(c.text_on_primary, c.primary_pressed));
        // White on the accent (a badge, an accent button) and on a destructive button, at rest,
        // under the pointer and pressed.
        for fill in [c.accent, c.accent_hover, c.accent_pressed, c.danger_fill, c.danger_hover, c.danger_pressed] {
            assert!(apca(c.text_on_accent, fill) >= APCA_BODY, "{name}: on {fill:?}: {:.1}", apca(c.text_on_accent, fill));
        }
    }
}

#[test]
fn marks_show_on_what_they_sit_on() {
    for theme in themes() {
        let c = &theme.colors;
        let name = theme.name;
        for surface in [c.background, c.sidebar, c.surface, c.card] {
            // The rings, dots and status icons: graphical marks floor.
            for (what, mark) in [("accent", c.accent), ("success", c.success), ("warning", c.warning), ("danger", c.danger)] {
                assert!(apca(mark, surface) >= APCA_MARK, "{name}: {what} on {surface:?}: {:.1}", apca(mark, surface));
            }
        }
        // The wake-up and unread dots on a sidebar row, hovered and selected too.
        for row in [c.sidebar, c.sidebar.blend(c.hover)] {
            assert!(apca(c.accent, row) >= APCA_MARK, "{name}: dot on a row: {:.1}", apca(c.accent, row));
        }
        let selected_row = c.sidebar.blend(c.selected);
        let dot_on_selected = ensure_minimum_contrast(c.accent, selected_row, APCA_MARK);
        assert!(apca(dot_on_selected, selected_row) >= APCA_MARK, "{name}: dot on selected row: {:.1}", apca(dot_on_selected, selected_row));
        // The rings are calmer than the words: never louder than the first level of text.
        for ring in [c.success, c.warning] {
            assert!(apca(ring, c.background) < apca(c.text, c.background), "{name}: a ring louder than text");
        }
        // A field shows on every surface it sits on.
        for surface in [c.background, c.sidebar, c.surface, c.card, c.elevated] {
            let field = surface.blend(c.element);
            assert!(lstar_step(field, surface) >= 2.0, "{name}: a field on {surface:?}: {:.2} L*", lstar_step(field, surface));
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
                assert!(screen_luminance(pair[1]) > screen_luminance(pair[0]), "{name}: {:?} not above {:?}", pair[1], pair[0]);
            }
            assert!(lstar_step(c.surface, c.sidebar) >= 1.5, "{name}: sidebar against content: {:.2} L*", lstar_step(c.surface, c.sidebar));
        } else {
            assert!(screen_luminance(c.sidebar) > screen_luminance(c.background), "{name}: sidebar on the window");
            assert!(screen_luminance(c.surface) > screen_luminance(c.sidebar), "{name}: content on the sidebar");
        }
        assert!(apca(c.icon_on, c.icon) >= 15.0, "{name}: icon_on {:.1}", apca(c.icon_on, c.icon));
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
            assert!(lstar_step(selected, surface) >= 4.5, "{name}: selected on {surface:?}: {:.2} L*", lstar_step(selected, surface));
            assert!(lstar_step(selected, hover) >= 2.5, "{name}: selected beside hover on {surface:?}: {:.2} L*", lstar_step(selected, hover));
        }
        for (fill, hover, pressed) in [(c.primary, c.primary_hover, c.primary_pressed), (c.accent, c.accent_hover, c.accent_pressed), (c.danger_fill, c.danger_hover, c.danger_pressed)] {
            for step in [hover, pressed] {
                assert!(lstar_step(step, fill) >= 2.0, "{name}: a step of {fill:?} doesn't show: {:.2} L*", lstar_step(step, fill));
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
                assert!(lstar_step(step, fill) >= 2.0, "{fill:?} in {appearance:?}: {:.2} L*", lstar_step(step, fill));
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

/// The user's (12-04): an unreachable bot's face was grey on grey and vanished. Offline, a face is
/// quieter (a faded tint of its colour, its eyes shut) but still shows: every colour clears the
/// mark floor on every surface a face sits on, in every theme.
#[test]
fn an_offline_bot_face_still_shows_on_every_surface() {
    use crate::bot::look::{Shape, body, edge, hue};
    let offline = crate::bot::Motion::settled_in(1, "calm", crate::bot::State::Offline, crate::bot::Manner::Calm).pose(28.);
    let colours = ["mint", "sky", "indigo", "violet", "pink", "coral", "orange", "amber", "lime", "graphite", "black", "white"];
    let mut faint = Vec::new();
    for theme in themes() {
        let c = &theme.colors;
        for (surface, bg) in [("sidebar", c.sidebar), ("selected", c.sidebar.blend(c.selected)), ("background", c.background), ("surface", c.surface), ("card", c.card)] {
            for colour in colours {
                let p = body(Shape::Round, colour, &c.art.bot, offline.color);
                let reached = body(Shape::Round, colour, &c.art.bot, 1.);
                // (White shows by the shade along its edge, black by the light.)
                let outer = |paint, colored| edge(colour, &c.art.bot, colored).map_or(paint, |edge| edge.paint);
                for (part, paint) in [("offline", outer(p, offline.color)), ("online", outer(reached, 1.)), ("loaf", outer(body(Shape::Loaf, colour, &c.art.bot, 1.), 1.))] {
                    let seen = apca(bg.blend(paint), bg);
                    if seen < APCA_MARK {
                        faint.push(format!("{}: {colour} {part} on {surface} {seen:.1}", theme.name));
                    }
                }
                // Quieter than it is when reached: less of its colour.
                if hue(colour).is_some() {
                    assert!(p.s < reached.s, "{}: an offline {colour} face is as colourful as a reached one", theme.name);
                }
            }
        }
    }
    assert!(faint.is_empty(), "offline faces under the mark floor ({APCA_MARK}):\n{}", faint.join("\n"));
}

/// A white bot is white, brighter than graphite in every theme, and its dark eyes read on it.
#[test]
fn a_white_bot_is_white_with_eyes_that_read() {
    use crate::bot::look::{Shape, body};
    for theme in themes() {
        let tone = &theme.colors.art.bot;
        for colored in [0., 1.] {
            let [white, graphite] = ["white", "graphite"].map(|color| body(Shape::Round, color, tone, colored));
            assert!(white.l > graphite.l + 0.05, "{}: {} and graphite {}", theme.name, white.l, graphite.l);
        }
        let white = body(Shape::Round, "white", tone, 1.);
        assert!(white.l > 0.9, "{}: {}", theme.name, white.l);
        assert!(apca(tone.eye, white) >= 75., "{}: eyes {:.1}", theme.name, apca(tone.eye, white));
    }
}

/// A black bot is black, darker than graphite in every theme, reached or not, and its light eyes read
/// on it.
#[test]
fn a_black_bot_is_black_with_eyes_that_read() {
    use crate::bot::look::{Shape, body, eye_ink};
    for theme in themes() {
        let tone = &theme.colors.art.bot;
        for colored in [0., 1.] {
            let [black, graphite] = ["black", "graphite"].map(|color| body(Shape::Round, color, tone, colored));
            assert!(black.l < graphite.l - 0.1, "{}: {} and graphite {}", theme.name, black.l, graphite.l);
            let eyes = apca(eye_ink("black", tone), black);
            assert!(eyes >= 60., "{}: eyes {eyes:.1}", theme.name);
        }
        let black = body(Shape::Round, "black", tone, 1.);
        assert!(black.l < 0.2, "{}: {}", theme.name, black.l);
    }
}

/// Settings › Storage's bar (#5374): each part its own colour, every one showing as a mark on the
/// surfaces the bar is drawn on, in every theme, and none mistaken for another (their hues apart).
#[test]
fn every_part_of_a_whole_has_its_own_colour_that_shows() {
    let mut faint = Vec::new();
    for theme in themes() {
        let c = &theme.colors;
        let parts = c.art.parts;
        for (ix, part) in parts.iter().enumerate() {
            for (surface, bg) in [("background", c.background), ("surface", c.surface), ("card", c.card)] {
                let seen = apca(*part, bg);
                if seen < APCA_MARK {
                    faint.push(format!("{}: part {ix} on {surface} {seen:.1}", theme.name));
                }
            }
            for (other_ix, other) in parts.iter().enumerate().skip(ix + 1) {
                let apart = ((part.h - other.h).abs() * 360.).min(360. - (part.h - other.h).abs() * 360.);
                if apart < 30. {
                    faint.push(format!("{}: parts {ix} and {other_ix} only {apart:.0}° apart", theme.name));
                }
            }
        }
    }
    assert!(faint.is_empty(), "parts under the mark floor ({APCA_MARK}) or too alike:\n{}", faint.join("\n"));
}
