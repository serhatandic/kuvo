//! What a pasted text leads to: the skills there, however it names them. A repository is read by
//! its file list and each skill's SKILL.md; its files are downloaded only once someone adds it.

use std::{collections::{HashMap, HashSet}, path::{Path, PathBuf}, time::Duration};

use futures_util::{StreamExt, future::BoxFuture};
use serde_json::{Value, json};
use url::Url;

use super::{
    archive,
    library::{RepositorySkill, SkillLibrary, SkillRepository, Tree},
    names::{skill_about, skill_name},
    pasted::{Pasted, Place, add_line, pasted},
    store::{SKILL_FILE_LIMIT, SKILL_MAX_FILES, SkillFailure, SkillFile, SkillPackage, import_package, is_repo_id, local_skill, megabytes, named_package, pack_file, sha256_hex, too_large, too_many_files},
    web::{PAGE_BYTES, Page, allowed},
};

/// A look ends by then, whatever is slow.
const LONGEST: Duration = Duration::from_secs(45);
/// How many repositories one look may ask about, and how many steps from what was pasted.
const REPOSITORIES: usize = 6;
const STEPS: usize = 3;

/// A skill someone can add.
#[derive(Debug, Clone, Default)]
pub(crate) struct Offer {
    /// Its name in Kuvo, and as people read it.
    pub name: String,
    pub title: String,
    pub description: String,
    /// Who made it, where that's known.
    pub by: Option<String>,
    pub from: String,
    /// What sets this one apart: which copy it is, or that it's the author's smaller ZIP.
    pub note: Option<String>,
    pub files: usize,
    pub scripts: usize,
    pub size: u64,
    /// Why Kuvo can't take it.
    pub refused: Option<String>,
    /// SKILL.md, where it's the one skill asked for.
    pub text: Option<String>,
    /// How `package` gets exactly this one.
    pub add: Value,
    /// Its repository, for what that has besides.
    pub repository: Option<String>,
}

#[derive(Debug, Default)]
pub(crate) struct Look {
    /// How Kuvo got there from what was pasted: what it saw, and the link or line it followed.
    pub trail: Vec<(String, String)>,
    pub found: Found,
}

#[derive(Debug)]
pub(crate) enum Found {
    /// `others`: how many more the repository has, where one was asked for.
    Skills { offers: Vec<Offer>, others: usize },
    /// No skill, but the address may be a service's.
    Address(Url),
    Command(String),
    Words(String),
    Nothing { line: String, url: Option<Url> },
}

impl Default for Found {
    fn default() -> Self { Self::Nothing { line: String::new(), url: None } }
}

/// `web-design-guidelines` as people read it: “Web design guidelines”.
pub(crate) fn plain_title(name: &str) -> String {
    const WORDS: &[(&str, &str)] = &[
        ("ui", "UI"), ("ux", "UX"), ("cli", "CLI"), ("api", "API"), ("sdk", "SDK"), ("mcp", "MCP"), ("pr", "PR"), ("prs", "PRs"), ("ai", "AI"), ("ci", "CI"), ("css", "CSS"), ("html", "HTML"),
        ("sql", "SQL"), ("seo", "SEO"), ("pdf", "PDF"), ("docx", "Word"), ("xlsx", "Excel"), ("pptx", "PowerPoint"), ("tdd", "TDD"), ("json", "JSON"), ("aws", "AWS"), ("gif", "GIF"), ("url", "URL"), ("ios", "iOS"), ("macos", "macOS"),
        ("github", "GitHub"), ("gitlab", "GitLab"), ("typescript", "TypeScript"), ("javascript", "JavaScript"), ("react", "React"), ("nextjs", "Next.js"), ("vercel", "Vercel"), ("cloudflare", "Cloudflare"), ("python", "Python"), ("swift", "Swift"), ("swiftui", "SwiftUI"), ("rust", "Rust"), ("expo", "Expo"), ("figma", "Figma"), ("slack", "Slack"), ("linear", "Linear"), ("notion", "Notion"), ("playwright", "Playwright"), ("claude", "Claude"), ("tailwind", "Tailwind"), ("postgres", "Postgres"),
    ];
    if name.contains(char::is_whitespace) || name.contains(char::is_uppercase) { return name.trim().to_owned(); }
    let words = name.split(['-', '_']).filter(|w| !w.is_empty())
        .map(|w| WORDS.iter().find(|(plain, _)| *plain == w).map_or(w, |(_, written)| written)).collect::<Vec<_>>().join(" ");
    let mut letters = words.chars();
    // (iOS and macOS keep their small letter.)
    if words.starts_with("iOS") || words.starts_with("macOS") { return words; }
    letters.next().map(|first| first.to_uppercase().collect::<String>() + letters.as_str()).unwrap_or_default()
}

pub(crate) fn is_script(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, end)| ["sh", "bash", "zsh", "py", "js", "mjs", "cjs", "ts", "rb", "pl", "ps1", "bat", "cmd"].contains(&end.to_ascii_lowercase().as_str()))
}

fn dot(path: &str) -> bool { path.split('/').any(|part| part.starts_with('.')) }

