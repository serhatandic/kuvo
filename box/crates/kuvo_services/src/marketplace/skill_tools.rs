//! What an agent does with the person's skills when they ask: adds them from a link, a repository,
//! a folder or Kuvo's own list, brings the newer version, turns them off and on, deletes them and
//! brings them back. It goes through the same code as the Marketplace page's own buttons.
//!
//! Adding and updating change what agents are told and may bring scripts: they ask on a card, which
//! shows what would be there. The rest is easy to take back: it happens at once, with Undo.
use super::*;
use super::own_skills::{listed, split_document};
use super::skill_proposals::{KIND, message, refusal};
use crate::proposals::{Answer, AtOnce, Change, Done, Draft, Row, Style, View, changed};
use crate::skills::{look::{Found, Offer, is_script}, pasted::{self, Pasted}};
use kuvo_server::Refusal;
use serde::{Deserialize, Serialize};

/// How many skills one card offers. With more, the agent asks which first.
const ON_A_CARD: usize = 12;
/// The most text of the files a card carries: what's over is named, with its size.
const SHOWN_BYTES: usize = 200 * 1024;
const FILES_NAMED: usize = 40;
const AT_ONCE: usize = 4;
const TEXT: usize = 8_000;
const NEXT: &str = "Every agent uses it from its next message.";

/// What comes of an agent's request.
pub enum Came {
    /// The person decides, on a card.
    Ask(Draft),
    /// It's done, and can be taken back. `told`: what the agent reads.
    Done(AtOnce, String),
    /// Text is saved only after the old version is durable.
    Kept(Value, String),
    /// Nothing to do or to ask yet, in words for the agent.
    Said(String),
}

/// One skill as the card has it. Its files are fetched again on a yes, and have to be these.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Adding {
    name: String,
    title: String,
    description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    from: String,
    /// How to fetch exactly this one (`SkillLibrary::package`). None: it's in Kuvo's own list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    add: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    clash: Option<String>,
    revision: String,
    files: Vec<Shown>,
}

/// A file as the card shows it: its text, or only how large it is.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Shown {
    path: String,
    size: u64,
    /// Its SHA-256.
    sum: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

/// A switch belongs to an installation. Undoing a deletion gives the
/// installation a new key, but brings back the same package.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct Switch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    package: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub(super) enum Act {
    Add { skills: Vec<Adding> },
    /// `was`: the revision it replaces. `at`: the commit it's fetched at again; none: Kuvo's list.
    Update {
        skill: String,
        was: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        by: Option<String>,
        revision: String,
        files: Vec<Shown>,
    },
    /// `used`: when agents use it.
    TurnOn {
        skill: String, used: Option<String>,
        #[serde(flatten)]
        switch: Switch,
    },
    Restore { skill: String, used: Option<String> },
    /// Done already: these are what Undo takes back.
    TurnOff {
        skill: String,
        #[serde(flatten)]
        switch: Switch,
    },
    Delete { skill: String },
}

impl Act {
    /// Whether a skill proposal's payload is one of these, and not a text an agent wrote.
    pub(super) fn of(payload: &Value) -> Option<Result<Self, String>> {
        payload.get("do").is_some().then(|| serde_json::from_value(payload.clone()).map_err(|_| "Kuvo couldn't read this proposal.".to_owned()))
    }
}

fn shown(files: &[SkillFile]) -> Vec<Shown> {
    let mut left = SHOWN_BYTES;
    skill_md_first(files).into_iter().map(|file| {
        let text = skill_file_text(file).filter(|text| text.len() <= left && !text.contains('\0'));
        left -= text.as_ref().map_or(0, String::len);
        Shown { path: file.path.clone(), size: (file.data.len() / 4 * 3) as u64, sum: file.sha256.clone(), text }
    }).collect()
}

fn size_words(size: u64) -> String {
    if size >= 1024 * 1024 { format!("{:.1} MB", size as f64 / 1_048_576.) } else { format!("{} KB", size.div_ceil(1024).max(1)) }
}

fn used_when(used: Option<&str>) -> Vec<Change> {
    used.map(|used| Change { key: "description".into(), title: "Used when".into(), style: Style::Text, now: Some(used.to_owned()), ..Change::default() }).into_iter().collect()
}

/// A skill's files as a card has them: when it's used, its instructions, and the rest by name.
fn contents(skill: &Adding) -> Vec<Change> {
    let mut changes = used_when(Some(&skill.description));
    for file in skill.files.iter().take(FILES_NAMED) {
        let main = file.path.eq_ignore_ascii_case("SKILL.md");
        let mut change = Change { key: format!("file:{}", file.path), title: file.path.clone(), style: Style::Text, more: !main, first: Some(12), ..Change::default() };
        match &file.text {
            Some(text) if main => {
                let others = other_settings(text);
                if !others.is_empty() {
                    changes.push(Change { key: "settings".into(), title: "Also sets".into(), style: Style::Text, now: Some(others.join("\n")), ..Change::default() });
                }
                (change.title, change.style, change.now) = ("Instructions".into(), Style::Markdown, Some(split_document(text).1.trim().to_owned()));
            }
            Some(text) => change.now = Some(text.trim_end().to_owned()),
            None => (change.style, change.now, change.first) = (Style::Line, Some(format!("{}, not shown here", size_words(file.size))), None),
        }
        changes.push(change);
    }
    if skill.files.len() > FILES_NAMED {
        changes.push(Change { key: "files".into(), title: "More files".into(), now: Some(format!("{} more, not shown here", skill.files.len() - FILES_NAMED)), more: true, ..Change::default() });
    }
    changes
}

