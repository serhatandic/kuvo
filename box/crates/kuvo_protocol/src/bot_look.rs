//! The colors a bot can have, and how a newer one travels past a Kuvo from before it.
//!
//! A look's `color` is always one every version knows. A newer color is told as graphite with its own
//! name beside it, in `paint`: an older Kuvo shows graphite, and saves the look without touching what
//! it doesn't know. `paint` counts only beside graphite, so another color picked there still wins.

/// In the picker's order.
pub const COLORS: &[&str] = &["mint", "sky", "indigo", "violet", "pink", "coral", "orange", "amber", "lime", "graphite", "black", "white"];

/// The ones the first versions with bots don't know. A bot has one only when a person picks it.
const NEWER: &[&str] = &["black", "white"];

/// What a newer color is told as.
pub const STAND_IN: &str = "graphite";

/// The colors the first versions with bots know, by which they check a look.
fn known_to_all(color: &str) -> bool {
    !NEWER.contains(&color) && COLORS.contains(&color)
}

/// Whether a bot can get this color without anyone picking it.
pub fn given_by_itself(color: &str) -> bool {
    !NEWER.contains(&color)
}

/// Whether `word` can be a color's name, also one only a newer version knows.
pub fn is_word(word: &str) -> bool {
    (1..=24).contains(&word.len()) && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// A color as it's told and kept: `color`, and `paint` (graphite's is its own name, which says that
/// graphite was picked and not a color the sender doesn't know).
pub fn told(color: &str) -> (&str, Option<&str>) {
    match color {
        STAND_IN => (STAND_IN, Some(STAND_IN)),
        known if known_to_all(known) => (known, None),
        newer => (STAND_IN, Some(newer)),
    }
}

/// The color that `color` and `paint` tell.
pub fn meant<'a>(color: &'a str, paint: Option<&'a str>) -> &'a str {
    paint.filter(|paint| color == STAND_IN && is_word(paint)).unwrap_or(color)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_color_is_told_as_one_an_older_version_knows_and_read_back() {
        for color in COLORS.iter().copied().chain(["a-later-one"]) {
            let (told, paint) = told(color);
            assert!(known_to_all(told), "{color} is told as {told}");
            assert_eq!(meant(told, paint), color);
        }
        for color in ["black", "white"] {
            assert_eq!(told(color), ("graphite", Some(color)));
            assert!(!given_by_itself(color));
        }
        // Another color picked by an older version wins over what's left beside it.
        assert_eq!(meant("coral", Some("white")), "coral");
        assert_eq!(meant("graphite", Some("Not a word")), "graphite");
    }
}
