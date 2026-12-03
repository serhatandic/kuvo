//! A deliberate import: one in-memory preview, then a single-use apply.
mod read;
use super::{
    Bots,
    here::BotHere,
    job::{Job, job_of},
    make::{Setup, new_id},
};
use crate::wakes::Wakes;
use http::StatusCode;
use kuvo_protocol::routes::{
    get_kuvo_bot_import_sources as sources, post_kuvo_bot_import_apply as apply,
    post_kuvo_bot_import_preview as preview,
};
use kuvo_server::{Access, Refusal, Registry, RouteReply};
use kuvo_services::{
    config::{SERVERS, SettingsChanged, SettingsRead, map_value_at},
    skills::store::{SkillPackage, SkillStore},
};
use read::Source;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

const LINK: &str = "import-link.json";
const MEMORY: &str = "memory/kuvo-import.md";
const MEMORY_LINK: &str = "\nImported notes: read memory/kuvo-import.md for the memories brought over from your previous bot.\n";
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
enum State {
    Ready,
    NeedsOk,
    Skipped,
}
enum Content {
    Persona(String),
    Memory(String),
    Skill(SkillPackage),
    Wake {
        every: String,
        seconds: i64,
        note: String,
    },
    Mcp(Value),
    None,
}
struct Item {
    id: String,
    kind: String,
    name: String,
    state: State,
    reason: String,
    content: Content,
}
struct BotPlan {
    key: String,
    name: String,
    items: Vec<Item>,
    existing: Option<String>,
}
struct Plan {
    source: Source,
    identity: String,
    bots: Vec<BotPlan>,
}
impl BotPlan {
    fn new(key: &str, name: &str) -> Self {
        Self {
            key: key.into(),
            name: name.into(),
            items: vec![],
            existing: None,
        }
    }
    fn add(&mut self, kind: &str, name: &str, state: State, reason: &str, content: Content) {
        self.items.push(Item {
            id: format!("item-{}", self.items.len()),
            kind: kind.into(),
            name: name.into(),
            state,
            reason: reason.into(),
            content,
        })
    }
    fn skip(&mut self, kind: &str, name: &str, reason: &str) {
        self.add(kind, name, State::Skipped, reason, Content::None)
    }
    fn said(&self) -> Value {
        let mut v = json!({"key":self.key,"name":self.name,"items":self.items.iter().map(|i|json!({"id":i.id,"kind":i.kind,"name":i.name,"state":i.state,"reason":i.reason})).collect::<Vec<_>>()});
        if let Some(id) = &self.existing {
            v["existingBot"] = json!(id);
        }
        v
    }
}
#[derive(Default, Serialize, Deserialize)]
struct Link {
    identity: String,
    skills: Vec<String>,
    wakes: Vec<String>,
    integrations: BTreeMap<String, String>,
}
fn identity(source: Source, path: &str, key: &str) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&(source, path, key)).expect("JSON"))
    )
}
fn link(folder: &Path) -> Option<Link> {
    if !folder.symlink_metadata().ok()?.is_dir()
        || !folder.join(LINK).symlink_metadata().ok()?.is_file()
    {
        return None;
    }
    let l: Link = serde_json::from_slice(&fs::read(folder.join(LINK)).ok()?).ok()?;
    let valid = l.identity.len() == 64
        && l.identity.bytes().all(|b| b.is_ascii_hexdigit())
        && l.skills
            .iter()
            .all(|n| kuvo_services::skills::names::is_item_id(n))
        && l.wakes
            .iter()
            .all(|n| n.len() <= 32 && crate::wakes::folder::letters(n))
        && l.integrations.iter().all(|(n, digest)| {
            digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit())
                && n.starts_with(&format!("import-{}-", &l.identity[..16]))
                && n.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        });
    valid.then_some(l)
}
fn find(bots: &Bots, id: &str) -> Option<String> {
    crate::wakes::folder::names(bots.bots_folder())
        .into_iter()
        .find(|bot| {
            BotHere::read(bots.bots_folder(), bot).is_some()
                && link(&bots.bots_folder().join(bot)).is_some_and(|l| l.identity == id)
        })
}
#[derive(Deserialize)]
struct Preview {
    source: Source,
    path: Option<PathBuf>,
}
#[derive(Deserialize)]
struct Apply {
    token: String,
    bots: Vec<Choice>,
}
#[derive(Deserialize)]
struct Choice {
    key: String,
    #[serde(default)]
    allow: BTreeSet<String>,
    decision: Decision,
}
#[derive(Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Decision {
    Import,
    Update,
    Leave,
}
struct Stage {
    token: String,
    at: Instant,
    plan: Plan,
}
type Staging = Arc<Mutex<Option<Stage>>>;
fn refusal(message: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, message)
}
fn typed<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Refusal> {
    serde_json::from_value(value).map_err(|_| refusal("That import answer could not be read."))
}
fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Refusal> {
    serde_json::from_slice(bytes).map_err(|_| refusal("Choose a source and the items to import."))
}
pub(super) fn register(bots: &Bots, routes: &mut Registry) {
    let staging: Staging = Default::default();
    let here = bots.clone();
    routes.register::<sources::Spec, _, _>(Access::Desktop, move |_| {
        let bots = here.clone();
        async move {
            let found = read::Source::known(&bots.inner.account)
                .into_iter()
                .map(|(source, path)| json!({"source":source,"name":source.name(),"path":path}))
                .collect::<Vec<_>>();
            Ok(RouteReply::json::<200>(typed(json!({"sources":found}))?))
        }
    });
    let here = bots.clone();
    let kept = staging.clone();
    routes.register::<preview::Spec,_,_>(Access::Desktop,move |call|{
        let bots=here.clone();let staging=kept.clone();async move{
            let request:Preview=parse(&call.request.body)?;
            let path=request.path.or_else(||Source::known(&bots.inner.account).into_iter().find(|(s,_)|*s==request.source).map(|(_,p)|p)).ok_or_else(||refusal("Choose the source folder or ZIP."))?;
            let mut stage=staging.lock().await;
            *stage=None;
            let account=bots.inner.account.clone();
            let mut plan=tokio::task::spawn_blocking(move||read::read(request.source,&path,&account)).await.map_err(|_|refusal("The source could not be read."))?.map_err(refusal)?;
            let mut keys=BTreeSet::new();
            for bot in &mut plan.bots{
                if !keys.insert(bot.key.clone()){return Err(refusal("The source contains repeated bot identifiers."))}
                bot.existing=find(&bots,&identity(plan.source,&plan.identity,&bot.key));
            }
            let token=new_id();
            let answer=json!({"token":token,"source":plan.source,"bots":plan.bots.iter().map(BotPlan::said).collect::<Vec<_>>()});
            *stage=Some(Stage{token,at:Instant::now(),plan});
            Ok(RouteReply::json::<200>(typed(answer)?))
        }
    });
    let here = bots.clone();
    routes.register::<apply::Spec, _, _>(Access::Desktop, move |call| {
        let bots = here.clone();
        let staging = staging.clone();
        async move {
            let request: Apply = parse(&call.request.body)?;
            // The full transaction survives a disconnected client, and previews and applies are serialized.
            let answer = tokio::spawn(async move {
                let mut slot = staging.lock().await;
                if !slot.as_ref().is_some_and(|s| {
                    s.token == request.token && s.at.elapsed() < Duration::from_secs(900)
                }) {
                    return Err(refusal("Preview the source again before importing."));
                }
                let stage = slot.take().expect("checked");
                let mut choices = BTreeMap::new();
                for c in request.bots {
                    if choices.insert(c.key.clone(), c).is_some() {
                        return Err(refusal("Choose each bot only once."));
                    }
                }
                if choices
                    .keys()
                    .any(|k| !stage.plan.bots.iter().any(|b| &b.key == k))
                {
                    return Err(refusal("That bot was not in the preview."));
                }
                let mut results = Vec::new();
                for bot in stage.plan.bots {
                    let id = identity(stage.plan.source, &stage.plan.identity, &bot.key);
                    let c = choices.remove(&bot.key);
                    let result = match c {
                        None => Ok(("left", None)),
                        Some(c) if c.decision == Decision::Leave => {
                            Ok(("left", bot.existing.clone()))
                        }
                        Some(c)
                            if c.allow.iter().any(|id| {
                                !bot.items
                                    .iter()
                                    .any(|i| &i.id == id && matches!(i.state, State::NeedsOk))
                            }) =>
                        {
                            Err("An approval did not match the preview.".into())
                        }
                        Some(c) => match (find(&bots, &id), c.decision) {
                            (None, Decision::Import) if bot.existing.is_none() => {
                                make(&bots, &bot, &c, id)
                                    .await
                                    .map(|id| ("imported", Some(id)))
                            }
                            (Some(existing), Decision::Update)
                                if bot.existing.as_ref() == Some(&existing) =>
                            {
                                update(&bots, &bot, &c, id, &existing)
                                    .await
                                    .map(|()| ("updated", Some(existing)))
                            }
                            _ => Err("The bot changed since the preview. Preview it again.".into()),
                        },
                    };
                    let mut v = match result {
                        Ok((state, id)) => {
                            let mut v = json!({"key":bot.key,"state":state});
                            if let Some(id) = id {
                                v["botId"] = json!(id)
                            }
                            v
                        }
                        Err(reason) => json!({"key":bot.key,"state":"failed","reason":reason}),
                    };
                    v["name"] = json!(bot.name);
                    results.push(v);
                }
                Ok(json!({"bots":results}))
            })
            .await
            .map_err(|_| refusal("The import could not finish."))??;
            Ok(RouteReply::json::<200>(typed(answer)?))
        }
    });
}

