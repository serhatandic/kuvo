//! Versions as Kuvo's releases are named: `0.8.0`, `0.8.0-beta.61`, ordered as semver orders them.

use std::cmp::Ordering;

/// Whether `text` is a release's version, and so safe as a folder's name.
pub fn valid(text: &str) -> bool {
    parts(text).is_some()
}

/// How `a` stands to `b`; none where either isn't a version.
pub fn order(a: &str, b: &str) -> Option<Ordering> {
    let ((a, a_pre), (b, b_pre)) = (parts(a)?, parts(b)?);
    Some(a.cmp(&b).then_with(|| match (a_pre, b_pre) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => prerelease(a, b),
    }))
}

fn parts(text: &str) -> Option<([u64; 3], Option<&str>)> {
    let (core, pre) = match text.split_once('-') {
        Some((core, pre)) => (core, Some(pre)),
        None => (text, None),
    };
    let mut numbers = core.split('.').map(number);
    let parsed = [numbers.next()??, numbers.next()??, numbers.next()??];
    let word = |word: &str| !word.is_empty() && word.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
    (numbers.next().is_none() && pre.is_none_or(|pre| pre.split('.').all(word))).then_some((parsed, pre))
}

fn number(text: &str) -> Option<u64> {
    (!text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())).then(|| text.parse().ok())?
}

fn prerelease(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('.'), b.split('.'));
    loop {
        let order = match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(a), Some(b)) => match (number(a), number(b)) {
                (Some(a), Some(b)) => a.cmp(&b),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => a.cmp(b),
            },
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn releases_are_ordered_as_they_come_out() {
        let out = ["0.7.9", "0.8.0-alpha.1", "0.8.0-beta.9", "0.8.0-beta.61", "0.8.0-beta.61.1", "0.8.0", "0.8.1-alpha.1", "0.10.0"];
        for (ix, earlier) in out.iter().enumerate() {
            assert_eq!(order(earlier, earlier), Some(Ordering::Equal));
            for later in &out[ix + 1..] {
                assert_eq!(order(earlier, later), Some(Ordering::Less), "{earlier} {later}");
                assert_eq!(order(later, earlier), Some(Ordering::Greater), "{later} {earlier}");
            }
        }
        for not in ["", "0.8", "0.8.0.1", "0.8.x", "0.8.0-", "0.8.0-beta..1", "v0.8.0", "0.8.0-a/b", " 0.8.0"] {
            assert!(!valid(not), "{not}");
        }
    }
}
