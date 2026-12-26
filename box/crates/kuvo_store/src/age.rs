//! How long Kuvo remembers that something was done, for all that's done once however often it's
//! asked for: past `KEPT` it isn't done any more, so what's remembered of it can go.

use crate::now_ms;

const DAY: i64 = 86_400_000;
pub const KEPT: i64 = 30 * DAY;

/// For who asked, where it's too old and nothing here knows of it.
pub const TOO_OLD: &str = "This was asked for more than 30 days ago, so it wasn't done now. Check whether it was done back then before you ask again.";

/// For who asked, where it's from more than a day ahead: once forgotten, it could be done again.
pub const AHEAD: &str = "By its date this is asked for only later, so it wasn't done: a computer's clock is wrong. Have the user set it right, then ask again.";

/// For who asked, where what's remembered of it may be gone before its time.
pub const LOST: &str = "Kuvo's record of what it already did isn't whole, so it can't tell whether this was done before, and it wasn't done now. Check whether it was done back then before you ask again.";

/// The same, where asking again at once gets the same answer.
pub const LOST_FOR_NOW: &str = "Kuvo's record of what it already did was damaged and has just been repaired, so it can't tell whether this was done before, and it wasn't done now. Check whether it was done. If it wasn't, ask again in an hour.";

/// Whether what isn't known here may have been done, and what was remembered `until` then lost:
/// what was asked for by then, or doesn't say when it was. That's no longer asked for a month later.
pub fn lost(made: Option<i64>, until: Option<i64>, now: i64) -> bool {
    until.is_some_and(|until| made.map_or(now < ends(until), |made| made <= until))
}

/// Why what was asked for at `made` isn't done where nothing here knows of it. None: it's new.
pub fn refusal(made: i64, now: i64) -> Option<&'static str> {
    match now.saturating_sub(made) {
        age if age > KEPT => Some(TOO_OLD),
        age if age < -DAY => Some(AHEAD),
        _ => None,
    }
}

/// When what's begun `now` can be forgotten: from then on `refusal` says no to it, also where the
/// clock of who asked is a day ahead.
pub fn ends(now: i64) -> i64 {
    now.saturating_add(KEPT + DAY)
}

/// A new ID for something to do once, which says when it was made: a version 7 UUID.
pub fn operation() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the system supplies random bytes");
    bytes[..6].copy_from_slice(&now_ms().to_be_bytes()[2..]);
    bytes[6] = (bytes[6] & 0x0f) | 0x70;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex = hex::encode(bytes);
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// When an ID was made, where it says so: one of `operation`, a message's (`msg_…`) or a change's
/// that another computer sent on (`wqa_…`). None for any other, like an earlier Kuvo's: that's done
/// where it isn't known, so what's remembered of it stays.
pub fn made(id: &str, now: i64) -> Option<i64> {
    let hex = |digits: &str| {
        let plain = digits.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        plain.then(|| i64::from_str_radix(digits, 16).ok()).flatten()
    };
    if !id.is_ascii() {
        return None;
    }
    if let Some(rest) = id.strip_prefix("wqa_") {
        let (made, _) = rest.split_once('_')?;
        return (made.len() == 15 && made.bytes().all(|byte| byte.is_ascii_digit())).then(|| made.parse().ok())?;
    }
    if let Some(rest) = id.strip_prefix("msg_") {
        // (Twelve digits hold the milliseconds times 4096 but for what's above 2^36 of them, some
        // two years: it's the time of those that's nearest to now.)
        const ROUND: i64 = 1 << 36;
        let low = hex(rest.get(..12).filter(|_| rest.len() == 26)?)? >> 12;
        let latest = now.saturating_add(ROUND / 2);
        return Some(latest - (latest - low).rem_euclid(ROUND));
    }
    let parts: Vec<_> = id.split('-').collect();
    let version_7 = parts.iter().map(|part| part.len()).eq([8, 4, 4, 4, 12]) && parts[2].starts_with('7');
    version_7.then(|| hex(&[parts[0], parts[1]].concat()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPS: &str = "msg_2af16f16b001ABCDEFGHIJKLMN";

    #[test]
    fn an_id_says_when_it_was_made() {
        let now = 1_798_300_000_000;
        let before = now_ms();
        let new = operation();
        assert!((before..=now_ms()).contains(&made(&new, now_ms()).unwrap()), "{new}");
        assert_eq!(new.len(), 36);
        assert_ne!(new, operation());

        assert_eq!(made("0191e2f0-1c2d-7abc-8def-0123456789ab", now), Some(0x0191_e2f0_1c2d));
        assert_eq!(made("wqa_001798300000000_abc", now), Some(now));
        let message = |made: i64| format!("msg_{:012x}ABCDEFGHIJKLMN", (made << 12 | 7) & 0xffff_ffff_ffff);
        for age in [-300 * DAY, -DAY / 2, 0, 31 * DAY, 390 * DAY] {
            assert_eq!(made(&message(now - age), now), Some(now - age), "{age}");
        }
        // One the app made (`gpui/kuvo_box/src/ids.rs`).
        assert_eq!(made(APPS, 1_798_233_900_000), Some(1_798_233_846_123));
        for other in [
            "", "op-1", "msg_answerabc", "msg_019", "wqa_0123456789abcdef", "0191e2f0-1c2d-4abc-8def-0123456789ab",
            "0191e2f01c2d7abc8def0123456789ab", "msg_éééééééééééée", "0191E2F0-1C2D-7ABC-8DEF-0123456789AB",
        ] {
            assert_eq!(made(other, now), None, "{other}");
        }
    }

    #[test]
    fn whats_from_before_a_repair_or_doesnt_say_may_be_lost_with_it() {
        for (made, until, now, may_be) in [
            (Some(5), None, 9, false), (None, None, 9, false), (Some(5), Some(5), 9, true), (Some(6), Some(5), 9, false),
            (None, Some(5), 9, true), (None, Some(5), ends(5) - 1, true), (None, Some(5), ends(5), false), (Some(5), Some(5), ends(5), true),
        ] {
            assert_eq!(lost(made, until, now), may_be, "{made:?} {until:?} {now}");
        }
    }

    #[test]
    fn whats_forgotten_is_refused_from_then_on() {
        let now = 1_798_300_000_000;
        for (made, refused) in [
            (now - KEPT, None), (now - KEPT - 1, Some(TOO_OLD)), (0, Some(TOO_OLD)), (i64::MIN, Some(TOO_OLD)),
            (now + DAY, None), (now + DAY + 1, Some(AHEAD)), (i64::MAX, Some(AHEAD)),
        ] {
            assert_eq!(refusal(made, now), refused, "{made}");
        }
        // All that's taken in now is refused once it's forgotten.
        for made in [now - KEPT, now, now + DAY] {
            assert_eq!(refusal(made, ends(now) + 1), Some(TOO_OLD));
        }
    }
}
