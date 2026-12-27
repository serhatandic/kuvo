//! What can go wrong reaching a box, in words a client can show.

use std::fmt;

/// Why a request to a box didn't give what was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Nothing answers where the box was looked for: no record of its server, a record a stopped
    /// server left, or nothing listening there. Kuvo on this computer isn't running (yet).
    NotRunning(String),
    /// The box couldn't be reached at all (SSH failed, the connection dropped).
    Unreachable(String),
    /// The file is no longer on the box.
    NotFound,
    /// The box answered, and said no: its status and its words.
    Refused(Refusal),
    /// The box is older than this client needs (PROTOCOL.md, "The update gate"): it lacks these
    /// features, and is asked nothing but what keeps work under way going until it's updated.
    NeedsUpdating { missing: Vec<String> },
    /// The box's answer doesn't hold what was asked for, in words.
    BadAnswer(String),
    /// The box answered something this client can't read: it may be newer. (What it couldn't read
    /// goes to the log, never into words.)
    Unreadable,
}

/// What [`Error::Unreadable`] says. Asked again it's the same: only a newer app can read it.
pub const UNREADABLE: &str = "This version of Kuvo can’t read what this computer sent.";

/// What a box said when it said no.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub status: u16,
    /// Its words (`{"message"}`), or what a client says when it gave none.
    pub message: String,
    /// A title supplied by the box for a refusal with its own presentation.
    pub title: Option<String>,
    /// Why, as a word a client maps (`{"reason"}`).
    pub reason: Option<String>,
    /// Which of the texts sent it's about (`{"field"}`), where it's about one.
    pub field: Option<String>,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// The box hasn't the route at all (`404` with nothing said): perhaps one from before it, but
    /// never said to be (it may be on the same version, its way there refusing): a client may fall
    /// back quietly; only the update gate says a computer is behind ([`Error::NeedsUpdating`]).
    pub older_box: bool,
    /// What the box offers to do about it (`{"action"}`), as a button: Try Again for the coding
    /// agents (PROTOCOL.md, "The coding agents' state").
    pub action: Option<Offered>,
    /// When it can go on (`{"until"}`, milliseconds since 1970), where the box knows: GitHub's
    /// limit (`githubLimit`). None from a box that doesn't say.
    pub until: Option<i64>,
    /// In how many seconds to ask again (`{"retryAfterSeconds"}`), where it says: asked too often (429).
    pub retry_after: Option<u64>,
}

/// Something a box offers to do about what it refused: the button's words, and the route it posts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct Offered {
    pub label: String,
    pub route: String,
}

const UNSAID: &str = "The computer couldn’t do that. Try again.";

// Some older servers and intermediaries provide only an HTTP status line, not an explanation.
fn meaningful(status: u16, words: &str) -> bool {
    let words = words.trim();
    let code = status.to_string();
    let mut parts = words.split_whitespace();
    let Some(first) = parts.next() else { return false };
    let status_line = first == code
        || ((first.eq_ignore_ascii_case("HTTP") || first.starts_with("HTTP/"))
            && parts.next() == Some(code.as_str()));
    !status_line && words != format!("It said no ({status}).")
}

impl Refusal {
    /// Whether the computer supplied words, rather than the generic client fallback.
    pub fn has_words(&self) -> bool {
        self.message != UNSAID
    }

    /// A refusal as a box sends it: `{"message", "reason"?}`, else a short line of text for a 4xx,
    /// else plain words, without a status code. Never a page, nor what went wrong on the way (5xx bodies).
    pub fn from_answer(status: u16, body: &[u8]) -> Refusal {
        let said: Option<serde_json::Value> = serde_json::from_slice(body).ok();
        let object = said.as_ref().and_then(|value| value.as_object());
        let message = object.and_then(|o| o.get("message")).and_then(|m| m.as_str()).filter(|words| meaningful(status, words)).map(str::to_owned);
        let title = object.and_then(|o| o.get("title")).and_then(|t| t.as_str()).map(str::to_owned);
        let reason = object.and_then(|o| o.get("reason")).and_then(|r| r.as_str()).map(str::to_owned);
        let field = object.and_then(|o| o.get("field")).and_then(|f| f.as_str()).map(str::to_owned);
        let action = object.and_then(|o| o.get("action")).and_then(|a| serde_json::from_value::<Offered>(a.clone()).ok()).filter(|a| !a.label.is_empty() && !a.route.is_empty());
        let until = object.and_then(|o| o.get("until")).and_then(serde_json::Value::as_i64).filter(|until| *until > 0);
        let retry_after = object.and_then(|o| o.get("retryAfterSeconds")).and_then(serde_json::Value::as_u64);
        let older_box = status == 404 && message.is_none();
        let plain = if said.is_none() && (400..500).contains(&status) {
            std::str::from_utf8(body)
                .ok()
                .map(str::trim)
                .filter(|text| !text.is_empty() && text.chars().count() <= 300 && !text.starts_with('<') && !text.contains('\n') && meaningful(status, text))
                .map(str::to_owned)
        } else {
            None
        };
        let message = message
            .or(plain)
            .unwrap_or_else(|| UNSAID.to_owned());
        Refusal { status, message, title, reason, field, older_box, action, until, retry_after }
    }

    /// The action is carried as a route identifier. Only the app runs the existing Pair Again flow.
    pub fn pair_again_label(&self) -> Option<&str> {
        self.action.as_ref().filter(|action| action.route == "kuvo/devices/pair" && !action.label.is_empty()).map(|action| action.label.as_str())
    }

