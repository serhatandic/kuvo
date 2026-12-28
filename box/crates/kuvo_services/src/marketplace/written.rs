//! The way back from a requested skill write. Keep only changed files, with
//! their positions so even the earlier package revision is restored exactly.
use super::*;
use super::skill_tools::Came;
use crate::proposals::AtOnce;

#[derive(Serialize, Deserialize)]
struct Written {
    name: String,
    before: Option<String>,
    after: String,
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
    pub async fn save_requested(&self, draft: Draft) -> Result<Came, String> {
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
                if payload.base.as_deref() != Some(&current.revision) || current.revision != skill_revision(old) {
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
            was: different(had, &new.files), now: different(&new.files, had),
        };
        if old.is_some_and(|old| written.patched(new.clone(), true).as_ref() != Some(old)) {
            return Ok(Came::Ask(draft));
        }
        let undo = json!({ "written": written });
        if serde_json::to_vec_pretty(&undo).map_or(true, |bytes| bytes.len() > 768 * 1024) {
            return Ok(Came::Ask(draft));
        }
        self.save_written_skill(payload.skill.as_deref(), payload.base.as_deref(), &content, front, false).await.map_err(message)?;
        let did = if old.is_some() { "Changed" } else { "Saved" };
        Ok(Came::Done(AtOnce {
            kind: KIND, title: plain_title(name), words: format!("{did} skill"), line: None,
            look: None, undo: "Undo", show: None, changes: Vec::new(), open: Some(format!("skill:{name}")),
            payload: undo,
        }, format!("{did} the skill {name}. The user sees that here, with Undo.")))
    }

    pub(in crate::marketplace::routes) async fn rewind_skill(&self, payload: &Value, back: bool, left: Option<&Value>) -> Checked<Option<Value>> {
        let written = Written::read(payload)?;
        let name = &written.name;
        let changed = || no(409, "The skill changed again, so it stays as it is.");
        self.refresh_installations().await?;
        let state = self.read_state()?;
        let current = state.skills.iter().find(|s| s.name == *name);
        let is = current.map(|s| installation_revision(&state, s));
        let target = if back { written.before.as_ref() } else { Some(&written.after) };
        if is.as_ref() == target { return Ok(None); }
        if back && is.as_ref() != Some(&written.after) { return Err(changed()); }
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
                if back && skill_revision(&next) != *before || !back && installation_revision(&state, &next) != written.after {
                    return Err(changed());
                }
                self.save("edit-skill", json!({"skill":next, "original":name, "was":was}), &[]).await
            }
        };
        if status != 200 { return Err((status, answer)); }
        if back && written.before.is_none() {
            return Ok(Some(json!(removal_for(&self.read_state()?, name).map(|r| &r.key))));
        }
        Ok(Some(Value::Null))
    }
}

pub(super) fn past(service: &MarketplaceService, payload: &Value) -> Option<String> {
    let written = Written::read(payload).ok()?;
    let state = service.read_state().ok()?;
    let Some(skill) = state.skills.iter().find(|s| s.name == written.name) else { return Some("Removed since".into()) };
    (installation_revision(&state, skill) != written.after).then(|| "Changed again since".into())
}
