//! The skills a person has written or agreed to: their package, their names on every computer,
//! saving one in the signed Marketplace library, and older ones taken into it.
use super::*;
use crate::skills::names::is_relative_file;
use crate::skills::store::pack_file;
use serde::{Deserialize, Serialize};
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

fn disk(e: impl std::fmt::Display) -> Answer {
    no(502, &format!("Couldn’t keep the skill: {e}"))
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

pub(super) fn valid_name(name: &str) -> bool {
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

/// Why a skill can't be added: a name in it that some computer can't keep. (Only for one being added.
/// One that's already installed stays, and updates, with the names it has.)
pub(super) fn unportable(skill: &InstalledSkill) -> Option<String> {
    let mut seen = HashMap::new();
    let whole = std::iter::once(skill.name.as_str()).chain(skill.files.iter().map(|file| file.path.as_str()));
    if let Some(odd) = whole.into_iter().find(|path| !portable_path(path)) {
        return Some(format!("This skill can’t be added: Windows can’t keep a file or folder named “{odd}”. Rename it in the skill and try again."));
    }
    skill.files.iter().find_map(|file| {
        let other = seen.insert(path_key(&file.path), &file.path)?;
        Some(format!("This skill can’t be added: “{other}” and “{}” are the same file on a Mac or Windows. Rename one in the skill and try again.", file.path))
    })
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

impl MarketplaceService {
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
