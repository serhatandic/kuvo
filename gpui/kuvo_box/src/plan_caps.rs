//! The account portion of the shared usage settings, at the version the card read.
use crate::{BoxClient, Result, transport::Request};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const FEATURE: &str = "usage.pause-caps";
const SETTINGS: &str = "kuvo/agents/api/kuvo/usage/settings";

#[derive(Deserialize)]
pub struct Thresholds {
    pub session: Option<u8>,
    pub weekly: Option<u8>,
}

#[derive(Deserialize)]
pub struct AccountCaps {
    pub default: Thresholds,
    pub accounts: BTreeMap<String, Thresholds>,
    pub based: Value,
}

#[derive(Deserialize)]
struct Answer {
    data: Data,
}

#[derive(Deserialize)]
struct Data {
    #[serde(rename = "accountCaps")]
    caps: Option<AccountCaps>,
}

impl BoxClient {
    /// Older computers have no account edit on this route.
    pub fn account_caps(&self) -> Result<Option<AccountCaps>> {
        Ok(self.get::<Answer>(SETTINGS)?.data.caps)
    }

    pub fn set_account_cap(&self, account: &str, minutes: u32, percent: u8, based: Value) -> Result<Option<AccountCaps>> {
        let request = Request {
            method: "PUT".into(),
            path: SETTINGS.into(),
            headers: Vec::new(),
            body: Some(json!({"accountCap":{ "account": account, "minutes": minutes, "percent": percent, "based": based }})),
        };
        let answer: Answer = self.value(&request)?;
        Ok(answer.data.caps)
    }
}