struct Material {
    job: Job,
    memory: String,
    skills: Vec<SkillPackage>,
    wakes: Vec<(String, i64, String)>,
    mcp: BTreeMap<String, Value>,
}
fn material(bot: &BotPlan, c: &Choice, id: &str) -> Material {
    let mut m = Material {
        job: Job {
            line: format!("Imported: {}", bot.name)
                .chars()
                .take(200)
                .collect(),
            details: String::new(),
        },
        memory: String::new(),
        skills: vec![],
        wakes: vec![],
        mcp: BTreeMap::new(),
    };
    for i in &bot.items {
        if matches!(i.state, State::Skipped)
            || matches!(i.state, State::NeedsOk) && !c.allow.contains(&i.id)
        {
            continue;
        }
        match &i.content {
            Content::Persona(t) => {
                m.job.details.push_str(t);
                m.job.details.push_str("\n\n")
            }
            Content::Memory(t) => m.memory.push_str(&format!("## {}\n\n{}\n\n", i.name, t)),
            Content::Skill(p) => {
                if !m.skills.iter().any(|s| s.name == p.name) {
                    m.skills.push(p.clone())
                }
            }
            Content::Wake {
                every,
                seconds,
                note,
            } => m.wakes.push((every.clone(), *seconds, note.clone())),
            Content::Mcp(v) => {
                let title: String = i
                    .name
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .take(50)
                    .collect();
                let suffix = format!("{:x}", Sha256::digest(i.name.as_bytes()));
                let name = format!(
                    "import-{}-{}-{}",
                    &id[..16],
                    if title.is_empty() { &i.id } else { &title },
                    &suffix[..8]
                );
                m.mcp.insert(name, v.clone());
            }
            Content::None => {}
        }
    }
    if let Some(line) = m
        .job
        .details
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
    {
        m.job.line = super::job::job_line(line).chars().take(200).collect();
    }
    if !m.skills.is_empty() {
        m.job.details.push_str("\nImported skills live in your workspace at .opencode/skills. Read the relevant SKILL.md before using it.\n");
    }
    if m.job.details.chars().count() > 8000 {
        m.memory.push_str("\n## Full imported instructions\n\n");
        m.memory.push_str(&m.job.details);
        m.job.details = m.job.details.chars().take(7800).collect();
        m.job
            .details
            .push_str("\n\nThe full imported instructions are in memory/kuvo-import.md.");
    }
    m
}
fn ioerr(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}
fn atomic(p: &Path, b: &[u8]) -> io::Result<()> {
    kuvo_store::files::write_atomic(p, b)
}
fn prepare(
    folder: &Path,
    workspace: &Path,
    home: &Path,
    account: &Path,
    m: &Material,
    id: &str,
) -> io::Result<Link> {
    let mut linked = Link {
        identity: id.into(),
        integrations: m
            .mcp
            .iter()
            .map(|(name, value)| (name.clone(), value_digest(value)))
            .collect(),
        ..Default::default()
    };
    if !m.memory.is_empty() {
        atomic(&folder.join(MEMORY), m.memory.as_bytes())?;
        let main = folder.join("MEMORY.md");
        let mut text = fs::read_to_string(&main).unwrap_or_default();
        if !text.contains(MEMORY_LINK) {
            text.push_str(MEMORY_LINK);
            atomic(&main, text.as_bytes())?;
        }
    }
    let mut store = SkillStore::for_home(home, account);
    store.skills_dir = workspace.join(".opencode/skills");
    for skill in &m.skills {
        store
            .write_skill_package(skill, None)
            .map_err(|_| ioerr("A skill could not be installed."))?;
        linked.skills.push(skill.name.clone());
    }
    for (every, seconds, note) in &m.wakes {
        let now = crate::wakes::now();
        let zone = crate::wakes::clock::zone_of(folder);
        let due = if *seconds == 0 {
            crate::wakes::clock::next(&zone, now - 8 * 86400, every, now + 60)
        } else if *seconds < 0 {
            let period = -*seconds;
            let offset = jiff::Timestamp::from_second(now)
                .map(|t| i64::from(zone.to_offset(t).seconds()))
                .unwrap_or_default();
            (now + 60 + offset).div_euclid(period) * period + period - offset
        } else {
            now + *seconds
        };
        let name = Wakes::add_wake(folder, due, Some(every), None, note).map_err(|e| ioerr(e.0))?;
        linked
            .wakes
            .push(name.split('-').nth(1).unwrap_or_default().into());
    }
    atomic(&folder.join(LINK), &serde_json::to_vec(&linked)?)?;
    Ok(linked)
}
fn value_digest(value: &Value) -> String {
    // The settings migration explicitly writes the default code-mode choice
    // at startup. Its absence and false mean the same thing.
    let mut canonical = value.clone();
    if canonical["codemode"] == false {
        if let Some(map) = canonical.as_object_mut() {
            map.remove("codemode");
        }
    }
    format!(
        "{:x}",
        Sha256::digest(kuvo_services::config::sorted_json(&canonical).as_bytes())
    )
}
fn integration_changes(
    bots: &Bots,
    old: &BTreeMap<String, String>,
    next: &BTreeMap<String, Value>,
) -> Result<Value, String> {
    let config = bots.config();
    if old.is_empty() && next.is_empty() {
        return Ok(json!([]));
    }
    if !config.owns_settings() {
        return Err("This computer’s integration settings are unavailable.".into());
    }
    let SettingsRead::Ok(settings) = config.read_settings() else {
        return Err("The integration settings could not be read.".into());
    };
    let mut changes = Vec::new();
    let mut undo = Vec::new();
    for key in old.keys().chain(next.keys()).collect::<BTreeSet<_>>() {
        let before = map_value_at(&settings, &[SERVERS[0], SERVERS[1], key])
            .cloned()
            .unwrap_or(Value::Null);
        if let Some(previous) = old.get(key) {
            // An integration configured by the person since its import is no longer
            // ours to reset. Keep its arguments, sign-in and on/off choice.
            if !before.is_null() && value_digest(&before) != *previous {
                continue;
            }
        } else if !before.is_null() {
            return Err("An integration already has that name.".into());
        }
        let after = next.get(key).cloned().unwrap_or(Value::Null);
        changes.push(json!({"path":[SERVERS[0],SERVERS[1],key],"value":after,"was":before}));
        undo.push(json!({"path":[SERVERS[0],SERVERS[1],key],"value":before,"was":after}));
    }
    if changes.is_empty() {
        return Ok(json!([]));
    }
    match config.change_settings(&json!(changes)) {
        SettingsChanged::Ok(_) => Ok(json!(undo)),
        _ => Err("The integrations could not be saved.".into()),
    }
}
fn undo_integrations(bots: &Bots, undo: Value) -> Result<(), String> {
    if undo.as_array().is_some_and(|a| a.is_empty()) {
        return Ok(());
    }
    match bots.config().change_settings(&undo) {
        SettingsChanged::Ok(_) => Ok(()),
        _ => Err("The import failed and its integration changes could not be undone.".into()),
    }
}
// A new bot whose creation is interrupted must not leave disabled integration
// rows behind. The receipt holds only the sanitized entries this import owns.
fn receipts(bots: &Bots) -> PathBuf {
    bots.inner.run.join("bot-import")
}
fn receipt(bots: &Bots, identity: &str) -> PathBuf {
    receipts(bots).join(format!("{identity}.json"))
}
pub(super) fn recover(bots: &Bots) {
    for entry in crate::wakes::folder::names(&receipts(bots)) {
        let Some(id) = entry
            .strip_suffix(".json")
            .filter(|id| id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        let file = receipts(bots).join(&entry);
        if find(bots, id).is_some() {
            let _ = fs::remove_file(file);
            continue;
        }
        let Ok(text) = fs::read(&file) else { continue };
        let Ok(entries) = serde_json::from_slice::<BTreeMap<String, Value>>(&text) else {
            continue;
        };
        let config = bots.config();
        let SettingsRead::Ok(settings) = config.read_settings() else {
            continue;
        };
        let changes: Vec<_> = entries
            .iter()
            .filter_map(|(key, value)| {
                if !key.starts_with(&format!("import-{}-", &id[..16])) || value["disabled"] != true
                {
                    return None;
                }
                let current = map_value_at(&settings, &[SERVERS[0], SERVERS[1], key])?;
                (value_digest(current) == value_digest(value))
                    .then(|| json!({"path":[SERVERS[0],SERVERS[1],key],"value":null,"was":current}))
            })
            .collect();
        if changes.is_empty()
            || matches!(
                config.change_settings(&json!(changes)),
                SettingsChanged::Ok(_)
            )
        {
            let _ = fs::remove_file(file);
        }
    }
}
async fn make(bots: &Bots, bot: &BotPlan, c: &Choice, id: String) -> Result<String, String> {
    let m = material(bot, c, &id);
    // Same limits as Edit Bot, before any writes.
    super::job::given_job(&json!({"line":m.job.line,"details":m.job.details}))
        .map_err(str::to_owned)?;
    let receipt = receipt(bots, &id);
    if !m.mcp.is_empty() {
        atomic(
            &receipt,
            &serde_json::to_vec(&m.mcp).map_err(|_| "Could not prepare the import.")?,
        )
        .map_err(|_| "Could not prepare the import.")?;
    }
    let undo = match integration_changes(bots, &BTreeMap::new(), &m.mcp) {
        Ok(undo) => undo,
        Err(error) => {
            let _ = fs::remove_file(&receipt);
            return Err(error);
        }
    };

    let home = bots.inner.home.clone();
    let account = bots.inner.account.clone();
    let job = m.job.clone();
    let made = bots
        .make_with(
            json!({"name":bot.name}),
            Some(Setup {
                job,
                prepare: Box::new(move |folder, workspace| {
                    prepare(folder, workspace, &home, &account, &m, &id).map(drop)
                }),
            }),
        )
        .await;
    match made {
        Ok(v) => {
            let _ = fs::remove_file(&receipt);
            bots.wakes().changed();
            v["bot"]["id"]
                .as_str()
                .map(str::to_owned)
                .ok_or("The new bot was not returned.".into())
        }
        Err((_, _)) => {
            undo_integrations(bots, undo)?;
            let _ = fs::remove_file(&receipt);
            Err("The bot could not be made. Its import was rolled back.".into())
        }
    }
}
// Replace only imported data. Build it off to the side, then rename files; retain backups
// until Edit Bot succeeds. Unrelated memories, skills and wake-ups are not touched.
struct Replacement {
    from: PathBuf,
    to: PathBuf,
    backup: PathBuf,
    had: bool,
    placed: bool,
}
struct Replacements(Vec<Replacement>);
impl Replacements {
    fn move_one(&mut self, from: PathBuf, to: PathBuf, backup: PathBuf) -> io::Result<()> {
        let had = to.symlink_metadata().is_ok();
        if let Some(p) = to.parent() {
            fs::create_dir_all(p)?;
        }
        if had {
            fs::rename(&to, &backup)?;
        }
        self.0.push(Replacement {
            from,
            to,
            backup,
            had,
            placed: false,
        });
        let x = self.0.last_mut().expect("added");
        if x.from.exists() {
            fs::rename(&x.from, &x.to)?;
            x.placed = true
        }
        Ok(())
    }
    fn rollback(&mut self) -> io::Result<()> {
        let mut result = Ok(());
        for x in self.0.drain(..).rev() {
            if x.placed {
                if let Err(e) = fs::rename(&x.to, &x.from) {
                    result = Err(e);
                    continue;
                }
            }
            if x.had {
                if let Err(e) = fs::rename(&x.backup, &x.to) {
                    result = Err(e)
                }
            }
        }
        result
    }
}
async fn update(
    bots: &Bots,
    bot: &BotPlan,
    c: &Choice,
    id: String,
    existing: &str,
) -> Result<(), String> {
    let here = BotHere::read(bots.bots_folder(), existing).ok_or("The bot is no longer here.")?;
    let _one = bots.one_at_a_time(&here.session).await;
    let here = BotHere::read(bots.bots_folder(), existing).ok_or("The bot is no longer here.")?;
    if here.moving() {
        return Err("That bot is moving to another computer.".into());
    }
    let activity = bots.inner.peers.view().activity(
        Some(&here.session),
        Some(existing),
        false,
        bots.inner.peers.now(),
    );
    if activity.working > 0 || activity.asking > 0 {
        return Err("Wait until the bot finishes its current work before updating it.".into());
    }
    let _wake_lock = crate::wakes::fire::FolderLock::take(
        bots.bots_folder().join(".firing"),
        Duration::from_secs(600),
    )
    .ok_or("A wake-up is being sent. Try again in a moment.")?;
    let folder = here.folder.clone();
    for rel in [
        "memory",
        "workspace",
        "workspace/.opencode",
        "workspace/.opencode/skills",
        "wakes",
        LINK,
        "MEMORY.md",
    ] {
        if folder
            .join(rel)
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_symlink())
        {
            return Err(
                "The bot has a linked folder or file. Its import was left unchanged.".into(),
            );
        }
    }
    let old = link(&folder)
        .filter(|l| l.identity == id)
        .ok_or("The import link is no longer here.")?;
    let m = material(bot, c, &id);
    super::job::given_job(&json!({"line":m.job.line,"details":m.job.details}))
        .map_err(str::to_owned)?;
    let stage = tempfile::Builder::new()
        .prefix(".import-")
        .tempdir_in(&folder)
        .map_err(|_| "Could not prepare the import.")?;
    let root = stage.path().join("new");
    let workspace = root.join("workspace");
    fs::create_dir_all(root.join("wakes")).map_err(|_| "Could not prepare the import.")?;
    bots.zone_files()
        .write(&root)
        .map_err(|_| "Could not prepare the import.")?;
    let memory = fs::read_to_string(folder.join("MEMORY.md"))
        .map_err(|_| "The bot’s memory could not be read.")?;
    atomic(
        &root.join("MEMORY.md"),
        memory.replace(MEMORY_LINK, "").as_bytes(),
    )
    .map_err(|_| "Could not prepare the memory.")?;
    let linked = prepare(
        &root,
        &workspace,
        &bots.inner.home,
        &bots.inner.account,
        &m,
        &id,
    )
    .map_err(|_| "Could not prepare the imported files.")?;
    // A user skill with the same name is not ours to replace.
    for name in &linked.skills {
        if !old.skills.contains(name)
            && folder
                .join("workspace/.opencode/skills")
                .join(name)
                .symlink_metadata()
                .is_ok()
        {
            return Err("A skill with that name already exists.".into());
        }
    }
    let before_job = job_of(&here, false);
    let mut swaps = Replacements(vec![]);
    let mut paths = vec![
        PathBuf::from(MEMORY),
        PathBuf::from("MEMORY.md"),
        PathBuf::from(LINK),
    ];
    for name in old
        .skills
        .iter()
        .chain(&linked.skills)
        .collect::<BTreeSet<_>>()
    {
        paths.push(PathBuf::from("workspace/.opencode/skills").join(name));
    }
    for name in crate::wakes::folder::names(&folder.join("wakes")) {
        if name
            .split('-')
            .nth(1)
            .is_some_and(|n| old.wakes.iter().any(|w| w == n))
        {
            paths.push(PathBuf::from("wakes").join(name));
        }
    }
    for name in crate::wakes::folder::names(&root.join("wakes")) {
        paths.push(PathBuf::from("wakes").join(name));
    }
    let old_wakes = crate::wakes::folder::names(&folder.join("wakes"));
    let kept = old_wakes
        .iter()
        .filter(|n| {
            !n.split('-')
                .nth(1)
                .is_some_and(|l| old.wakes.iter().any(|w| w == l))
        })
        .count();
    if kept + linked.wakes.len() > 50 {
        return Err("This bot would have more than 50 wake-ups.".into());
    }
    if fs::read_to_string(folder.join("MEMORY.md")).ok().as_ref() != Some(&memory) {
        return Err(
            "The bot’s memory changed while preparing the update. Preview it again.".into(),
        );
    }
    let undo = integration_changes(bots, &old.integrations, &m.mcp)?;
    let replaced = paths.into_iter().enumerate().try_for_each(|(i, p)| {
        swaps.move_one(
            root.join(&p),
            folder.join(&p),
            stage.path().join(format!("backup-{i}")),
        )
    });
    if replaced.is_ok()
        && bots
            .change_locked(
                existing,
                json!({"job":{"line":m.job.line,"details":m.job.details}}),
                None,
            )
            .await
            .is_ok()
    {
        bots.wakes().changed();
        return Ok(());
    }
    let restored = swaps.rollback();
    let integrations = undo_integrations(bots, undo);
    let job = bots
        .change_locked(
            existing,
            json!({"job":{"line":before_job.line,"details":before_job.details}}),
            None,
        )
        .await;
    if restored.is_err() || integrations.is_err() || job.is_err() {
        let _ = stage.keep();
        return Err("The update failed and could not be fully undone.".into());
    }
    Err("The update failed. The bot was left as it was.".into())
}
