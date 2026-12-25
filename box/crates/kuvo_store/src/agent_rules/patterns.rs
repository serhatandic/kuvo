//! How two patterns of rules (`*`, `?`) stand to each other.

use crate::skills::matches_glob;

/// How far to look for what two patterns share: far beyond any that a person writes.
const STEPS: usize = 4_096;
const MOST: usize = 32;

/// Whether all that `pattern` is for, `wide` is for too. No where it can't be told.
pub fn within(pattern: &str, wide: &str) -> bool {
    matches_glob(wide, pattern) && !(wide.contains('?') && pattern.contains('*'))
}

/// What's both `one`'s and `other`'s, as patterns: none where nothing is. `None`: too much to say.
pub fn shared(one: &str, other: &str) -> Option<Vec<String>> {
    if one == other {
        return Some(vec![one.to_owned()]);
    }
    let chars = |pattern: &str| pattern.chars().collect::<Vec<_>>();
    let mut walk = Walk { steps: STEPS, path: String::new(), found: Vec::new() };
    if !walk.on(&chars(one), &chars(other)) {
        return None;
    }
    let mut found = walk.found;
    // (`git push *` is `git push` alone too.)
    for bare in [one, other].into_iter().filter_map(|pattern| pattern.strip_suffix(" *")) {
        if !bare.contains(['*', '?']) && matches_glob(one, bare) && matches_glob(other, bare) {
            found.push(bare.to_owned());
        }
    }
    let mut least: Vec<String> = Vec::new();
    for pattern in found {
        if !least.iter().any(|kept| within(&pattern, kept)) {
            least.retain(|kept| !within(kept, &pattern));
            least.push(pattern);
        }
    }
    Some(least)
}

struct Walk {
    steps: usize,
    path: String,
    found: Vec<String>,
}

impl Walk {
    /// Both from their starts to their ends, side by side. False: it's too far.
    fn on(&mut self, one: &[char], other: &[char]) -> bool {
        if self.steps == 0 || self.found.len() > MOST {
            return false;
        }
        self.steps -= 1;
        let end = self.path.len();
        let far = match (one, other) {
            ([], []) => {
                if !self.found.contains(&self.path) {
                    self.found.push(self.path.clone());
                }
                true
            }
            (['*', one_rest @ ..], ['*', other_rest @ ..]) => {
                if !self.path.ends_with('*') {
                    self.path.push('*');
                }
                self.on(one_rest, other) && self.on(one, other_rest)
            }
            (['*', rest @ ..], []) | ([], ['*', rest @ ..]) => self.on(rest, &[]),
            // (The star is for nothing more, or for the other's next too.)
            (['*', rest @ ..], [next, other_rest @ ..]) => self.on(rest, other) && {
                self.path.push(*next);
                self.on(one, other_rest)
            },
            ([next, one_rest @ ..], ['*', rest @ ..]) => self.on(one, rest) && {
                self.path.push(*next);
                self.on(one_rest, other)
            },
            ([a, one_rest @ ..], [b, other_rest @ ..]) if a == b || *a == '?' || *b == '?' => {
                self.path.push(if *a == '?' { *b } else { *a });
                self.on(one_rest, other_rest)
            }
            _ => true,
        };
        self.path.truncate(end);
        far
    }
}
