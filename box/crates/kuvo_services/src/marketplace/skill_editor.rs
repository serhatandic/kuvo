//! The skill editor is a durable, unsaved package on the computer being used to write it.
//! Only Save changes the signed Marketplace library.
use super::*;
use crate::skills::{
    names::is_relative_file,
    store::{SKILL_FILE_LIMIT, SKILL_MAX_FILES, pack_file},
};
use kuvo_engine::{AgentPrompt, AgentSessionSource, NewAgentSession};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex as AsyncMutex, watch};
use unicode_normalization::UnicodeNormalization;

type Answer = (u16, Value);
type Checked<T> = Result<T, Answer>;

#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct Content {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) instructions: String,
    pub(super) files: Vec<SkillFile>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Held {
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    content: Content,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<Content>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<Value>,
    state: String,
    version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    front: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<String>,
}

struct Run {
    session: String,
    token: String,
    key: String,
    cancel: tokio_util::sync::CancellationToken,
    shared_engine: bool,
}

pub struct Editor {
    home: PathBuf,
    root: PathBuf,
    lock: AsyncMutex<()>,
    changed: watch::Sender<u64>,
    runs: Mutex<HashMap<String, Run>>,
    restricted: Mutex<HashSet<String>>,
    agents: std::sync::OnceLock<Arc<dyn AgentSessionSource>>,
}

impl Editor {
    pub fn new(home: &Path) -> Self {
        let root = home.join("box/marketplace/skill-drafts-v1");
        let restricted = if plain_store_root(home, &root.join("runs")) {
            kuvo_store::files::list_of(&root.join("runs"))
        } else {
            Vec::new()
        }
        .into_iter()
        .filter_map(|name| name.into_string().ok())
        .filter(|name| valid_session(name) && root.join("runs").join(name).join("owner").is_file())
        .collect();
        Self {
            home: home.to_owned(),
            root,
            lock: AsyncMutex::new(()),
            changed: watch::channel(0).0,
            runs: Mutex::new(HashMap::new()),
            restricted: Mutex::new(restricted),
            agents: Default::default(),
        }
    }

