//! No colour outside the theme: every file of the app (`gpui/kuvo/src` and `gpui/kuvo_ui/src`)
//! but this module's own is read, and a colour written there, or a branch on whether the theme is
//! dark, fails the test. A theme is then only its palette, and a third one can't be drawn wrong
//! by a block that assumed there were two.
//!
//! `KUVO_COLOUR_SCAN_ROOT` points the scan at another copy of `gpui/` (to show it fails on one
//! from before the theme held every colour).

use std::path::{Path, PathBuf};

/// What a colour, or a branch on the appearance, looks like in source.
const PATTERNS: &[(&str, &str)] = &[
    ("is_dark()", "a branch on light or dark: use a theme colour"),
    ("Appearance::Dark", "a branch on light or dark: use a theme colour"),
    ("Appearance::Light", "a branch on light or dark: use a theme colour"),
    ("rgb(0x", "a colour literal"),
    ("rgba(0x", "a colour literal"),
    ("hsla(", "a colour literal"),
    ("oklch(", "a colour literal"),
    ("Hsla { h:", "a colour literal"),
    ("Rgba { r:", "a colour literal"),
    ("white()", "a colour literal"),
    ("black()", "a colour literal"),
    ("red()", "a colour literal"),
    ("green()", "a colour literal"),
    ("blue()", "a colour literal"),
    ("yellow()", "a colour literal"),
    ("opaque_grey(", "a colour literal"),
    ("0x", "a colour as a hex number"),
];

/// The few colours that stay outside the theme, each with its reason. Each must still be found
/// (so one that's gone is taken off).
const ALLOWED: &[(&str, &str, &str)] = &[
    ("kuvo_ui/src/icon.rs", "rgb(0xD97757)", "the Claude mark is drawn in Anthropic's own orange, in every theme (brand)"),
    ("kuvo_ui/src/text_field/layout.rs", "gpui::black()", "text shaped only to be measured: never drawn"),
    ("kuvo_ui/src/bot/look.rs", "Rgba { r: enc(r)", "OKLCH turned into a colour: a conversion, not a colour of its own"),
    ("kuvo/src/terminal/palette.rs", "Rgba { r: rgb.r", "a colour a terminal program set itself, turned into one to draw"),
    ("kuvo_ui/src/icon.rs", "appearance == crate::theme::Appearance::Dark", "the Kuvo mark is a picture, black or white for the theme's appearance"),
    ("kuvo/src/yours/mod.rs", "kuvo_ui::Appearance::Light => Theme::Light", "your light or dark pick, kept as a setting: no colour"),
    ("kuvo/src/yours/mod.rs", "kuvo_ui::Appearance::Dark => Theme::Dark", "your light or dark pick, kept as a setting: no colour"),
    ("kuvo/src/yours/mod.rs", "kuvo_ui::Appearance::Light => \"lightTheme\"", "the name the light theme's pick is kept under: no colour"),
    ("kuvo/src/yours/mod.rs", "kuvo_ui::Appearance::Dark => \"darkTheme\"", "the name the dark theme's pick is kept under: no colour"),
];

/// Where a pattern is found in a line, if it is: a pattern that's the end of a longer name
/// (`transparent_black()`, `paint_hsla(`) isn't it, a hex number is a colour only at six or eight
/// digits (a hash's constants are longer, or written in groups), and an appearance is a branch
/// only where it's compared (`== Appearance::Dark`, `matches!`) or matched on (`Appearance::Dark =>`),
/// not where one is named (`Theme::new(Appearance::Dark)`, a list of both for shots).
fn finds(line: &str, pattern: &str) -> bool {
    let mut from = 0;
    while let Some(at) = line[from..].find(pattern).map(|at| at + from) {
        from = at + pattern.len();
        let before = line[..at].chars().next_back();
        if before.is_some_and(|c| c.is_alphanumeric() || c == '_') {
            continue;
        }
        // A colour made from values (`hsla(h, s, l, a)`, a conversion) isn't one written down:
        // only one whose first value is a number is.
        if matches!(pattern, "hsla(" | "oklch(") && !line[from..].trim_start().starts_with(|c: char| c.is_ascii_digit() || c == '.' || c == '-') {
            continue;
        }
        if pattern == "0x" {
            let digits = line[from..].chars().take_while(|c| c.is_ascii_hexdigit()).count();
            let rest = &line[from + digits..];
            let rest = rest.strip_prefix("u32").unwrap_or(rest);
            let next = rest.chars().next();
            if !matches!(digits, 6 | 8) || next.is_some_and(|c| c.is_alphanumeric() || c == '_') {
                continue;
            }
        }
        if pattern.starts_with("Appearance::") {
            let path = line[..at].trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || c == ':');
            let compared = path.trim_end().ends_with("==") || path.trim_end().ends_with("!=") || line[..at].contains("matches!(");
            let matched = line[from..].trim_start().starts_with("=>");
            if !compared && !matched {
                continue;
            }
        }
        return true;
    }
    false
}

