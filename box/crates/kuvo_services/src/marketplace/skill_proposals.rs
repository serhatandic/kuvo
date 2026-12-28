//! Skills agents propose, new or changed, for the person to add or save on a card in the chat
//! (`crate::proposals`). A yes saves it in the shared library (`own_skills`), its name
//! checked on every computer. Someone else's skill, changed, becomes the person's own copy.
use super::skill_tools::Act;
use super::own_skills::{Content, file_text, package, split_document};
use super::*;
use crate::proposals::{Answer, changed, Change, Done, Draft, Later, ProposalKind, Style, View, refused_text};
use crate::skills::{names::skill_name, store::pack_file};
use kuvo_server::Refusal;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[path = "written.rs"]
mod written;

pub const KIND: &str = "skill";
/// The most text a proposal takes: its card carries all of it.
const PROPOSED_BYTES: usize = 256 * 1024;
const USED: &str = "Every agent uses it from its next message.";

type Checked<T> = Result<T, (u16, Value)>;

/// What a proposal keeps: the skill it changes (none: a new one), how that was then, and only what
/// the agent gave.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Payload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skill: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    /// By path; none takes the file away.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    files: BTreeMap<String, Option<String>>,
}

impl Payload {
    fn gives_nothing(&self) -> bool {
        self.name.is_none() && self.description.is_none() && self.instructions.is_none() && self.files.is_empty()
    }
}

/// A skill as it is now.
struct Current {
    content: Content,
    front: String,
    revision: String,
    /// Whose updates stop once it's changed: another person's skill, or one from the catalog.
    theirs: Option<String>,
}

pub(super) fn message((_, answer): (u16, Value)) -> String {
    answer["message"].as_str().unwrap_or("That couldn't be done. Try again.").to_owned()
}

pub(super) fn refusal((status, answer): (u16, Value)) -> Refusal {
    let status = http::StatusCode::from_u16(status).unwrap_or(http::StatusCode::INTERNAL_SERVER_ERROR);
    // (What the card's route may say.)
    let status = if [400, 404, 409, 503].contains(&status.as_u16()) { status } else { http::StatusCode::CONFLICT };
    Refusal::new(status, message((status.as_u16(), answer)))
}

impl MarketplaceService {
    /// A skill of the person's as this computer has it now, changing nothing.
    fn skill_now(&self, name: &str) -> Checked<Option<Current>> {
        let state = self.read_state()?;
        let shared = state.skills.iter().find(|skill| skill.name == name);
        let (files, revision, theirs) = match shared {
            Some(skill) => {
                let theirs = match &skill.source {
                    Some(source) => Some(source.repository.split('/').next().unwrap_or_default().to_owned()),
                    None => (skill.origin == "catalog").then(|| "Kuvo".to_owned()),
                };
                (skill.files.clone(), skill_revision(skill), theirs)
            }
            // (An older one, in this computer's own folder: saving shares it first.)
            None => match self.skills.legacy_package(name) {
                Ok(Some(old)) if old.source.is_none() => {
                    let skill = InstalledSkill { name: name.into(), files: old.files, origin: "created".into(), source: None, version: None };
                    let revision = skill_revision(&skill);
                    (skill.files, revision, None)
                }
                _ => return Ok(None),
            },
        };
        let text = files.iter().find(|file| file.path == "SKILL.md").and_then(file_text)
            .ok_or_else(|| no(422, "SKILL.md must be a text file to change this skill."))?;
        let (front, instructions) = split_document(&text);
        Ok(Some(Current {
            content: Content {
                name: name.into(),
                description: skill_about(&text).description.unwrap_or_default(),
                instructions,
                files: files.into_iter().filter(|file| file.path != "SKILL.md").collect(),
            },
            front,
            revision,
            theirs,
        }))
    }

