//! One field for everything: what a pasted text leads to, said with what this setup already has,
//! and adding what was chosen from it.

use super::*;
use crate::skills::{
    look::{Found, Look, Offer},
    pasted::{self, Pasted},
    store::{SkillFailureReason, SkillPackage},
    web,
};
use super::super::waits::{Outcome, Wait};
use url::Url;

/// How many skills one Add takes, and how many are downloaded at a time.
const ADD_MOST: usize = 200;
const ADD_AT_ONCE: usize = 4;
/// What someone pastes is a line or a message, never a document.
const TEXT: usize = 8_000;

/// The names skills have here, and the shared ones.
pub(super) struct Names { taken: HashSet<String>, skills: Vec<InstalledSkill> }

impl Names {
    /// The installed skill an offer is, if it is one.
    pub(super) fn installed(&self, offer: &Offer) -> Option<&InstalledSkill> {
        self.skills.iter().find(|s| match &s.source {
            Some(source) => offer.add["repository"].as_str().is_some_and(|r| r.eq_ignore_ascii_case(&source.repository)) && offer.add["path"] == source.path,
            None => s.name == offer.name && offer.add.get("repository").is_none() && offer.text.as_deref() == Some(skill_text(s).as_str()),
        })
    }

    /// One of the person's that says the same and doesn't say where it's from: adding the offer links
    /// it, so it isn't a second one.
    fn links(&self, offer: &Offer) -> bool {
        self.skills.iter().any(|s| s.name == offer.name && lost_its_source(s) && offer.text.as_deref() == Some(skill_text(s).as_str()))
    }

    fn free(&self, name: &str, also: &HashSet<String>) -> String {
        (2u32..).map(|n| {
            let end = format!("-{n}");
            format!("{}{end}", name[..name.len().min(64 - end.len())].trim_end_matches('-'))
        }).find(|name| !self.taken.contains(name) && !also.contains(name)).unwrap_or_default()
    }
}

/// The first sentence of a description, for a row.
pub(super) fn first_sentence(text: &str) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let end = text.match_indices(['.', '!', '?']).map(|(at, end)| at + end.len())
        // (Not “e.g.” or “v2.1”: a sentence ends before a space and a capital.)
        .find(|at| *at >= 12 && text[*at..].strip_prefix(' ').is_some_and(|rest| rest.starts_with(|c: char| c.is_uppercase() || !c.is_alphabetic())));
    end.map_or(text.as_str(), |end| &text[..end]).to_owned()
}

fn count(n: usize, one: &str, many: &str) -> String { if n == 1 { format!("1 {one}") } else { format!("{n} {many}") } }

/// A service's address, told from any page's by how it's written.
pub(super) fn like_a_service(url: &Url) -> bool {
    url.host_str().is_some_and(|h| h.starts_with("mcp.")) || url.path().trim_end_matches('/').rsplit('/').next().is_some_and(|last| matches!(last, "mcp" | "sse"))
}

pub(super) fn what_a_command_does(line: &str) -> &'static str {
    match line.split_whitespace().next().unwrap_or_default() {
        "npx" | "bunx" | "pnpx" | "pnpm" | "yarn" => "This downloads a package from npm and runs it with your permissions. Kuvo hasn’t checked it.",
        "uvx" | "uv" | "pipx" => "This downloads a package from PyPI and runs it with your permissions. Kuvo hasn’t checked it.",
        "docker" | "podman" => "This downloads an image and runs it in a container. Kuvo hasn’t checked it.",
        _ => "This runs with your permissions. Kuvo hasn’t checked it.",
    }
}

