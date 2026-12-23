//! How often bots notify you of their own accord: what they say in a wake-up, a watch or for
//! another agent, and what fails there. An answer to you, and what asks for you, always does. Past
//! its limit a bot's message still has its dot in its chat.

use super::Told;

/// How many a conversation may send in an hour and in a day, and all of this box's bots together
/// in an hour (many bots can't add up to a flood).
pub const HOUR_MOST: usize = 3;
pub const DAY_MOST: usize = 12;
pub const BOX_HOUR_MOST: usize = 10;

const HOUR: i64 = 60 * 60_000;
const DAY: i64 = 24 * HOUR;

/// Whether one more from `session` waits, given what's kept.
pub fn past_limit(kept: &[Told], session: &str, now: i64) -> bool {
    let sent = |span: i64, own: bool| {
        kept.iter()
            .filter(|each| each.by.as_deref() == Some("agent") && now - each.at < span)
            .filter(|each| !own || each.notice.thread.as_deref() == Some(session))
            .count()
    };
    sent(HOUR, true) >= HOUR_MOST || sent(DAY, true) >= DAY_MOST || sent(HOUR, false) >= BOX_HOUR_MOST
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notices::Notice;

    fn told(session: &str, at: i64, by_itself: bool) -> Told {
        let notice = Notice {
            body: Some("Ready.".to_owned()),
            category: "report".to_owned(),
            thread: Some(session.to_owned()),
            ..Notice::default()
        };
        Told { id: format!("ntc_{at}"), at, notice, by: by_itself.then(|| "agent".to_owned()) }
    }

    #[test]
    fn a_bot_is_held_to_its_limits_and_all_bots_together_too() {
        let (now, minute) = (100 * HOUR, 60_000);
        let sent = |count: i64, apart: i64, by_itself: bool| -> Vec<Told> {
            (1..=count).map(|n| told("ses_a", now - n * apart, by_itself)).collect()
        };
        assert!(!past_limit(&sent(2, minute, true), "ses_a", now));
        assert!(past_limit(&sent(3, minute, true), "ses_a", now));
        assert!(!past_limit(&sent(3, minute, true), "ses_b", now));
        // (Answers to you don't count.)
        assert!(!past_limit(&sent(20, minute, false), "ses_a", now));
        assert!(!past_limit(&sent(11, HOUR, true), "ses_a", now));
        assert!(past_limit(&sent(12, HOUR, true), "ses_a", now));
        let many: Vec<Told> = (1..=10).map(|n| told(&format!("ses_{n}"), now - n * 5 * minute, true)).collect();
        assert!(past_limit(&many, "ses_new", now));
    }
}