/// What the person should know of its scripts before they say yes.
fn scripts(skills: &[&Adding]) -> Option<String> {
    let count = skills.iter().flat_map(|skill| &skill.files).filter(|file| is_script(&file.path)).count();
    match count {
        0 => None,
        1 => Some("1 file in it is a script an agent can run.".into()),
        count => Some(format!("{count} files in {} are scripts an agent can run.", if skills.len() == 1 { "it" } else { "them" })),
    }
}

fn whose(by: Option<&str>, from: &str) -> String {
    match by {
        Some(by) if !from.eq_ignore_ascii_case(by) => format!("by {by}, from {from}"),
        _ => format!("from {from}"),
    }
}

fn add_verbs(most: usize) -> Vec<String> {
    (1..=most).map(|count| if count == 1 { "Add 1 Skill".to_owned() } else { format!("Add {count} Skills") }).collect()
}

fn word<'a>(args: &'a serde_json::Map<String, Value>, field: &str) -> Option<&'a str> {
    args.get(field).and_then(Value::as_str).map(str::trim).filter(|given| !given.is_empty())
}

impl MarketplaceService {
    /// `skill_add`: what `from` leads to, on a card.
    pub async fn add_skills(&self, args: &serde_json::Map<String, Value>, access: crate::tool_access::ToolAccess) -> Result<Came, String> {
        crate::skills::look::SOURCE.scope(access, self.from_source(args)).await
    }