    pub fn set_agents(self: &Arc<Self>, agents: Arc<dyn AgentSessionSource>) {
        let _ = self.agents.set(agents.clone());
        // A restart cannot continue an old draft: revoke its tool capability,
        // retain the editor text, and retire the otherwise hidden session.
        let editor = self.clone();
        tokio::spawn(async move {
            if let Ok(rows) = agents.inventory().await {
                for row in rows {
                    let Some(id) = row
                        .header
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|id| valid_session(id))
                    else {
                        continue;
                    };
                    let Some(key) = row
                        .header
                        .get("metadata")
                        .and_then(|m| m["kuvo"]["skillDraft"].as_str())
                    else {
                        continue;
                    };
                    let Some(dir) = row
                        .header
                        .get("location")
                        .and_then(|l| l["directory"].as_str())
                    else {
                        continue;
                    };
                    let active = editor
                        .runs
                        .lock()
                        .unwrap()
                        .values()
                        .any(|r| r.session == id);
                    let folder = editor.root.join("runs").join(id);
                    let marker = folder.join("owner");
                    let owned = plain_store_root(&editor.home, &folder)
                        && folder
                            .canonicalize()
                            .ok()
                            .is_some_and(|path| Path::new(dir).canonicalize().ok() == Some(path))
                        && std::fs::symlink_metadata(&marker)
                            .is_ok_and(|m| kuvo_store::skills::real_file(&m) && m.len() <= 128)
                        && kuvo_store::files::text_of(&marker).as_deref() == Some(key);
                    if active || !owned {
                        continue;
                    }
                    editor.restricted.lock().unwrap().insert(id.into());
                    let _ = agents.interrupt(id, false).await;
                    if agents.delete(id).await.is_ok()
                        && agents.confirm_deleted(id).await.is_ok_and(|gone| gone)
                    {
                        editor.restricted.lock().unwrap().remove(id);
                        let _ = kuvo_store::files::remove_tree_synced(&folder);
                    }
                }
            }
        });
    }

    fn file(&self, key: &str) -> PathBuf {
        self.root.join(format!("{key}.json"))
    }

    fn ensure_root(&self, key: &str) -> Checked<()> {
        if !plain_store_root(&self.home, &self.root)
            || std::fs::symlink_metadata(self.file(key))
                .is_ok_and(|m| !kuvo_store::skills::real_file(&m))
        {
            return Err(no(409, "The draft folder points outside Kuvo’s own files."));
        }
        Ok(())
    }

    fn read(&self, key: &str) -> Checked<Option<Held>> {
        self.ensure_root(key)?;
        let raw = kuvo_store::files::read(&self.file(key)).map_err(disk)?;
        let Some(raw) = raw else { return Ok(None) };
        let mut draft: Held = serde_json::from_slice(&raw).map_err(disk)?;
        if draft.state == "drafting" && !self.runs.lock().unwrap().contains_key(key) {
            draft.state = "stopped".into();
            draft.run_id = None;
            draft.problem = Some("Drafting was interrupted. Your draft is still here.".into());
            self.write(key, &mut draft)?;
        }
        Ok(Some(draft))
    }

    fn write(&self, key: &str, draft: &mut Held) -> Checked<()> {
        self.ensure_root(key)?;
        draft.version = super::random_uuid_v4();
        let bytes = serde_json::to_vec(draft).map_err(disk)?;
        kuvo_store::files::write_atomic(&self.file(key), &bytes).map_err(disk)?;
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
        Ok(())
    }

    fn discard(&self, key: &str) -> Checked<()> {
        self.ensure_root(key)?;
        kuvo_store::files::remove_file_synced(&self.file(key)).map_err(disk)?;
        self.changed.send_modify(|n| *n = n.wrapping_add(1));
        Ok(())
    }

    pub fn stop_all(&self) {
        for (_, run) in self.runs.lock().unwrap().drain() {
            run.cancel.cancel();
        }
    }

    fn stop_run(&self, key: &str) {
        if let Some(run) = self.runs.lock().unwrap().remove(key) {
            run.cancel.cancel();
            if let Some(agents) = self.agents.get().cloned() {
                tokio::spawn(async move {
                    let _ = agents.interrupt(&run.session, false).await;
                });
            }
        }
    }

    async fn start_drafting(self: &Arc<Self>, key: &str, d: &mut Held, b: &Value) -> Checked<()> {
        let agents = self
            .agents
            .get()
            .cloned()
            .ok_or_else(|| no(503, "The drafting agent isn’t available on this computer."))?;
        let request = opt(b, "request")
            .filter(|s| !s.trim().is_empty() && s.len() <= 64 * 1024)
            .ok_or_else(|| no(400, "Describe what the skill should teach an agent."))?;
        let model = b
            .get("model")
            .cloned()
            .or_else(|| d.model.clone())
            .filter(|m| {
                m["id"].as_str().is_some_and(|s| !s.is_empty())
                    && m["providerID"].as_str().is_some_and(|s| !s.is_empty())
            })
            .ok_or_else(|| no(400, "Choose a model on this computer."))?;
        let provider = model["providerID"].as_str().unwrap_or_default();
        let kind = kuvo_agents::accounts::Provider::of_model(provider)
            .filter(|_| provider.len() <= 128)
            .ok_or_else(|| no(400, "Choose a coding agent on this computer."))?
            .kind;
        if opt(b, "agent").is_some_and(|a| a != kind.name() && a != kind.display_name()) {
            return Err(no(400, "Choose a model for the selected agent."));
        }
        let id = model["id"]
            .as_str()
            .filter(|id| id.len() <= 256)
            .ok_or_else(|| no(400, "Choose a model."))?;
        let mut chosen = json!({"providerID":provider,"id":id});
        if let Some(variant) = model["variant"].as_str().filter(|v| v.len() <= 128) {
            chosen["variant"] = json!(variant);
        }
        let model = chosen;
        let agent = kind.display_name().to_owned();
        package(&d.content, &d.front)?;
        let session = kuvo_agents::session_store::SessionStore::make_id("ses").map_err(disk)?;
        let message = kuvo_agents::session_store::SessionStore::make_id("msg").map_err(disk)?;
        let token = super::random_uuid_v4();
        let directory = self.root.join("runs").join(&session);
        if !plain_store_root(&self.home, &directory) {
            return Err(no(409, "The draft folder points outside Kuvo’s own files."));
        }
        let mut events = agents
            .events()
            .ok_or_else(|| no(503, "Drafting events aren’t available on this computer."))?;
        kuvo_store::files::write_atomic(&directory.join("owner"), key.as_bytes()).map_err(disk)?;
        d.before = Some(d.content.clone());
        d.agent = Some(agent);
        d.model = Some(model.clone());
        d.state = "drafting".into();
        d.run_id = Some(super::random_uuid_v4());
        d.problem = None;
        let cancel = tokio_util::sync::CancellationToken::new();
        self.restricted.lock().unwrap().insert(session.clone());
        self.runs.lock().unwrap().insert(
            key.into(),
            Run {
                session: session.clone(),
                token: token.clone(),
                key: key.into(),
                cancel: cancel.clone(),
                shared_engine: kind == kuvo_agents::accounts::AgentKind::OpenCode,
            },
        );
        if let Err(e) = self.write(key, d) {
            self.stop_run(key);
            self.restricted.lock().unwrap().remove(&session);
            let _ = kuvo_store::files::remove_tree_synced(&directory);
            return Err(e);
        }
        let editor = self.clone();
        let key = key.to_owned();
        let current = view(d, true);
        let current = json!({"name":current["name"],"description":current["description"],"instructions":current["instructions"],"files":current["files"]});
        let prompt = format!(
            "Write an unsaved Agent Skill in the editor using the skill_draft MCP tool. Do not edit files, run commands, ask questions, or save/install anything. Give a lowercase hyphenated name, a description of when agents use it, and Markdown instructions. Call skill_draft with token {token}, sending complete replacements for selected fields; make several calls as you draft so the editor updates. Optional files are text entries with path and text. Finish when the draft is ready. Current editor content: {current}\nUser request: {request}"
        );
        tokio::spawn(async move {
            let created = agents.create(NewAgentSession {
                    id:session.clone(),directory:directory.to_string_lossy().into_owned(),agent:Some("build".into()),model,
                    title:Some("Draft a skill".into()),
                    permissions:Some(json!([{"action":"*","resource":"*","effect":"deny"},{"action":kuvo_store::own_tools::named("skill_draft"),"resource":"*","effect":"allow"}])),
                    metadata:json!({"kuvo":{"skillDraft":key}}).as_object().unwrap().clone(),
                }).await;
            let admitted = match created {
                Ok(_) if !cancel.is_cancelled() => agents
                    .prompt(
                        &session,
                        AgentPrompt {
                            id: message,
                            text: prompt,
                            metadata: None,
                        },
                    )
                    .await
                    .map_err(|e| e.to_string()),
                Ok(_) => Err("Drafting stopped.".into()),
                Err(e) => Err(e.to_string()),
            };
            let run =
                async {
                    admitted?;
                    loop {
                        match events.recv().await {
                            Ok(e) if e.session == session => match e.kind {
                                "session.execution.succeeded" | "session.idle" => return Ok(()),
                                "session.execution.failed"
                                | "session.execution.interrupted"
                                | "permission.asked"
                                | "form.created" => {
                                    return Err("The agent couldn’t finish drafting.".into());
                                }
                                _ => {}
                            },
                            Ok(_) => {}
                            Err(kuvo_engine::NotHeard::Missed) => {
                                // The session's durable idle time is set only after
                                // a turn ends; a missed feed event doesn't leave a
                                // completed draft spinning indefinitely.
                                if agents.session(&session).await.ok().flatten().is_some_and(
                                    |header| {
                                        header.get("time").is_some_and(|t| {
                                            t["idle"].as_u64().is_some_and(|n| n > 0)
                                        })
                                    },
                                ) {
                                    return Ok(());
                                }
                            }
                            Err(kuvo_engine::NotHeard::Closed) => {
                                return Err("The drafting agent disconnected.".into());
                            }
                        }
                    }
                };
            let result: Result<(), String> = tokio::select! {
                res = tokio::time::timeout(Duration::from_secs(600),run) => res.unwrap_or_else(|_| Err("Drafting took too long. Your draft is still here.".into())),
                _ = cancel.cancelled() => Err("Drafting stopped.".into())
            };
            {
                let _guard = editor.lock.lock().await;
                let active = editor
                    .runs
                    .lock()
                    .unwrap()
                    .get(&key)
                    .is_some_and(|r| r.token == token);
                if active {
                    // Read while the run still exists, then revoke its token.
                    let draft = editor.read(&key);
                    editor.runs.lock().unwrap().remove(&key);
                    if let Ok(Some(mut d)) = draft {
                        d.run_id = None;
                        d.state = if result.is_ok()
                            && d.before.as_ref().is_some_and(|before| {
                                serde_json::to_value(before).ok()
                                    != serde_json::to_value(&d.content).ok()
                            }) {
                            "drafted"
                        } else {
                            "stopped"
                        }
                        .into();
                        d.problem = result.err().or_else(|| {
                            (d.state == "stopped")
                                .then(|| "The agent did not write a draft. Try again.".into())
                        });
                        let _ = editor.write(&key, &mut d);
                    }
                }
            }
            let _ = agents.interrupt(&session, false).await;
            if agents.delete(&session).await.is_ok()
                && agents
                    .confirm_deleted(&session)
                    .await
                    .is_ok_and(|gone| gone)
            {
                editor.restricted.lock().unwrap().remove(&session);
                let _ = kuvo_store::files::remove_tree_synced(&directory);
            }
        });
        Ok(())
    }

    pub fn tool_definition() -> Value {
        json!({"name":"skill_draft","description":"Write fields into the current unsaved skill draft. Send complete replacements, not deltas. Call more than once to show progress. Never save the skill.",
            "inputSchema":{"type":"object","required":["token"],"additionalProperties":false,
                "properties":{"token":{"type":"string"},"name":{"type":"string"},"description":{"type":"string"},"instructions":{"type":"string"},
                    "files":{"type":"array","items":{"type":"object","required":["path","text"],"properties":{"path":{"type":"string"},"text":{"type":"string"}}}}}}})
    }

    pub fn has_run(&self, session: Option<&str>) -> bool {
        session.is_some_and(|id| self.restricted.lock().unwrap().contains(id))
    }

    pub async fn tool(
        &self,
        session: Option<&str>,
        session_bound: bool,
        args: &Value,
    ) -> Result<(), String> {
        if !args.as_object().is_some_and(|object| {
            object.keys().all(|k| {
                matches!(
                    k.as_str(),
                    "token" | "name" | "description" | "instructions" | "files"
                )
            }) && object.len() > 1
        }) {
            return Err("Send one or more skill fields through skill_draft.".into());
        }
        let _guard = self.lock.lock().await;
        let key = {
            let runs = self.runs.lock().unwrap();
            runs.values()
                .find(|r| {
                    (Some(r.session.as_str()) == session || !session_bound && r.shared_engine)
                        && Some(r.token.as_str()) == args["token"].as_str()
                })
                .map(|r| r.key.clone())
        }
        .ok_or("This drafting turn is no longer active.")?;
        let mut held = self
            .read(&key)
            .map_err(words)?
            .ok_or("This draft was discarded.")?;
        patch_content(&mut held.content, args).map_err(words)?;
        if let Some(files) = args.get("files") {
            let list = files.as_array().ok_or("Files must be a list.")?;
            // Sending files replaces the editable text attachments; binary ones stay.
            held.content.files.retain(|f| file_text(f).is_none());
            for f in list {
                let path = f["path"].as_str().ok_or("Give each file a path.")?;
                let text = f["text"]
                    .as_str()
                    .filter(|s| !s.contains('\0'))
                    .ok_or("Give each file text.")?;
                if !portable_path(path) || path.eq_ignore_ascii_case("SKILL.md") {
                    return Err("Choose a file inside the skill, other than SKILL.md.".into());
                }
                if held.content.files.iter().any(|f| f.path == path) {
                    return Err("A file already uses that path.".into());
                }
                held.content.files.push(pack_file(path, text.as_bytes()));
            }
        }
        package(&held.content, &held.front).map_err(words)?;
        self.write(&key, &mut held).map_err(words)
    }
}

