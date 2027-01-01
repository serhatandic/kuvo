use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use kuvo_os::process::legacy_process_runs;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Grant, How, Item, Secret, Who};

#[derive(Clone, Default)]
pub(super) struct Identity {
    pub session: String,
    pub root: String,
    pub name: Option<String>,
    pub folder: Option<PathBuf>,
    pub bot: Option<Bot>,
    pub seat: bool,
    pub group: Option<String>,
    pub holder: Option<String>,
    pub ambiguous: bool,
    pub ssh_shared: bool,
}

#[derive(Clone)]
pub(super) struct Bot {
    pub id: String,
    pub name: String,
    pub session: String,
}

#[derive(Clone)]
pub(super) struct Reader {
    http: reqwest::Client,
    home: PathBuf,
    bots: PathBuf,
    engine: Arc<OnceLock<kuvo_engine::Engine>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Target {
    port: u16,
    password: Secret,
    #[serde(default)]
    pid: u32,
    #[serde(default)]
    format_version: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Session {
    id: String,
    title: Option<String>,
    #[serde(rename = "parentID")]
    parent_id: Option<String>,
    location: Option<Location>,
    directory: Option<PathBuf>,
    metadata: Option<Metadata>,
    model: Option<Value>,
    context_model: Option<Value>,
    /// The conversation's own rules (Ask First's, an Allow it was given).
    #[serde(default)]
    permissions: Option<Vec<Value>>,
    #[serde(default)]
    time: Value,
}

#[derive(Deserialize)]
struct Location {
    directory: Option<PathBuf>,
}

#[derive(Deserialize)]
struct Metadata {
    #[serde(default)]
    kuvo: Map<String, Value>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(default)]
    content: Vec<Block>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Block {
    #[serde(rename = "type")]
    kind: Option<String>,
    id: Option<String>,
    #[serde(rename = "callID")]
    call_id: Option<String>,
    name: Option<String>,
    state: Option<ToolState>,
}

#[derive(Deserialize)]
struct ToolState {
    #[serde(default)]
    status: String,
    input: Option<Value>,
}

impl Reader {
    pub(super) async fn taken_back(&self, session: &str, id: &str) -> Result<(), String> {
        if let Some(engine) = self.engine.get() {
            engine.taken_back(session, id, None).await?;
        }
        Ok(())
    }

    pub fn new(home: &Path, bots: &Path) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .expect("vault loopback HTTP client");
        Self {
            home: home.into(),
            http,
            bots: bots.into(),
            engine: Arc::new(OnceLock::new()),
        }
    }

    pub fn attach_engine(&self, engine: kuvo_engine::Engine) {
        let _ = self.engine.set(engine);
    }

    pub async fn ask_author(&self, id: &str, name: &str, args: &Value) -> Option<String> {
        self.engine.get()?.ask_author(id, name, args).await
    }

    pub async fn native_running(&self, id: &str) -> bool {
        let Some(engine) = self.engine.get() else {
            return false;
        };
        engine.running_sessions().contains(id)
    }

    /// For an OpenCode shared process, only the native engine's active
    /// conversation roots can identify its caller. Never infer it from cwd.
    pub async fn running_native_roots(&self) -> Vec<String> {
        let Some(engine) = self.engine.get() else {
            return Vec::new();
        };
        let Some(source) = engine.agent_source() else {
            return Vec::new();
        };
        let mut roots = std::collections::BTreeSet::new();
        for id in engine.running_sessions().iter() {
            if let Ok(Some(header)) = source.session(id).await
                && source.is_engine_tool_session(&Value::Object(header))
            {
                let caller = self.caller(id).await;
                if !caller.root.is_empty() {
                    roots.insert(caller.root);
                }
            }
        }
        roots.into_iter().collect()
    }

    async fn targets(&self) -> Vec<Target> {
        let run = self.home.join("run");
        tokio::task::spawn_blocking(move || {
            let read =
                |file| serde_json::from_slice::<Target>(&fs::read(run.join(file)).ok()?).ok();
            let engine = read("engine.json").filter(|record| record.port != 0);
            let bridge = read("bridge.json").filter(|record| {
                record.port != 0
                    && !record.password.expose().is_empty()
                    && record.format_version <= 1
                    && legacy_process_runs(record.pid, "kuvo-agents")
            });
            engine.into_iter().chain(bridge).collect()
        })
        .await
        .unwrap_or_default()
    }

    async fn at<T: serde::de::DeserializeOwned>(&self, target: &Target, path: &str) -> Option<T> {
        #[derive(Deserialize)]
        struct Answer<T> {
            data: T,
        }
        let response = self
            .http
            .get(format!("http://127.0.0.1:{}/{path}", target.port))
            .basic_auth("opencode", Some(target.password.expose()))
            .header("x-kuvo-route-version", "1")
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        if response
            .headers()
            .get("x-kuvo-route-version")
            .is_some_and(|version| version != "1")
        {
            return None;
        }
        Some(response.json::<Answer<T>>().await.ok()?.data)
    }

    async fn session(&self, targets: &[Target], id: &str) -> Option<Session> {
        if let Some(engine) = self.engine.get()
            && let Ok(value) = engine.work_engine().session_data(id).await
            && let Ok(session) = serde_json::from_value::<Session>(value)
        {
            return Some(session);
        }
        let id = percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC);
        let route = format!("api/session/{id}");
        for target in targets {
            if let Some(found) = self
                .at::<Session>(target, &route)
                .await
                .filter(|session| !session.id.is_empty())
            {
                return Some(found);
            }
        }
        None
    }