    /// The coding agents' bridge restarting, as the box says (`agentsRestarting`): not an error,
    /// what was shown is kept and it's asked again.
    pub fn agents_restarting(&self) -> bool {
        self.reason.as_deref() == Some("agentsRestarting")
    }

    /// The engine still reading its providers, as the box says (`providersReading`): asked again
    /// shortly, its words shown meanwhile.
    pub fn providers_reading(&self) -> bool {
        self.reason.as_deref() == Some("providersReading")
    }

    /// The coding agents' bridge down, as the box says (`agentsDown`): its one sentence of why, and
    /// Try Again where it offers it.
    pub fn agents_down(&self) -> bool {
        self.reason.as_deref() == Some("agentsDown")
    }

    /// COMPAT(2027-03-11): a computer up to 0.8.0-beta.105 refuses a route it doesn't have with these
    /// words where a value names a folder, and a route it does have where that's a Windows folder.
    /// Asked again it says the same until it's updated.
    pub fn no_way_there(&self) -> bool {
        self.status == 403 && self.message == "That isn't available over the link."
    }

    /// Either of the coding agents' states.
    pub fn about_agents(&self) -> bool {
        self.agents_restarting() || self.agents_down()
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotRunning(why) | Error::Unreachable(why) | Error::BadAnswer(why) => f.write_str(why),
            Error::Unreadable => f.write_str(UNREADABLE),
            Error::NotFound => f.write_str("That file isn’t there anymore."),
            Error::Refused(refusal) => f.write_str(&refusal.message),
            Error::NeedsUpdating { .. } => f.write_str("This computer’s Kuvo is older than this app."),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// The box's own refusal, when it was one.
    pub fn refusal(&self) -> Option<&Refusal> {
        match self {
            Error::Refused(refusal) => Some(refusal),
            _ => None,
        }
    }

    /// The status the box answered with, when it answered.
    pub fn status(&self) -> Option<u16> {
        self.refusal().map(|refusal| refusal.status)
    }

    /// Whether the box couldn't say it just now (away, or still starting): asked again it may, and
    /// until then the answer isn't known.
    pub fn not_now(&self) -> bool {
        matches!(self, Error::Unreachable(_) | Error::NotRunning(_)) || self.status() == Some(503)
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_says_what_the_box_said() {
        let said = Refusal::from_answer(409, br#"{"message":"Only the main computer adds.","reason":"mainOnly"}"#);
        assert_eq!((said.message.as_str(), said.reason.as_deref(), said.older_box), ("Only the main computer adds.", Some("mainOnly"), false));
        assert!(Refusal::from_answer(404, b"{}").older_box);
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // A route not answered isn't said to be an older computer's: it may be on the same version.
        assert_eq!(Refusal::from_answer(404, b"{}").message, UNSAID);
        let unsupported = Refusal::from_answer(405, b"{}");
        assert_eq!(unsupported.status, 405);
        assert!(!unsupported.has_words());
        assert!(!unsupported.message.contains("405"));
        assert!(said.has_words());
        for body in [b"405 Method Not Allowed".as_slice(), b"HTTP 405", b"HTTP/1.1 405 Method Not Allowed", br#"{"message":""}"#, br#"{"message":"It said no (405)."}"#] {
            let refusal = Refusal::from_answer(405, body);
            assert!(!refusal.has_words());
            assert!(!refusal.message.contains("405"));
        }
        assert_eq!(Refusal::from_answer(404, b"Not Found").message, "Not Found");
        assert_eq!(Refusal::from_answer(403, b"That isn't available over the link.").message, "That isn't available over the link.");
        assert!(Refusal::from_answer(403, br#"{"message":"That isn't available over the link."}"#).no_way_there());
        assert!(!Refusal::from_answer(403, br#"{"message":"Only the main computer adds."}"#).no_way_there());
        // Never a page, nor what went wrong on the way.
        assert_eq!(Refusal::from_answer(400, b"<html>oops</html>").message, UNSAID);
        assert_eq!(Refusal::from_answer(502, b"upstream broke").message, UNSAID);
    }

    #[test]
    fn a_limit_says_when_it_ends_where_the_box_knows() {
        let limit = Refusal::from_answer(503, br#"{"message":"GitHub isn't taking more requests from this computer right now.","reason":"githubLimit","until":1790000000000}"#);
        assert_eq!((limit.reason.as_deref(), limit.until), (Some("githubLimit"), Some(1_790_000_000_000)));
        // (An older box says no time, and one it can't read is none.)
        assert_eq!(Refusal::from_answer(503, br#"{"message":"x"}"#).until, None);
        assert_eq!(Refusal::from_answer(503, br#"{"message":"x","until":"soon"}"#).until, None);
    }

    #[test]
    fn the_coding_agents_state_reads_with_its_try_again() {
        let down = Refusal::from_answer(503, br#"{"message":"The coding agents didn't finish starting.","reason":"agentsDown","action":{"label":"Try Again","route":"kuvo/agents/start"}}"#);
        assert!(down.agents_down() && !down.agents_restarting());
        assert_eq!(down.action, Some(Offered { label: "Try Again".into(), route: "kuvo/agents/start".into() }));
        let restarting = Refusal::from_answer(503, br#"{"message":"The coding agents are restarting. This takes a few seconds.","reason":"agentsRestarting"}"#);
        assert!(restarting.agents_restarting() && restarting.action.is_none());
        // (An action it can't read is none, not a button that goes nowhere.)
        assert_eq!(Refusal::from_answer(503, br#"{"message":"x","reason":"agentsDown","action":{"label":"Try Again"}}"#).action, None);
    }
}
