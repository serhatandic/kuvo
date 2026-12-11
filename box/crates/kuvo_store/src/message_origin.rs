//! Shared text markers for messages Kuvo writes or passes on, including those without metadata.

const AUTOMATED: &[&str] = &[
    "[Message from ",
    "[Wake-up]",
    "[Work from ",
    "[Session ",
    "[Not now]",
    "[Limit reset]",
    "[The user answered]",
];

/// Whether the text begins like a message written or passed on by Kuvo.
pub fn has_automated_opening(text: &str) -> bool {
    AUTOMATED.iter().any(|opening| text.starts_with(opening))
}
