//! Your setup as the box says it (PROTOCOL.md, "Your setup"): first run, account readiness and
//! who leads.

use serde::Deserialize;
use serde_json::json;

use crate::client::decode;
use crate::client::BoxClient;
use crate::error::Result;
use crate::transport::Request;

#[derive(Deserialize)]
struct Welcomed {
    welcomed: bool,
}

/// An action available before any local box can answer setup requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SetupOffer {
    AddComputer,
    ReinstallLocal,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SetupLeadership {
    pub primary: String,
    pub epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupLeadershipReply {
    Ok(SetupLeadership),
    Accepted(SetupLeadership),
}

/// Whether a first run has anything to ask about your accounts on a box, as it says
/// (`kuvo/setup/ready`): the box decides it, a client only goes by it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Ready {
    /// Nothing to ask: a model on an account of yours runs and no plan needs you. A first run
    /// passes over its accounts step.
    pub ready: bool,
    /// A model that needs an account runs here now.
    #[serde(default)]
    pub runs: bool,
    /// The plans whose sign-in ended or says something's wrong, by id.
    #[serde(default, rename = "needsYou")]
    pub needs_you: Vec<String>,
    /// The sides that can't say yet (`engine`, `agents`): what's said may change in a moment,
    /// and a client asks again.
    #[serde(default)]
    pub pending: Vec<String>,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// The welcome's coding agents, as the box words them (#5629); none from an older box, or
    /// where the agents couldn't be read.
    #[serde(default)]
    pub welcome: Option<Welcome>,
}

/// The first run's coding agents (`kuvo/setup/ready`'s `welcome`): one row per agent, ready first,
/// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
/// every ready one shown (a box before #5653 may fold them: that's not read), the install fold's words, and the card's title, line and way on. A client draws them as sent.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Welcome {
    pub title: String,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub agents: Vec<AgentRow>,
    /// The fold the agents to install are behind (none: they're listed open).
    #[serde(default, rename = "installFold")]
    pub install_fold: Option<InstallFold>,
    pub next: Next,
}

/// One coding agent, as the welcome draws it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentRow {
    /// Its account's id among the coding agents' (`kuvo/sign-in/accounts?agents=1`).
    pub id: String,
    pub name: String,
    /// Its mark, by service (none: its name's first letter).
    #[serde(default)]
    pub icon: Option<String>,
    pub state: AgentState,
    pub words: String,
    #[serde(default)]
    pub action: Option<AgentAction>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AgentState {
    Ready,
    SignedOut,
    NotInstalled,
    /// A state this client doesn't know: drawn as signed out.
    #[serde(other)]
    Other,
}

/// What a row offers: its account's sign-in or its agent's install, with its words while it goes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AgentAction {
    pub id: String,
    pub label: String,
    pub busy: String,
    /// Only from the computer the box is on (its sign-in page comes back there).
    #[serde(default)]
    pub here: bool,
}

impl AgentAction {
    pub fn installs(&self) -> bool {
        self.id == "install"
    }

    /// Whether this app can take it from where it runs (`here`: whether it's on the box's computer).
    pub fn offered(&self, here: bool) -> bool {
        (self.id == "install" || self.id == "signIn") && (here || !self.here)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct InstallFold {
    pub words: String,
}

/// The card's way on: its words, and whether it's a quiet button.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Next {
    pub label: String,
    #[serde(default)]
    pub quiet: bool,
}

/// Who's in your setup and who leads it, as this box says it (`kuvo/setup`, PROTOCOL.md "Your
/// setup"): facts only, the same on every box of one setup. In no setup, nulls and no computers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct SetupView {
    #[serde(default)]
    pub setup: Option<String>,
    #[serde(default)]
    pub epoch: Option<u64>,
    #[serde(default)]
    pub primary: Option<SetupMember>,
    #[serde(default, rename = "leadershipWarning")]
    pub leadership_warning: Option<String>,
    #[serde(default)]
    pub computers: Vec<SetupMember>,
}

/// One computer in your setup: its key, name, kind and role (`primary` or `member`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct SetupMember {
    pub key: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub role: Option<String>,
}

impl SetupView {
    /// Whether this box is in a setup with a main computer.
    pub fn is_set_up(&self) -> bool {
        self.setup.is_some() && self.primary.is_some()
    }

    pub fn primary_key(&self) -> Option<&str> {
        self.primary.as_ref().map(|primary| primary.key.as_str())
    }

    pub fn member(&self, key: &str) -> Option<&SetupMember> {
        self.computers.iter().find(|member| member.key == key)
    }
}

impl BoxClient {
    /// Your setup as this box says it (`kuvo/setup`).
    pub fn setup_view(&self) -> Result<SetupView> {
        self.get("kuvo/setup")
    }

    /// Hands leadership to a member at the setup position the client observed.
    pub fn hand_over_setup(&self, primary: &str, epoch: u64) -> Result<SetupLeadershipReply> {
        self.setup_leadership_change("kuvo/setup/handover", json!({ "primary": primary, "epoch": epoch }))
    }

    fn setup_leadership_change(&self, route: &str, body: serde_json::Value) -> Result<SetupLeadershipReply> {
        let response = self.send(&Request::post(route, body))?;
        let position = decode(&response)?;
        Ok(if response.status == 202 { SetupLeadershipReply::Accepted(position) } else { SetupLeadershipReply::Ok(position) })
    }

    /// Whether a first run has anything to ask about your accounts on this box, as it says now.
    pub fn first_run_ready(&self) -> Result<Ready> {
        self.get("kuvo/setup/ready")
    }

    /// Whether you've had the first run with this box.
    pub fn welcomed(&self) -> Result<bool> {
        self.get::<Welcomed>("kuvo/setup").map(|setup| setup.welcomed)
    }

    /// Says the first run with this box is done (`true`), or to be had again (`false`); answers
    /// how the box has it now.
    pub fn set_welcomed(&self, welcomed: bool) -> Result<bool> {
        self.value::<Welcomed>(&Request::post("kuvo/setup/welcomed", json!({ "welcomed": welcomed }))).map(|said| said.welcomed)
    }
}
