//! A skill written in its editor, as a box with `marketplace.skills.editor` holds it (#5476):
//! `GET`/`POST kuvo/marketplace/skill-editor` and `GET kuvo/marketplace/skill-name`. The draft is
//! held until it's saved or let go of, each change names the version it was made to, and an agent
//! drafting it writes a step each time a test (or a shot) says so. Nothing real drafts it.

use std::collections::HashMap;

use base64::Engine as _;
use serde_json::{Value, json};

use super::{Market, file, skill_md};

/// The words the box says on the editor's page.
const WORDS: &[(&str, &str)] = &[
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
    ("fileLimit", "Up to 100 files and 64 KiB in all."),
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
];

/// What the made-up agent drafts.
pub const DRAFT_NAME: &str = "release-checklist";
pub const DRAFT_WHEN: &str = "Cutting a release: bumping the version, moving the changelog's Unreleased lines, tagging, and the checks before anything is published.";
pub const DRAFT_BODY: &str = "# Release checklist

Follow these steps in order. Stop and ask before anything that publishes.

## Before you start
- Make sure the working tree is clean and you're on `main`.
- Run `scripts/check-version.sh` to read the current version.

## Steps
1. Bump the version in `Cargo.toml` and `package.json`.
2. Move the lines under **Unreleased** in `CHANGELOG.md` into the new version's section.
3. Run the focused tests for what changed since the last tag.
4. Commit as `Release vX.Y.Z`, then tag it.

## Done when
- The tag exists locally and the changelog names every change people would notice.
- You've said what's left for a person: pushing the tag and announcing it.
";
const DRAFT_SCRIPT: &str = "#!/bin/sh\n# The version in Cargo.toml, as the release steps read it.\nset -eu\n\ngrep -m1 '^version' Cargo.toml | cut -d '\"' -f2\n";

/// A state an editor is held in, for a shot or a test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Held {
    /// Written by hand so far, not saved.
    Written,
    /// An agent partway through drafting it.
    Drafting,
    /// An agent finished drafting it.
    Drafted,
    /// Drafting stopped, with what it had written.
    Stopped,
    /// Its name is another skill's already.
    Taken,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Content {
    name: String,
    description: String,
    instructions: String,
    /// Its other files: each path, and its text (none for a binary one, with its size).
    files: Vec<(String, Option<String>, usize)>,
}

#[derive(Clone, Debug)]
struct Draft {
    content: Content,
    before: Option<Content>,
    revision: Option<String>,
    version: String,
    state: String,
    agent: Option<String>,
    model: Option<Value>,
    run: Option<String>,
    problem: Option<String>,
    /// How far the agent has written (drafting).
    step: usize,
}

#[derive(Default)]
pub(super) struct Editor {
    drafts: HashMap<String, Draft>,
    next: usize,
}

fn key(skill: Option<&str>) -> String {
    skill.map_or_else(|| "new".to_owned(), |id| format!("skill-{id}"))
}

/// Lowercase letters, digits and hyphens, starting and ending with a letter or digit.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

fn no(status: u16, message: &str) -> (u16, Value) {
    (status, json!({ "message": message }))
}

impl Editor {
    fn version(&mut self) -> String {
        self.next += 1;
        format!("v{}", self.next)
    }

