//! File permission checks for a conversation's browser steps. These checks
//! follow links, and are also used for requests the page makes itself. Kuvo's
//! own secret places are refused to every conversation, Full Access too.
use kuvo_engine::Engine;
use crate::tool_access::ToolAccess;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use kuvo_store::secret_places::SecretPlaces;
use serde_json::Value;
use std::path::{Path, PathBuf};
use url::Url;

#[derive(Clone)]
pub(super) struct Access {
    pub(super) resources: ToolAccess,
    // An agent step waits for its own paused requests. Chrome's shared
    // event reader stays available to every other page during a card.
    pub(super) requests: Arc<tokio::sync::RwLock<()>>,
    pub(super) refused: Arc<std::sync::OnceLock<String>>,
    pub(super) restoring: bool,
    anywhere: bool,
    places: Vec<PathBuf>,
    secret: SecretPlaces,
}
impl Access {
    pub async fn for_session(home: &Path, engine: &Engine, secret: &SecretPlaces, session: Option<&str>, cancel: &CancellationToken) -> Result<Self, String> {
        let finder = engine.work_engine();
        let mut id = session.map(str::to_owned);
        let mut found = None;
        for _ in 0..6 {
            let Some(session) = id.take() else {
                break;
            };
            let Ok(data) = finder.session_data(&session).await else {
                break;
            };
            if data["id"] != session {
                break;
            }
            id = data["parentID"].as_str().or(data["metadata"]["kuvo"]["engineFor"].as_str()).map(str::to_owned);
            found = Some(data);
        }
        let anywhere = found.as_ref().is_some_and(|data| {
            if let Some(mode) = kuvo_store::session_rules::Approval::of(&data["metadata"]["kuvo"]["applied"]) {
                return !mode.asks_before_commands();
            }
            // Sessions from earlier versions have only the generated rules.
            !data["permissions"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|rule| {
                    let action = rule["permission"]
                        .as_str()
                        .or_else(|| rule["action"].as_str());
                    let effect = rule["effect"].as_str().or_else(|| {
                        rule["permission"]
                            .is_string()
                            .then(|| rule["action"].as_str())
                            .flatten()
                    });
                    let resource = rule["resource"]
                        .as_str()
                        .or_else(|| rule["pattern"].as_str());
                    action == Some("shell")
                        && (effect == Some("ask")
                            || effect == Some("deny") && resource == Some("*"))
                })
        });
        let mut places = vec![std::env::temp_dir()];
        if !kuvo_os::platform::ON_WINDOWS {
            places.push(PathBuf::from("/tmp"));
        }
        if let Some(directory) = found.as_ref().and_then(|s| {
            s["location"]["directory"]
                .as_str()
                .or_else(|| s["directory"].as_str())
        }) {
            places.push(PathBuf::from(directory));
        }
        let places = places
            .into_iter()
            .filter_map(|p| p.canonicalize().ok())
            .collect();
        let resources = ToolAccess::new(home, engine, found.as_ref().unwrap_or(&Value::Null), session, cancel).await?;
        Ok(Self { resources, requests: Default::default(), refused: Default::default(), restoring: false, anywhere, places, secret: secret.clone() })
    }

    pub fn checks_addresses(&self) -> bool {
        self.resources.holds("webfetch") || self.resources.holds("read") || self.resources.holds("external_directory")
    }

    pub async fn open(&self, address: &str) -> Result<(), String> {
        if !self.checks_addresses() { return Ok(()) }
        if self.restoring && self.held(address) {
            return Err(kuvo_agents::permissions::NOT_ALLOWED.into());
        }
        let Ok(mut url) = Url::parse(address) else { return Ok(()) };
        url.set_fragment(None);
        match url.scheme() {
            "file" => {
                let path = local_file_path(&url).map_err(|_| kuvo_os::given_path::REFUSAL)?.ok_or(kuvo_agents::permissions::NOT_ALLOWED)?;
                if self.secret.holds(&path) { return Err(secret_note(&path.to_string_lossy())); }
                self.resources.files("read", &[path]).await?;
            }
            "http" | "https" => self.resources.website(url.as_str()).await?,
            _ => return Ok(()),
        }
        Ok(())
    }
    // Listing tabs or loading files in a frame never prompts the user.
    pub fn held(&self, address: &str) -> bool {
        if !self.checks_addresses() { return false; }
        let Ok(mut url) = Url::parse(address) else { return false };
        url.set_fragment(None);
        match url.scheme() {
            "http" | "https" => self.resources.held("webfetch", &[url.into()]),
            "file" => local_file_path(&url).ok().flatten().is_none_or(|path| {
                self.resources.file_names("read", &[path])
                    .map_or(true, |names| self.resources.held("read", &names))
            }),
            _ => false,
        }
    }