    pub async fn caller(&self, id: &str) -> Identity {
        if !session_id(id) {
            return Identity::default();
        }
        let targets = self.targets().await;
        let mut session = self.session(&targets, id).await;
        let ssh_shared = session.as_ref().and_then(|session| session.context_model.as_ref().or(session.model.as_ref())).and_then(|model| model["providerID"].as_str()).and_then(kuvo_agents::accounts::Provider::of_model).is_some_and(|provider| matches!(provider.kind, kuvo_agents::accounts::AgentKind::OpenCode | kuvo_agents::accounts::AgentKind::Antigravity));
        for _ in 0..5 {
            let Some(above) = session.as_ref().and_then(Session::above) else {
                break;
            };
            if let Some(root) = self.session(&targets, above).await {
                session = Some(root);
            }
        }
        let Some(session) = session else {
            return Identity {
                session: id.into(),
                root: id.into(),
                ..Identity::default()
            };
        };
        let unsure = session.above().is_some();
        let kuvo = session.metadata.as_ref().map(|value| &value.kuvo);
        let seat = kuvo_engine::old_seat::marked(
            kuvo.and_then(|notes| notes.get(kuvo_engine::old_seat::NOTE)),
        );
        let group = seat.and_then(kuvo_engine::old_seat::group).map(str::to_owned);
        let seat_bot = seat.and_then(kuvo_engine::old_seat::bot).map(str::to_owned);
        let work_bot = kuvo
            .and_then(|notes| notes.get("by"))
            .filter(|by| by.get("name").is_some_and(Value::is_string))
            .and_then(|by| by.get("bot"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let bots = self.bots.clone();
        let root = session.id.clone();
        let is_seat = seat.is_some();
        let bot = tokio::task::spawn_blocking(move || {
            if is_seat {
                return seat_bot.as_deref().and_then(|id| Bot::read(&bots, id));
            }
            fs::read_dir(&bots)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|entry| Bot::read(&bots, entry.file_name().to_str()?))
                .find(|bot| bot.session == root)
                .or_else(|| work_bot.as_deref().and_then(|id| Bot::read(&bots, id)))
        })
        .await
        .unwrap_or_default();
        Identity {
            session: id.into(),
            root: session.id,
            name: session.title.filter(|title| !title.is_empty()),
            folder: session
                .location
                .and_then(|location| location.directory)
                .or(session.directory)
                .filter(|folder| !folder.as_os_str().is_empty())
                .map(normalize),
            bot,
            seat: is_seat || unsure,
            group,
            holder: None,
            ambiguous: false,
            ssh_shared,
        }
    }

    /// The conversation as it's kept, with what its mode and rules are told from
    /// (`session_rules::mode`); none where it can't be read.
    pub async fn conduct(&self, id: &str) -> Option<Value> {
        if !session_id(id) {
            return None;
        }
        let targets = self.targets().await;
        let session = self.session(&targets, id).await?;
        Some(serde_json::json!({"id": id, "parentID": session.parent_id, "time": session.time, "permissions": session.permissions, "metadata": {"kuvo": session.metadata.map(|notes| notes.kuvo)}}))
    }

    pub async fn calling(&self, id: &str, tools: &[&str], args: Option<&Value>) -> Option<String> {
        if !session_id(id) {
            return None;
        }
        if let Some(engine) = self.engine.get()
            && let Some(source) = engine.agent_source()
        {
            match source.session(id).await {
                Ok(Some(_)) => {
                    // Known native sessions never fall through to a retained
                    // legacy transcript if current proof is absent or ambiguous.
                    for name in tools {
                        let call = match args {
                            Some(args) => engine.active_tool(id, name, args).await,
                            None => engine.active_tool_named(id, name).await,
                        };
                        if let Some(call) = call.and_then(|active| active.call) {
                            return Some(format!("{id}\0{}\0{}", call.0, call.1));
                        }
                    }
                    return None;
                }
                Err(_) => return None,
                Ok(None) => {}
            }
        }
        let route = format!("api/session/{id}/message?limit=6&order=desc");
        for target in self.targets().await {
            let Some(page) = self.at::<Vec<Message>>(&target, &route).await else {
                continue;
            };
            for (at, message) in page.into_iter().enumerate() {
                for (place, block) in message.content.into_iter().enumerate() {
                    if block.kind.as_deref() != Some("tool")
                        || !block.name.is_some_and(|name| {
                            tools.iter().any(|tool| kuvo_store::own_tools::calls(&name, tool))
                        })
                    {
                        continue;
                    }
                    let Some(state) = block
                        .state
                        .filter(|state| matches!(state.status.as_str(), "running" | "pending"))
                    else {
                        continue;
                    };
                    if args.is_none_or(|args| {
                        json_equal(
                            args,
                            &state.input.unwrap_or_else(|| Value::Object(Map::new())),
                        )
                    }) {
                        let call = block
                            .call_id
                            .or(block.id)
                            .unwrap_or_else(|| format!("{at}.{place}"));
                        return Some(format!("{id}\0{call}"));
                    }
                }
            }
        }
        None
    }
}

impl Session {
    fn above(&self) -> Option<&str> {
        self.parent_id
            .as_deref()
            .or_else(|| self.metadata.as_ref()?.kuvo.get("engineFor")?.as_str())
            .filter(|above| !above.is_empty())
    }
}

impl Bot {
    pub fn read(bots: &Path, id: &str) -> Option<Self> {
        if !id
            .strip_prefix("bot_")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return None;
        }
        #[derive(Deserialize)]
        struct Description {
            kuvo: u64,
            id: String,
            name: String,
        }
        let folder = bots.join(id);
        let description: Description =
            serde_json::from_slice(&fs::read(folder.join("bot.json")).ok()?).ok()?;
        let session = fs::read_to_string(folder.join("session")).ok()?;
        let session = session.trim();
        if description.kuvo != 1 || description.id != id || session.is_empty() {
            return None;
        }
        Some(Self {
            id: description.id,
            name: description.name,
            session: session.into(),
        })
    }
}