    fn view(&self, draft: &Draft, held: bool) -> Value {
        let mut files = vec![json!({ "path": "SKILL.md", "size": draft.content.instructions.len(), "text": draft.content.instructions })];
        let mut rest: Vec<_> = draft.content.files.iter().collect();
        rest.sort_by(|a, b| a.0.cmp(&b.0));
        for (path, text, size) in rest {
            let mut row = json!({ "path": path, "size": text.as_ref().map_or(*size, String::len) });
            if let Some(text) = text {
                row["text"] = json!(text);
            }
            files.push(row);
        }
        let content = &draft.content;
        let ready = draft.state != "drafting" && valid_name(&content.name) && !content.description.trim().is_empty() && !content.instructions.trim().is_empty();
        let words: serde_json::Map<String, Value> = WORDS.iter().map(|(key, word)| ((*key).to_owned(), json!(word))).collect();
        let mut view = json!({
            "name": content.name, "description": content.description, "instructions": content.instructions, "files": files,
            "version": draft.version, "held": held, "ready": ready, "draftState": draft.state, "canUndo": draft.before.is_some(),
            "words": words, "limits": { "bytes": 65536, "files": 100 },
        });
        if let Some(run) = &draft.run {
            view["runId"] = json!(run);
        }
        if let Some(model) = &draft.model {
            view["model"] = model.clone();
        }
        if let Some(revision) = &draft.revision {
            view["revision"] = json!(revision);
        }
        if let Some(agent) = &draft.agent {
            view["draftAgent"] = json!(agent);
        }
        match (&draft.problem, &draft.agent) {
            (Some(problem), _) => view["draftWords"] = json!(problem),
            (None, Some(agent)) => match draft.state.as_str() {
                "drafting" => view["draftWords"] = json!(format!("{agent} is drafting from your description…")),
                "drafted" => view["draftWords"] = json!(format!("Drafted by {agent}. Read it through, change anything, then save it.")),
                "stopped" => view["draftWords"] = json!("Drafting stopped. Your draft is still here."),
                _ => {}
            },
            _ => {}
        }
        view
    }

    /// The agent writes its next step into the draft being drafted (`true`: one was written).
    fn step(&mut self, key: &str) -> bool {
        let version = self.version();
        let Some(draft) = self.drafts.get_mut(key).filter(|draft| draft.state == "drafting") else { return false };
        draft.step += 1;
        draft.content.name = DRAFT_NAME.into();
        draft.content.description = DRAFT_WHEN.into();
        if draft.step == 1 {
            draft.content.instructions = DRAFT_BODY.lines().take(10).collect::<Vec<_>>().join("\n");
            draft.content.files.retain(|(path, ..)| path != "scripts/check-version.sh");
            draft.content.files.push(("scripts/check-version.sh".into(), Some(DRAFT_SCRIPT.into()), DRAFT_SCRIPT.len()));
        } else {
            draft.content.instructions = DRAFT_BODY.into();
            draft.state = "drafted".into();
            draft.run = None;
        }
        draft.version = version;
        true
    }
}

