//! Your setup as the box says it (PROTOCOL.md, "Your setup"): whether its first minutes were had, and
//! who leads.

use serde::Deserialize;
use serde_json::json;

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