impl MarketplaceService {
    /// `{text, first: true}` answers at once from the text alone: with `kind: "looking"` the same
    /// request without `first` goes and looks. `{skill}` is one of a list's skills in full.
    pub(super) async fn look(&self, request: &kuvo_server::DispatchRequest, body: &Value) -> (u16, Value) {
        if let Some(add) = body.get("skill") {
            return match self.skill_library.look_at(add).await {
                Ok(offer) => (200, json!({ "kind": "skill", "skill": self.offer_card(&offer, &self.names().await, &mut HashSet::new()) })),
                Err(e) => (200, unfound(e, None, "")),
            };
        }
        let text = str_at(body, "text").trim();
        if text.is_empty() || text.len() > TEXT { return no(400, "Paste a link to a skill or a service."); }
        let what = pasted::pasted(text);
        if let Pasted::Page(url) = &what && let Some(answer) = self.known_service(url).await { return (200, answer); }
        if let Pasted::Command(line) = &what { return (200, self.command_card(line)); }
        if body["first"] == true { return (200, pasted::glance(text)); }
        // (Asked before the page is read: many of them also answer a browser.)
        if let Pasted::Page(url) = &what && like_a_service(url) && let Some(answer) = self.other_service(request, url).await { return (200, answer); }
        let look = match self.skill_library.look(text, &self.account_home).await {
            Ok(look) => look,
            Err(e) => {
                let url = match what { Pasted::Page(url) | Pasted::Zip(url) => Some(url.to_string()), Pasted::Repository(place) => Some(format!("https://github.com/{}", place.id())), Pasted::Owner(owner) => Some(format!("https://github.com/{owner}")), _ => None };
                let card = unfound(e, url, text);
                match card["until"].as_i64() {
                    // Looked at again then, whether or not this page is still open.
                    Some(until) => self.waits.wait(text, str_at(&card, "title"), opt(&card, "picture").map(str::to_owned), until, kuvo_store::now_ms()),
                    None if card["kind"] == "nothing" => { self.waits.done(text); }
                    None => {}
                }
                return (200, card);
            }
        };
        self.waits.done(text);
        (200, self.look_card(request, look).await)
    }

    /// What was waited for, looked at with nobody there: what to tell, and nothing is added.
    pub(in crate::marketplace) async fn look_later(&self, wait: Wait) -> Outcome {
        match self.skill_library.look(&wait.text, &self.account_home).await {
            Ok(Look { found: Found::Skills { offers, .. }, .. }) => match offers.as_slice() {
                [one] => Outcome::Found { title: format!("{} is ready to add", one.title), line: "Kuvo found it. Nothing is added yet.".into() },
                many => Outcome::Found { title: format!("{} is ready", wait.title), line: format!("{} to choose from. Nothing is added yet.", count(many.len(), "skill", "skills")) },
            },
            Ok(Look { found: Found::Nothing { line, .. }, .. }) => Outcome::Found { title: format!("No skill found in {}", wait.title), line },
            Ok(_) => Outcome::Found { title: format!("{} is ready", wait.title), line: "Kuvo found what it leads to.".into() },
            Err(e) => match e.reason {
                Some(SkillFailureReason::GitHubLimit { until }) => Outcome::Until(until),
                _ if e.status < 500 => Outcome::Found { title: format!("No skill found in {}", wait.title), line: e.message },
                _ => Outcome::Failed,
            },
        }
    }

    async fn look_card(&self, request: &kuvo_server::DispatchRequest, look: Look) -> Value {
        let mut card = match look.found {
            Found::Words(words) => json!({ "kind": "search", "title": words }),
            Found::Command(line) => self.command_card(&line),
            Found::Address(url) => match self.other_service(request, &url).await {
                Some(answer) => answer,
                None => nothing("Kuvo couldn’t read a page there, and no service answers at that address.", Some(url.to_string())),
            },
            Found::Nothing { line, url } => nothing(&line, url.map(|u| u.to_string())),
            Found::Skills { offers, others } => {
                let names = self.names().await;
                let mut given = HashSet::new();
                if let [one] = offers.as_slice() {
                    let mut card = json!({ "kind": "skill", "skill": self.offer_card(one, &names, &mut given) });
                    if others > 0 && let Some(repository) = &one.repository {
                        card["others"] = json!({ "title": format!("{} in this repository", count(others, "more skill", "more skills")), "text": format!("https://github.com/{repository}") });
                    }
                    card
                } else {
                    let by: HashSet<&Option<String>> = offers.iter().map(|o| &o.by).collect();
                    let from: HashSet<&str> = offers.iter().map(|o| o.from.as_str()).collect();
                    let title = match (by.iter().next(), from.iter().next()) {
                        (Some(Some(by)), _) if from.len() == 1 || offers.iter().all(|o| o.by.as_deref() == Some(by.as_str())) => format!("{} skills by {by}", offers.len()),
                        (_, Some(from)) if from.len() == 1 => format!("{} skills in {from}", offers.len()),
                        _ => format!("{} skills", offers.len()),
                    };
                    let line = if offers.iter().all(|o| o.add.get("local").is_some()) { "From this computer. Kuvo keeps its own copy.".to_owned() } else if from.len() == 1 && look.trail.is_empty() { offers[0].from.clone() } else { "Choose the ones you want.".to_owned() };
                    let mut card = json!({ "kind": "skills", "title": title, "line": line, "skills": offers.iter().map(|o| self.offer_card(o, &names, &mut given)).collect::<Vec<_>>() });
                    if by.len() == 1 && let Some(Some(by)) = by.into_iter().next() { card["picture"] = json!(picture_route(by)); }
                    card
                }
            }
        };
        if !look.trail.is_empty() { card["trail"] = look.trail.into_iter().map(|(line, code)| json!({ "line": line, "code": code })).collect(); }
        card
    }

