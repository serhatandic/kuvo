//! A browser's site key and the user-facing words for an unsupported passkey.
//! The separate snapshot note is for the agent only.

use crate::routes::types::GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemPermission as PermissionCard;
use serde_json::{Value, json};

pub const PASSKEY_NOTICE: &str = "This browser can’t use passkeys yet. Choose another way to sign in, like a password, a code or an email link.";

/// The key used to save and look up a site's icon in browser history.
pub fn site_key(url: &url::Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    let mut host = host.strip_prefix("www.").unwrap_or(host).to_owned();
    if let Some(port) = url.port() {
        host.push_str(&format!(":{port}"));
    }
    Some(host)
}

pub fn host_of(address: &str) -> Option<String> {
    let url = url::Url::parse(address).ok()?;
    if url.scheme() == "file" {
        return Some("a file on this machine".into());
    }
    let host = url.host_str()?;
    Some(if url.scheme() == "http" {
        format!("http://{host}")
    } else {
        host.into()
    })
}

/// Only the existing request can offer actions. The site flag by itself isn't an ask.
pub fn passkey_card(ask: &Value) -> Option<PermissionCard> {
    if ask["passkey"] != true {
        return None;
    }
    let word = |name: &str| ask[name].as_str().filter(|s| !s.trim().is_empty());
    let host = word("host")?;
    let choice = |answer, title| json!({"answer":answer,"title":title,"named":null,"placeholder":null,"help":null,"spoken":null});
    let mut choices = Vec::new();
    let title = match word("kind")? {
        "action" => {
            let instruction = word("instruction")?;
            choices.push(choice("once", "Done"));
            instruction
        }
        "signIn" => "Sign in",
        "code" => word("prompt").unwrap_or("One-time code"),
        _ => return None,
    };
    choices.push(choice("reject", "Decline"));
    let message = format!(
        "{host} asked for a passkey, which Kuvo’s browser can’t use yet. Choose another way to sign in, like a password, a code or an email link."
    );
    let card = json!({
        "id":word("id")?, "session":word("session")?, "kind":"permission",
        "title":title, "message":message,
        "command":null, "files":[], "resources":[], "choices":choices
    });
    serde_json::from_value(card).ok()
}

pub mod overview {
    pub const TITLE: &str = "Browser";
    pub const TABS: &str = "Show tabs";
    pub const CLOSE: &str = "Close tab";
    pub const PIN: &str = "Pin tab";
    pub const UNPIN: &str = "Unpin tab";
    pub const LOADING: &str = "Loading preview…";
    pub const FAILED: &str = "Preview unavailable";
    pub const EMPTY: &str = "Search or enter an address to open a tab.";
}

pub fn page_label(title: &str, address: &str) -> String {
    if !title.trim().is_empty() {
        return title.trim().to_owned();
    }
    host_of(address)
        .map(|host| host.trim_start_matches("http://").trim_start_matches("www.").to_owned())
        .unwrap_or_else(|| "New tab".into())
}
