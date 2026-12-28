//! The way back from a requested skill write. Keep only changed files, with
//! their positions so even the earlier package revision is restored exactly.
use super::*;
use crate::marketplace::routes::skill_tools::Came;
use crate::proposals::{Asker, AtOnce, Proposals};

#[derive(Serialize, Deserialize)]
struct Written {
    name: String,
    before: Option<String>,
    after: String,
    package: String,
    was: Vec<(usize, SkillFile)>,
    now: Vec<(usize, SkillFile)>,
}

fn different(files: &[SkillFile], other: &[SkillFile]) -> Vec<(usize, SkillFile)> {
    let by_path: BTreeMap<_, _> = other.iter().map(|file| (file.path.as_str(), &file.sha256)).collect();
    files.iter().enumerate().filter(|(_, file)| by_path.get(file.path.as_str()).copied() != Some(&file.sha256))
        .map(|(at, file)| (at, file.clone())).collect()
}

impl Written {
    fn patched(&self, mut skill: InstalledSkill, back: bool) -> Option<InstalledSkill> {
        let (remove, add) = if back { (&self.now, &self.was) } else { (&self.was, &self.now) };
        for (at, file) in remove.iter().rev() {
            if skill.files.get(*at)? != file { return None; }
            skill.files.remove(*at);
        }
        for (at, file) in add {
            if *at > skill.files.len() { return None; }
            skill.files.insert(*at, file.clone());
        }
        Some(skill)
    }

    fn read(payload: &Value) -> Checked<Self> {
        serde_json::from_value(payload["written"].clone()).map_err(|_| no(409, "Kuvo couldn’t read the earlier version of this skill."))
    }
}

impl MarketplaceService {
    /// Only what can go back exactly. A change of source, an import, a
    /// rename, or text too large to keep beside Undo still gets its card.
    pub async fn save_requested(&self, draft: Draft, proposals: &Proposals, asker: &Asker, retry: Value) -> Result<Came, String> {
        let payload: Payload = serde_json::from_value(draft.payload.clone()).map_err(|_| "Kuvo couldn’t read this skill.")?;
        let state = self.read_state().map_err(message)?;
        let old = payload.skill.as_deref().and_then(|name| state.skills.iter().find(|s| s.name == name));
        if payload.skill.is_some() && old.is_none_or(|s| s.origin != "created" || s.source.is_some()
            || s.version.is_some() || payload.name.as_ref().is_some_and(|name| *name != s.name))
            || payload.files.keys().any(|path| crate::skills::look::is_script(path))
        {
            return Ok(Came::Ask(draft));
        }
        let current = match old {
            Some(old) => {
                let current = self.skill_now(&old.name).map_err(message)?.ok_or("This skill has been removed since.")?;
                if payload.base.as_deref() != Some(current.revision.as_str()) || current.revision != skill_revision(old) {
                    return Err("This skill changed meanwhile. Read it again before saving.".into());
                }
                Some(current)
            }
            None => None,
        };
        let content = proposed(&payload, current.as_ref(), &BTreeMap::new()).map_err(message)?;
        let name = &content.name;
        if removal_for(&state, name).is_some()
            || old.is_none() && self.installations.setup_state().is_some_and(|setup| !setup.main_here
                && !self.peers.computers(&self.computer_name).iter().any(|peer|
                    peer.key == setup.primary && peer.supports_skill_removal))
        {
            return Ok(Came::Ask(draft));
        }
        let front = current.as_ref().map(|s| s.front.as_str()).unwrap_or_default();
        let new = InstalledSkill {
            name: name.clone(), files: package(&content, front).map_err(message)?,
            origin: "created".into(), source: None, version: None,
        };
        let had = old.map(|s| s.files.as_slice()).unwrap_or_default();
        let written = Written {
            name: name.clone(), before: old.map(skill_revision), after: installation_revision(&state, &new),
            package: skill_revision(&new),
            was: different(had, &new.files), now: different(&new.files, had),
        };
        if old.is_some_and(|old| written.patched(new.clone(), true).as_ref() != Some(old)) {
            return Ok(Came::Ask(draft));
        }
        let undo = json!({ "written": written, "retry": retry });
        if serde_json::to_vec_pretty(&undo).map_or(true, |bytes| bytes.len() > 768 * 1024) {
            return Ok(Came::Ask(draft));
        }
        let added = old.is_none();
        let did = if added { "Saved" } else { "Changed" };
        let step = proposals.done_at_once(asker.clone(), AtOnce {
            kind: KIND, title: plain_title(name), words: format!("{did} skill"), line: None,
            look: None, undo: "Undo", show: None, changes: Vec::new(), open: Some(format!("skill:{name}")),
            payload: undo,
        })?;
        if let Err(failure) = self.save_written_skill(payload.skill.as_deref(), payload.base.as_deref(), &content, front, false).await {
            // The main computer may have committed before its answer was lost.
            // Keep the earlier bytes if we can't establish the result yet.
            if self.refresh_installations().await.is_err() { return Err(message(failure)); }
            let state = self.read_state().map_err(message)?;
            if !state.skills.iter().any(|s| s.name == *name && installation_revision(&state, s) == written.after) {
                if let Some(id) = step["id"].as_str() { proposals.forget_done(id); }
                return Err(message(failure));
            }
        }
        Ok(Came::Kept(step, format!("{did} the skill {name}. The user sees that here, with Undo.")))
    }