/// Of a skill's copies the one meant for everyone comes first: `skills/<name>`, then
/// `.agents/skills/<name>`, which every agent reads, then any place outside dot-folders.
fn rank(path: &str) -> (u8, usize, &str) {
    let parts: Vec<&str> = path.split('/').collect();
    let rank = match parts[..] {
        [""] | ["skills", _] => 0,
        [".agents", "skills", _] => 1,
        _ if !dot(path) => 2,
        [".claude", "skills", _] => 3,
        _ => 4,
    };
    (rank, path.len(), path)
}

/// What a repository offers: each skill once, with how many copies it has. One inside another is
/// part of that one; tests' and examples' are shown only where there's nothing else.
fn offered(skills: &[RepositorySkill]) -> Vec<(&RepositorySkill, usize)> {
    let inside = |s: &RepositorySkill| skills.iter().any(|o| !o.path.is_empty() && s.path.strip_prefix(o.path.as_str()).is_some_and(|rest| rest.starts_with('/')));
    let aside = |s: &RepositorySkill| s.path.split('/').any(|part| matches!(part, "test" | "tests" | "__tests__" | "testdata" | "fixtures" | "examples" | "example" | "evals"));
    let whole: Vec<&RepositorySkill> = skills.iter().filter(|s| !inside(s)).collect();
    let main: Vec<&RepositorySkill> = whole.iter().copied().filter(|s| !aside(s)).collect();
    let all = if main.is_empty() { whole } else { main };
    let public: HashSet<String> = all.iter().filter(|s| !dot(&s.path)).map(|s| s.name.to_lowercase()).collect();
    let mut by_name = std::collections::BTreeMap::<String, (&RepositorySkill, usize)>::new();
    for skill in all {
        let name = skill.name.to_lowercase();
        // (A repository's own skills for working on it, beside those it offers.)
        if !public.is_empty() && !public.contains(&name) { continue; }
        by_name.entry(name).and_modify(|(best, copies)| {
            *copies += 1;
            if rank(&skill.path) < rank(&best.path) { *best = skill; }
        }).or_insert((skill, 1));
    }
    by_name.into_values().collect()
}

/// A repository at the commit it was looked at.
struct At { repository: SkillRepository, r#ref: Option<String>, folder: String, tree: std::sync::Arc<Tree> }

struct Walk<'a> { library: &'a SkillLibrary, asked: HashSet<String>, left: usize }

/// What a place has: its skills (`others` as in `Found`), or the words for having none.
enum There { Has { trail: Vec<(String, String)>, offers: Vec<Offer>, others: usize }, None(String) }

/// Something a page or README leads to, and the line that says so.
struct Lead { to: Pasted, line: Option<String> }

/// The skills a lead ended in, and where it went.
struct Led { trail: Vec<(String, String)>, offers: Vec<Offer>, others: usize, line: Option<String>, link: String }

type Packages = Vec<(String, Result<SkillPackage, SkillFailure>)>;

// Only the lookup for an agent's proposal carries the caller's rules.
// Card preparation reads the package twice. Both reads and every redirect
// belong to the same step, including work on the blocking pool.
tokio::task_local! {
    pub(crate) static SOURCE: crate::tool_access::ToolAccess;
    // Only set on the blocking pool while reading an agent-supplied folder.
    // Restoring a managed skill also walks a package, on the async thread.
    static LOCAL_SOURCE: crate::tool_access::ToolAccess;
}

pub(crate) async fn check_link(address: &str) -> Result<(), SkillFailure> {
    if let Ok(access) = SOURCE.try_with(Clone::clone) {
        access.website(address).await.map_err(|why| SkillFailure::new(403, why))?;
    }
    Ok(())
}

fn local_read<T: Send + 'static>(read: impl FnOnce() -> T + Send + 'static) -> tokio::task::JoinHandle<T> {
    let source = SOURCE.try_with(Clone::clone).ok();
    tokio::task::spawn_blocking(move || match source {
        Some(access) => LOCAL_SOURCE.sync_scope(access, read),
        None => read(),
    })
}

/// Called only by the blocking local package reader, before opening an entry.
pub(super) fn check_file(path: &Path) -> Result<(), SkillFailure> {
    LOCAL_SOURCE.try_with(|access| {
        tokio::runtime::Handle::current().block_on(access.files("read", &[path.to_owned()]))
            .map_err(|why| SkillFailure::new(403, why))
    }).unwrap_or(Ok(()))
}

impl SkillLibrary {
    /// What `text` leads to. `account_home`: what `~` stands for.
    pub(crate) async fn look(&self, text: &str, account_home: &Path) -> Result<Look, SkillFailure> {
        // A permission card waits for a person. The individual network
        // requests still have their own deadlines.
        if SOURCE.try_with(|access| access.holds("read") || access.holds("webfetch") || access.holds("external_directory")).unwrap_or(false) {
            return self.look_now(text, account_home).await;
        }
        tokio::time::timeout(LONGEST, self.look_now(text, account_home)).await
            .unwrap_or_else(|_| Err(SkillFailure::new(504, "That took too long. Check this computer’s connection and try again.")))
    }

