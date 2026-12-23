//! Whether agents may suggest a bot under an answer, when one last did, and what the person said no
//! to. A unit of the setup's display settings, so all their computers go by the same.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The unit of the display settings it's kept in.
pub const UNIT: &str = "botSuggestions";

/// How long after one the next may come.
pub const APART_MS: u64 = 7 * 24 * 60 * 60 * 1000;

const MOST: usize = 50;
const LONGEST: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Suggestions {
    pub off: bool,
    /// When the last one was shown.
    pub at: u64,
    /// What they don't want a bot for, oldest first.
    pub not: Vec<String>,
}

impl Suggestions {
    /// Compare the same bounded first line that we keep, regardless of case and punctuation.
    pub fn declined(&self, what: &str) -> bool {
        let key = |line: &str| line.chars().take(LONGEST).filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
        let given = key(what);
        self.not.iter().any(|old| key(old) == given)
    }

    /// `what` is one more thing no bot is wanted for.
    pub fn never(&mut self, what: &str) {
        let what: String = what.chars().take(LONGEST).collect();
        self.not.retain(|each| *each != what);
        self.not.push(what);
        let over = self.not.len().saturating_sub(MOST);
        self.not.drain(..over);
    }

    /// It may be suggested again.
    pub fn after_all(&mut self, what: &str) {
        let what: String = what.chars().take(LONGEST).collect();
        self.not.retain(|each| *each != what);
    }
}

pub fn checked(value: &Value) -> Option<Value> {
    let kept: Suggestions = value.is_object().then(|| serde_json::from_value(value.clone()).ok())??;
    (kept.not.len() <= MOST && kept.not.iter().all(|what| what.chars().count() <= LONGEST)).then(|| serde_json::to_value(kept).ok())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_was_turned_down_is_kept_once_and_can_be_taken_back() {
        let mut kept = Suggestions::default();
        for at in 0..60 { kept.never(&format!("thing {at}")); }
        kept.never("thing 30");
        assert_eq!((kept.not.len(), kept.not.first().unwrap().as_str(), kept.not.last().unwrap().as_str()), (50, "thing 10", "thing 30"));
        assert!(kept.declined("  THING    30!"));
        assert!(!kept.declined("thing 31 extra"));
        let long = "long ".repeat(80);
        kept.never(&long);
        assert!(kept.declined(&long));
        kept.after_all("thing 30");
        assert!(!kept.not.contains(&"thing 30".to_owned()));
        assert_eq!(checked(&json!({ "off": true })), Some(json!({ "off": true, "at": 0, "not": [] })));
        assert_eq!(checked(&json!(true)), None);
        assert_eq!(checked(&json!({ "not": [1] })), None);
    }
}
