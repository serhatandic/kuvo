//! Browser page facts, panel selection, site keys and passkey notices.
//! The separate snapshot note is for the agent only.

use crate::routes::types::GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemPermission as PermissionCard;
use serde::Deserialize;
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

/// One of the browser's pages, as its keeper says it (`Kuvo.pages`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Page {
    pub pinned: bool,
    pub placeholder: bool,
    pub label: Option<String>,
    pub target_id: String,
    pub url: String,
    pub title: String,
    pub loading: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// An agent is at work in it: a viewer can't change its size meanwhile.
    pub working: bool,
    pub held: bool,
    /// The conversation it's claimed for.
    pub session: Option<String>,
    pub panel: Option<String>,
    pub panel_tab: Option<String>,
    pub opener: Option<String>,
    /// The dialog it shows (Chrome's facts), where it shows one.
    pub dialog: Option<Value>,
}

impl Page {
    /// Its tab's name, as the protocol says one is named.
    pub fn name(&self) -> String {
        self.label.clone().unwrap_or_else(|| page_name(&self.title, &self.url))
    }
}

/// A tab's name: its nonempty title, else its address's host without `www.`, else "New Tab".
pub fn page_name(title: &str, url: &str) -> String {
    let title = title.trim();
    if !title.is_empty() {
        return title.to_owned();
    }
    host(url).map(|host| host.strip_prefix("www.").unwrap_or(host)).filter(|host| !host.is_empty()).map_or_else(|| "New Tab".to_owned(), str::to_owned)
}

/// An address's host (with its port where it names one), where it has one.
fn host(url: &str) -> Option<&str> {
    let (_, rest) = url.trim().split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    Some(authority.rsplit_once('@').map_or(authority, |(_, host)| host))
}

/// The browser's pages, and the one in use.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct Pages {
    pub active: Option<String>,
    pub pages: Vec<Page>,
}

impl Pages {
    pub fn page(&self, target_id: &str) -> Option<&Page> {
        self.pages.iter().find(|page| page.target_id == target_id)
    }

    /// Which page stays beside a conversation across an update to the computer's
    /// tab list. A tab can be active because another viewer or tool used it.
    /// A personal tab may even be borrowed by an agent without having an owner.
    pub fn selected<'a>(
        &'a self,
        previous: &Pages,
        target: &str,
        session: Option<&str>,
        follow: bool,
    ) -> Option<&'a Page> {
        let before = previous.page(target)?;
        let same = self.page(target).or_else(|| {
            // A Chrome restart can give a personal tab a new target.
            let tab = before.panel_tab.as_deref()?;
            self.pages.iter().find(|p| p.panel_tab.as_deref() == Some(tab))
        });
        if follow && self.active != previous.active
            && let Some(active) = self.active.as_deref().and_then(|id| self.page(id))
            && !active.placeholder
            && (active.session.is_some() && active.session.as_deref() == session
                || active.session.is_none() && active.opener.as_deref() == Some(target))
        {
            return Some(active);
        }
        same.or_else(|| self.page(before.opener.as_deref()?))
    }
}