/// The part of a line that's code: not a comment.
fn code_of(line: &str) -> &str {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") {
        return "";
    }
    match line.find(" // ") {
        Some(at) => &line[..at],
        None => line,
    }
}

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap_or_else(|error| panic!("reading {}: {error}", dir.display())) {
        let path = entry.expect("a folder entry").path();
        if path.is_dir() {
            files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// Every colour found outside the theme and the allowed ones, as `file:line: what`, under `root`
/// (a copy of `gpui/`). Also the allowed ones no longer found.
fn scan(root: &Path) -> (Vec<String>, Vec<&'static str>) {
    let mut paths = Vec::new();
    for dir in ["kuvo/src", "kuvo_ui/src"] {
        files(&root.join(dir), &mut paths);
    }
    paths.sort();
    let mut found = Vec::new();
    let mut used = vec![false; ALLOWED.len()];
    for path in paths {
        let relative = path.strip_prefix(root).expect("under the root").to_string_lossy().replace('\\', "/");
        if relative.starts_with("kuvo_ui/src/theme/") || relative == "kuvo_ui/src/theme.rs" {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("a source file");
        for (number, line) in source.lines().enumerate() {
            let code = code_of(line);
            for (pattern, what) in PATTERNS {
                if !finds(code, pattern) {
                    continue;
                }
                let allowed = ALLOWED.iter().position(|(file, needle, _)| *file == relative && code.contains(needle));
                match allowed {
                    Some(ix) => used[ix] = true,
                    None => found.push(format!("{relative}:{}: {what} (`{pattern}`): {}", number + 1, line.trim())),
                }
            }
        }
    }
    let stale = ALLOWED.iter().zip(used).filter(|(_, used)| !used).map(|((_, needle, _), _)| *needle).collect();
    (found, stale)
}

#[test]
fn no_colours_outside_the_theme() {
    let root = std::env::var_os("KUVO_COLOUR_SCAN_ROOT").map(PathBuf::from).unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(".."));
    let (found, stale) = scan(&root);
    assert!(
        found.is_empty(),
        "{} colours outside the theme. Use a colour of `Colors` (`cx.theme().colors`), or add one to the theme \
         (`kuvo_ui/src/theme/`) and derive it there for each appearance:\n{}",
        found.len(),
        found.join("\n")
    );
    assert!(stale.is_empty(), "allowed colours no longer found, take them off `ALLOWED`: {stale:?}");
}

/// The scan finds each kind of colour, and only colours.
#[test]
fn the_scan_finds_colours_and_nothing_else() {
    for line in [
        "let dark = cx.theme().appearance.is_dark();",
        ".bg(gpui::rgb(0x292929))",
        ".bg(rgba(0x2929291F).into())",
        ".bg(hsla(0., 0., 1., 0.04))",
        ".bg(gpui::hsla(0., 0., 1., 0.04))",
        "let tint = oklch(0.6, 0.1, hue, 1.);",
        "Hsla { h: 0.5, s: 0.5, l: 0.5, a: 1. }",
        ".color(gpui::white().opacity(0.9))",
        ".bg(black())",
        "const RED: u32 = 0xC42B1C;",
        "const RED: u32 = 0xC42B1CFF;",
        "let tint = 0x3A64D8u32;",
        "let dark = theme.appearance == Appearance::Dark;",
        "if cx.theme().appearance != kuvo_ui::Appearance::Light {",
        "Appearance::Dark => c.text,",
        "matches!(theme.appearance, Appearance::Dark)",
        ".bg(gpui::red())",
    ] {
        assert!(PATTERNS.iter().any(|(pattern, _)| finds(code_of(line), pattern)), "missed {line}");
    }
    for line in [
        ".border_color(gpui::transparent_black())",
        "let h = x.wrapping_mul(0x8da6_b343);",
        "const FNV: u64 = 0xcbf29ce484222325;",
        "let mask = 0xff;",
        "fn paint_hsla(color: Hsla) {}",
        "pub fn color(self, cx: &App) -> Hsla {",
        "Theme::init(Appearance::Light, cx);",
        "for appearance in [Appearance::Light, Appearance::Dark] {",
        "Theme::Dark => kuvo_ui::Appearance::Dark,",
        "hsla(h, s, l, alpha.clamp(0., 1.))",
        "Color::Spec(rgb) => hsla(rgb),",
        "// a comment about rgb(0x292929)",
        ".bg(c.surface) // was hsla(0., 0., 1., 1.)",
    ] {
        assert!(!PATTERNS.iter().any(|(pattern, _)| finds(code_of(line), pattern)), "a false find in {line}");
    }
}