impl Market {
    fn skill_content(&self, id: &str) -> Result<(Content, String), (u16, Value)> {
        let skill = self.skills.iter().find(|skill| skill["id"] == json!(id)).ok_or_else(|| no(404, "This skill isn’t in your setup’s skill library."))?;
        if skill.get("source").is_some_and(Value::is_object) || skill["origin"] == json!("catalog") {
            return Err(no(409, "Edit a copy of this skill instead."));
        }
        let decode = |data: &Value| data.as_str().and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok());
        let mut content = Content { name: id.to_owned(), description: skill["summary"].as_str().unwrap_or_default().to_owned(), ..Content::default() };
        for each in skill["files"].as_array().into_iter().flatten() {
            let path = each["path"].as_str().unwrap_or_default().to_owned();
            let bytes = decode(&each["data"]).unwrap_or_default();
            let size = bytes.len();
            let text = String::from_utf8(bytes).ok();
            if path == "SKILL.md" {
                let text = text.unwrap_or_default();
                content.instructions = text.splitn(3, "---").nth(2).map(|body| body.trim_start_matches('\n').to_owned()).unwrap_or(text);
            } else {
                content.files.push((path, text, size));
            }
        }
        Ok((content, format!("rev-{id}")))
    }

    fn initial_draft(&mut self, skill: Option<&str>) -> Result<Draft, (u16, Value)> {
        let (content, revision) = match skill {
            Some(id) => {
                let (content, revision) = self.skill_content(id)?;
                (content, Some(revision))
            }
            None => (Content::default(), None),
        };
        Ok(Draft { version: revision.clone().unwrap_or_else(|| "new".into()), content, before: None, revision, state: "idle".into(), agent: None, model: None, run: None, problem: None, step: 0 })
    }

    /// Holds the editor's draft of a new skill in `held`'s state.
    pub fn hold_skill_draft(&mut self, held: Held) {
        let version = self.editor.version();
        let mut content = Content { name: DRAFT_NAME.into(), description: DRAFT_WHEN.into(), instructions: DRAFT_BODY.into(), files: vec![("scripts/check-version.sh".into(), Some(DRAFT_SCRIPT.into()), DRAFT_SCRIPT.len())] };
        let (state, agent) = match held {
            Held::Written => ("idle", None),
            Held::Drafting | Held::Drafted => ("drafting", Some("Claude".to_owned())),
            Held::Stopped => ("stopped", Some("Claude".to_owned())),
            Held::Taken => {
                content.name = "release".into();
                ("idle", None)
            }
        };
        let draft = Draft {
            content,
            before: agent.as_ref().map(|_| Content::default()),
            revision: None,
            version,
            state: state.into(),
            model: agent.as_ref().map(|_| json!({ "providerID": "anthropic", "id": "claude-opus-5-5" })),
            run: (state == "drafting").then(|| "run-1".to_owned()),
            agent,
            problem: None,
            step: 0,
        };
        self.editor.drafts.insert(key(None), draft);
        if matches!(held, Held::Drafting | Held::Drafted) {
            self.editor.drafts.get_mut("new").expect("held").state = "drafting".into();
            self.editor.step("new");
            if held == Held::Drafted {
                self.editor.step("new");
            }
        }
    }

    /// The drafting agent writes its next step into the new skill's draft.
    pub fn skill_draft_step(&mut self) -> bool {
        self.editor.step("new")
    }

    /// Whether `name` is already a skill's (but `except`'s, the one being renamed).
    fn name_taken(&self, name: &str, except: Option<&str>) -> bool {
        if except == Some(name) {
            return false;
        }
        self.skills.iter().chain(self.found.iter()).any(|skill| skill["id"] == json!(name)) || self.catalog_skill(name).is_some()
    }

    pub(super) fn skill_name(&self, name: &str, skill: Option<&str>, here: &str) -> Value {
        if !valid_name(name) {
            return json!({ "valid": false, "available": false, "words": "Use lowercase letters a to z, digits and hyphens (up to 64 characters), starting and ending with a letter or digit. The name must work on every computer.", "takenOn": [], "unchecked": [] });
        }
        if self.name_taken(name, skill) {
            return json!({ "valid": true, "available": false, "words": format!("There’s a skill called {name} on {here}."), "takenOn": [here], "unchecked": [] });
        }
        json!({ "valid": true, "available": true, "words": "This name is available.", "takenOn": [], "unchecked": [] })
    }

    pub(super) fn editor_read(&mut self, skill: Option<&str>) -> (u16, Value) {
        let key = key(skill);
        if let Some(draft) = self.editor.drafts.get(&key) {
            return (200, self.editor.view(draft, true));
        }
        match self.initial_draft(skill) {
            Ok(draft) => (200, self.editor.view(&draft, false)),
            Err(refused) => refused,
        }
    }

    pub(super) fn editor_act(&mut self, body: &Value, here: &str) -> (u16, Value) {
        let skill = body["skill"].as_str().map(str::to_owned);
        let skill = skill.as_deref();
        let key = key(skill);
        let (mut draft, held) = match self.editor.drafts.get(&key) {
            Some(draft) => (draft.clone(), true),
            None => match self.initial_draft(skill) {
                Ok(draft) => (draft, false),
                Err(refused) => return refused,
            },
        };
        let action = body["action"].as_str().unwrap_or_default();
        let current_run = draft.state == "drafting" && draft.run.is_some() && body["runId"] == json!(draft.run);
        if body["version"] != json!(draft.version) && !(current_run && matches!(action, "stop" | "discard" | "undo")) {
            return no(409, "The draft changed elsewhere. Read it again first.");
        }
        if draft.state == "drafting" && !matches!(action, "stop" | "discard" | "undo") {
            return no(409, "Stop drafting before changing or saving the skill.");
        }
        let text = |field: &str| body[field].as_str().map(str::to_owned);
        let patch = |draft: &mut Draft| {
            for (field, target) in [("name", &mut draft.content.name), ("description", &mut draft.content.description), ("instructions", &mut draft.content.instructions)] {
                if let Some(value) = text(field) {
                    *target = value;
                }
            }
        };
        match action {
            "discard" => {
                self.editor.drafts.remove(&key);
                return match self.initial_draft(skill) {
                    Ok(draft) => (200, self.editor.view(&draft, false)),
                    Err(refused) => refused,
                };
            }
            "stop" => {
                if draft.state != "drafting" {
                    return (200, self.editor.view(&draft, held));
                }
                draft.state = "stopped".into();
                draft.run = None;
            }
            "undo" => {
                if let Some(before) = draft.before.take() {
                    draft.content = before;
                }
                draft.state = "idle".into();
                draft.problem = None;
                draft.run = None;
            }
            "update" | "save" => patch(&mut draft),
            "add-file" | "edit-file" | "rename-file" | "delete-file" => {
                let Some(path) = text("path").filter(|path| !path.trim().is_empty() && !path.eq_ignore_ascii_case("SKILL.md") && !path.starts_with('/')) else {
                    return no(400, "Choose a file inside the skill, other than SKILL.md.");
                };
                let at = draft.content.files.iter().position(|(each, ..)| *each == path);
                match (action, at) {
                    ("add-file", Some(_)) => return no(409, "A file already uses that path."),
                    ("add-file", None) => {
                        let (text, size) = match text("data").and_then(|data| base64::engine::general_purpose::STANDARD.decode(data).ok()) {
                            Some(bytes) => (String::from_utf8(bytes.clone()).ok().filter(|text| !text.contains('\0')), bytes.len()),
                            None => {
                                let words = text("text").unwrap_or_default();
                                let size = words.len();
                                (Some(words), size)
                            }
                        };
                        draft.content.files.push((path, text, size));
                    }
                    (_, None) => return no(404, "That file does not exist."),
                    ("edit-file", Some(at)) => {
                        if draft.content.files[at].1.is_none() {
                            return no(422, "Binary files cannot be edited as text.");
                        }
                        let words = text("text").unwrap_or_default();
                        draft.content.files[at].2 = words.len();
                        draft.content.files[at].1 = Some(words);
                    }
                    ("rename-file", Some(at)) => {
                        let Some(to) = text("to").filter(|to| !to.trim().is_empty() && !to.eq_ignore_ascii_case("SKILL.md")) else {
                            return no(400, "Choose a path inside the skill.");
                        };
                        draft.content.files[at].0 = to;
                    }
                    (_, Some(at)) => {
                        draft.content.files.remove(at);
                    }
                }
            }
            "draft" => {
                patch(&mut draft);
                if text("request").is_none_or(|request| request.trim().is_empty()) {
                    return no(400, "Describe what the skill should teach an agent.");
                }
                if !body["model"]["id"].is_string() || !body["model"]["providerID"].is_string() {
                    return no(400, "Choose a model on this computer.");
                }
                draft.before = Some(draft.content.clone());
                draft.agent = Some("Claude".into());
                draft.model = Some(body["model"].clone());
                draft.state = "drafting".into();
                draft.run = Some(format!("run-{}", self.editor.next + 1));
                draft.problem = None;
                draft.step = 0;
            }
            _ => return no(400, "Choose an editor action."),
        }
        if action == "save" {
            let content = draft.content.clone();
            if !valid_name(&content.name) || content.description.trim().is_empty() || content.instructions.trim().is_empty() {
                return no(400, "Give the skill a valid name, description and instructions.");
            }
            if skill != Some(content.name.as_str()) && self.name_taken(&content.name, skill) {
                return no(409, &format!("There’s a skill called {} on {here}.", content.name));
            }
            let mut files = vec![file("SKILL.md", &skill_md(&content.name, content.description.trim(), content.instructions.trim_end()))];
            for (path, text, _) in &content.files {
                files.push(file(path, text.as_deref().unwrap_or_default()));
            }
            let card = json!({ "id": content.name, "title": content.name, "summary": content.description.trim(), "category": "Your skills", "origin": "created", "files": files });
            self.skills.retain(|each| Some(each["id"].as_str().unwrap_or_default()) != skill && each["id"] != json!(content.name));
            self.skills.push(card);
            self.editor.drafts.remove(&key);
            let revision = format!("rev-{}", content.name);
            draft.revision = Some(revision.clone());
            draft.version = revision;
            draft.state = "idle".into();
            draft.before = None;
            draft.agent = None;
            draft.model = None;
            draft.problem = None;
            draft.run = None;
            return (200, self.editor.view(&draft, false));
        }
        draft.version = self.editor.version();
        let view = self.editor.view(&draft, true);
        self.editor.drafts.insert(key, draft);
        (200, view)
    }
}