    async fn look_now(&self, text: &str, account_home: &Path) -> Result<Look, SkillFailure> {
        let mut walk = Walk { library: self, asked: HashSet::new(), left: REPOSITORIES };
        let (there, url) = match pasted(text) {
            Pasted::Words(words) => return Ok(Look { found: Found::Words(words), ..Look::default() }),
            Pasted::Command(line) => return Ok(Look { found: Found::Command(line), ..Look::default() }),
            Pasted::Local(path) => {
                let path = local_path(&path, account_home);
                let offers = local_read(move || local_offers(&path)).await.map_err(|e| SkillFailure::new(502, e.to_string()))??;
                (There::Has { trail: vec![], offers, others: 0 }, None)
            }
            Pasted::Repository(place) => {
                let url = Url::parse(&format!("https://github.com/{}", place.id())).ok();
                (walk.repository(place, STEPS).await?, url)
            }
            Pasted::Owner(owner) => {
                check_link(&format!("https://github.com/{owner}")).await?;
                let url = Url::parse(&format!("https://github.com/{owner}")).ok();
                (walk.owner(&owner).await?, url)
            }
            Pasted::Zip(url) => (There::Has { trail: vec![], offers: self.zip_offers(&url, None).await?, others: 0 }, None),
            Pasted::Page(url) => match walk.page(url.clone()).await? {
                None => return Ok(Look { found: Found::Address(url), ..Look::default() }),
                Some(there) => (there, Some(url)),
            },
        };
        Ok(match there {
            There::None(line) => Look { found: Found::Nothing { line, url }, ..Look::default() },
            There::Has { trail, mut offers, others } => {
                // One is shown in full.
                if let [one] = offers.as_mut_slice() && one.text.is_none() { one.text = self.text_of(one).await?; }
                Look { trail, found: Found::Skills { offers, others } }
            }
        })
    }

    /// One skill in full, by the `add` of its offer.
    pub(crate) async fn look_at(&self, add: &Value) -> Result<Offer, SkillFailure> {
        let word = |key: &str| add.get(key).and_then(Value::as_str);
        let gone = || SkillFailure::new(404, "That skill isn’t there any more. Look at the link again.");
        if let Some(id) = word("repository") {
            let (owner, name) = id.split_once('/').filter(|_| is_repo_id(id)).ok_or_else(gone)?;
            let commit = word("commit").ok_or_else(gone)?;
            let at = self.at(owner, name, &[commit.to_owned()]).await?;
            let skill = at.tree.skills.iter().find(|s| Some(s.path.as_str()) == word("path")).ok_or_else(gone)?;
            let mut offer = self.offer(&at, skill, 1).await?;
            offer.add = add.clone();
            offer.text = self.text_of(&offer).await?;
            return Ok(offer);
        }
        let (package, from) = self.fetched(add).await?;
        Ok(package_offer(&package, from, add.clone()))
    }