    /// What an offer is here: had already, or under a name that's taken. `given`: the names this
    /// list has handed out, so two of its skills never get the same one.
    pub(super) fn offer_card(&self, offer: &Offer, names: &Names, given: &mut HashSet<String>) -> Value {
        let mut card = json!({
            "name": offer.name, "title": offer.title, "line": first_sentence(&offer.description), "description": offer.description, "from": offer.from, "add": offer.add,
        });
        if let Some(by) = &offer.by { card["by"] = json!(by); card["picture"] = json!(picture_route(by)); }
        if let Some((inside, scripts)) = about::inside(offer.files, offer.scripts, offer.size) {
            card["inside"] = json!(inside);
            if let Some(scripts) = scripts { card["insideNote"] = json!(scripts); }
        }
        for (key, value) in [("note", &offer.note), ("refused", &offer.refused), ("text", &offer.text)] { if let Some(value) = value { card[key] = json!(value); } }
        if let Some(had) = names.installed(offer) {
            card["installed"] = json!(had.name);
        } else if names.taken.contains(&offer.name) && !names.links(offer) {
            let free = names.free(&offer.name, given);
            card["as"] = json!(free);
            card["clash"] = json!(format!("You have one with this name. This one is added as “{}”.", plain_title(&free)));
            given.insert(free);
        }
        card
    }

    pub(super) async fn names(&self) -> Names {
        let skills = self.read_state().map(|s| s.skills).unwrap_or_default();
        let (builtins, folders) = self.discover_skills().await;
        let taken = skills.iter().map(|s| s.name.clone()).chain(builtins.into_iter().map(|b| b.skill.id)).chain(folders.into_iter().map(|f| f.id.to_lowercase()))
            .chain(self.catalog.catalog().skills.iter().map(|s| s.id.clone())).collect();
        Names { taken, skills }
    }

    /// A service in Kuvo's list or among the person's own, by its address or its site's.
    pub(super) async fn known_service(&self, url: &Url) -> Option<Value> {
        let state = self.read_state().ok();
        let installed = state.iter().flat_map(|s| s.apps.iter());
        let host = url.host_str()?.trim_start_matches("www.");
        let site = |address: &str| Url::parse(address).ok().and_then(|a| a.host_str().map(str::to_owned)).is_some_and(|a| {
            a == host || (url.path() == "/" && a.strip_suffix(host).is_some_and(|rest| rest.ends_with('.')))
        });
        let (app, listed) = installed.clone().find(|a| duplicates::same_endpoint(&a.url, url.as_str())).map(|a| (a.clone(), None))
            .or_else(|| self.catalog.offered_apps().into_iter().find(|a| site(&a.url)).and_then(|a| {
                installed.clone().find(|i| i.id == a.id).map(|i| (i.clone(), None)).or_else(|| self.listed_app(&a.id).map(|(a, digest)| (a, Some(digest))))
            }))?;
        let has = state.as_ref().is_some_and(|s| s.apps.iter().any(|a| a.id == app.id));
        let line = if has { "This is a service, not a skill. You have it." } else { "This is a service, not a skill. Kuvo knows it." };
        Some(json!({ "kind": "service", "line": line, "app": self.app_card(&app, has, true, listed.as_deref()).await }))
    }

    /// An address that answers as a service does, and what adding it needs.
    async fn other_service(&self, request: &kuvo_server::DispatchRequest, url: &Url) -> Option<Value> {
        if !web::allowed(url) || !is_endpoint(url.as_str()) || !self.connections.is_service(url).await { return None; }
        let (status, check) = self.custom(request, &json!({ "input": url.as_str(), "check": true })).await;
        (status == 200).then(|| json!({ "kind": "service", "line": "This is a service, not a skill. Kuvo doesn’t know it.", "custom": check }))
    }

    fn command_card(&self, line: &str) -> Value {
        let (status, check) = self.local_action("check-local", &json!({ "input": line }));
        if status != 200 { return nothing(check["message"].as_str().unwrap_or("Kuvo couldn’t read that command."), None); }
        json!({ "kind": "command", "title": check["title"], "line": "An integration that runs as a command", "command": line, "note": what_a_command_does(line), "nameTaken": check["nameTaken"], "computers": self.computers_json() })
    }

