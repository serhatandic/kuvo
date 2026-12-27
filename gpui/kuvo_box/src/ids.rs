//! Ids a client makes, in the engine's format, so they sort among the engine's own: a prefix, 12
//! hex digits of (milliseconds × 4096 + a counter), then 14 random base62 characters.

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const ALPHABET: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

static LAST: Mutex<(u64, u64)> = Mutex::new((0, 0));

/// A new message's id (`msg_…`), also a send's own id for `typed`.
pub fn message() -> String {
    format!("msg_{}", ascending())
}

/// A sign-in's own key (`idempotencyKey`): the same for retries of one send, new for each sign-in.
pub fn sign_in() -> String {
    format!("signin_{}", ascending())
}

/// Local correlation only, used again when the desktop cannot confirm a send.
pub fn feedback() -> String {
    format!("feedback_{}", ascending())
}

/// A key being added, for its box to know which one a cancel is for.
pub fn added_key() -> String {
    format!("key_{}", ascending())
}

pub fn browser_tab() -> String {
    format!("tab_{}", ascending())
}

fn ascending() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|since| since.as_millis() as u64).unwrap_or(0);
    let counter = {
        let mut last = LAST.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if last.0 != now {
            *last = (now, 0);
        }
        last.1 += 1;
        last.1
    };
    let value = (now.wrapping_mul(0x1000).wrapping_add(counter)) & 0xFFFF_FFFF_FFFF;
    let mut random = [0u8; 14];
    // (No randomness here is no id at all: say so loudly rather than send a guessable one.)
    getrandom::fill(&mut random).expect("this computer gives no random bytes");
    let tail: String = random.iter().map(|byte| ALPHABET[(*byte as usize) % ALPHABET.len()] as char).collect();
    format!("{value:012x}{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box tells by it whether a change is too old to be done (`kuvo_store::age::made`).
    #[test]
    fn an_id_says_when_it_was_made() {
        let now = || SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64;
        let before = now();
        let id = message();
        assert_eq!(id.len(), 30);
        let made = u64::from_str_radix(&id[4..16], 16).unwrap() >> 12;
        assert!((before..=now()).any(|at| at % (1 << 36) == made), "{id}");
    }
}