    /// The files of an offer, as they were when it was made. The source is what its updates follow.
    pub(crate) async fn package(&self, add: &Value) -> Result<SkillPackage, SkillFailure> {
        if add.get("repository").is_some() {
            let given = json!({ "repository": add["repository"], "path": add["path"], "ref": add["commit"] });
            let mut package = self.github_skill(&given, false).await?;
            if let Some(source) = &mut package.source { source.r#ref = add.get("ref").and_then(Value::as_str).map(str::to_owned); }
            return Ok(package);
        }
        Ok(self.fetched(add).await?.0)
    }

    async fn fetched(&self, add: &Value) -> Result<(SkillPackage, String), SkillFailure> {
        let word = |key: &str| add.get(key).and_then(Value::as_str);
        let folder = word("folder").unwrap_or_default().to_owned();
        if let Some(path) = word("local").map(PathBuf::from) {
            let from = shown_path(&path);
            let package = local_read(move || local_packages(&path)).await.map_err(|e| SkillFailure::new(502, e.to_string()))??
                .into_iter().find(|(at, _)| *at == folder).map(|(_, package)| package)
                .ok_or_else(|| SkillFailure::new(404, "That skill isn’t in the folder any more."))??;
            return Ok((package, from));
        }
        let (link, zip) = match (word("zip"), word("file")) { (Some(link), _) => (link, true), (_, Some(link)) => (link, false), _ => return Err(SkillFailure::new(400, "Look at the link again first.")) };
        let url = Url::parse(link).ok().filter(allowed).ok_or_else(|| SkillFailure::new(400, "Look at the link again first."))?;
        let bytes = self.web.get(&url, if zip { archive::ZIP_BYTES } else { PAGE_BYTES }).await?.bytes;
        if word("sha256") != Some(sha256_hex(&bytes).as_str()) { return Err(SkillFailure::new(409, "It changed on the web since Kuvo looked. Look at the link again.")); }
        let package = if zip {
            archive::skills(&bytes, file_name(&url))?.into_iter().find(|(at, _)| *at == folder).map(|(_, package)| package)
                .ok_or_else(|| SkillFailure::new(404, "That skill isn’t in the ZIP any more."))??
        } else { named_package("skill", vec![pack_file("SKILL.md", &bytes)])? };
        Ok((package, shown_link(&url)))
    }

    async fn at(&self, owner: &str, name: &str, at: &[String]) -> Result<At, SkillFailure> {
        let (repository, r#ref, rest) = self.pin(owner, name, at).await?;
        let tree = self.tree(&repository).await?;
        Ok(At { repository, r#ref, folder: rest.join("/"), tree })
    }

    async fn offer(&self, at: &At, skill: &RepositorySkill, copies: usize) -> Result<Offer, SkillFailure> {
        let about = self.read_about(&at.repository, &skill.path).await?;
        let written = about.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&skill.name);
        let id = &at.repository.id;
        let size = skill.sizes.iter().flatten().copied().fold(0, u64::saturating_add);
        let refused = if at.tree.partial { Some("GitHub gives only part of this repository’s file list, so the skill could be incomplete.".to_owned()) }
            else if size > SKILL_FILE_LIMIT as u64 { Some(too_large(Some(size)).message) }
            else if skill.files.len() > SKILL_MAX_FILES { Some(too_many_files(skill.files.len()).message) }
            else if skill.unsupported { Some("Its folder has a link to another place, which Kuvo doesn’t follow.".to_owned()) }
            else { None };
        let mut add = json!({ "repository": id, "path": skill.path, "commit": at.repository.branch });
        if let Some(r#ref) = &at.r#ref { add["ref"] = json!(r#ref); }
        Ok(Offer {
            name: skill_name(written), title: plain_title(written), description: about.description.unwrap_or_default(),
            by: Some(at.repository.owner.clone()), from: format!("github.com/{id}"),
            note: (copies > 1 && skill.path.starts_with(".agents/")).then(|| format!("The repository keeps a copy for each agent. This is the one for all of them, {}.", skill.path)),
            files: skill.files.len(), scripts: skill.files.iter().filter(|f| is_script(f)).count(), size, refused, text: None, add, repository: Some(id.clone()),
        })
    }

    async fn text_of(&self, offer: &Offer) -> Result<Option<String>, SkillFailure> {
        let word = |key: &str| offer.add.get(key).and_then(Value::as_str);
        let (Some(id), Some(path), Some(commit)) = (word("repository"), word("path"), word("commit")) else { return Ok(offer.text.clone()) };
        let Some((owner, name)) = id.split_once('/') else { return Ok(None) };
        let file = if path.is_empty() { "SKILL.md".to_owned() } else { format!("{path}/SKILL.md") };
        self.read_text(&SkillRepository::pinned(owner, name, commit), &file).await.map(Some)
    }

    /// The skills in a ZIP on the web; `like`: only the one that is this skill.
    async fn zip_offers(&self, url: &Url, like: Option<&Offer>) -> Result<Vec<Offer>, SkillFailure> {
        let bytes = self.web.get(url, archive::ZIP_BYTES).await
            .map_err(|e| if e.status == 422 && e.message.starts_with("Response") { SkillFailure::new(422, format!("That ZIP is over {}, the most Kuvo opens.", megabytes(archive::ZIP_BYTES as u64))) } else { e })?;
        if !(200..300).contains(&bytes.status) { return Err(SkillFailure::new(404, format!("{} has no file at that address.", url.host_str().unwrap_or_default()))); }
        let (link, sha256, size) = (url.to_string(), sha256_hex(&bytes.bytes), bytes.bytes.len() as u64);
        let (found, from) = (archive::skills(&bytes.bytes, file_name(url))?, shown_link(url));
        if found.is_empty() { return Err(SkillFailure::new(404, format!("There’s no SKILL.md in {}.", file_name(url)))); }
        let only = found.len() == 1;
        let mut offers = Vec::new();
        for (folder, package) in found {
            let add = json!({ "zip": link, "sha256": sha256, "folder": folder });
            match (package, like) {
                (Ok(package), Some(like)) if package.name == like.name || (only && related(&folder, like)) => return Ok(vec![Offer {
                    note: Some(format!("The full folder is {}, over Kuvo’s {}. This adds the author’s smaller ZIP, {}.", megabytes(like.size), megabytes(SKILL_FILE_LIMIT as u64), megabytes(size))),
                    from: like.from.clone(), by: like.by.clone(), repository: like.repository.clone(),
                    ..package_offer(&package, String::new(), add)
                }]),
                (_, Some(_)) => {}
                (package, None) => offers.push(offer_or_reason(&folder, package, from.clone(), add)),
            }
        }
        Ok(offers)
    }

    /// Where a skill's folder is too much for Kuvo, the ZIP its author made of it, if the
    /// README links to one.
    async fn smaller_zip(&self, at: &At, offer: Offer, readme: Option<&Page>) -> Offer {
        let links = readme.map(|page| page.links.as_slice()).unwrap_or_default();
        let mut zips: Vec<Url> = links.iter().filter_map(|l| Url::parse(l).ok()).filter(|url| {
            url.host_str() == Some("github.com") && url.path().to_ascii_lowercase().ends_with(".zip") && url.path().contains("/releases/")
                && url.path().trim_start_matches('/').split('/').next().is_some_and(|owner| owner.eq_ignore_ascii_case(&at.repository.owner))
        }).collect();
        zips.dedup();
        zips.sort_by_key(|url| !related(file_name(url), &offer));
        for url in zips.iter().take(2) {
            if let Ok(mut found) = self.zip_offers(url, Some(&offer)).await && let Some(zip) = found.pop() { return zip; }
        }
        offer
    }
}

/// Whether a file or folder is named after the skill, or after its folder.
fn related(name: &str, offer: &Offer) -> bool {
    let folder = offer.add["path"].as_str().and_then(|p| p.rsplit('/').next()).filter(|f| !f.is_empty());
    let name = name.to_lowercase();
    name.contains(&offer.name) || folder.is_some_and(|f| name.contains(&f.to_lowercase()))
}

fn file_name(url: &Url) -> &str { url.path().rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("The ZIP") }

fn shown_link(url: &Url) -> String { format!("{}{}", url.host_str().unwrap_or_default().trim_start_matches("www."), url.path().trim_end_matches('/')) }

fn shown_path(path: &Path) -> String { path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned() }

fn text(files: &[SkillFile]) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    files.iter().find(|f| f.path == "SKILL.md").and_then(|f| STANDARD.decode(&f.data).ok()).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

fn package_offer(package: &SkillPackage, from: String, add: Value) -> Offer {
    let text = text(&package.files);
    let about = skill_about(&text);
    let size = package.files.iter().map(|f| (f.data.len() / 4 * 3 - f.data.bytes().rev().take_while(|b| *b == b'=').count().min(2)) as u64).sum();
    Offer {
        name: package.name.clone(), title: plain_title(about.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&package.name)), description: about.description.unwrap_or_default(),
        by: None, from, note: None, files: package.files.len(), scripts: package.files.iter().filter(|f| is_script(&f.path)).count(), size, refused: None, text: Some(text), add, repository: None,
    }
}

fn offer_or_reason(folder: &str, package: Result<SkillPackage, SkillFailure>, from: String, add: Value) -> Offer {
    match package {
        Ok(package) => package_offer(&package, from, add),
        Err(e) => {
            let name = folder.rsplit('/').next().unwrap_or(folder);
            Offer { name: skill_name(name), title: plain_title(name), from, refused: Some(e.message), add, ..Offer::default() }
        }
    }
}

fn local_path(text: &str, account_home: &Path) -> PathBuf {
    if let Some(path) = text.strip_prefix("file://") { return Url::parse(text).ok().and_then(|u| u.to_file_path().ok()).unwrap_or_else(|| path.into()); }
    if text == "~" { account_home.to_owned() } else { text.strip_prefix("~/").map_or_else(|| text.into(), |rest| account_home.join(rest)) }
}

/// The skills in a folder or ZIP on this computer, each with its folder in there.
fn local_packages(path: &Path) -> Result<Packages, SkillFailure> {
    if let Ok(access) = LOCAL_SOURCE.try_with(Clone::clone) {
        tokio::runtime::Handle::current().block_on(access.folder(path)).map_err(|why| SkillFailure::new(403, why))?;
    } else {
        kuvo_os::given_path::check(path, None).map_err(|e| SkillFailure::new(422, e.to_string()))?;
    }
    check_file(path)?;
    let name = shown_path(path);
    let meta = std::fs::metadata(path).map_err(|e| if e.kind() == std::io::ErrorKind::PermissionDenied {
        SkillFailure::new(403, format!("Kuvo isn’t allowed to read {name}. Move it to another folder, or choose it with Add › Folder or ZIP."))
    } else { SkillFailure::new(404, format!("There’s nothing at {} on this computer.", path.display())) })?;
    if meta.is_file() {
        // (SKILL.md itself stands for its folder.)
        if name.eq_ignore_ascii_case("SKILL.md") && let Some(folder) = path.parent() { return local_packages(folder); }
        if !name.to_ascii_lowercase().ends_with(".zip") { return Err(SkillFailure::new(422, format!("{name} isn’t a folder or a ZIP."))); }
        if meta.len() > archive::ZIP_BYTES as u64 { return Err(SkillFailure::new(422, format!("{name} is {}. Kuvo opens a ZIP of up to {}.", megabytes(meta.len()), megabytes(archive::ZIP_BYTES as u64)))); }
        let bytes = std::fs::read(path).map_err(|e| SkillFailure::new(502, format!("{name} couldn’t be read: {e}")))?;
        return archive::skills(&bytes, &name);
    }
    let root = std::fs::canonicalize(path).map_err(|e| SkillFailure::new(502, format!("{name} couldn’t be read: {e}")))?;
    if root.join("SKILL.md").is_file() { return Ok(vec![(String::new(), local_skill(&root))]); }
    let mut found = Vec::new();
    let mut entries = 0;
    walk_folder(&root, &root, 0, &mut entries, &mut found);
    Ok(found)
}

fn walk_folder(root: &Path, folder: &Path, depth: usize, entries: &mut usize, found: &mut Packages) {
    if let Err(why) = check_file(folder) { found.push((String::new(), Err(why))); return; }
    let Ok(listed) = std::fs::read_dir(folder) else { return };
    let mut inside: Vec<_> = listed.flatten().collect();
    inside.sort_by_key(std::fs::DirEntry::file_name);
    for entry in inside {
        *entries += 1;
        if *entries > 20_000 { return; }
        let (path, name) = (entry.path(), entry.file_name());
        let name = name.to_string_lossy();
        // (Never through a link, and not where a project keeps what others made.)
        if !entry.file_type().is_ok_and(|t| t.is_dir()) || name.starts_with('.') || name == "node_modules" { continue; }
        if path.join("SKILL.md").is_file() {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
            found.push((rel, import_package(root, &path)));
        } else if depth < 5 { walk_folder(root, &path, depth + 1, entries, found); }
    }
}

fn local_offers(path: &Path) -> Result<Vec<Offer>, SkillFailure> {
    let from = shown_path(path);
    let found = local_packages(path)?;
    if found.is_empty() { return Err(SkillFailure::new(404, format!("There’s no SKILL.md in {from}."))); }
    Ok(found.into_iter().map(|(folder, package)| offer_or_reason(&folder, package, from.clone(), json!({ "local": path, "folder": folder }))).collect())
}

impl Walk<'_> {
    fn repository(&mut self, place: Place, steps: usize) -> BoxFuture<'_, Result<There, SkillFailure>> {
        Box::pin(async move {
            let id = place.id();
            self.asked.insert(id.to_lowercase());
            self.left = self.left.saturating_sub(1);
            let library = self.library;
            let at = library.at(&place.owner, &place.name, &place.at).await?;
            let readme = OnceReadme::default();
            let all = &at.tree.skills;
            let mut others = 0;
            let mut chosen = offered(all);
            if !at.folder.is_empty() {
                let folder = at.folder.as_str();
                let within = |s: &RepositorySkill| s.path == folder || (!s.path.is_empty() && folder.starts_with(&format!("{}/", s.path)));
                // The skill the folder is or is inside of, or else those below it.
                if let Some(one) = all.iter().filter(|s| within(s)).min_by_key(|s| s.path.len()) {
                    others = chosen.iter().filter(|(s, _)| !s.name.eq_ignore_ascii_case(&one.name)).count();
                    chosen = vec![(one, 1)];
                } else {
                    let below: Vec<RepositorySkill> = all.iter().filter(|s| s.path.starts_with(&format!("{folder}/"))).cloned().collect();
                    let paths: HashSet<String> = offered(&below).into_iter().map(|(s, _)| s.path.clone()).collect();
                    chosen = all.iter().filter(|s| paths.contains(&s.path)).map(|s| (s, 1)).collect();
                    if chosen.is_empty() && let Some(root) = all.iter().find(|s| s.path.is_empty()) { chosen = vec![(root, 1)]; }
                }
            }
            if chosen.is_empty() {
                if at.tree.partial { return Err(SkillFailure::new(422, format!("{id} is so large that GitHub gives only part of its file list. Paste the link to the skill’s folder."))); }
                return self.from_readme(&at, readme.get(library, &at).await, steps).await;
            }
            let each: Vec<_> = chosen.iter().map(|(skill, copies)| library.offer(&at, skill, *copies)).collect();
            let offers = futures_util::stream::iter(each).buffered(16).collect::<Vec<_>>().await;
            // (One whose SKILL.md couldn't be read isn't left out in silence: the look fails instead.)
            let mut offers = offers.into_iter().collect::<Result<Vec<_>, _>>()?;
            // Folders can differ where the skill in them is the same.
            let mut names = HashMap::new();
            for (n, offer) in offers.iter().enumerate() {
                let best = names.entry(offer.name.clone()).or_insert(n);
                if rank(&chosen[n].0.path) < rank(&chosen[*best].0.path) { *best = n; }
            }
            let mut n = 0;
            offers.retain(|offer| { n += 1; names[&offer.name] == n - 1 });
            if !place.skills.is_empty() {
                let wanted = |o: &Offer| place.skills.iter().any(|w| w.eq_ignore_ascii_case(&o.name) || skill_name(w) == o.name || o.add["path"].as_str().and_then(|p| p.rsplit('/').next()).is_some_and(|f| f.eq_ignore_ascii_case(w)));
                let found: Vec<Offer> = offers.iter().filter(|o| wanted(o)).cloned().collect();
                if found.is_empty() {
                    let named = place.skills.join("”, “");
                    // What it does have can still be what they're after.
                    return Ok(There::Has { trail: vec![(format!("There’s no “{named}” in that repository. It has:"), format!("github.com/{id}"))], offers, others: 0 });
                }
                others = offers.len() - found.len();
                offers = found;
            }
            for offer in &mut offers {
                if offer.refused.is_some() && !at.tree.partial {
                    let page = readme.get(library, &at).await;
                    *offer = library.smaller_zip(&at, std::mem::take(offer), page).await;
                }
            }
            offers.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
            Ok(There::Has { trail: vec![], offers, others })
        })
    }

    async fn from_readme(&mut self, at: &At, readme: Option<&Page>, steps: usize) -> Result<There, SkillFailure> {
        let id = &at.repository.id;
        let none = || There::None(format!("github.com/{id} has no SKILL.md, and its README doesn’t lead to one."));
        let Some(readme) = readme.filter(|_| steps > 0) else { return Ok(none()) };
        // In a README only a line to install a skill is about it; its links go anywhere.
        let mut leads = leads(readme, "");
        leads.retain(|lead| lead.line.is_some() || matches!(&lead.to, Pasted::Repository(p) if p.name.to_lowercase().contains("skill")));
        let found = self.follow(leads, steps - 1).await?;
        Ok(match found {
            None => none(),
            Some(Led { mut trail, offers, others, line, link }) => {
                trail.insert(0, match line {
                    Some(line) => ("No skill in that repository. Its README says where it is:".into(), line),
                    None => ("No skill in that repository. Its README links to".into(), link),
                });
                There::Has { trail, offers, others }
            }
        })
    }

    fn owner<'b>(&'b mut self, owner: &'b str) -> BoxFuture<'b, Result<There, SkillFailure>> {
        Box::pin(async move {
            let repositories = self.library.repositories_of(owner).await?;
            let score = |r: &Value| {
                let (name, about) = (r["name"].as_str().unwrap_or_default().to_lowercase(), r["description"].as_str().unwrap_or_default().to_lowercase());
                let topic = r["topics"].as_array().is_some_and(|t| t.iter().any(|t| t.as_str().is_some_and(|t| t.contains("skill"))));
                let own = u8::from(name == "skills" || name == "agent-skills") * 4 + u8::from(name.contains("skill")) * 3 + u8::from(topic) * 2 + u8::from(about.contains("skill")) * 2 + u8::from(name == owner.to_lowercase());
                if r["fork"] == true || r["archived"] == true { own.saturating_sub(3) } else { own }
            };
            let mut likely: Vec<(u8, &str)> = repositories.iter().filter_map(|r| Some((score(r), r["name"].as_str()?))).filter(|(score, _)| *score > 0).collect();
            likely.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
            let (mut offers, mut from, mut looked, mut failed) = (Vec::<Offer>::new(), Vec::new(), 0, None);
            for (_, name) in likely.into_iter().take(4) {
                let Some(place) = Some(Place { owner: owner.to_owned(), name: name.to_owned(), ..Place::default() }).filter(|p| self.left > 0 && !self.asked.contains(&p.id().to_lowercase())) else { continue };
                looked += 1;
                // (Its README isn't followed: what others made isn't this person's.)
                match self.repository(place, 0).await {
                    Ok(There::Has { offers: more, .. }) => {
                        from.push(format!("github.com/{owner}/{name}"));
                        for offer in more { if !offers.iter().any(|o| o.name == offer.name) { offers.push(offer); } }
                    }
                    Ok(There::None(_)) => {}
                    Err(e) => { failed.get_or_insert(e); }
                }
            }
            if offers.is_empty() {
                if let Some(e) = failed { return Err(e); }
                return Ok(There::None(match (repositories.len(), looked) {
                    (0, _) => format!("{owner} has no public repositories."),
                    (_, 0) => format!("None of {owner}’s repositories looks like it has skills. If you know which one does, paste its link."),
                    (_, 1) => format!("Kuvo looked in the likeliest of {owner}’s repositories. It has no skill."),
                    (_, n) => format!("Kuvo looked in the {n} likeliest of {owner}’s repositories. None has a skill."),
                }));
            }
            let line = if from.len() == 1 { format!("One of {owner}’s repositories has skills:") } else { format!("{} of {owner}’s repositories have skills:", from.len()) };
            Ok(There::Has { trail: vec![(line, from.join(", "))], offers, others: 0 })
        })
    }

    /// None: nothing there leads to a skill, and the address may be a service's.
    async fn page(&mut self, url: Url) -> Result<Option<There>, SkillFailure> {
        let page = self.library.web.get(&url, PAGE_BYTES).await?;
        let host = page.url.host_str().unwrap_or_default().trim_start_matches("www.").to_owned();
        if page.kind.contains("zip") { return Ok(Some(There::Has { trail: vec![], offers: self.library.zip_offers(&page.url, None).await?, others: 0 })); }
        if !(200..300).contains(&page.status) || page.kind.contains("event-stream") || page.kind.contains("application/json") { return Ok(None); }
        let text = String::from_utf8_lossy(&page.bytes);
        // The address of a SKILL.md itself.
        let about = skill_about(&text);
        if let (Some(name), Some(_)) = (&about.name, &about.description) && !skill_name(name).is_empty() {
            let package = named_package(name, vec![pack_file("SKILL.md", &page.bytes)])?;
            let add = json!({ "file": page.url.as_str(), "sha256": sha256_hex(&page.bytes) });
            return Ok(Some(There::Has { trail: vec![], offers: vec![package_offer(&package, shown_link(&page.url), add)], others: 0 }));
        }
        let read = if page.kind.contains("html") || text.trim_start().starts_with('<') { Page::html(&text) } else { Page::plain(&text) };
        let leads = leads(&read, &format!("{host}{}", page.url.path()));
        let before = self.asked.len();
        if let Some(Led { mut trail, offers, others, line, link }) = self.follow(leads, STEPS - 1).await? {
            trail.insert(0, match line { Some(line) => ("The page says".into(), line), None => (format!("{host} links to"), link) });
            return Ok(Some(There::Has { trail, offers, others }));
        }
        Ok(Some(There::None(match self.asked.len() - before {
            0 => "Kuvo read the page. It doesn’t lead to a skill.".into(),
            1 => "Kuvo read the page and the repository it links to. There’s no skill in it.".into(),
            2 => "Kuvo read the page and the 2 repositories it links to. Neither has one.".into(),
            n => format!("Kuvo read the page and {n} repositories it links to. None has one."),
        })))
    }

    /// The first lead with skills, or all of them where each is a line to install one.
    async fn follow(&mut self, leads: Vec<Lead>, steps: usize) -> Result<Option<Led>, SkillFailure> {
        let (mut found, mut failed) = (None::<Led>, None);
        for lead in leads.into_iter().take(8) {
            if self.left == 0 || (found.is_some() && lead.line.is_none()) { break; }
            let (there, link) = match lead.to {
                Pasted::Repository(place) if self.asked.contains(&place.id().to_lowercase()) => continue,
                Pasted::Repository(place) => {
                    let link = format!("github.com/{}", place.id());
                    (self.repository(place, steps).await, link)
                }
                // (A person's page is only the way to their repository.)
                Pasted::Owner(owner) => match self.owner(&owner).await {
                    Ok(There::Has { mut trail, offers, others }) => {
                        let link = trail.remove(0).1;
                        (Ok(There::Has { trail, offers, others }), link)
                    }
                    other => (other, String::new()),
                },
                _ => continue,
            };
            match there {
                Ok(There::Has { trail, offers, others }) => match &mut found {
                    None => found = Some(Led { trail, offers, others, line: lead.line, link }),
                    Some(led) => {
                        led.others = 0;
                        for offer in offers { if !led.offers.iter().any(|o| o.name == offer.name) { led.offers.push(offer); } }
                    }
                },
                Ok(There::None(_)) => {}
                // A link that leads nowhere isn't the page's failure; GitHub not answering is.
                Err(e) if e.status == 404 => {}
                Err(e) => { failed.get_or_insert(e); }
            }
        }
        match (found, failed) { (None, Some(e)) => Err(e), (found, _) => Ok(found) }
    }
}

#[derive(Default)]
struct OnceReadme(tokio::sync::OnceCell<Option<Page>>);
impl OnceReadme {
    async fn get(&self, library: &SkillLibrary, at: &At) -> Option<&Page> {
        self.0.get_or_init(|| async {
            let file = at.tree.readme.as_deref()?;
            // (READMEs mix Markdown with HTML: its links are read from both.)
            let text = library.read_text(&at.repository, file).await.ok()?;
            let (mut page, html) = (Page::plain(&text), Page::html(&text));
            page.links.extend(html.links);
            Some(page)
        }).await.as_ref()
    }
}

/// What a page leads to, the likeliest first: lines that install a skill, then repositories, those
/// named like the page or like a skill before the rest, then people.
fn leads(page: &Page, address: &str) -> Vec<Lead> {
    let mut seen = HashSet::new();
    let mut leads = Vec::new();
    for (place, line) in page.text.lines().filter_map(add_line) {
        if seen.insert((place.id().to_lowercase(), place.skills.clone())) { leads.push(Lead { to: Pasted::Repository(place), line: Some(line) }); }
    }
    // Several lines for one repository are one lead, for all they name.
    let mut merged: Vec<Lead> = Vec::new();
    for lead in leads {
        let Pasted::Repository(place) = &lead.to else { continue };
        let same = merged.iter_mut().find_map(|l| match &mut l.to { Pasted::Repository(p) if p.id().eq_ignore_ascii_case(&place.id()) => Some(p), _ => None });
        match same {
            Some(p) if p.skills.is_empty() || place.skills.is_empty() => p.skills.clear(),
            Some(p) => p.skills.extend(place.skills.iter().cloned()),
            None => merged.push(lead),
        }
    }
    let address = address.to_lowercase();
    let host = address.split('/').next().unwrap_or_default().split('.').rev().nth(1).unwrap_or_default().to_owned();
    let mut rest: Vec<(usize, usize, Pasted)> = Vec::new();
    for link in &page.links {
        if !link.contains("github") { continue; }
        let to = pasted(link);
        let (id, score) = match &to {
            Pasted::Repository(place) => {
                let (owner, name) = (place.owner.to_lowercase(), place.name.to_lowercase());
                (place.id(), usize::from(!host.is_empty() && (name.contains(&host) || owner.contains(&host))) * 4 + usize::from(name.len() > 3 && address.contains(&name)) * 3 + usize::from(name.contains("skill")) * 2 + 1)
            }
            Pasted::Owner(owner) => (owner.clone(), 0),
            _ => continue,
        };
        if seen.insert((id.to_lowercase(), vec![])) && !merged.iter().any(|l| matches!(&l.to, Pasted::Repository(p) if p.id().eq_ignore_ascii_case(&id))) {
            rest.push((usize::MAX - score, rest.len(), to));
        }
    }
    rest.sort_by_key(|(score, order, _)| (*score, *order));
    // (More than a few people on a page are its authors or readers, not where its skill is.)
    let people = rest.iter().filter(|(_, _, to)| matches!(to, Pasted::Owner(_))).count();
    rest.retain(|(_, _, to)| !matches!(to, Pasted::Owner(_)) || people <= 2);
    merged.extend(rest.into_iter().map(|(_, _, to)| Lead { to, line: None }));
    merged
}

#[cfg(test)]
#[path = "look_tests.rs"]
mod tests;