impl Identity {
    pub fn grant(&self, item: &Item, grants: &[Grant], even_seat: bool) -> Option<How> {
        if !item.for_agents() { return None; }
        let mut selected: Option<(u8, How)> = None;
        for grant in grants.iter().filter(|grant| grant.item == item.id) {
            let specificity = match &grant.who {
                Who::Everyone { everyone: true } => Some(0),
                Who::Bots { bots: true } if self.bot.is_some() || self.holder.is_some() => Some(1),
                Who::Bot { bot } if !self.ambiguous && self.bot.as_ref().is_some_and(|you| you.id == *bot) => Some(2),
                Who::Project { project } if !self.ambiguous && self.folder.as_ref().is_some_and(|folder| {
                    let project = Path::new(project);
                    folder == project || project.parent().is_some() && kuvo_os::files::folder_holds(project, folder)
                }) => Some(2),
                // An ambiguous shared holder may use an unscoped grant, but
                // cannot bypass a narrower Ask that could apply to this call.
                Who::Bot { .. } | Who::Project { .. } if self.ambiguous && grant.how == How::Ask => Some(2),
                _ => None,
            };
            let Some(specificity) = specificity else { continue };
            let how = if self.seat && !even_seat { How::Ask } else { grant.how };
            if selected.is_none_or(|(old, old_how)| specificity > old || (specificity == old && old_how == How::Own && how == How::Ask)) {
                selected = Some((specificity, how));
            }
        }
        selected.map(|(_, how)| how)
    }