    /// A retry after a lost answer will normally find the name taken or
    /// the edit already present. Only recover a line for that exact result.
    pub async fn recovered_write(&self, proposals: &Proposals, asker: &Asker, retry: &Value) -> Option<Came> {
        let (mut step, payload) = proposals.saved_change(&asker.session, KIND, retry)?;
        let written = Written::read(&payload).ok()?;
        if proposals.already_shown(&asker.session, &step["id"]).await { return None; }
        self.refresh_installations().await.ok()?;
        let state = self.read_state().ok()?;
        let skill = state.skills.iter().find(|s| s.name == written.name)?;
        if installation_revision(&state, skill) != written.after { return None; }
        step["open"] = json!(format!("skill:{}", skill.name));
        step["words"] = json!(if written.before.is_none() { "Saved skill" } else { "Changed skill" });
        Some(Came::Kept(step, format!("The skill {} is already saved. The user can undo that here.", skill.name)))
    }

    pub(in crate::marketplace::routes) async fn rewind_skill(&self, payload: &Value, back: bool, left: Option<&Value>) -> Checked<Option<Value>> {
        let written = Written::read(payload)?;
        let name = &written.name;
        let changed = || no(409, "The skill changed again, so it stays as it is.");
        self.refresh_installations().await?;
        let state = self.read_state()?;
        let current = state.skills.iter().find(|s| s.name == *name);
        let is = current.map(|s| installation_revision(&state, s));
        if back {
            if current.map(skill_revision) == written.before { return Ok(None); }
            if is.as_ref() != Some(&written.after) { return Err(changed()); }
        } else if current.is_some_and(|s| skill_revision(s) == written.package) {
            // A retry after Restore succeeded must still rebind Undo to
            // that exact Restore, never an unrelated later installation.
            if is.as_ref() == Some(&written.after) { return Ok(None); }
            if written.before.is_none() && state.removed_skills.iter().flatten().rev()
                .find(|r| r.name == *name && r.restored == Some(true)).map(|r| r.key.as_str()) == left.and_then(Value::as_str)
                && left.is_some_and(Value::is_string)
            {
                return Ok(Some(json!(is)));
            }
            return Err(changed());
        }
        let (status, answer) = match &written.before {
            None if back => {
                self.save("remove-skill-everywhere", json!({"id":name, "managed":true, "was":written.after}), &[]).await
            }
            None => {
                let removed = removal_for(&state, name).filter(|r| Some(r.key.as_str()) == left.and_then(Value::as_str)).ok_or_else(changed)?;
                let files: Vec<_> = written.now.iter().map(|(_, file)| file).collect();
                self.save("restore-skill", json!({"id":name, "key":removed.key, "files":files}), &[]).await
            }
            Some(before) => {
                let skill = current.ok_or_else(changed)?;
                let was = skill_revision(skill);
                if !back && was != *before { return Err(changed()); }
                let next = written.patched(skill.clone(), back).ok_or_else(changed)?;
                if back && skill_revision(&next) != *before || !back && skill_revision(&next) != written.package {
                    return Err(changed());
                }
                self.save("edit-skill", json!({"skill":next, "original":name, "was":was}), &[]).await
            }
        };
        if status != 200 { return Err((status, answer)); }
        if back && written.before.is_some() { return Ok(Some(Value::Null)); }
        // Removal and Restore can be committed by the main computer
        // without returning a snapshot in the mutation's reply.
        self.refresh_installations().await?;
        let state = self.read_state()?;
        if back {
            let removed = removal_for(&state, name).ok_or_else(changed)?;
            return Ok(Some(json!(removed.key)));
        }
        let skill = state.skills.iter().find(|s| s.name == *name && skill_revision(s) == written.package).ok_or_else(changed)?;
        if written.before.is_none() && state.removed_skills.iter().flatten().rev()
            .find(|r| r.name == *name && r.restored == Some(true)).map(|r| r.key.as_str()) != left.and_then(Value::as_str)
        {
            return Err(changed());
        }
        Ok(Some(json!(installation_revision(&state, skill))))
    }
}

pub(super) fn past(service: &MarketplaceService, payload: &Value) -> Option<String> {
    let written = Written::read(payload).ok()?;
    let state = service.read_state().ok()?;
    let Some(skill) = state.skills.iter().find(|s| s.name == written.name) else { return Some("Removed since".into()) };
    (installation_revision(&state, skill) != written.after).then(|| "Changed again since".into())
}
