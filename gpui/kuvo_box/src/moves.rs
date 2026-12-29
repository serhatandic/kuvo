//! Move to Computer routes. The source computer makes the decision and reports the result. A
//! project's session goes the same way, with its files ([`PROJECTS`]): a trip there, and home again.

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    BoxClient, Result,
    accounts::Confirm,
    follow::{Follow, Followed, follow_lines},
    paths::{query_value, segment},
    transport::Request,
};

/// The feature of a computer whose projects' sessions can go to another one and come home.
pub const PROJECTS: &str = "moves.projects";

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Bot,
    Chat,
    Group,
}

impl Kind {
    fn query(self) -> &'static str {
        match self {
            Self::Bot => "bot",
            Self::Chat => "chat",
            Self::Group => "group",
        }
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Target {
    pub kind: Kind,
    pub id: String,
}

impl Target {
    pub fn new(kind: Kind, id: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.into(),
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct Places {
    pub places: Vec<Place>,
    /// Only for a session in a project: what goes along, and what's to be asked first.
    pub project: Option<Leaving>,
}

/// What a project's session leaves with, as its computer says it.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Leaving {
    pub name: String,
    /// What happens to the work under way, in the computer's words.
    pub words: Option<String>,
    /// The others in the same folder, those at work first.
    #[serde(default)]
    pub sessions: Vec<Beside>,
    /// What runs now and stops as they leave.
    #[serde(default)]
    pub stops: Vec<Stop>,
    /// Its files Git doesn't keep, only while it was never answered for this project.
    pub env: Option<EnvFiles>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Beside {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub working: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Stop {
    pub session: String,
    pub command: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct EnvFiles {
    pub identity: Option<String>,
    pub files: Vec<String>,
}

/// The files of a session's project that stayed on the computer it left: links, a repository inside
/// it, local edits hidden from Git, `.env` files without a yes.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Stays {
    /// The first of them, at most 20.
    #[serde(default)]
    pub files: Vec<String>,
    /// How many there are in all.
    #[serde(default)]
    pub count: usize,
}

/// What a project's session takes along, as the person chose it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Along {
    /// The other sessions going with it.
    pub with: Vec<String>,
    /// The answer about its settings files, only where it was asked; a yes with the names it was
    /// asked about, and it covers no others.
    pub env: Option<bool>,
    pub env_files: Vec<String>,
    pub env_identity: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Place {
    pub key: String,
    pub name: String,
    pub ok: bool,
    pub why: Option<String>,
    pub confirm: Option<Confirm>,
    /// Where the session's project belongs: going there brings it home.
    #[serde(default)]
    pub home: bool,
    /// The session's agent isn't signed in there: that comes first.
    #[serde(default, deserialize_with = "crate::models::lenient")]
    pub needs: Option<crate::models::Needs>,
    /// The sessions a bot started where it is, which can go there with it (none: it has none, or
    /// one of the two computers can't take them along yet).
    #[serde(default, deserialize_with = "crate::models::lenient")]
    pub companions: Option<Companions>,
}

/// The sessions a bot can take along, as its computer says them for one place.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Companions {
    /// How many it has, with those that can't go.
    pub count: usize,
    /// This list, sent back to take them: refused once it's another.
    #[serde(default)]
    pub revision: String,
    #[serde(default, rename = "stayingCount")]
    pub staying_count: usize,
    /// The first of those that can't go.
    #[serde(default)]
    pub staying: Vec<Staying>,
    /// Those with files Git doesn't keep, which go only with a yes.
    #[serde(default)]
    pub settings: Vec<TheirFiles>,
}

impl Companions {
    /// How many of them can go.
    pub fn can_go(&self) -> usize {
        self.count.saturating_sub(self.staying_count)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Staying {
    pub id: String,
    pub title: String,
    pub why: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct TheirFiles {
    pub id: String,
    pub title: String,
    pub files: Vec<String>,
}

/// What a bot takes along, as the person chose it.
#[derive(Clone, Debug, PartialEq)]
pub struct Taking {
    /// The list they were shown ([`Companions::revision`]).
    pub sessions: String,
    /// Whose settings files go too, by session.
    pub settings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Moving {
    pub id: String,
    pub kind: Kind,
    pub thing: String,
    pub to: String,
    pub stage: String,
    pub place: Option<String>,
    pub progress: Option<String>,
    pub sent: Option<u64>,
    pub size: Option<u64>,
    #[serde(default)]
    pub waiting: bool,
    /// The trip of a project's session, shared by those that go together (none: a chat's or a
    /// bot's move).
    pub trip: Option<String>,
    /// Where the trip stands: `checking` (whether that computer can take it, nothing sent or
    /// stopped yet), `copying`, `step`, `sending`, `starting`, then coming home `landing`
    /// and `combining`, and `done`.
    pub phase: Option<String>,
    /// What to do until it's there, in the computer's words ("Keep this Mac open").
    pub title: Option<String>,
    pub percent: Option<f32>,
}

impl Moving {
    /// Whether it can still be called off: not once it starts on the other computer.
    pub fn can_cancel(&self) -> bool {
        matches!(self.phase.as_deref(), Some("checking" | "copying" | "step" | "sending"))
    }

    /// Whether that computer is still being asked if it can take the trip.
    pub fn is_checking(&self) -> bool {
        self.phase.as_deref() == Some("checking")
    }

    pub fn fraction(&self) -> Option<f32> {
        if let Some(percent) = self.percent {
            return (!self.waiting).then_some((percent / 100.).clamp(0., 1.));
        }
        let (sent, size) = (self.sent?, self.size?);
        (self.stage == "copying" && !self.waiting && size > 0)
            .then(|| sent.min(size) as f32 / size as f32)
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub struct Moves {
    #[serde(default, rename = "pendingComputers")]
    pub pending_computers: Vec<crate::areas::SetupComputer>,
    pub moves: Vec<Moving>,
    #[serde(default)]
    pub elsewhere: Vec<Elsewhere>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct Elsewhere {
    pub moves: Vec<Moving>,
}

impl Moves {
    pub fn of(&self, target: &Target) -> Option<&Moving> {
        self.moves
            .iter()
            .chain(self.elsewhere.iter().flat_map(|peer| &peer.moves))
            .find(|moving| moving.kind == target.kind && moving.thing == target.id)
    }
}

#[derive(Debug, Deserialize)]
pub struct Accepted {
    #[serde(rename = "move")]
    pub moving: Moving,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Receipt {
    Moving {
        #[serde(rename = "move")]
        moving: Moving,
    },
    Done {
        #[serde(rename = "move")]
        moved: Moving,
        /// What to know first, over the message ("You can close your laptop").
        title: Option<String>,
        message: String,
        note: Option<String>,
        /// What of its project didn't go along (none: everything did).
        stays: Option<Stays>,
    },
    Failed {
        title: Option<String>,
        message: String,
        /// What it's about, as a word ([`BY_SESSION`], [`BY_SETTINGS`]), as in a refusal; for a
        /// session, its id in `field`.
        reason: Option<String>,
        field: Option<String>,
    },
}

/// Why a trip can't start: one of its sessions can't go (`field`: which), so none did.
pub const BY_SESSION: &str = "session";
/// The same: the settings files aren't those the person said yes to any more.
pub const BY_SETTINGS: &str = "settings";

impl BoxClient {
    pub fn move_places(&self, target: &Target) -> Result<Places> {
        self.get(&format!(
            "kuvo/moves/places?kind={}&id={}",
            target.kind.query(),
            query_value(&target.id)
        ))
    }

    /// The same for something on the computer `from`, which sleeps: said by this box from what it
    /// keeps, so that computer isn't woken for a look ([`crate::boxes::WAITS_FOR_WORK`]). What it
    /// would ask first isn't among it: that computer says it once one is picked.
    pub fn move_places_from(&self, target: &Target, from: &str) -> Result<Places> {
        self.get(&format!(
            "kuvo/moves/places?kind={}&id={}&from={}",
            target.kind.query(),
            query_value(&target.id),
            query_value(from)
        ))
    }

    /// Starts the move; `along` for a session in a project, which takes its files too, `taking` for a
    /// bot that takes its sessions.
    pub fn begin_move(&self, target: &Target, to: &str, along: Option<&Along>, taking: Option<&Taking>) -> Result<Accepted> {
        let mut body = json!({ "kind": target.kind, "id": target.id, "to": to, "receipt": true });
        if let Some(taking) = taking {
            body["takeSessions"] = json!(taking.sessions);
            if !taking.settings.is_empty() {
                body["takeSettings"] = json!(taking.settings);
            }
        }
        if let Some(along) = along {
            body["project"] = true.into();
            body["with"] = json!(along.with);
            if let Some(env) = along.env {
                body["env"] = env.into();
                if env {
                    body["envFiles"] = json!(along.env_files);
                    if let Some(identity) = &along.env_identity {
                        body["envIdentity"] = json!(identity);
                    }
                }
            }
        }
        self.value(&Request::post("kuvo/moves", body))
    }

    /// Calls a trip off: its sessions go on where they were. Refused once they're starting there.
    pub fn cancel_move(&self, id: &str) -> Result<()> {
        self.done(&Request::post(format!("kuvo/moves/{}/cancel", segment(id)), json!({})))
    }

    pub fn move_receipt(&self, id: &str) -> Result<Receipt> {
        self.get(&format!("kuvo/moves/receipt?id={}", query_value(id)))
    }

    pub fn moves(&self) -> Result<Moves> {
        self.get("kuvo/moves")
    }

    pub fn follow_moves(&self) -> Follow<Followed<Moves>> {
        follow_lines(self, "kuvo/moves/events".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_places_read_confirmation_and_refusals_as_sent() {
        let places: Places = serde_json::from_value(json!({"places":[
            {"key":"lab","name":"Lab","ok":true,"confirm":{"title":"Move Mira to Lab?","message":"A turn is running.","label":"Move"}},
            {"key":"studio","name":"Studio","ok":false,"why":"Studio isn’t connected. Connect to it, then try again.","note":"Can’t be reached"}
        ]})).unwrap();
        assert_eq!(
            places.places[0].confirm.as_ref().unwrap().message,
            "A turn is running."
        );
        assert!(!places.places[1].ok);
        assert_eq!(
            places.places[1].why.as_deref(),
            Some("Studio isn’t connected. Connect to it, then try again.")
        );
    }

    #[test]
    fn move_states_read_progress_waiting_and_terminal_results() {
        let mut moving = json!({"id":"mov_one","kind":"bot","thing":"bot_mira","to":"lab","place":"Lab",
            "stage":"copying","sent":25,"size":100,"progress":"Moving to Lab…"});
        let state: Moves =
            serde_json::from_value(json!({"moves":[], "elsewhere":[{"moves":[moving.clone()]}]}))
                .unwrap();
        let shown = state.of(&Target::new(Kind::Bot, "bot_mira")).unwrap();
        assert_eq!(shown.fraction(), Some(0.25));
        assert_eq!(shown.progress.as_deref(), Some("Moving to Lab…"));
        assert!(state.of(&Target::new(Kind::Chat, "bot_mira")).is_none());
        moving["waiting"] = true.into();
        moving["progress"] = "Waiting for Lab…".into();
        let read = |value| serde_json::from_value::<Receipt>(value).unwrap();
        assert!(
            matches!(read(json!({"state":"moving","move":moving.clone()})),
            Receipt::Moving { moving } if moving.fraction().is_none() && moving.progress.as_deref() == Some("Waiting for Lab…"))
        );
        assert!(
            matches!(read(json!({"state":"done","move":moving,"message":"Moved to Lab.","note":"Uses the account on Lab."})),
            Receipt::Done { moved, message, note: Some(note), .. } if moved.to == "lab" && message == "Moved to Lab." && note == "Uses the account on Lab.")
        );
        assert!(
            matches!(read(json!({"state":"failed","message":"Lab couldn’t take it."})),
            Receipt::Failed { message, .. } if message == "Lab couldn’t take it.")
        );
    }

    #[test]
    fn a_place_says_which_of_a_bots_sessions_can_go() {
        let read = |companions| {
            let places: Places = serde_json::from_value(json!({"places":[{"key":"lab","name":"Lab","ok":true,"companions":companions}]})).unwrap();
            places.places[0].companions.clone()
        };
        let said = read(json!({"count":3,"stayingCount":1,"revision":"r1","staying":[{"id":"ses_a","title":"Invoices","why":"A command is running."}],
            "settings":[{"id":"ses_b","title":"Website","files":[".env"]}]})).unwrap();
        assert_eq!((said.can_go(), said.staying[0].title.as_str(), said.settings[0].files.as_slice()), (2, "Invoices", &[".env".to_owned()][..]));
        assert_eq!(read(json!({"count":2,"stayingCount":0,"revision":"r2","staying":[]})).unwrap().can_go(), 2);
        assert!(read(json!(null)).is_none());
    }

    #[test]
    fn a_projects_trip_reads_what_goes_along_and_how_far_it_is() {
        let places: Places = serde_json::from_value(json!({
            "places": [{"key":"sb","name":"Sandbox","ok":true,"home":true,"confirm":{"title":"Take this session to Sandbox?","message":"All of it.","label":"Take Along"}}],
            "project": {"name":"Website","words":"It finishes its step.","sessions":[{"id":"ses_b","title":"Dark mode","working":true}],
                "stops":[{"session":"ses_a","command":"npm run dev"}],"env":{"files":[".env"]}},
        })).unwrap();
        assert!(places.places[0].home);
        let project = places.project.unwrap();
        assert!(project.sessions[0].working && project.stops[0].command == "npm run dev");
        assert_eq!(project.env.unwrap().files, [".env"]);
        let moving: Moving = serde_json::from_value(json!({"id":"mov_1","kind":"chat","thing":"ses_a","to":"sb","place":"Sandbox","stage":"copying",
            "trip":"trp_1","phase":"copying","title":"Keep this Mac open","percent":45,"progress":"Website is going to Sandbox… 45%"})).unwrap();
        assert_eq!(moving.fraction(), Some(0.45));
        assert!(moving.can_cancel() && moving.trip.as_deref() == Some("trp_1"));
        let there: Receipt = serde_json::from_value(json!({"state":"done","move":{"id":"mov_1","kind":"chat","thing":"ses_a","to":"sb","stage":"done"},
            "title":"You can close your laptop","message":"It keeps working.","stays":{"files":[".env"],"count":24}})).unwrap();
        assert!(matches!(there, Receipt::Done { stays: Some(stays), .. } if stays == Stays { files: vec![".env".into()], count: 24 }));
    }
}