    /// What `skill_read` says: every skill's name and when it's used, or the one named, whole, or
    /// one of its files.
    pub async fn read_skills(&self, args: &serde_json::Map<String, Value>) -> Result<String, String> {
        let behind = if self.refresh_installations().await.is_err() || !self.list_state().confirmed() {
            "\n\n(The main computer couldn't be asked just now, so this may be behind.)"
        } else {
            ""
        };
        let text = |field: &str| args.get(field).and_then(Value::as_str).map(str::trim).filter(|given| !given.is_empty());
        let Some(name) = text("name") else {
            let state = self.read_state().map_err(message)?;
            let mut rows: BTreeMap<String, String> = state.skills.iter()
                .map(|skill| (skill.name.clone(), skill_about(&skill_text(skill)).description.unwrap_or_default()))
                .collect();
            for old in stored_skills(&self.home, &self.skills.skills_dir, None) {
                rows.entry(old.id).or_insert(old.summary);
            }
            let off = self.skills_here().map(|here| here.denied).unwrap_or_default();
            let updates = self.skill_updates.lock().unwrap().clone();
            let mut told: Vec<String> = rows.iter().map(|(name, used)| {
                let mut line = format!("- {name}: {}", used.split_whitespace().collect::<Vec<_>>().join(" "));
                if off.contains(name) { line.push_str(&format!(" (off on {})", self.computer_name)); }
                if updates.contains_key(name) { line.push_str(" (has an update)"); }
                line
            }).collect();
            if told.is_empty() { told.push("The user has no skills yet.".into()); }
            let deleted: BTreeSet<String> = self.skills.skill_trash_entries().iter().map(|entry| str_at(entry, "folder").to_owned()).filter(|name| !rows.contains_key(name)).collect();
            if !deleted.is_empty() { told.push(format!("\nDeleted, can be restored: {}", deleted.into_iter().collect::<Vec<_>>().join(", "))); }
            return Ok(format!("{}{behind}", told.join("\n")));
        };
        let missing = || format!("The user has no skill called {name}. Call skill_read without a name to list them.{behind}");
        let current = self.skill_now(name).map_err(message)?.ok_or_else(missing)?;
        if let Some(path) = text("file").filter(|path| *path != "SKILL.md") {
            let file = current.content.files.iter().find(|file| file.path == path)
                .ok_or_else(|| format!("{name} has no file {path}."))?;
            return file_text(file).ok_or_else(|| format!("{path} isn't a text file."));
        }
        let mut told = format!("name: {name}\nused when: {}\n", current.content.description);
        if let Some(by) = &current.theirs {
            told.push_str(&format!("by: {by} (changed, it becomes the user's own copy)\n"));
        }
        if !current.content.files.is_empty() {
            let paths: Vec<&str> = current.content.files.iter().map(|file| file.path.as_str()).collect();
            told.push_str(&format!("files: {}\n", paths.join(", ")));
        }
        Ok(format!("{told}\n{}{behind}", current.content.instructions))
    }