    async fn from_source(&self, args: &serde_json::Map<String, Value>) -> Result<Came, String> {
        let from = word(args, "from").filter(|from| from.len() <= TEXT).ok_or("Give from: a link, a repository like owner/name, a folder on this computer, or the name of one of Kuvo's own skills.")?;
        // A pasted file or tree URL can become a repository lookup.
        // Weigh the exact address first, before that conversion.
        if let Ok(url) = url::Url::parse(from) && matches!(url.scheme(), "http" | "https") {
            crate::skills::look::check_link(url.as_str()).await.map_err(|why| why.message)?;
        }
        let chosen: Vec<&str> = args.get("skills").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::trim).filter(|name| !name.is_empty()).collect();
        self.refresh_installations().await.map_err(message)?;
        let why = word(args, "why").map(str::to_owned);
        if let Some(own) = self.own_offer(from)? {
            return Ok(Came::Ask(add_draft(vec![own], why)));
        }
        let service = "is a service, not a skill. Use service_add for it.";
        match pasted::pasted(from) {
            Pasted::Command(_) => return Err(format!("{from} {}", "is a command, not a skill. Use service_add for an MCP server that runs as a command.")),
            Pasted::Page(url) if self.known_service(&url).await.is_some() || look::like_a_service(&url) => return Err(format!("{url} {service}")),
            Pasted::Words(words) => return Err(format!("“{words}” isn't a link, a repository, a folder or one of Kuvo's own skills. Find the skill's repository first, then give its link.")),
            _ => {}
        }
        let looked = self.skill_library.look(from, &self.account_home).await.map_err(|failure| failure.message)?;
        let offers = match looked.found {
            Found::Skills { offers, .. } => offers,
            Found::Address(url) => return Err(format!("There's no skill at {url}. If it's a service, use service_add.")),
            Found::Nothing { line, .. } => return Err(line),
            Found::Command(_) | Found::Words(_) => return Err("That doesn't lead to a skill.".into()),
        };
        let called = |offer: &Offer, name: &str| offer.name.eq_ignore_ascii_case(name) || offer.title.eq_ignore_ascii_case(name);
        if let Some(missing) = chosen.iter().find(|name| !offers.iter().any(|offer| called(offer, name))) {
            return Err(format!("There's no skill called {missing} there. These are: {}.", offers.iter().map(|offer| offer.name.as_str()).collect::<Vec<_>>().join(", ")));
        }
        let wanted: Vec<&Offer> = offers.iter().filter(|offer| chosen.is_empty() || chosen.iter().any(|name| called(offer, name))).collect();
        let names = self.names().await;
        let (had, new): (Vec<&Offer>, Vec<&Offer>) = wanted.into_iter().partition(|offer| names.installed(offer).is_some());
        if new.is_empty() {
            return Err(format!("The user has {} already. skill_read reads one, and skill_change updates it.", listed(&had.iter().map(|offer| offer.name.clone()).collect::<Vec<_>>())));
        }
        if new.len() > ON_A_CARD {
            let rows: Vec<String> = new.iter().map(|offer| format!("- {}: {}", offer.name, look::first_sentence(&offer.description))).collect();
            return Ok(Came::Said(format!(
                "There are {} skills there, too many for one card. Ask the user which they want, or pick the ones they asked for, then call skill_add again with skills (up to {ON_A_CARD}).\n\n{}", new.len(), rows.join("\n"),
            )));
        }
        let mut given = HashSet::new();
        let cards: Vec<(&Offer, Value)> = new.iter().map(|offer| (*offer, self.offer_card(offer, &names, &mut given))).collect();
        let fetched: Vec<_> = futures_util::stream::iter(cards.into_iter().map(|(offer, card)| async move {
            if let Some(why) = &offer.refused { return Err(format!("{}: {why}", offer.title)); }
            self.fetch(offer, &card).await.map_err(|failure| format!("{}: {}", offer.title, failure.message))
        }).collect::<Vec<_>>()).buffered(AT_ONCE).collect().await;
        let (skills, refused): (Vec<_>, Vec<_>) = fetched.into_iter().partition(Result::is_ok);
        let skills: Vec<Adding> = skills.into_iter().flatten().collect();
        if skills.is_empty() {
            return Err(refused.into_iter().filter_map(Result::err).collect::<Vec<_>>().join(" "));
        }
        Ok(Came::Ask(add_draft(skills, why)))
    }

    /// One of Kuvo's own skills by its name, as a card shows it.
    fn own_offer(&self, name: &str) -> Result<Option<Adding>, String> {
        let Some(own) = self.catalog.catalog().skills.into_iter().find(|skill| skill.id.eq_ignore_ascii_case(name) || skill.title.eq_ignore_ascii_case(name)) else { return Ok(None) };
        let state = self.read_state().map_err(message)?;
        if state.skills.iter().any(|had| had.name == own.id) || self.files_on_this_box(&own.id) {
            return Err(format!("The user has a skill called {} already.", own.id));
        }
        let offered = Self::offer_skill(&own);
        Ok(Some(Adding {
            name: own.id.clone(), title: own.title.clone(), description: own.summary.clone(), by: Some("Kuvo".into()), from: "Kuvo’s own list".into(),
            add: None, clash: None, revision: skill_revision(&offered), files: shown(&offered.files),
        }))
    }

    async fn fetch(&self, offer: &Offer, card: &Value) -> Result<Adding, SkillFailure> {
        let name = opt(card, "as");
        let skill = look::renamed(self.skill_library.package(&offer.add).await?, name)?;
        Ok(Adding {
            title: name.map_or_else(|| offer.title.clone(), plain_title), description: offer.description.clone(), by: offer.by.clone(), from: offer.from.clone(),
            add: Some(offer.add.clone()), clash: name.map(|_| format!("You have a skill called {}, so this one is added as {}.", offer.title, plain_title(&skill.name))),
            revision: skill_revision(&skill), files: shown(&skill.files), name: skill.name,
        })
    }

    /// An edit or update leaves the installation in place. Across a restore,
    /// compare the package too: a different skill can reuse the same name.
    fn skill_switch(&self, name: &str, state: &Installations, folders: &[FolderSkill], builtins: &[BuiltinOffer]) -> Switch {
        if !self.files_on_this_box(name) && let Some(skill) = state.skills.iter().find(|s| s.name == name) {
            let source = skill.source.as_ref().map(|s| (&s.repository, &s.path));
            let restored = state.removed_skills.iter().flatten().rev()
                .find(|r| r.name == name && r.restored == Some(true)).map(|r| &r.key);
            let identity = json!(["managed", name, skill.origin, source, restored]);
            // An archive can return its files in a different order. Compare
            // their verified digests without copying the contents into Undo.
            let files: std::collections::BTreeMap<_, _> = skill.files.iter().map(|file| (&file.path, &file.sha256)).collect();
            let package = json!([name, skill.origin, skill.source, skill.version, files]);
            return Switch {
                revision: Some(sha256_hex(kuvo_wire::json::canonical(&identity).as_bytes())),
                package: Some(sha256_hex(kuvo_wire::json::canonical(&package).as_bytes())),
            };
        }
        let revision = folders.iter().find(|s| s.id == name).map(|folder| folder_rev(&folder.folder, name))
            .or_else(|| builtins.iter().any(|s| s.skill.id == name).then(|| builtin_rev(name)));
        Switch { revision, package: None }
    }

    /// `skill_change`: an existing skill can be turned back on with a verified request.
    pub async fn change_skill(&self, args: &serde_json::Map<String, Value>, access: crate::tool_access::ToolAccess, requested: bool) -> Result<Came, String> {
        crate::skills::look::SOURCE.scope(access, self.change_skill_from_source(args, requested)).await
    }

    async fn change_skill_from_source(&self, args: &serde_json::Map<String, Value>, requested: bool) -> Result<Came, String> {
        let named = word(args, "skill").ok_or("Give skill: its name, as skill_read lists it.")?;
        self.refresh_installations().await.map_err(message)?;
        let act = word(args, "do").unwrap_or_default();
        let why = word(args, "why").map(str::to_owned);
        if act == "restore" {
            let entry = self.trashed(named).ok_or_else(|| format!("There's no deleted skill called {named}. skill_read without a name lists those that can be restored."))?;
            let skill = str_at(&entry, "folder").to_owned();
            return Ok(Came::Ask(give_draft(&skill, "wasn't restored", "Not restored", Act::Restore { skill: skill.clone(), used: opt(&entry, "description").map(str::to_owned) }, why)));
        }
        let state = self.read_state().map_err(message)?;
        let (builtins, folders) = self.discover_skills().await;
        let here: Vec<String> = state.skills.iter().map(|skill| skill.name.clone()).chain(folders.iter().map(|folder| folder.id.clone())).chain(builtins.iter().map(|builtin| builtin.skill.id.clone())).collect();
        let skill = here.iter().find(|name| *name == named).or_else(|| here.iter().find(|name| plain_title(name).eq_ignore_ascii_case(named))).cloned()
            .ok_or_else(|| format!("The user has no skill called {named}. Call skill_read to list them."))?;
        match act {
            "turn_off" | "turn_on" => {
                let on = act == "turn_on";
                if self.skill_is_on(&skill)? == on {
                    return Ok(Came::Said(format!("{skill} is {} on {} already.", if on { "on" } else { "off" }, self.computer_name)));
                }
                let switch = self.skill_switch(&skill, &state, &folders, &builtins);
                if on {
                    if requested && switch.revision.is_some() {
                        done(self.skill_enabled(&skill, true).await)?;
                        return Ok(self.at_once(Act::TurnOn { skill, used: None, switch }));
                    }
                    let used = state.skills.iter().find(|had| had.name == skill).and_then(|had| skill_about(&skill_text(had)).description)
                        .or_else(|| folders.iter().find(|folder| folder.id == skill).map(|folder| folder.summary.clone()))
                        .or_else(|| builtins.iter().find(|builtin| builtin.skill.id == skill).map(|builtin| builtin.skill.summary.clone()))
                        .filter(|used| !used.is_empty());
                    return Ok(Came::Ask(give_draft(&skill, "stays off", "Stays off", Act::TurnOn { skill: skill.clone(), used, switch: Switch::default() }, why)));
                }
                done(self.skill_enabled(&skill, false).await)?;
                Ok(self.at_once(Act::TurnOff { skill, switch }))
            }
            "delete" => {
                self.delete_now(&skill).await.map_err(message)?;
                Ok(self.at_once(Act::Delete { skill }))
            }
            "update" => self.update_card(&state, &skill, why).await,
            _ => Err("Give do: turn_off, turn_on, update, delete or restore.".into()),
        }
    }

    fn skill_is_on(&self, skill: &str) -> Result<bool, String> {
        Ok(!self.skills_here()?.denied.contains(skill))
    }

    fn skill_is_there(&self, skill: &str) -> Result<bool, String> {
        Ok(self.read_state().map_err(message)?.skills.iter().any(|had| had.name == skill) || self.files_on_this_box(skill))
    }

    fn trashed(&self, named: &str) -> Option<Value> {
        self.skills.skill_trash_entries().into_iter().find(|entry| {
            let (name, folder) = (str_at(entry, "name"), str_at(entry, "folder"));
            [name, folder, str_at(entry, "id"), &plain_title(name)].iter().any(|each| each.eq_ignore_ascii_case(named))
        })
    }

    async fn delete_now(&self, skill: &str) -> Result<(), (u16, Value)> {
        let (status, now) = self.skill_get(skill).await;
        if status != 200 { return Err((status, now)); }
        let (status, answer) = self.skill_delete(skill, &json!({ "was": now["revision"] })).await;
        if status == 200 { Ok(()) } else { Err((status, answer)) }
    }

    /// A deleted skill as it was: from Recently Deleted, or again from where it came with Kuvo.
    async fn bring_back(&self, skill: &str) -> Result<(), (u16, Value)> {
        let (status, answer) = if let Some(entry) = self.trashed(skill) {
            self.skill_restore(&json!({ "id": entry["id"] })).await
        } else {
            let state = self.read_state()?;
            // (From the list only in the version that was deleted: a later one was never looked at.)
            let had = removal_for(&state, skill).and_then(|removed| removed.managed.as_ref()?.version.clone());
            let seen = match self.catalog.catalog().skills.into_iter().find(|own| own.id == skill && had.as_ref() == Some(&own.version)) {
                Some(own) => json!({ "version": own.version, "revision": skill_revision(&Self::offer_skill(&own)) }),
                None => removal_for(&state, skill).and_then(|removed| removed.builtin.as_ref()).map(builtin_available)
                    .ok_or_else(|| no(409, "This skill can't be restored any more."))?,
            };
            self.add_listed(&state, skill, &seen).await
        };
        if status == 200 { Ok(()) } else { Err((status, answer)) }
    }

    fn at_once(&self, act: Act) -> Came {
        let here = &self.computer_name;
        let (skill, words, told) = match &act {
            Act::TurnOn { skill, .. } => (skill, format!("On again on {here}"), format!("Turned on {skill} on {here}.")),
            Act::TurnOff { skill, .. } => (skill, format!("Turned off on {here}"), format!("Turned off {skill} on {here}: no agent there uses it from its next message.")),
            Act::Delete { skill } => (skill, "Deleted. You can restore it for 30 days.".into(), format!("Deleted {skill}. The user can restore it for 30 days.")),
            _ => return Came::Said("That's asked on a card.".into()),
        };
        let step = AtOnce {
            kind: KIND, title: plain_title(skill), words, line: None, look: None, undo: "Undo", show: None, changes: Vec::new(),
            open: (!matches!(act, Act::Delete { .. })).then(|| format!("skill:{skill}")), payload: json!(act),
        };
        Came::Done(step, format!("{told} The user sees that here, with Undo."))
    }

    /// Takes back what `change_skill` did at once.
    pub async fn undo_skill_change(&self, payload: &Value) -> Result<(), String> {
        if payload.get("written").is_some() {
            return self.rewind_skill(payload, true, None).await.map(|_| ()).map_err(message);
        }
        self.undo_act(&Act::of(payload).unwrap_or_else(|| Err("There's nothing to undo.".into()))?).await.map(|_| ()).map_err(message)
    }

    /// `ProposalKind::with_message`. A deleted skill that's restored is left with its revision, so
    /// it's deleted again only as it was.
    pub(super) async fn act_with_message(&self, act: &Act, back: bool, left: Option<&Value>) -> Result<Option<Value>, (u16, Value)> {
        let unread = |why: String| no(409, &why);
        match act {
            Act::TurnOn { skill, switch, .. } | Act::TurnOff { skill, switch } => {
                if switch.revision.is_some() {
                    self.refresh_installations().await?;
                    let state = self.read_state()?;
                    let (builtins, folders) = self.discover_skills().await;
                    let now = self.skill_switch(skill, &state, &folders, &builtins);
                    if now.revision != switch.revision && (switch.package.is_none() || now.package != switch.package) {
                        return Err(no(409, "This skill changed since, so it stays as it is."));
                    }
                }
                let want = matches!(act, Act::TurnOn { .. }) != back;
                if self.skill_is_on(skill).map_err(unread)? == want { return Ok(None); }
                match self.skill_enabled(skill, want).await {
                    (200, _) => Ok(Some(Value::Null)),
                    failed => Err(failed),
                }
            }
            Act::Delete { skill } if self.skill_is_there(skill).map_err(unread)? == back => Ok(None),
            Act::Delete { skill } if back => {
                self.bring_back(skill).await?;
                Ok(Some(self.skill_get(skill).await.1["revision"].clone()))
            }
            Act::Delete { skill } => {
                let now = self.skill_get(skill).await.1;
                if left.is_none_or(|left| left.is_null() || now["revision"] != *left) {
                    return Err(no(409, "It's been changed since, so it stays."));
                }
                self.delete_now(skill).await.map(|()| Some(Value::Null))
            }
            _ => Err(no(409, "This can't be undone any more.")),
        }
    }

    pub(super) async fn undo_act(&self, act: &Act) -> Result<Done, (u16, Value)> {
        let here = &self.computer_name;
        let (skill, words, did) = match act {
            Act::TurnOn { skill, .. } => {
                self.act_with_message(act, true, None).await?;
                (skill, format!("Turned off again on {here}"), format!("turned {skill} off again on {here}"))
            }
            Act::TurnOff { skill, .. } => {
                self.act_with_message(act, true, None).await?;
                (skill, format!("Turned on again on {here}"), format!("turned {skill} on again on {here}"))
            }
            Act::Delete { skill } => {
                self.bring_back(skill).await?;
                (skill, "Restored".to_owned(), format!("restored the skill {skill}"))
            }
            _ => return Err(no(409, "This can't be undone any more.")),
        };
        Ok(Done {
            line: format!("You {did}."), told: format!("The user undid that: they {did}."), words, title: Some(plain_title(skill)),
            open: Some(format!("skill:{skill}")), ..Done::default()
        })
    }

    /// Why what was done at once can't be taken back now.
    pub(super) fn act_past(&self, act: &Act) -> Option<String> {
        match act {
            Act::TurnOn { skill, .. } => (!self.skill_is_on(skill).ok()?).then(|| "Turned off since".to_owned()),
            Act::TurnOff { skill, .. } => self.skill_is_on(skill).ok()?.then(|| "Turned on since".to_owned()),
            Act::Delete { skill } => self.skill_is_there(skill).ok()?.then(|| "There again since".to_owned()),
            _ => None,
        }
    }

    async fn update_card(&self, state: &Installations, skill: &str, reason: Option<String>) -> Result<Came, String> {
        let had = state.skills.iter().find(|had| had.name == skill)
            .ok_or_else(|| format!("{skill} isn't from a repository, so there's no newer version to get. skill_propose changes its text."))?;
        let (newest, at, by) = if let Some(source) = &had.source {
            let newest = self.newest_at(source, None, skill).await.map_err(|failure| failure.message)?;
            let at = newest.source.as_ref().map(|source| source.commit.clone());
            (newest, at, source.repository.split('/').next().map(str::to_owned))
        } else {
            let own = self.catalog.catalog().skills.into_iter().find(|own| own.id == skill && had.origin == "catalog")
                .ok_or_else(|| format!("{skill} is the user's own, so there's no newer version to get. skill_propose changes its text."))?;
            (Self::offer_skill(&own), None, Some("Kuvo".into()))
        };
        if says_the_same(&newest.files, &had.files) {
            return Ok(Came::Said(format!("{skill} is up to date.")));
        }
        Ok(Came::Ask(Draft {
            kind: KIND, key: format!("skill:{skill}"), title: plain_title(skill), quiet: false, reason,
            declined: format!("The skill {skill} wasn't updated."), declined_words: "Not updated".into(),
            payload: json!(Act::Update { skill: skill.into(), was: skill_revision(had), at, by, revision: skill_revision(&newest), files: shown(&newest.files) }),
        }))
    }

    /// The card of what's asked, as things are now.
    pub(super) fn act_view(&self, act: &Act) -> Result<View, String> {
        let state = self.read_state().map_err(message)?;
        match act {
            Act::Add { skills } => {
                let there = |skill: &Adding| state.skills.iter().find(|had| had.name == skill.name).map(|had| skill_revision(had) == skill.revision).or_else(|| self.files_on_this_box(&skill.name).then_some(false));
                let problem = |skill: &Adding| there(skill).map(|same| if same { "You have it already.".to_owned() } else { format!("You have another skill called {} since.", skill.title) });
                let free: Vec<&Adding> = skills.iter().filter(|skill| there(skill).is_none()).collect();
                let base = skills.iter().map(|skill| format!("{}:{}:{}", skill.name, skill.revision, there(skill).is_some())).collect::<Vec<_>>().join("\n");
                let note = Some("Every agent on your computers can use it.".to_owned());
                if let [one] = skills.as_slice() {
                    let stale = problem(one);
                    return Ok(View {
                        line: Some(whose(one.by.as_deref(), &one.from)),
                        notice: Some(format!("Add the skill {}?", one.title)),
                        verb: stale.is_none().then(|| "Add Skill".to_owned()),
                        warning: scripts(&[one]).filter(|_| stale.is_none()),
                        note: one.clash.clone().or(note), stale, changes: contents(one), base, ..View::default()
                    });
                }
                let places: HashSet<(Option<&str>, &str)> = skills.iter().map(|skill| (skill.by.as_deref(), skill.from.as_str())).collect();
                let line = match places.iter().next() {
                    Some((by, from)) if places.len() == 1 => whose(*by, from),
                    _ => format!("{} skills", skills.len()),
                };
                Ok(View {
                    line: Some(line),
                    notice: Some(format!("Add {} skills?", skills.len())),
                    verb: (!free.is_empty()).then(|| "Add Skills".to_owned()),
                    verbs: add_verbs(free.len()),
                    warning: scripts(&free),
                    note: Some("Every agent on your computers can use them.".into()),
                    stale: free.is_empty().then(|| "You have all of these already.".to_owned()),
                    rows: skills.iter().map(|skill| {
                        let failed = problem(skill);
                        Row {
                            id: skill.name.clone(), title: skill.title.clone(), words: Some(look::first_sentence(&skill.description)), small: skill.clash.clone(),
                            picked: failed.is_none().then_some(true), failed, changes: contents(skill), ..Row::default()
                        }
                    }).collect(),
                    base, ..View::default()
                })
            }
            Act::Update { skill, was, by, revision, files, .. } => {
                let had = state.skills.iter().find(|had| had.name == *skill);
                let now = had.map(skill_revision);
                let stale = match &now {
                    None => Some("This skill has been removed since, so there's nothing to update."),
                    Some(now) if now == revision => Some("It has this version already."),
                    Some(now) if now != was => Some("This skill has changed since. Ask for the update again to see what it would change now."),
                    Some(_) => None,
                };
                Ok(View {
                    line: Some(by.as_ref().map_or_else(|| "New version".to_owned(), |by| format!("New version by {by}"))),
                    notice: Some(format!("Update the skill {}?", plain_title(skill))),
                    verb: stale.is_none().then(|| "Update".to_owned()),
                    only_changes: true,
                    warning: match files.iter().filter(|file| is_script(&file.path) && !had.is_some_and(|had| had.files.iter().any(|old| old.path == file.path))).count() {
                        0 => None,
                        1 => Some("It brings 1 new script an agent can run.".into()),
                        count => Some(format!("It brings {count} new scripts an agent can run.")),
                    }.filter(|_| stale.is_none()),
                    note: Some("Every agent uses the new version from its next message.".into()),
                    stale: stale.map(str::to_owned),
                    changes: had.map(|had| differing(&had.files, files)).unwrap_or_default(),
                    base: now.unwrap_or_else(|| "gone".into()), ..View::default()
                })
            }
            Act::TurnOn { skill, used, .. } => {
                let (there, on) = (self.skill_is_there(skill)?, self.skill_is_on(skill)?);
                Ok(View {
                    line: Some("It’s off now".into()), notice: Some(format!("Turn on the skill {}?", plain_title(skill))),
                    verb: (there && !on).then(|| "Turn On".to_owned()), changes: used_when(used.as_deref()),
                    stale: if there { on.then(|| "It’s on already.".to_owned()) } else { Some("It’s been deleted since.".into()) },
                    note: Some(format!("Every agent on {} can use it again.", self.computer_name)), base: format!("{there}{on}"), ..View::default()
                })
            }
            Act::Restore { skill, used } => {
                let (there, kept) = (self.skill_is_there(skill)?, self.trashed(skill).is_some());
                Ok(View {
                    line: Some("From Recently Deleted".into()), notice: Some(format!("Restore the skill {}?", plain_title(skill))),
                    verb: (kept && !there).then(|| "Restore".to_owned()), changes: used_when(used.as_deref()),
                    stale: if there { Some("You have it again already.".into()) } else { (!kept).then(|| "It’s no longer in Recently Deleted.".to_owned()) },
                    note: Some("Every agent on your computers can use it again.".into()), base: format!("{there}{kept}"), ..View::default()
                })
            }
            _ => Err("This was done already.".into()),
        }
    }

    /// The person's yes.
    pub(super) async fn act_apply(&self, act: Act, answer: Answer) -> Result<Done, Refusal> {
        match act {
            Act::Add { mut skills } => {
                self.refresh_installations().await.map_err(refusal)?;
                let wanted: HashSet<&str> = answer.picked.iter().map(String::as_str).collect();
                let one = skills.len() == 1;
                let fetched: Vec<(usize, Result<InstalledSkill, SkillFailure>)> = futures_util::stream::iter(
                    skills.iter().enumerate().filter(|(_, skill)| one || wanted.contains(skill.name.as_str())).map(|(at, skill)| async move { (at, self.fetch_again(skill).await) }).collect::<Vec<_>>()
                ).buffered(AT_ONCE).collect().await;
                // (Only a folder or a ZIP can say something else now: a repository's is asked for by
                // its commit. The card shows how it is now, and is answered again.)
                let mut moved = false;
                for (at, skill) in &fetched {
                    if let Ok(skill) = skill && skill_revision(skill) != skills[*at].revision {
                        (skills[*at].revision, skills[*at].files, moved) = (skill_revision(skill), shown(&skill.files), true);
                        if let Some(used) = skill_about(&skill_text(skill)).description { skills[*at].description = used; }
                    }
                }
                if moved {
                    answer.keep.payload(json!(Act::Add { skills }))?;
                    return Err(Refusal::new(StatusCode::CONFLICT, "It changed where it comes from. This is how it is now: look at it again, then add it."));
                }
                let (own, others): (Vec<_>, Vec<_>) = fetched.into_iter().partition(|(at, _)| skills[*at].add.is_none());
                let mut came = self.save_fetched(others.into_iter().map(|(at, skill)| (skills[at].name.clone(), skill)).collect()).await;
                for (at, _) in own {
                    let skill = &skills[at];
                    let saved = self.bring_back_own(&skill.name, &skill.revision).await;
                    let (list, row) = match saved {
                        Ok(()) => ("added", json!({ "id": skill.name, "title": skill.title })),
                        Err(why) => ("failed", json!({ "name": skill.name, "title": skill.title, "message": message(why) })),
                    };
                    if let Some(list) = came[list].as_array_mut() { list.push(row); }
                }
                let rows = |list: &str| came[list].as_array().cloned().unwrap_or_default();
                let (added, failed) = (rows("added"), rows("failed"));
                if added.is_empty() {
                    return Err(Refusal::new(StatusCode::CONFLICT, failed.first().map_or("It couldn't be added. Try again.", |why| str_at(why, "message"))));
                }
                let names = listed(&added.iter().map(|skill| str_at(skill, "id").to_owned()).collect::<Vec<_>>());
                let mut told = format!("Added {names}. Every agent on the user's computers can use {} from its next message.", if added.len() == 1 { "it" } else { "them" });
                for skill in &failed { told.push_str(&format!(" {} wasn't added: {}", str_at(skill, "name"), str_at(skill, "message"))); }
                Ok(Done {
                    line: format!("You added the skill{} {names}.", if added.len() == 1 { "" } else { "s" }),
                    words: if added.len() == 1 { format!("Added. {NEXT}") } else { format!("{} added. Every agent uses them from its next message.", added.len()) },
                    open: added.first().filter(|_| one).map(|skill| format!("skill:{}", str_at(skill, "id"))),
                    rows: if one { Vec::new() } else {
                        added.iter().map(|skill| Row { id: str_at(skill, "id").into(), title: str_at(skill, "title").into(), made: true, open: Some(format!("skill:{}", str_at(skill, "id"))), ..Row::default() })
                            .chain(failed.iter().map(|skill| Row { id: str_at(skill, "name").into(), title: str_at(skill, "title").into(), failed: Some(str_at(skill, "message").into()), ..Row::default() }))
                            .collect()
                    },
                    told, ..Done::default()
                })
            }
            Act::Update { skill, was, at, revision, .. } => {
                let state = self.read_state().map_err(refusal)?;
                let had = state.skills.into_iter().find(|had| had.name == skill).ok_or_else(|| Refusal::new(StatusCode::CONFLICT, "This skill has been removed since."))?;
                let newest = match &had.source {
                    Some(source) => {
                        let mut newest = self.newest_at(source, at.as_deref(), &skill).await.map_err(|failure| Refusal::new(StatusCode::CONFLICT, failure.message))?;
                        // (Asked for by its commit; what its next updates follow stays.)
                        if let Some(new) = &mut newest.source { new.r#ref.clone_from(&source.r#ref); }
                        newest
                    }
                    None => self.catalog.catalog().skills.iter().find(|own| own.id == skill).map(Self::offer_skill).ok_or_else(|| Refusal::new(StatusCode::CONFLICT, "Kuvo doesn't have this skill any more."))?,
                };
                if skill_revision(&newest) != revision {
                    return Err(Refusal::new(StatusCode::CONFLICT, "There's a newer version again. Ask for the update once more to see what it changes."));
                }
                done(self.save("save-skill", json!({ "skill": newest, "was": was }), &[]).await).map_err(|why| Refusal::new(StatusCode::CONFLICT, why))?;
                Ok(Done {
                    line: format!("You updated the skill {skill}."), words: "Updated. Every agent uses it from its next message.".into(), open: Some(format!("skill:{skill}")),
                    told: format!("Updated {skill}. Every agent on the user's computers uses the new version from its next message."), ..Done::default()
                })
            }
            Act::TurnOn { skill, .. } => {
                done(self.skill_enabled(&skill, true).await).map_err(|why| Refusal::new(StatusCode::CONFLICT, why))?;
                let here = &self.computer_name;
                Ok(Done {
                    line: format!("You turned on the skill {skill} on {here}."), brief: Some(format!("On {here}")), words: format!("Turned on. Every agent on {here} uses it from its next message."), open: Some(format!("skill:{skill}")),
                    told: format!("Turned on {skill} on {here}. Every agent there can use it from its next message."), ..Done::default()
                })
            }
            Act::Restore { skill, .. } => {
                self.bring_back(&skill).await.map_err(refusal)?;
                Ok(Done {
                    line: format!("You restored the skill {skill}."), words: format!("Restored. {NEXT}"), open: Some(format!("skill:{skill}")),
                    told: format!("Restored {skill}. Every agent on the user's computers can use it from its next message."), ..Done::default()
                })
            }
            _ => Err(Refusal::new(StatusCode::CONFLICT, "This was done already.")),
        }
    }

    async fn fetch_again(&self, skill: &Adding) -> Result<InstalledSkill, SkillFailure> {
        match &skill.add {
            Some(add) => look::renamed(self.skill_library.package(add).await?, Some(&skill.name)),
            None => self.catalog.catalog().skills.iter().find(|own| own.id == skill.name).map(Self::offer_skill).ok_or_else(|| SkillFailure::new(404, "Kuvo doesn't have this skill any more.")),
        }
    }

    async fn bring_back_own(&self, name: &str, revision: &str) -> Result<(), (u16, Value)> {
        let state = self.read_state()?;
        let version = self.catalog.catalog().skills.into_iter().find(|own| own.id == name).map(|own| own.version);
        let (status, answer) = self.add_listed(&state, name, &json!({ "version": version, "revision": revision })).await;
        if status == 200 { Ok(()) } else { Err((status, answer)) }
    }
}