/// How an older skill's sharing went.
pub(super) enum Adoption {
    /// In the shared library (or nothing left to share).
    Shared,
    /// These computers have a different skill by its name: this one keeps its own.
    Different(Vec<String>),
    /// Waiting for a computer or the main computer: tried again.
    Later(Answer),
    /// It can't be shared as it is.
    Refused(Answer),
}

#[derive(Default)]
struct NameAnswers {
    taken: Vec<String>,
    unchecked: Vec<String>,
    away: Vec<String>,
}

impl NameAnswers {
    fn words(&self, name: &str) -> String {
        let unchecked: Vec<&str> =
            self.unchecked.iter().chain(&self.away).map(String::as_str).collect();
        if !self.taken.is_empty() {
            format!("There’s a skill called {name} on {}.", self.taken.join(", "))
        } else if !unchecked.is_empty() {
            format!(
                "Couldn’t check {}. Try again when those computers are available.",
                unchecked.join(", ")
            )
        } else {
            "This name is available.".into()
        }
    }
}

/// Names in a line: "Mini", "Mini and Studio", "Mini, Studio and Air".
pub(super) fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// On an older skill's page, where other computers have a different one by its name.
pub(super) fn different_words(name: &str, on: &[String]) -> String {
    if on.is_empty() {
        return format!("Another computer has a different {name}. Each computer keeps its own.");
    }
    format!("{} {} a different {name}. Each computer keeps its own.", listed(on), if on.len() == 1 { "has" } else { "have" })
}