    /// `skill_propose`'s arguments as a proposal to put to the person, or why it can't be one.
    pub async fn propose_skill(&self, args: &serde_json::Map<String, Value>) -> Result<Draft, String> {
        let text = |field: &str| match args.get(field) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(given)) if !given.contains('\0') => Ok(Some(given.clone())),
            Some(_) => Err(format!("{field} must be text.")),
        };
        let given = |field: &str| text(field).map(|given| given.filter(|given| !given.trim().is_empty()));
        let mut payload = Payload {
            skill: given("skill")?.map(|skill| skill.trim().to_owned()),
            base: None,
            name: given("name")?.map(|name| skill_name(&name)),
            description: given("description")?.map(|used| used.trim().to_owned()),
            instructions: given("instructions")?,
            files: BTreeMap::new(),
        };
        for file in args.get("files").and_then(Value::as_array).into_iter().flatten() {
            let path = file["path"].as_str().map(str::trim).filter(|path| !path.is_empty() && *path != "SKILL.md")
                .ok_or("Give each file a path inside the skill. SKILL.md is written from name, description and instructions.")?;
            let text = match &file["text"] {
                Value::String(text) => Some(text.clone()),
                Value::Null if file.get("text").is_some() => None,
                _ => return Err(format!("Give {path} its whole text, or null to take it away.")),
            };
            payload.files.insert(path.to_owned(), text);
        }
        if payload.name.as_deref() == Some("") {
            return Err("Give the skill a name with letters a to z or digits, like release-checklist.".into());
        }
        if serde_json::to_string(&payload).map_or(0, |all| all.len()) > PROPOSED_BYTES {
            return Err("That's too much text for one skill: keep it under 256 KB.".into());
        }
        let reason = given("why")?;
        // (Asked first, so a list that's behind isn't taken for how things are. Offline it's this
        // computer's own copy, and saving checks again.)
        let _ = self.refresh_installations().await;
        let state = self.read_state().map_err(message)?;
        let Some(skill) = payload.skill.clone() else {
            let (Some(name), true, true) = (&payload.name, payload.description.is_some(), payload.instructions.is_some()) else {
                return Err("A new skill needs a name, a description (when agents use it) and its instructions. To change one the user has, give its name as skill.".into());
            };
            if state.skills.iter().any(|skill| skill.name == *name) || self.files_on_this_box(name) {
                return Err(format!("The user already has a skill called {name}. Give it as skill to change it, or pick another name."));
            }
            let content = proposed(&payload, None, &BTreeMap::new()).map_err(message)?;
            package(&content, "").map_err(message)?;
            let (key, title) = (format!("skill:{name}"), plain_title(name));
            let declined = format!("The skill {name} wasn't added.");
            return Ok(Draft {
                kind: KIND, key, title, declined, declined_words: "Not added".into(), quiet: false, reason,
                payload: json!(payload),
            });
        };
        let current = self.skill_now(&skill).map_err(message)?
            .ok_or_else(|| format!("The user has no skill called {skill}. Call skill_read to list them, or leave skill out to propose a new one."))?;
        let content = proposed(&payload, Some(&current), &BTreeMap::new()).map_err(message)?;
        package(&content, &current.front).map_err(message)?;
        if same(&content, &current.content) {
            return Err(format!("{skill} already says that. Nothing would change."));
        }
        payload.base = Some(current.revision);
        let declined = format!("The skill {skill} wasn't changed.");
        Ok(Draft {
            kind: KIND, key: format!("skill:{skill}"), title: plain_title(&skill), declined, declined_words: "Not saved".into(),
            quiet: false, reason, payload: json!(payload),
        })
    }

    /// Whether `skill` can be changed on a card: it's here, and its text is text.
    pub(super) fn can_change(&self, skill: &str) -> bool {
        matches!(self.skill_now(skill), Ok(Some(_)))
    }

    /// A skill as a card the person can fix by hand, with nothing proposed.
    pub(super) fn skill_as_it_is(&self, skill: &str) -> Result<Draft, String> {
        let current = self.skill_now(skill).map_err(message)?.ok_or("This skill isn't here any more.")?;
        let payload = Payload { skill: Some(skill.into()), base: Some(current.revision.clone()), ..Payload::default() };
        Ok(Draft {
            kind: KIND, key: format!("skill:{skill}"), title: plain_title(skill), quiet: payload.gives_nothing(), reason: None,
            declined: format!("The skill {skill} wasn't changed."), declined_words: "Not saved".into(), payload: json!(payload),
        })
    }
}

fn same(a: &Content, b: &Content) -> bool {
    let files = |content: &Content| content.files.iter().map(|file| (file.path.clone(), file.data.clone())).collect::<BTreeMap<_, _>>();
    a.name == b.name && a.description.trim() == b.description.trim() && a.instructions.trim_end() == b.instructions.trim_end() && files(a) == files(b)
}

/// The skill as it would be: how it is now, with what the agent gave and what the person changed.
fn proposed(payload: &Payload, current: Option<&Current>, edited: &BTreeMap<String, String>) -> Checked<Content> {
    let mut content = current.map(|current| current.content.clone()).unwrap_or_default();
    let edit = |key: &str| edited.get(key).cloned();
    if let Some(name) = edited.get("name").map(|name| skill_name(name)).or_else(|| payload.name.clone()) { content.name = name; }
    if let Some(used) = edit("description").or_else(|| payload.description.clone()) { content.description = used.trim().to_owned(); }
    if let Some(text) = edit("instructions").or_else(|| payload.instructions.clone()) { content.instructions = text; }
    let mut files = payload.files.clone();
    files.extend(edited.iter().filter_map(|(key, text)| Some((key.strip_prefix("file:")?.to_owned(), Some(text.clone())))));
    for (path, text) in files {
        content.files.retain(|file| file.path != path);
        if let Some(text) = text {
            content.files.push(pack_file(&path, text.as_bytes()));
        }
    }
    content.files.sort_by(|a, b| a.path.cmp(&b.path));
    if content.name.is_empty() {
        return Err(no(400, "Give the skill a name with letters a to z or digits."));
    }
    if content.description.trim().is_empty() || content.instructions.trim().is_empty() {
        return Err(no(400, "Say when the skill is used, and give its text."));
    }
    Ok(content)
}

fn field(key: &str, title: &str, style: Style, now: &str) -> Change {
    Change { key: key.into(), title: title.into(), style, now: Some(now.into()), editable: true, ..Change::default() }
}