    pub fn anywhere(&self) -> bool {
        self.anywhere
    }
    pub fn can_look_up(&self, path: &Path) -> bool {
        self.resources.check_path(path).is_ok()
    }
    pub fn allows(&self, action: &str, path: &Path) -> bool {
        self.can_look_up(path) && !self.secret.holds(path)
            && (self.anywhere
                || self.resources.approved_file(action, path)
                || real_target(path).is_some_and(|path| self.places.iter().any(|p| path.starts_with(p))))
    }
    /// The file `address` names that this conversation may not open: one of Kuvo's own secret
    /// files (for every conversation), or one outside its folder (for one that asks first).
    pub fn outside(&self, address: &str) -> Option<String> {
        let Ok(url) = Url::parse(address) else {
            return None;
        };
        if url.scheme() != "file" {
            return None;
        }
        // A file address on another host is never this computer's file: refuse it before any
        // path lookup (a Windows UNC path can touch the network).
        if !local_file_host(&url) {
            return Some(address.to_owned());
        }
        match url.to_file_path() {
            Ok(path) if self.allows("read", &path) => None,
            Ok(path) => Some(path.to_string_lossy().into_owned()),
            // (A host Chrome takes as this computer, `file://127.0.0.1/…`: its path is still looked at.)
            Err(_) => match file_path_of(&url) {
                Some(path) if !self.can_look_up(&path) || self.secret.holds(&path) => Some(path.to_string_lossy().into_owned()),
                _ if self.anywhere => None,
                _ => Some(url.path().into()),
            },
        }
    }
    /// Why `file` (from [`Self::outside`]) isn't opened, for the agent.
    pub fn refusal(&self, file: &str) -> String {
        if !self.can_look_up(Path::new(file)) || Url::parse(file).is_ok_and(|u| u.scheme() == "file" && !local_file_host(&u)) {
            kuvo_os::given_path::REFUSAL.to_owned()
        } else if self.secret.holds(Path::new(file)) {
            secret_note(file)
        } else {
            super::page::outside_note(file)
        }
    }
    /// Whether `file` is one of Kuvo's own secret files.
    pub fn is_secret(&self, file: &str) -> bool {
        self.can_look_up(Path::new(file)) && self.secret.holds(Path::new(file))
    }
}

/// Whether a `file:` address names this computer (including its WSL hosts). Any other host is refused
/// before its path is looked at.
pub(super) fn local_file_host(url: &Url) -> bool {
    if url.scheme() != "file" {
        return false;
    }
    url.host_str().is_none_or(|host| host.is_empty() || kuvo_os::given_path::wsl(host))
}

/// The file a `file:` address names, checked for a local host before looking its path up.
pub(super) fn local_file_path(url: &Url) -> Result<Option<PathBuf>, ()> {
    classify_file_url(url, file_path_of)
}

fn classify_file_url(
    url: &Url,
    path_of: impl FnOnce(&Url) -> Option<PathBuf>,
) -> Result<Option<PathBuf>, ()> {
    if url.scheme() != "file" {
        return Ok(None);
    }
    if !local_file_host(url) {
        return Err(());
    }
    let path = path_of(url);
    if path.as_deref().is_some_and(|p| kuvo_os::given_path::check(p, None).is_err()) {
        return Err(());
    }
    Ok(path)
}