fn done(answer: (u16, Value)) -> Result<Value, String> {
    if answer.0 == 200 { Ok(answer.1) } else { Err(message(answer)) }
}

/// The files an update changes, each with its lines.
fn differing(had: &[SkillFile], new: &[Shown]) -> Vec<Change> {
    let mut paths: Vec<&str> = new.iter().map(|file| file.path.as_str()).collect();
    paths.extend(had.iter().map(|file| file.path.as_str()).filter(|path| !new.iter().any(|file| file.path == *path)));
    paths.into_iter().filter_map(|path| {
        let (was, now) = (had.iter().find(|file| file.path == path), new.iter().find(|file| file.path == path));
        let text = was.and_then(skill_file_text);
        let field = Change { key: format!("file:{path}"), title: path.into(), style: Style::Text, ..Change::default() };
        let words = match (was, now) {
            (_, Some(Shown { text: Some(now), .. })) => {
                let change = changed(Change { now: Some(now.clone()), ..field }, text.as_deref());
                return (!change.same).then_some(change);
            }
            (Some(_), None) if text.is_some() => return Some(changed(field, text.as_deref())),
            (Some(_), None) => "Removed".to_owned(),
            (None, Some(now)) => format!("New, {}, not shown here", size_words(now.size)),
            (Some(was), Some(now)) if was.sha256 == now.sum => return None,
            (Some(_), Some(now)) => format!("Changed, {}, not shown here", size_words(now.size)),
            (None, None) => return None,
        };
        Some(Change { style: Style::Line, now: Some(words), ..field })
    }).collect()
}

/// The card that gives agents a skill the person has, or had.
fn give_draft(skill: &str, no: &str, words: &str, act: Act, reason: Option<String>) -> Draft {
    Draft {
        kind: KIND, key: format!("skill:{skill}"), title: plain_title(skill), quiet: false, reason,
        declined: format!("The skill {skill} {no}."), declined_words: words.into(), payload: json!(act),
    }
}

fn add_draft(skills: Vec<Adding>, reason: Option<String>) -> Draft {
    let one = skills.len() == 1;
    let names = listed(&skills.iter().map(|skill| skill.name.clone()).collect::<Vec<_>>());
    Draft {
        kind: KIND,
        key: if one { format!("skill:{}", skills[0].name) } else { "skills:add".into() },
        title: if one { skills[0].title.clone() } else { format!("Add {} skills", skills.len()) },
        declined: format!("The skill{} {names} {} added.", if one { "" } else { "s" }, if one { "wasn't" } else { "weren't" }),
        declined_words: "Not added".into(), quiet: false, reason,
        payload: json!(Act::Add { skills }),
    }
}