/// The card's fields: all of a new skill's, or, for a change, what differs from how it is now.
fn fields(content: &Content, current: Option<&Current>, payload: &Payload) -> Vec<Change> {
    let mut name = field("name", "Name", Style::Title, &plain_title(&content.name));
    let used = field("description", "Used when", Style::Text, content.description.trim());
    let text = field("instructions", "Instructions", Style::Markdown, content.instructions.trim_end());
    let file = |path: &str, now: Option<&str>| Change {
        key: format!("file:{path}"), title: path.into(), style: Style::Text, now: now.map(str::to_owned),
        editable: now.is_some(), ..Change::default()
    };
    let Some(current) = current.filter(|_| !payload.gives_nothing()) else {
        let mut fields = vec![name, used, text];
        fields.extend(content.files.iter().map(|each| file(&each.path, file_text(each).as_deref())));
        return fields;
    };
    let was = &current.content;
    name.same = content.name == was.name;
    if !name.same { name.was = Some(plain_title(&was.name)); }
    let mut fields = vec![name, changed(used, Some(was.description.trim())), changed(text, Some(was.instructions.trim_end()))];
    for path in payload.files.keys() {
        let find = |content: &Content| content.files.iter().find(|file| file.path == *path).and_then(file_text);
        let (was, now) = (find(was), find(content));
        if was.is_some() || now.is_some() {
            fields.push(changed(file(path, now.as_deref()), was.as_deref()));
        }
    }
    fields
}

/// The skills' kind of proposal.
pub struct SkillProposals(pub Arc<MarketplaceService>);

