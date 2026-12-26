//! The resources of one Kuvo tool call. The server's approval for a tool
//! name doesn't settle the separate question about its files or address.
use kuvo_agents::permissions::{Decision, NOT_ALLOWED, Resources, external_directory_pattern};
use kuvo_engine::Engine;
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;
use url::Url;

#[derive(Clone)]
pub struct ToolAccess {
    rules: Arc<Resources>,
    approved: Arc<tokio::sync::Mutex<Vec<(String, Vec<String>)>>>,
    confirmed: bool,
    engine: Engine,
    root: String,
    caller: String,
    cancel: CancellationToken,
}

impl ToolAccess {
    pub async fn new(
        home: &Path,
        engine: &Engine,
        header: &Value,
        caller: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        let rules = Resources::load(home, header)
            .await
            .map_err(|_| "Kuvo couldn’t check Settings › Permissions.")?;
        let root = header["id"].as_str().unwrap_or_default();
        Ok(Self {
            approved: Default::default(),
            confirmed: false,
            rules: Arc::new(rules),
            engine: engine.clone(),
            root: root.into(),
            caller: caller.unwrap_or(root).into(),
            cancel: cancel.clone(),
        })
    }

    /// A proposal or project card names the operation and its source. Its answer
    /// settles Ask, but a Never added while it waited must still stop it.
    pub fn confirmed(mut self) -> Self {
        self.confirmed = true;
        self
    }

    pub(crate) fn root(&self) -> Option<&str> {
        (!self.root.is_empty()).then_some(&self.root)
    }

    pub fn holds(&self, action: &str) -> bool {
        self.rules.holds(action)
    }

    // One step may visit several addresses on a site (for instance a
    // redirect). A different origin or a different Ask needs its own answer.
    fn same_request(&self, action: &str, before: &[String], now: &[String]) -> bool {
        if before == now {
            return true;
        }
        if action != "webfetch" {
            return false;
        }
        let ([first], [next]) = (before, now) else { return false };
        let (Ok(a), Ok(b)) = (Url::parse(first), Url::parse(next)) else { return false };
        let asks = self.rules.asks_for(action, first);
        a.origin() == b.origin() && !asks.is_empty() && asks == self.rules.asks_for(action, next)
    }

    pub async fn check(&self, action: &str, names: Vec<String>) -> Result<(), String> {
        if names.is_empty() {
            return Ok(());
        }
        let folders = if self.holds("external_directory") && action == "read" {
            self.approved
                .lock()
                .await
                .iter()
                .filter(|(key, _)| key == "external_directory")
                .flat_map(|(_, names)| names.iter().cloned())
                .collect()
        } else {
            Vec::new()
        };
        match self.rules.with_folders(action, &names, &folders) {
            None => Ok(()),
            Some(Decision::Deny) => Err(NOT_ALLOWED.into()),
            Some(Decision::Ask) if self.confirmed => Ok(()),
            Some(Decision::Ask) => {
                let mut approved = self.approved.lock().await;
                if approved
                    .iter()
                    .any(|(key, resources)| key == action && self.same_request(action, resources, &names))
                {
                    return Ok(());
                }
                let source = self.engine.agent_source().ok_or(NOT_ALLOWED)?;
                let allowed = source
                    .approve_resource(
                        &self.root,
                        &self.caller,
                        action,
                        names.clone(),
                        self.cancel.clone(),
                    )
                    .await
                    .map_err(|_| "Kuvo couldn’t ask about this step.")?;
                if allowed && !self.cancel.is_cancelled() {
                    approved.push((action.into(), names));
                    Ok(())
                } else {
                    Err(NOT_ALLOWED.into())
                }
            }
        }
    }

    pub(crate) fn held(&self, action: &str, names: &[String]) -> bool {
        self.rules.decision(action, names).is_some()
            && !self.approved.try_lock().is_ok_and(|approved| {
                approved
                    .iter()
                    .any(|(key, resources)| key == action && self.same_request(action, resources, names))
            })
    }

    pub(crate) fn approved_file(&self, action: &str, path: &Path) -> bool {
        self.approved.try_lock().is_ok_and(|approved| {
            approved.iter().any(|(key, resources)| {
                key == action && resources.iter().any(|name| Path::new(name) == path)
            })
        })
    }

    pub(crate) fn check_path(&self, path: &Path) -> Result<(), String> {
        kuvo_os::given_path::check(path, Some(self.rules.directory())).map_err(|e| e.to_string())
    }

    pub(crate) fn file_names(&self, action: &str, paths: &[PathBuf]) -> Result<Vec<String>, String> {
        for path in paths {
            self.check_path(path)?;
        }
        if !self.holds(action) && !self.holds("external_directory") {
            return Ok(vec![]);
        }
        let mut names = Vec::new();
        for path in paths {
            names.push(path.to_string_lossy().into_owned());
            if let Some(real) = real_target(path).filter(|real| real != path) {
                names.push(real.to_string_lossy().into_owned());
            }
        }
        Ok(names)
    }

    pub async fn files(&self, action: &str, paths: &[PathBuf]) -> Result<(), String> {
        self.check(action, self.file_names(action, paths)?).await
    }

    pub async fn folder(&self, folder: &Path) -> Result<(), String> {
        self.check_path(folder)?;
        if !self.holds("external_directory") {
            return Ok(());
        }
        let mut names = Vec::new();
        for path in [Some(folder.to_owned()), real_target(folder)]
            .into_iter()
            .flatten()
        {
            if kuvo_agents::permissions::folder_outside(self.rules.directory(), &path) {
                let pattern = external_directory_pattern(&path);
                if !names.contains(&pattern) {
                    names.push(pattern);
                }
            }
        }
        self.check("external_directory", names).await
    }

    pub async fn website(&self, address: &str) -> Result<(), String> {
        if !self.holds("webfetch") {
            return Ok(());
        }
        let mut names = vec![address.to_owned()];
        if let Ok(mut url) = Url::parse(address) {
            let _ = url.set_password(None);
            let _ = url.set_username("");
            if url.scheme() == "ssh" {
                if let Some(host) = url.host_str() {
                    names.push(host.to_owned());
                }
            } else if url.as_str() != address {
                names.push(url.into());
            }
        } else if let Some((_, rest)) = address.split_once('@') {
            if let Some((host, _)) = rest.split_once(':') {
                names.push(host.to_owned());
            }
        }
        self.check("webfetch", names).await
    }
}

/// Also resolve links for a destination that doesn't exist yet.
pub(crate) fn real_target(path: &Path) -> Option<PathBuf> {
    let mut place = path;
    let mut parts = Vec::new();
    loop {
        if let Ok(mut real) = place.canonicalize() {
            for part in parts.iter().rev() {
                real.push(part);
            }
            return Some(real);
        }
        parts.push(place.file_name()?);
        place = place.parent()?;
    }
}

#[tokio::test]
async fn file_rules_refuse_unknown_shares_even_when_no_card_is_needed() {
    let home = tempfile::tempdir().unwrap();
    let engine = Engine::new(home.path().to_owned(), Default::default()).unwrap();
    let access = ToolAccess::new(home.path(), &engine, &Value::Null, None, &CancellationToken::new())
        .await.unwrap();
    let path = PathBuf::from(r"\\server\share\file");
    let refused = Err(kuvo_os::given_path::REFUSAL.to_owned());
    assert_eq!(access.files("read", std::slice::from_ref(&path)).await, refused);
    assert_eq!(access.folder(&path).await, refused);
    assert_eq!(access.files("edit", &[home.path().join("file")]).await, Ok(()));
}