fn words(answer: Answer) -> String {
    answer.1["message"]
        .as_str()
        .unwrap_or("Could not change the draft.")
        .to_owned()
}
fn disk(e: impl std::fmt::Display) -> Answer {
    no(502, &format!("Couldn’t keep the skill draft: {e}"))
}
fn key(skill: Option<&str>) -> Checked<String> {
    match skill {
        None => Ok("new".into()),
        Some(id) if valid_name(id) => Ok(format!("skill-{id}")),
        _ => Err(no(400, "That isn’t a skill name.")),
    }
}
pub(super) fn file_text(file: &SkillFile) -> Option<String> {
    let text = String::from_utf8(STANDARD.decode(&file.data).ok()?).ok()?;
    (!text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0c')))
    .then_some(text)
}

pub(super) fn package_digest(files: &[SkillFile]) -> String {
    let mut sorted = files.to_vec();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    sha256_hex(&serde_json::to_vec(&sorted).unwrap_or_default())
}

fn valid_session(id: &str) -> bool {
    id.strip_prefix("ses_").is_some_and(|rest| {
        (1..=60).contains(&rest.len()) && rest.bytes().all(|b| b.is_ascii_alphanumeric())
    })
}

fn valid_name(name: &str) -> bool {
    is_item_id(name) && portable_path(name)
}

fn portable_path(path: &str) -> bool {
    is_relative_file(path)
        && path.split('/').all(|p| {
            let stem = p.split('.').next().unwrap_or("").to_ascii_uppercase();
            !p.ends_with(['.', ' '])
                && !p.contains([':', '*', '?', '"', '<', '>', '|'])
                && !matches!(
                    stem.as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                )
        })
}

fn path_key(path: &str) -> String {
    // macOS can alias canonically equivalent Unicode spellings; compare the
    // same normalized path on all computers before a package is published.
    path.nfd().flat_map(char::to_lowercase).collect()
}

pub(super) fn split_document(text: &str) -> (String, String) {
    let norm = text.replace("\r\n", "\n").replace('\r', "\n");
    if let Some((start, rest)) = norm.split_once('\n')
        && start.trim() == "---"
    {
        let mut offset = 0;
        for line in rest.split_inclusive('\n') {
            if line.trim() == "---" {
                let body = &rest[offset + line.len()..];
                return (
                    rest[..offset].to_owned(),
                    body.strip_prefix('\n').unwrap_or(body).to_owned(),
                );
            }
            offset += line.len();
        }
    }
    (String::new(), norm)
}

pub(super) fn package(content: &Content, old_front: &str) -> Checked<Vec<SkillFile>> {
    // Preserve other frontmatter entries, including blank lines in literal blocks.
    let mut extra = String::new();
    let mut skipping = false;
    for line in old_front.split_inclusive('\n') {
        if !line.starts_with(char::is_whitespace)
            && line
                .split_once(':')
                .is_some_and(|(key, _)| matches!(key.trim(), "name" | "description"))
        {
            skipping = true;
            continue;
        }
        if skipping && (line.starts_with(char::is_whitespace) || line.trim().is_empty()) {
            continue;
        }
        skipping = false;
        extra.push_str(line);
    }
    let doc = format!(
        "---\nname: {}\ndescription: {}\n{extra}---\n\n{}{}",
        json!(content.name),
        json!(content.description.trim()),
        content.instructions,
        if content.instructions.ends_with('\n') {
            ""
        } else {
            "\n"
        }
    );
    let mut files = vec![pack_file("SKILL.md", doc.as_bytes())];
    files.extend(content.files.iter().cloned());
    let mut paths = HashSet::new();
    if files
        .iter()
        .any(|f| !portable_path(&f.path) || !paths.insert(path_key(&f.path)))
        || paths
            .iter()
            .any(|p| p.match_indices('/').any(|(i, _)| paths.contains(&p[..i])))
        || !crate::skills::store::valid_skill_files(&files)
    {
        return Err(no(
            422,
            "Use distinct file paths inside the skill, at most 2,000 files and 20 MiB in all.",
        ));
    }
    Ok(files)
}

fn patch_content(content: &mut Content, b: &Value) -> Checked<()> {
    for (field, target) in [
        ("name", &mut content.name),
        ("description", &mut content.description),
        ("instructions", &mut content.instructions),
    ] {
        if let Some(value) = b.get(field) {
            *target = value
                .as_str()
                .filter(|s| !s.contains('\0'))
                .ok_or_else(|| no(400, "The skill’s fields must be text."))?
                .to_owned();
        }
    }
    Ok(())
}

fn state_words() -> Value {
    Value::Object([
        ("back", "Marketplace"),
        ("new", "New Skill"),
        ("name", "Name"),
        ("namePlaceholder", "release-checklist"),
        ("scope", "Every agent on your computers can use it once it’s saved."),
        ("description", "Use it when"),
        ("descriptionPlaceholder", "Writing release notes from the commits since the last tag"),
        ("descriptionHelp", "Agents read only this to decide when to load the skill. Name the task and when it comes up."),
        ("instructions", "Instructions"),
        ("files", "Files"),
        ("filesHelp", "Scripts, templates and notes the instructions mention. Agents open them only when a step says to."),
        ("addFile", "Add File…"),
        ("renameFile", "Rename…"),
        ("deleteFile", "Delete File…"),
        ("fileName", "File name"),
        ("newFile", "New text file"),
        ("importFile", "Import File…"),
        ("fileNamePlaceholder", "scripts/check-version.sh"),
        ("deleteFileConfirm", "Delete this file from the draft?"),
        ("fileLimit", "Up to 2,000 files and 20 MiB in all."),
        ("binary", "Binary file — it can be renamed or deleted, but not edited here."),
        ("write", "Write"),
        ("preview", "Preview"),
        ("markdown", "Markdown"),
        ("save", "Save"),
        ("create", "Create Skill"),
        ("cancel", "Cancel"),
        ("revert", "Revert"),
        ("edited", "Edited"),
        ("saved", "Saved"),
        ("notSaved", "Not saved yet"),
        ("draftWithAgent", "Draft with an Agent"),
        ("draftInvite", "Describe the skill, and an agent drafts it here."),
        ("draftPlaceholder", "What should the skill teach an agent?"),
        ("writeYourself", "Or start typing here to write it yourself."),
        ("agent", "Agent"),
        ("runsOn", "Runs on"),
        ("draft", "Draft"),
        ("stop", "Stop"),
        ("undoDraft", "Undo Draft"),
        ("draftUnavailable", "Drafting isn’t available on this computer."),
        ("changePlaceholder", "Ask for a change: “add a step for the website”"),
        ("deleteSkill", "Delete Skill…"),
        ("showFolder", "Show in Folder"),
    ].into_iter().map(|(key, value)| (key.into(), Value::String(value.into()))).collect())
}

fn view(d: &Held, held: bool) -> Value {
    let mut files = vec![
        json!({"path":"SKILL.md","size":d.content.instructions.len(),"text":d.content.instructions}),
    ];
    for f in &d.content.files {
        let mut row =
            json!({"path":f.path,"size":STANDARD.decode(&f.data).map(|b| b.len()).unwrap_or(0)});
        if let Some(text) = file_text(f) {
            row["text"] = json!(text);
        }
        files.push(row);
    }
    files[1..].sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    let mut v = json!({"name":d.content.name,"description":d.content.description,"instructions":d.content.instructions,
        "files":files,"version":d.version,"held":held,"ready":d.state != "drafting" && valid_name(&d.content.name) && !d.content.description.trim().is_empty() && !d.content.instructions.trim().is_empty(),
        "draftState":d.state,"canUndo":d.before.is_some(),"words":state_words(),"limits":{"bytes":SKILL_FILE_LIMIT,"files":SKILL_MAX_FILES}});
    if let Some(run) = &d.run_id {
        v["runId"] = json!(run);
    }
    if let Some(model) = &d.model {
        v["model"] = model.clone();
    }
    if let Some(revision) = &d.revision {
        v["revision"] = json!(revision);
    }
    if let Some(agent) = &d.agent {
        v["draftAgent"] = json!(agent);
    }
    if let Some(problem) = &d.problem {
        v["draftWords"] = json!(problem);
    } else if let Some(agent) = &d.agent {
        match d.state.as_str() {
            "drafting" => {
                v["draftWords"] = json!(format!("{agent} is drafting from your description…"))
            }
            "drafted" => {
                v["draftWords"] = json!(format!(
                    "Drafted by {agent}. Read it through, change anything, then save it."
                ))
            }
            "stopped" => v["draftWords"] = json!("Drafting stopped. Your draft is still here."),
            _ => {}
        }
    }
    v
}

impl MarketplaceService {
    async fn initial_editor(&self, skill: Option<&str>) -> Checked<Held> {
        let mut content = Content::default();
        let mut revision = None;
        let mut front = String::new();
        if let Some(id) = skill {
            self.refresh_installations().await?;
            if self.files_on_this_box(id) {
                self.adopt_legacy_skill(id).await?;
            }
            let state = self.read_state()?;
            let s = state
                .skills
                .iter()
                .find(|s| s.name == id)
                .ok_or_else(|| no(404, "This skill isn’t in your setup’s skill library."))?;
            if s.source.is_some() || s.origin == "catalog" {
                return Err(no(409, "Edit a copy of this skill instead."));
            }
            let text = s
                .files
                .iter()
                .find(|f| f.path == "SKILL.md")
                .and_then(file_text)
                .ok_or_else(|| no(422, "SKILL.md must be a text file to edit this skill."))?;
            let (header, body) = split_document(&text);
            front = header;
            content = Content {
                name: id.into(),
                description: skill_about(&text).description.unwrap_or_default(),
                instructions: body,
                files: s
                    .files
                    .iter()
                    .filter(|f| f.path != "SKILL.md")
                    .cloned()
                    .collect(),
            };
            revision = Some(skill_revision(s));
        }
        Ok(Held {
            version: revision.clone().unwrap_or_else(|| "new".into()),
            revision,
            content,
            before: None,
            agent: None,
            model: None,
            state: "idle".into(),
            problem: None,
            front,
            run_id: None,
        })
    }

    async fn load_editor(&self, skill: Option<&str>, key: &str) -> Checked<(Held, bool)> {
        match self.editor.read(key)? {
            Some(d) => Ok((d, true)),
            None => Ok((self.initial_editor(skill).await?, false)),
        }
    }

    pub(super) async fn editor_read(&self, skill: Option<&str>, after: Option<&str>) -> Answer {
        let key = match key(skill) {
            Ok(k) => k,
            Err(e) => return e,
        };
        let mut changes = self.editor.changed.subscribe();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let guard = self.editor.lock.lock().await;
            let (d, held) = match self.load_editor(skill, &key).await {
                Ok(d) => d,
                Err(e) => return e,
            };
            let result = (200, view(&d, held));
            if after != Some(d.version.as_str()) || d.state != "drafting" {
                return result;
            }
            drop(guard);
            if tokio::time::timeout_at(deadline, changes.changed())
                .await
                .is_err()
            {
                return result;
            }
        }
    }

    /// COMPAT(2027-03-11): An older skill in this computer's own skill folder, taken into the signed installation
    /// library (`adopt_legacy`); refused with why it stays on this computer alone.
    /// Goes when supported upgrades, restores and rollbacks no longer need the old records.
    pub(super) async fn adopt_legacy_skill(&self, name: &str) -> Checked<()> {
        match self.adopt_legacy(name).await {
            Adoption::Shared => Ok(()),
            Adoption::Different(on) => Err(no(409, &different_words(name, &on))),
            Adoption::Later(answer) | Adoption::Refused(answer) => Err(answer),
        }
    }

    /// COMPAT(2027-03-11): Every older skill in this computer's own skill folder (from before the shared library,
    /// one from GitHub too), taken into the setup's library once, so it reaches every computer.
    /// A shared one by the same name, or a removed one, is left as it is. True while one waits
    /// for a computer (one away too: a different copy there would later share the name, and a
    /// removal on an older version takes it by name) or the main computer, to be tried again.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub async fn share_legacy_skills(&self) -> bool {
        let _ = self.refresh_installations().await;
        let mut waiting = self.return_kept_skills().await;
        let Ok(state) = self.read_state() else { return true };
        for name in self.skills.skill_folders() {
            if !valid_name(&name)
                || !self.files_on_this_box(&name)
                || state.skills.iter().any(|s| s.name == name)
                || removal_for(&state, &name).is_some()
            {
                continue;
            }
            match self.adopt_legacy(&name).await {
                Adoption::Later(_) => waiting = true,
                Adoption::Shared | Adoption::Different(_) | Adoption::Refused(_) => {}
            }
        }
        waiting
    }

    /// Gives the main back the larger skills it lost while an older version led the setup. This
    /// computer kept them, and its main takes them once it can. Says whether one still waits.
    pub(super) async fn return_kept_skills(&self) -> bool {
        let kept = match self.installations.setup_state() {
            Some(setup) if !setup.main_here => setup.kept,
            _ => return false,
        };
        if kept.is_empty() { return false; }
        let Ok(state) = self.read_state() else { return true };
        let mut waiting = false;
        for skill in state.skills.into_iter().filter(|skill| kept.contains(&skill.name)) {
            let (status, _) = self.save("adopt-skill", json!({"skill": skill}), &[]).await;
            waiting |= status != 200;
        }
        waiting
    }

    /// Imports an old Kuvo-created folder into the signed installation library, its GitHub
    /// source kept. The projector only marks a byte-identical folder; it never moves or replaces
    /// an unmatched local copy. Every computer must answer first: one away waits.
    pub(super) async fn adopt_legacy(&self, name: &str) -> Adoption {
        if !valid_name(name) {
            return Adoption::Refused(no(422, "This old skill has an unsupported folder name."));
        }
        if !owned_skill_path(
            &self.home,
            &self.skills.skills_dir,
            &self.skills.skills_dir.join(name),
        ) {
            return Adoption::Refused(no(404, "This skill is not in Kuvo’s own skill folder."));
        }
        let pkg = match self.skills.legacy_package(name) {
            Ok(Some(pkg)) => pkg,
            Ok(None) => return Adoption::Shared,
            Err(e) => return Adoption::Refused(no(e.status, &e.message)),
        };
        if pkg.files.iter().any(|f| !portable_path(&f.path)) {
            return Adoption::Refused(no(
                422,
                "This old skill has a file name that cannot be shared on every computer.",
            ));
        }
        let mut paths = HashSet::new();
        if pkg.files.iter().any(|f| !paths.insert(path_key(&f.path)))
            || paths
                .iter()
                .any(|p| p.match_indices('/').any(|(i, _)| paths.contains(&p[..i])))
        {
            return Adoption::Refused(no(
                422,
                "This old skill has conflicting file names. Kuvo cannot share it safely.",
            ));
        }
        let answers = self
            .name_answers(name, None, Some(&package_digest(&pkg.files)))
            .await;
        if !answers.taken.is_empty() {
            return Adoption::Different(answers.taken);
        }
        if !answers.unchecked.is_empty() || !answers.away.is_empty() {
            return Adoption::Later(no(409, &answers.words(name)));
        }
        // The network check can take seconds. Inspect the same package again
        // with the normal mutation lock before publishing its reviewed bytes.
        {
            let guard = match self.skills.mutation_lock() {
                Ok(guard) => guard,
                Err(e) => return Adoption::Later(disk(e)),
            };
            if !self.skills.matching_legacy(&pkg) {
                return Adoption::Later(no(
                    409,
                    "The old skill changed while checking its name. Read it again.",
                ));
            }
            drop(guard);
        }
        let (origin, source) = match pkg.source {
            Some(source) => ("github", Some(source)),
            None => ("created", None),
        };
        let skill = InstalledSkill {
            name: name.into(),
            files: pkg.files,
            origin: origin.into(),
            source,
            version: None,
        };
        let saved = self.save("adopt-skill", json!({"skill":skill}), &[]).await;
        if saved.0 != 200 {
            // COMPAT(2027-03-11): A different one by this name got there first: this computer keeps its own. Else
            // tried again (a main computer on an older version takes only skills made in Kuvo).
            // Goes when all supported peers, clients and rollback releases use the replacement.
            return match self.read_state() {
                Ok(state) if state.skills.iter().any(|s| s.name == name) => {
                    Adoption::Different(Vec::new())
                }
                _ => Adoption::Later(saved),
            };
        }
        if let Err(answer) = self.refresh_installations().await {
            return Adoption::Later(answer);
        }
        // Receiving a signed snapshot is sufficient even if projection's
        // background watcher has not yet woken.
        self.reconcile(None, &[]).await;
        if self.files_on_this_box(name) {
            return Adoption::Later(no(
                409,
                "A shared copy was saved, but the old skill changed meanwhile. The local files have not been replaced.",
            ));
        }
        Adoption::Shared
    }

    pub(super) async fn local_skill_name(&self, b: &Value) -> Answer {
        let Some(name) = opt(b, "name").filter(|n| valid_name(n)) else {
            return no(400, "That isn’t a skill name.");
        };
        let except = opt(b, "skill") == Some(name);
        let adoption = opt(b, "migrationDigest");
        let state = match self.read_state() {
            Ok(s) => s,
            Err(e) => return e,
        };
        let installed = state.skills.iter().find(|s| s.name == name);
        let same_shared = installed.is_some_and(|s| {
            s.source.is_none() && adoption == Some(package_digest(&s.files).as_str())
        });
        let same_legacy = adoption.is_some_and(|digest| {
            self.skills
                .legacy_package(name)
                .ok()
                .flatten()
                .is_some_and(|pkg| package_digest(&pkg.files) == digest)
        });
        let (builtins, folders) = self.discover_skills().await;
        let managed = installed.is_some();
        let own_folder = self.skills.skills_dir.join(name);
        let own_folder = own_folder.canonicalize().unwrap_or(own_folder);
        let same_folder = |folder: &Path| {
            folder.canonicalize().unwrap_or_else(|_| folder.to_owned()) == own_folder
        };
        let taken = (managed && !except && !same_shared)
            || self.catalog.catalog().skills.iter().any(|s| s.id == name)
            || builtins.iter().any(|s| s.skill.id == name)
            || folders.iter().any(|s| {
                (s.id.eq_ignore_ascii_case(name)
                    || s.folder
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case(name)))
                    && !((same_legacy || managed && (except || same_shared))
                        && same_folder(&s.folder))
            })
            || self
                .skills
                .skill_folders()
                .iter()
                .any(|n| n.eq_ignore_ascii_case(name) && n != name)
            || self.files_on_this_box(name) && !same_legacy
            // (One deleted here from this computer's own skills, in its Recently Deleted: not
            // brought back by another computer's copy.)
            || adoption.is_some() && self.skills.skill_trash_entries().iter().any(|entry| {
                entry["folder"].as_str() == Some(name)
                    && entry["id"].as_str().is_some_and(|id| !self.skills.trash_record_path(id).exists())
            });
        (200, json!({"taken":taken}))
    }

    pub(super) async fn check_skill_name(&self, name: &str, skill: Option<&str>) -> Answer {
        self.check_name(name, skill, None).await
    }

    async fn check_name(&self, name: &str, skill: Option<&str>, adoption: Option<&str>) -> Answer {
        if !valid_name(name) {
            return (
                200,
                json!({"valid":false,"available":false,"words":"Use lowercase letters a to z, digits and hyphens (up to 64 characters), starting and ending with a letter or digit. The name must work on every computer.","takenOn":[],"unchecked":[]}),
            );
        }
        let answers = self.name_answers(name, skill, adoption).await;
        let words = answers.words(name);
        let unchecked: Vec<String> = answers.unchecked.into_iter().chain(answers.away).collect();
        let available = answers.taken.is_empty() && unchecked.is_empty();
        (
            200,
            json!({"valid":true,"available":available,"words":words,"takenOn":answers.taken,"unchecked":unchecked}),
        )
    }

    /// What each computer says of `name`: taken there, not answered, or away.
    async fn name_answers(
        &self,
        name: &str,
        skill: Option<&str>,
        adoption: Option<&str>,
    ) -> NameAnswers {
        let mut answers = NameAnswers::default();
        let mut b = json!({"name":name});
        if let Some(skill) = skill {
            b["skill"] = json!(skill);
        }
        if let Some(digest) = adoption {
            b["migrationDigest"] = json!(digest);
        }
        let computers = self.peers.computers(&self.computer_name);
        let results = futures_util::future::join_all(computers.iter().map(|c| {
            let b = b.clone();
            async move {
                let reply = if c.here {
                    Some(self.local_skill_name(&b).await)
                } else if c.available {
                    tokio::time::timeout(
                        Duration::from_secs(3),
                        self.peers.forward(
                            &c.key,
                            PeerAct {
                                method: "GET".into(),
                                item: "skill-name-check".into(),
                                body: b,
                            },
                        ),
                    )
                    .await
                    .ok()
                } else {
                    None
                };
                (c, reply)
            }
        }))
        .await;
        for (c, reply) in results {
            match reply {
                Some((200, v)) if v["taken"] == true => answers.taken.push(c.name.clone()),
                Some((200, v)) if v["taken"] == false => {}
                None if !c.available => answers.away.push(c.name.clone()),
                _ => answers.unchecked.push(c.name.clone()),
            }
        }
        answers
    }

    pub(super) async fn editor_action(&self, b: &Value) -> Answer {
        match self.edit(b).await {
            Ok(v) => (200, v),
            Err(e) => e,
        }
    }

    async fn edit(&self, b: &Value) -> Checked<Value> {
        let skill = opt(b, "skill");
        let key = key(skill)?;
        let _guard = self.editor.lock.lock().await;
        let (mut d, held) = self.load_editor(skill, &key).await?;
        let action = str_at(b, "action");
        let current_run = d.state == "drafting"
            && d.run_id
                .as_deref()
                .is_some_and(|id| opt(b, "runId") == Some(id));
        if opt(b, "version") != Some(&d.version)
            && !(current_run && matches!(action, "stop" | "discard" | "undo"))
        {
            return Err(no(409, "The draft changed elsewhere. Read it again first."));
        }
        if d.state == "drafting" && !matches!(action, "stop" | "discard" | "undo") {
            return Err(no(
                409,
                "Stop drafting before changing or saving the skill.",
            ));
        }
        match action {
            "discard" => {
                self.editor.stop_run(&key);
                self.editor.discard(&key)?;
                return Ok(view(&self.initial_editor(skill).await?, false));
            }
            "stop" => {
                if d.state != "drafting" {
                    return Ok(view(&d, held));
                }
                self.editor.stop_run(&key);
                d.state = "stopped".into();
                d.run_id = None;
            }
            "undo" => {
                self.editor.stop_run(&key);
                if let Some(before) = d.before.take() {
                    d.content = before;
                }
                d.state = "idle".into();
                d.problem = None;
                d.run_id = None;
            }
            "update" | "save" => patch_content(&mut d.content, b)?,
            "add-file" | "edit-file" | "rename-file" | "delete-file" => {
                let path = opt(b, "path")
                    .filter(|p| {
                        is_relative_file(p)
                            && !p.eq_ignore_ascii_case("SKILL.md")
                            && (action != "add-file" || portable_path(p))
                    })
                    .ok_or_else(|| {
                        no(400, "Choose a file inside the skill, other than SKILL.md.")
                    })?;
                let index = d.content.files.iter().position(|f| f.path == path);
                match action {
                    "add-file" => {
                        if index.is_some() {
                            return Err(no(409, "A file already uses that path."));
                        }
                        let bytes = if let Some(data) = opt(b, "data") {
                            if data.len() > SKILL_FILE_LIMIT.div_ceil(3) * 4 {
                                return Err(no(422, "The file is too large for a skill."));
                            }
                            STANDARD
                                .decode(data)
                                .map_err(|_| no(400, "The file could not be read."))?
                        } else {
                            {
                                let text = opt(b, "text").unwrap_or("");
                                if text.contains('\0') {
                                    return Err(no(
                                        400,
                                        "Give the file’s text, or import it as a binary file.",
                                    ));
                                }
                                text.as_bytes().to_vec()
                            }
                        };
                        d.content.files.push(pack_file(path, &bytes));
                    }
                    "edit-file" => {
                        let i = index.ok_or_else(|| no(404, "That file does not exist."))?;
                        if file_text(&d.content.files[i]).is_none() {
                            return Err(no(422, "Binary files cannot be edited as text."));
                        }
                        let text = opt(b, "text")
                            .filter(|s| !s.contains('\0'))
                            .ok_or_else(|| no(400, "Give the file’s text."))?;
                        d.content.files[i] = pack_file(path, text.as_bytes());
                    }
                    "rename-file" => {
                        let i = index.ok_or_else(|| no(404, "That file does not exist."))?;
                        let to = opt(b, "to")
                            .filter(|p| portable_path(p) && !p.eq_ignore_ascii_case("SKILL.md"))
                            .ok_or_else(|| no(400, "Choose a path inside the skill."))?;
                        d.content.files[i].path = to.into();
                    }
                    _ => {
                        d.content
                            .files
                            .remove(index.ok_or_else(|| no(404, "That file does not exist."))?);
                    }
                }
            }
            "draft" => {
                patch_content(&mut d.content, b)?;
                self.editor.start_drafting(&key, &mut d, b).await?;
                return Ok(view(&d, true));
            }
            _ => return Err(no(400, "Choose an editor action.")),
        }
        package(&d.content, &d.front)?;
        if action == "save" {
            let sk = self
                .save_written_skill(skill, d.revision.as_deref(), &d.content, &d.front, false)
                .await?;
            let rev = skill_revision(&sk);
            let text = skill_text(&sk);
            d.content.description = skill_about(&text).description.unwrap_or_default();
            d.content.instructions = split_document(&text).1;
            self.editor.discard(&key)?;
            d.revision = Some(rev.clone());
            d.version = rev;
            d.state = "idle".into();
            d.before = None;
            d.agent = None;
            d.model = None;
            d.problem = None;
            d.run_id = None;
            return Ok(view(&d, false));
        }
        self.editor.write(&key, &mut d)?;
        Ok(view(&d, true))
    }

    /// A skill the person wrote, or agreed to, saved in their library: the one named `skill` as it
    /// was at `revision`, or a new one. `copy`: that one is someone else's, and this takes its
    /// place as the person's own.
    pub(super) async fn save_written_skill(
        &self,
        skill: Option<&str>,
        revision: Option<&str>,
        content: &Content,
        front: &str,
        copy: bool,
    ) -> Checked<InstalledSkill> {
        let files = package(content, front)?;
        if !valid_name(&content.name)
            || content.description.trim().is_empty()
            || content.instructions.trim().is_empty()
        {
            return Err(no(
                400,
                "Give the skill a valid name, description and instructions.",
            ));
        }
        if skill != Some(content.name.as_str()) {
            let (_, check) = self.check_skill_name(&content.name, skill).await;
            if check["available"] != true {
                return Err(no(
                    409,
                    check["words"]
                        .as_str()
                        .unwrap_or("That name isn’t available."),
                ));
            }
        }
        let sk = InstalledSkill {
            name: content.name.clone(),
            files,
            origin: "created".into(),
            source: None,
            version: None,
        };
        let saved = if copy {
            // (Under another name theirs stays, with its updates.)
            let was = revision.filter(|_| skill == Some(content.name.as_str()));
            self.save("save-skill", json!({"skill":sk,"was":was}), &[]).await
        } else {
            self.save(
                "edit-skill",
                json!({"skill":sk,"original":skill,"was":revision}),
                &[],
            )
            .await
        };
        if saved.0 != 200 {
            return Err(saved);
        }
        Ok(sk)
    }
}
