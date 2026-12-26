//! The minute's mail, which mostly says what it said the minute before: then it only names that one.
//! The one it names is marked `still: true`, and the later ones have its `at` in `still` and nothing
//! else. A computer without it asks, and is told all of it again.
use std::collections::BTreeMap;

use kuvo_wire::mail::Envelope;
use serde_json::{Map, Value, json};

pub const FEATURE: &str = "line.still";
const STILL: &str = "still";
/// More than a minute's mail ever has: nothing longer is kept for a computer.
const MOST: usize = 4096;
type Key = [u8; 32];
/// When it was said, and what beside that.
type Minute = (i64, Map<String, Value>);

fn minute(mail: &Envelope) -> Option<Minute> {
    let mut fields = mail.0.clone();
    let at = fields.shift_remove("at")?.as_i64()?;
    fields.shift_remove(STILL);
    Some((at, fields))
}

/// What each computer was last told whole.
#[derive(Default)]
pub struct Said(BTreeMap<Key, Minute>);

impl Said {
    /// Leaves out what `to` was told already.
    pub fn shorten(&mut self, to: Key, mail: &mut Envelope) {
        let Some((at, fields)) = minute(mail) else { return };
        if let Some((said, before)) = self.0.get(&to) && *before == fields {
            mail.0 = Map::from_iter([("at".into(), json!(at)), (STILL.into(), json!(said))]);
        } else if serde_json::to_vec(&fields).is_ok_and(|bytes| bytes.len() <= MOST) {
            mail.0.insert(STILL.into(), json!(true));
            self.0.insert(to, (at, fields));
        }
    }

    pub fn forget(&mut self, to: &Key) {
        self.0.remove(to);
    }

    pub fn retain(&mut self, keep: impl Fn(&Key) -> bool) {
        self.0.retain(|key, _| keep(key));
    }
}

/// What each computer last told whole.
#[derive(Default)]
pub(super) struct Minutes(BTreeMap<Key, Minute>);

impl Minutes {
    /// Puts back what `mail` left out. Returns what to ask when that isn't known here.
    pub(super) fn receive(&mut self, from: Key, mail: &mut Envelope) -> Option<Envelope> {
        match mail.0.shift_remove(STILL)? {
            Value::Bool(true) => {
                let minute = minute(mail).filter(|(_, fields)| serde_json::to_vec(fields).is_ok_and(|bytes| bytes.len() <= MOST));
                match minute {
                    Some(minute) => self.0.insert(from, minute),
                    None => self.0.remove(&from),
                };
                None
            }
            said => {
                if let Some((at, fields)) = self.0.get(&from) && said.as_i64() == Some(*at) {
                    mail.0.extend(fields.clone());
                    return None;
                }
                let ask = json!({"at": kuvo_store::now_ms(), "ask": "copies", "missing": []});
                Some(Envelope(ask.as_object().expect("an object").clone()))
            }
        }
    }

    pub(super) fn retain(&mut self, keep: impl Fn(&Key) -> bool) {
        self.0.retain(|key, _| keep(key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HER: Key = [1; 32];

    fn mail(at: i64, archive: i64) -> Envelope {
        Envelope(json!({"at": at, "activity": {"same": 1}, "archiveAt": archive, "docs": {"same": "x"}}).as_object().unwrap().clone())
    }

    #[test]
    fn a_minute_like_the_last_only_names_it() {
        let (mut said, mut heard) = (Said::default(), Minutes::default());
        let mut minute = |at, archive, lost| {
            let mut mail = mail(at, archive);
            said.shorten(HER, &mut mail);
            let bytes = serde_json::to_vec(&mail.0).unwrap().len();
            let ask = if lost { None } else { heard.receive(HER, &mut mail) };
            (mail, bytes, ask.is_some())
        };
        assert_eq!(minute(1, 5, false).0.0, mail(1, 5).0);
        for at in 2..5 {
            let (is, bytes, asks) = minute(at, 5, false);
            assert_eq!((is.0, asks), (mail(at, 5).0, false));
            assert!(bytes < 25, "{bytes}");
        }
        // Something changed: it's said, and then that is what still is so.
        assert_eq!(minute(5, 6, false).0.0, mail(5, 6).0);
        assert_eq!(minute(6, 6, false).0.0, mail(6, 6).0);
        // One that got lost isn't taken for the one before it.
        minute(7, 7, true);
        let (is, _, asks) = minute(8, 7, false);
        assert!(asks);
        assert_eq!(is.0, json!({"at": 8}).as_object().unwrap().clone(), "it still says that computer is there");
        // Told all of it again.
        said.forget(&HER);
        let mut again = mail(9, 7);
        said.shorten(HER, &mut again);
        assert!(heard.receive(HER, &mut again).is_none());
        assert_eq!(again.0, mail(9, 7).0);
    }

    #[test]
    fn nothing_long_is_kept_and_other_mail_is_left_as_it_is() {
        let (mut said, mut heard) = (Said::default(), Minutes::default());
        let mut long = mail(1, 1);
        long.0.insert("limits".into(), json!("x".repeat(MOST)));
        let before = long.0.clone();
        said.shorten(HER, &mut long);
        assert_eq!(long.0, before);
        long.0.insert(STILL.into(), json!(true));
        assert!(heard.receive(HER, &mut long).is_none());
        assert!(heard.0.is_empty());
        let mut plain = mail(2, 1);
        assert!(heard.receive(HER, &mut plain).is_none());
        assert_eq!(plain.0, mail(2, 1).0);
    }
}