    pub fn ambiguous_ssh_reason(item: &Item, grants: &[Grant]) -> String {
        let scope = grants.iter().filter(|grant| grant.item == item.id).find_map(|grant| match &grant.who {
            Who::Bot { bot } => Some(format!("bot {bot}")),
            Who::Project { project } => Some(format!("project {project}")),
            _ => None,
        });
        scope.map_or_else(|| "This agent can't prove which conversation is asking for this key.".into(), |scope| format!("This key is limited to {scope}, and this agent can't prove which conversation is asking."))
    }

    pub fn always_for(&self, account: &Path) -> Option<Who> {
        if self.seat {
            return None;
        }
        if let Some(bot) = &self.bot {
            return Some(Who::Bot {
                bot: bot.id.clone(),
            });
        }
        let folder = self
            .folder
            .as_ref()
            .filter(|folder| *folder != account && folder.parent().is_some())?;
        Some(Who::Project {
            project: folder.to_str()?.into(),
        })
    }
}

fn session_id(id: &str) -> bool {
    (1..=100).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub(super) fn normalize(path: PathBuf) -> PathBuf {
    let path = std::path::absolute(&path).unwrap_or(path);
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => (),
            part => out.push(part.as_os_str()),
        }
    }
    out
}

fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(key, value)| b.get(key).is_some_and(|b| json_equal(value, b)))
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| json_equal(a, b))
        }
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => a == b,
    }
}

impl super::Resident {
    pub fn attach_engine(&self, engine: kuvo_engine::Engine) {
        self.broker.reader.attach_engine(engine.clone());
        let resident = self.me.clone();
        let mut changes = self.broker.asks.events();
        // No task holds the resident alive between rounds. A late answer survives
        // another restart as an informational message, until the engine accepts it.
        tokio::spawn(async move {
            loop {
                let Some(here) = resident.upgrade() else { return; };
                changes.borrow_and_update();
                here.deliver_vault_answers(&engine).await;
                let pending = !here.broker.asks.deliveries().is_empty();
                drop(here);
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { return; },
                    _ = tokio::time::sleep(Duration::from_secs(2)), if pending => {},
                }
            }
        });
    }

    async fn deliver_vault_answers(&self, engine: &kuvo_engine::Engine) {
        let book = &self.broker.asks;
        let Some(wake) = engine.agents_wake_engine() else { return; };
        for (ask, text) in book.deliveries() {
            let Some(session) = ask.session.as_deref() else { continue; };
            let card = book.landed(&ask);
            let line = format!("{}: {}", card["title"].as_str().unwrap_or_default(), card["words"].as_str().unwrap_or_default());
            if wake.tell_answer(kuvo_engine::LateAnswer {
                session,
                ask: &ask.id,
                again: "",
                asked: serde_json::json!(ask.at),
                told: &text,
                line: &line,
                card: Some(&card),
            }).await.is_ok() {
                let _ = book.remove(&ask.id, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project's permission opens nothing in a folder that only differs in its letters' case: not
    /// where the disk tells the two apart, and not where one of them isn't there.
    #[test]
    fn a_projects_permission_never_reaches_another_folder_by_letter_case() {
        let root = tempfile::tempdir().unwrap();
        let (granted, other) = (root.path().join("App"), root.path().join("app"));
        std::fs::create_dir_all(granted.join("src")).unwrap();
        let one = other.exists();
        let item: Item = serde_json::from_value(serde_json::json!({
            "id": "v_1", "name": "Key", "kind": "key", "sites": [], "fields": [], "created": 1, "changed": 1
        })).unwrap();
        let grants = |folder: &Path| -> Vec<Grant> {
            vec![serde_json::from_value(serde_json::json!({ "item": "v_1", "who": { "project": folder }, "how": "own", "at": 1 })).unwrap()]
        };
        let may = |folder: PathBuf, granted: &Path| {
            Identity { folder: Some(folder), ..Identity::default() }.grant(&item, &grants(granted), false).is_some()
        };
        assert!(may(granted.clone(), &granted) && may(granted.join("src"), &granted));
        // Its other spelling is the same folder only where the disk says so.
        assert_eq!(may(other.clone(), &granted), one);
        assert_eq!(may(other.join("src"), &granted), one);
        if !one {
            std::fs::create_dir_all(other.join("src")).unwrap();
            assert!(!may(other.clone(), &granted) && !may(other.join("src"), &granted) && !may(granted.clone(), &other));
        }
        let gone = root.path().join("Gone");
        assert!(!may(root.path().join("gone"), &gone) && !may(root.path().join("gone/src"), &gone));
    }
}
