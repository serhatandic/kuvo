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

    fn empty(&self) -> bool {
        matches!(self.url.as_str(), "" | "about:blank")
    }

    fn lost(&self, replacement: Option<&Page>) -> Selection {
        // Never open a local preview as an ordinary tab, or rerun a script.
        if !url::Url::parse(&self.url).is_ok_and(|url| site_key(&url).is_some()) {
            return Selection::Overview;
        }
        Selection::Lost {
            address: self.url.clone(),
            blank: replacement.filter(|p| p.panel_tab.is_some() && p.empty()).map(|p| p.target_id.clone()),
        }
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

    fn follow(&self, previous: &Pages, target: &str, session: Option<&str>) -> Option<&Page> {
        let active = self.page(self.active.as_deref()?)?;
        // Creation activates an empty tab before navigation. Following it
        // then would revoke the conversation's access to the shared page.
        if active.placeholder || active.empty() {
            return None;
        }
        let prior = previous.page(&active.target_id);
        let just_loaded = self.active == previous.active && prior.is_some_and(Page::empty);
        if self.active == previous.active && !just_loaded {
            return None;
        }
        // An old popup may now be shared with another conversation.
        let follow = match active.session.as_deref() {
            Some(owner) => Some(owner) == session,
            None => active.opener.as_deref() == Some(target) && (prior.is_none() || just_loaded),
        };
        follow.then_some(active)
    }
}

/// A lost page has no input destination. Its address is kept in memory only
/// so the person can choose to open it again, never for automatic replay.
#[derive(Default, Debug, PartialEq)]
pub enum Selection {
    #[default]
    Overview,
    Showing(String),
    Lost { address: String, blank: Option<String> },
}

impl Selection {
    /// A tab can be active because another viewer or tool used it. A personal
    /// tab may even be borrowed by an agent without having an owner.
    pub fn update(&mut self, previous: &Pages, pages: &Pages, session: Option<&str>, follow: bool) {
        let target = match self {
            Self::Overview => return,
            Self::Lost { blank, .. } => {
                // Another viewer may already have loaded a page in this tab.
                if let Some(page) = blank.as_deref().and_then(|id| pages.page(id)) {
                    if !page.empty() {
                        *self = Self::Showing(page.target_id.clone());
                    }
                } else {
                    *blank = None;
                }
                return;
            }
            Self::Showing(target) => target,
        };
        let Some(before) = previous.page(target) else { return };
        let same = pages.page(target).or_else(|| {
            // A Chrome restart can give a personal tab a new target.
            let tab = before.panel_tab.as_deref()?;
            pages.pages.iter().find(|p| p.panel_tab.as_deref() == Some(tab))
        });
        if let Some(page) = same {
            if page.empty() && !before.empty() {
                *self = before.lost(Some(page));
                return;
            }
            let next = if follow { pages.follow(previous, target, session).unwrap_or(page) } else { page };
            if *target != next.target_id {
                target.clone_from(&next.target_id);
            }
        } else if let Some(opener) = before.opener.as_deref().and_then(|id| pages.page(id)) {
            target.clone_from(&opener.target_id);
        } else {
            *self = before.lost(None);
        }
    }
}