impl ProposalKind for SkillProposals {
    fn undo<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            if let Some(written) = payload.get("written") {
                self.0.rewind_skill(payload, true, None).await.map_err(refusal)?;
                let name = str_at(written, "name");
                let added = written["before"].is_null();
                let did = if added { format!("removed the skill {name}") } else { format!("restored the previous version of {name}") };
                return Ok(Done {
                    line: format!("You {did}."), told: format!("The user {did}."),
                    words: if added { "Removed" } else { "Previous version restored" }.into(),
                    open: (!added).then(|| format!("skill:{name}")), ..Done::default()
                });
            }
            let act = Act::of(payload).and_then(Result::ok).ok_or_else(|| Refusal::new(http::StatusCode::NOT_FOUND, "This can't be undone any more."))?;
            self.0.undo_act(&act).await.map_err(refusal)
        })
    }

    fn with_message<'a>(&'a self, payload: &'a Value, back: bool, left: Option<&'a Value>) -> Later<'a, Result<Option<Value>, Refusal>> {
        Box::pin(async move {
            if payload.get("written").is_some() {
                return self.0.rewind_skill(payload, back, left).await.map_err(refusal);
            }
            let act = Act::of(payload).and_then(Result::ok).ok_or_else(|| Refusal::new(http::StatusCode::NOT_FOUND, "This can't be undone any more."))?;
            self.0.act_with_message(&act, back, left).await.map_err(refusal)
        })
    }

    fn redone(&self, payload: &mut Value, result: &Value) -> bool {
        if payload.get("written").is_none() || !result.is_string() || payload["written"]["after"] == *result {
            return false;
        }
        payload["written"]["after"] = result.clone();
        true
    }

    fn past(&self, payload: &Value) -> Option<String> {
        if payload.get("written").is_some() { return written::past(&self.0, payload); }
        self.0.act_past(&Act::of(payload)?.ok()?)
    }

    fn view<'a>(&'a self, payload: &'a Value) -> Later<'a, Result<View, String>> {
        Box::pin(async move {
            if let Some(act) = Act::of(payload) { return self.0.act_view(&act?); }
            let payload: Payload = serde_json::from_value(payload.clone()).map_err(|_| "Kuvo couldn't read this proposal.".to_owned())?;
            let Some(skill) = &payload.skill else {
                let content = proposed(&payload, None, &BTreeMap::new()).map_err(message)?;
                return Ok(View {
                    line: Some("New skill".into()),
                    notice: Some(format!("Add the skill {}?", plain_title(&content.name))),
                    note: Some("Every agent on your computers can use it.".into()),
                    verb: Some("Add Skill".into()),
                    changes: fields(&content, None, &payload),
                    ..View::default()
                });
            };
            let Some(current) = self.0.skill_now(skill).map_err(message)? else {
                return Ok(View {
                    line: Some("What changes".into()),
                    notice: Some(format!("Change the skill {}?", plain_title(skill))),
                    stale: Some("This skill has been removed since, so there's nothing to change.".into()),
                    base: "gone".into(),
                    ..View::default()
                });
            };
            let content = proposed(&payload, Some(&current), &BTreeMap::new()).map_err(message)?;
            let by_hand = payload.gives_nothing();
            let since = !by_hand && payload.base.as_deref() != Some(current.revision.as_str());
            let done = !by_hand && same(&content, &current.content);
            Ok(View {
                line: Some(match &current.theirs {
                    _ if !by_hand => "What changes".into(),
                    Some(by) => format!("Skill by {by}"),
                    None => "Your skill".into(),
                }),
                notice: Some(format!("Change the skill {}?", plain_title(skill))),
                verb: (!done).then(|| "Save".to_owned()),
                by_hand,
                only_changes: !by_hand,
                warning: current.theirs.as_ref().filter(|_| !done).map(|by| format!("Saves as your own copy. Updates by {by} stop.")),
                stale: if done {
                    Some("The skill already says this now.".into())
                } else {
                    since.then(|| "The skill has changed since. This is what would change now.".into())
                },
                changes: fields(&content, Some(&current), &payload),
                base: current.revision,
                ..View::default()
            })
        })
    }

    fn apply<'a>(&'a self, payload: &'a Value, answer: Answer) -> Later<'a, Result<Done, Refusal>> {
        Box::pin(async move {
            if let Some(act) = Act::of(payload) {
                let act = act.map_err(|why| Refusal::new(http::StatusCode::CONFLICT, why))?;
                let access = answer.source_access(&self.0.home).await?;
                return crate::skills::look::SOURCE.scope(access, self.0.act_apply(act, answer)).await;
            }
            let payload: Payload = serde_json::from_value(payload.clone())
                .map_err(|_| Refusal::new(http::StatusCode::CONFLICT, "Kuvo couldn't read this proposal."))?;
            let service = &self.0;
            let current = match &payload.skill {
                Some(skill) => {
                    // (An older one is shared first, as opening its page does.)
                    if service.files_on_this_box(skill) { service.adopt_legacy_skill(skill).await.map_err(refusal)?; }
                    Some(service.skill_now(skill).map_err(refusal)?.ok_or_else(|| Refusal::new(http::StatusCode::CONFLICT, "This skill has been removed since."))?)
                }
                None => None,
            };
            if current.as_ref().is_some_and(|current| current.revision != answer.base) {
                return Err(Refusal::new(http::StatusCode::CONFLICT, "The skill changed just now. Look at it again, then save."));
            }
            let content = proposed(&payload, current.as_ref(), &answer.edited).map_err(|(status, why)| {
                let named = answer.edited.get("name").is_some_and(|name| skill_name(name).is_empty());
                if named { refused_text("name", message((status, why))) } else { refusal((status, why)) }
            })?;
            let was = payload.skill.as_deref();
            // The name first, so the card can put the person there.
            if was != Some(content.name.as_str()) {
                let (_, check) = service.check_skill_name(&content.name, was).await;
                if check["takenOn"].as_array().is_some_and(|on| !on.is_empty()) {
                    return Err(refused_text("name", format!("You already have a skill called {}. Give this one another name.", plain_title(&content.name))));
                }
                if check["available"] != true {
                    let words = check["words"].as_str().unwrap_or("That name isn’t available.");
                    return Err(if check["valid"] == true { Refusal::new(http::StatusCode::CONFLICT, words) } else { refused_text("name", words) });
                }
            }
            let copy = current.as_ref().is_some_and(|current| current.theirs.is_some());
            let front = current.as_ref().map(|current| current.front.as_str()).unwrap_or_default();
            let revision = current.as_ref().map(|current| current.revision.as_str());
            service.save_written_skill(was, revision, &content, front, copy).await.map_err(refusal)?;
            let name = &content.name;
            let fixed = if answer.edited.is_empty() { "" } else {
                " The user changed the text first: read it with skill_read before you go by it."
            };
            let (did, line) = match was {
                None => ("Added", format!("You added the skill {name}.")),
                Some(_) => ("Saved", format!("You saved the changes to the skill {name}.")),
            };
            Ok(Done {
                line,
                words: format!("{did}. {USED}"),
                title: Some(plain_title(name)),
                look: None,
                open: Some(format!("skill:{name}")),
                brief: None,
                rows: Vec::new(),
                told: format!("{did} the skill {name}. Every agent on the user's computers can use it from its next message.{fixed}"),
                ..Done::default()
            })
        })
    }
}