    /// `{skills: [{add, as?}]}`, each an offer's own `add`. What can be added is, and the rest say why not.
    pub(super) async fn look_add(&self, body: &Value) -> (u16, Value) {
        let Some(chosen) = body["skills"].as_array().filter(|c| !c.is_empty() && c.len() <= ADD_MOST) else { return no(400, "Choose the skills to add."); };
        if let Err(answer) = self.refresh_installations().await { return answer; }
        let each: Vec<_> = chosen.iter().map(|one| async move {
            let named = opt(one, "as").or_else(|| opt(one, "name")).unwrap_or_default().to_owned();
            let skill = async {
                let package = self.skill_library.package(&one["add"]).await?;
                renamed(package, opt(one, "as"))
            }.await;
            (skill.as_ref().map_or(named, |s| s.name.clone()), skill)
        }).collect();
        (200, self.save_fetched(futures_util::stream::iter(each).buffered(ADD_AT_ONCE).collect().await).await)
    }

    /// Adds skills as they were fetched, each by the name it gets, and says which couldn't be.
    pub(super) async fn save_fetched(&self, fetched: Vec<(String, Result<InstalledSkill, SkillFailure>)>) -> Value {
        let (mut added, mut failed, mut problems) = (Vec::new(), Vec::new(), Vec::new());
        for (name, skill) in fetched {
            let title = plain_title(&name);
            let (status, answer) = match skill {
                Err(e) => (e.status, json!({ "message": e.message })),
                Ok(skill) if self.read_state().is_ok_and(|s| s.skills.iter().any(|had| had.name == name && had.files == skill.files && (skill.source.is_none() || !lost_its_source(had)))) => (200, json!({})),
                Ok(_) if self.files_on_this_box(&name) => (409, json!({ "message": "You already have a skill with this name." })),
                Ok(skill) => {
                    // (One the person removed is theirs to add again. Without `rejectTaken` a name
                    // taken meanwhile is still refused: this says it replaces nothing.)
                    let removed = self.read_state().is_ok_and(|s| removal_for(&s, &name).is_some());
                    self.save("save-skill", json!({ "skill": skill, "rejectTaken": !removed }), &[]).await
                }
            };
            if status == 200 {
                added.push(json!({ "id": name, "title": title }));
                problems.extend(answer["problems"].as_array().into_iter().flatten().cloned());
            } else {
                failed.push(json!({ "name": name, "title": title, "message": answer["message"].as_str().filter(|m| !m.is_empty()).unwrap_or("It couldn’t be added. Try again.") }));
            }
        }
        json!({ "added": added, "failed": failed, "problems": problems })
    }
}

/// A package as it's kept, under another name where its own is taken.
pub(super) fn renamed(package: SkillPackage, name: Option<&str>) -> Result<InstalledSkill, SkillFailure> {
    let name = name.filter(|n| !n.is_empty()).unwrap_or(&package.name).to_owned();
    if !is_item_id(&name) { return Err(SkillFailure::new(400, "Choose another name for this skill.")); }
    let files = if name == package.name { package.files } else { skill_import::renamed_files(&package, &name)? };
    let origin = if package.source.is_some() { "github" } else { "folder" };
    Ok(InstalledSkill { name, files, origin: origin.into(), source: package.source, version: None })
}

fn unfound(e: SkillFailure, url: Option<String>, text: &str) -> Value {
    // Not there, or not a skill Kuvo can take, is an answer; not being able to look isn't.
    if e.status < 500 { return nothing(&e.message, url); }
    if let Some(SkillFailureReason::GitHubLimit { until }) = e.reason {
        // What it's about stays as it was said while looking; when to look again is GitHub's word.
        let mut card = if text.is_empty() { json!({}) } else { pasted::glance(text) };
        card["line"] = json!(card["owner"].as_str().filter(|owner| card["title"] != **owner).map(|owner| format!("by {owner}")).unwrap_or_default());
        card["kind"] = json!("wait");
        card["until"] = json!(until);
        return card;
    }
    json!({ "kind": "failed", "title": "Kuvo couldn’t look there", "line": e.message })
}

fn nothing(line: &str, url: Option<String>) -> Value {
    let mut card = json!({ "kind": "nothing", "title": "No skill found there", "line": line, "hint": "Skills are usually on GitHub, or shown as a line that starts with npx skills add. Paste either one here." });
    if let Some(url) = url { card["url"] = json!(url); }
    card
}

pub(super) fn picture_route(owner: &str) -> String { format!("{ROOT}/makers/{owner}") }

#[cfg(test)]
#[path = "look_tests.rs"]
mod tests;