/// The file a `file:` address names, whatever host it's written with (Chrome opens
/// `file://127.0.0.1/…` and `file://localhost/…` as this computer's files).
pub(super) fn file_path_of(url: &Url) -> Option<PathBuf> {
    if url.scheme() != "file" {
        return None;
    }
    url.to_file_path().ok().or_else(|| {
        let path = percent_encoding::percent_decode_str(url.path()).decode_utf8().ok()?;
        Some(PathBuf::from(path.into_owned()))
    })
}

/// Whether `url` reaches a loopback address or name.
pub(super) fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
        Some(url::Host::Ipv4(ip)) => ip.is_loopback() || ip.is_unspecified(),
        Some(url::Host::Ipv6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|ip| ip.is_loopback() || ip.is_unspecified())
        }
        None => false,
    }
}

/// Why one of Kuvo's own secret files isn't opened, in words for the agent and the person.
pub(super) fn secret_note(file: &str) -> String {
    format!("Not opened: {file} is one of Kuvo’s own private files (what keeps your vault, your sign-ins and your computers’ connections safe), which Kuvo’s browser never opens. Nothing else is affected.")
}

/// The page shown in its place: the same words, plainly.
pub(super) fn secret_page(file: &str) -> String {
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light dark\"><title>Can’t open this file</title><style>body{{font:15px/1.5 -apple-system,system-ui,sans-serif;max-width:560px;margin:15vh auto;padding:0 24px;color:CanvasText;background:Canvas}}h1{{font-size:20px;font-weight:600;margin:0 0 8px}}p{{margin:0 0 12px;opacity:.85}}code{{font:13px ui-monospace,monospace;word-break:break-all}}</style></head><body><h1>Kuvo’s browser can’t open this file</h1><p>It’s one of the private files Kuvo keeps for your Vault, sign-ins and computers.</p><p><code>{}</code></p></body></html>",
        escape(file)
    )
}
use crate::tool_access::real_target;
pub(super) fn outside_in_tree(tree: &Value, access: &Access) -> Option<String> {
    for address in [
        tree["frame"]["url"].as_str(),
        tree["frame"]["securityOrigin"].as_str(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(file) = access.outside(address) {
            return Some(file);
        }
    }
    for resource in tree["resources"].as_array().into_iter().flatten() {
        if resource["failed"] != true
            && resource["canceled"] != true
            && let Some(file) = resource["url"].as_str().and_then(|url| access.outside(url))
        {
            return Some(file);
        }
    }
    tree["childFrames"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|child| outside_in_tree(child, access))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_address_on_another_host_is_refused_before_its_path_is_looked_up() {
        let url = Url::parse("file://other.test/share/page.html").unwrap();
        let mut looked_up = false;
        let result = classify_file_url(&url, |_| {
            looked_up = true;
            Some(PathBuf::from("/share/page.html"))
        });
        assert!(result.is_err());
        assert!(!looked_up, "the path must not be looked up for another host");
        assert!(local_file_path(&url).is_err());
        assert!(local_file_path(&Url::parse("file:///work/page.html").unwrap()).unwrap().is_some());
        assert!(local_file_path(&Url::parse("file://127.0.0.1/work/page.html").unwrap()).is_err());
    }

    #[test]
    fn wsl_files_belong_to_this_computer() {
        for host in ["wsl$", "wsl.localhost"] {
            let url = Url::parse(&format!("file://{host}/Ubuntu/work/a.txt")).unwrap();
            assert!(local_file_host(&url));
        }
    }

    #[test]
    fn loopback_names_and_addresses_are_told_apart_from_other_hosts() {
        for address in [
            "http://localhost:8080/",
            "https://app.localhost/",
            "http://127.0.0.1/",
            "http://127.2.3.4/",
            "http://0.0.0.0/",
            "http://[::1]/",
            "http://[::]/",
            "http://[::ffff:127.0.0.1]/",
            "http://[::ffff:0.0.0.0]/",
        ] {
            assert!(is_loopback(&Url::parse(address).unwrap()), "{address}");
        }
        for address in ["https://example.com/", "http://localhost.example.com/"] {
            assert!(!is_loopback(&Url::parse(address).unwrap()), "{address}");
        }
    }
}
