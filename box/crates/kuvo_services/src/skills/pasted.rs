//! What a pasted text is, before anything is looked up: a repository, a person, a page, a ZIP, a
//! path, a command, or words to search for. It's only read here, never run or opened.

use serde_json::{Value, json};
use url::Url;

use super::{names::decode_uri_component, store::is_repo_id};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Pasted {
    Repository(Place),
    /// Someone's, or an organization's, page on GitHub.
    Owner(String),
    Zip(Url),
    Page(Url),
    /// On the computer that's asked.
    Local(String),
    Command(String),
    Words(String),
}

/// A repository, and what the text names in it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Place {
    pub owner: String,
    pub name: String,
    /// The branch, tag or commit and the folder after it, as the link has them: only the
    /// repository knows where one ends and the other starts.
    pub at: Vec<String>,
    /// Skills asked for by name.
    pub skills: Vec<String>,
}

impl Place {
    pub fn id(&self) -> String { format!("{}/{}", self.owner, self.name) }

    fn of(id: &str) -> Option<Self> {
        let (owner, name) = id.split_once('/')?;
        let name = name.strip_suffix(".git").unwrap_or(name);
        is_repo_id(&format!("{owner}/{name}")).then(|| Self { owner: owner.into(), name: name.into(), ..Self::default() })
    }
}

/// GitHub's own pages, which are nobody's.
const GITHUB_PAGES: &[&str] = &["about", "apps", "collections", "customer-stories", "enterprise", "explore", "features", "issues", "join", "login", "marketplace", "new", "notifications", "pricing", "pulls", "readme", "search", "security", "settings", "signup", "site", "sponsors", "stars", "topics", "trending"];

const PROGRAMS: &[&str] = &["npx", "bunx", "pnpx", "pnpm", "yarn", "npm", "bun", "deno", "node", "uvx", "uv", "pipx", "python", "python3", "docker", "podman", "go", "cargo", "ruby", "java", "dotnet"];
/// Endings of a file, where a bare word would otherwise read as a site's name.
const FILES: &[&str] = &["exe", "cmd", "bat", "ps1", "sh", "js", "mjs", "cjs", "ts", "py", "rb", "md", "json", "txt", "yaml", "yml", "toml", "html", "zip"];

fn bare(word: &str) -> &str {
    const AROUND: [char; 15] = ['"', '\'', '`', '“', '”', '‘', '’', '<', '>', '(', ')', '[', ']', ',', ';'];
    word.trim_start_matches(AROUND).trim_end_matches(|c| AROUND.contains(&c) || matches!(c, '.' | ':' | '!'))
}

pub(crate) fn pasted(text: &str) -> Pasted {
    let text = text.trim();
    if let Some((place, _)) = text.lines().find_map(add_line) { return Pasted::Repository(place); }
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    let whole = line.strip_prefix("$ ").unwrap_or(line).trim_matches(['"', '\'', '`']);
    if local(whole) { return Pasted::Local(whole.to_owned()); }
    let mut words = whole.split_whitespace();
    let first = words.next().unwrap_or_default();
    if words.next().is_none() {
        return source(first).unwrap_or_else(|| if runs(first) { Pasted::Command(whole.into()) } else { Pasted::Words(whole.into()) });
    }
    if PROGRAMS.contains(&first) || runs(first) { return Pasted::Command(whole.into()); }
    // Someone's message with the link in it.
    text.split_whitespace().filter(|w| w.contains("://") || w.contains("github.com/")).find_map(source)
        .unwrap_or_else(|| Pasted::Words(text.split_whitespace().collect::<Vec<_>>().join(" ")))
}

fn runs(word: &str) -> bool {
    word.starts_with("./") || word.starts_with("../") || word.starts_with(".\\") || [".exe", ".cmd", ".bat", ".ps1", ".sh"].iter().any(|end| word.to_ascii_lowercase().ends_with(end))
}

fn local(text: &str) -> bool {
    let drive = text.as_bytes();
    // (Not `/plugin …`, a line for another agent.)
    (text.starts_with('/') && text[1..].contains('/') && !text.starts_with("//")) || text == "~" || text.starts_with("~/") || text.starts_with("file://") || text.starts_with("\\\\")
        || (drive.len() > 2 && drive[0].is_ascii_alphabetic() && drive[1] == b':' && matches!(drive[2], b'\\' | b'/'))
}

/// One word that names a place: a link, with or without `https://`, or `owner/repository`.
fn source(word: &str) -> Option<Pasted> {
    let word = bare(word);
    if let Some(rest) = word.strip_prefix("git@github.com:") { return Place::of(rest).map(Pasted::Repository); }
    if let Some((scheme, rest)) = word.split_once("://") {
        return matches!(scheme, "https" | "http").then(|| Url::parse(&format!("https://{rest}")).ok()).flatten().map(link);
    }
    let (host, rest) = word.split_once('/').unwrap_or((word, ""));
    let ending = host.rsplit_once('.').map(|(_, end)| end.to_ascii_lowercase());
    let site = ending.is_some_and(|end| end.len() >= 2 && end.bytes().all(|b| b.is_ascii_alphabetic()) && (!rest.is_empty() || !FILES.contains(&end.as_str())))
        && host.split('.').all(|label| !label.is_empty() && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
    if site { return Url::parse(&format!("https://{word}")).ok().map(link); }
    let (id, skill) = word.split_once('@').map_or((word, None), |(id, skill)| (id, Some(skill)));
    if let Some(mut place) = Place::of(id) {
        place.skills = skill.filter(|s| !s.is_empty()).map(str::to_owned).into_iter().collect();
        return Some(Pasted::Repository(place));
    }
    // `owner/repository/a/folder`
    let mut parts = word.splitn(3, '/');
    let mut place = Place::of(&format!("{}/{}", parts.next()?, parts.next()?))?;
    place.at = std::iter::once("HEAD").chain(parts.next()?.split('/').filter(|p| !p.is_empty())).map(str::to_owned).collect();
    Some(Pasted::Repository(place))
}

fn link(url: Url) -> Pasted {
    let host = url.host_str().unwrap_or_default().trim_start_matches("www.").to_owned();
    let zip = url.path().to_ascii_lowercase().ends_with(".zip");
    let Some(parts) = url.path().split('/').filter(|p| !p.is_empty()).map(decode_uri_component).collect::<Option<Vec<String>>>() else { return Pasted::Page(url) };
    let part = |n: usize| parts.get(n).map(String::as_str);
    let in_repository = |at: &[String]| Place::of(&format!("{}/{}", parts[0], parts[1])).map(|place| Pasted::Repository(Place { at: at.to_vec(), ..place }));
    let found = match host.as_str() {
        "github.com" => match (part(0), part(1), part(2)) {
            (Some("orgs" | "users"), Some(owner), _) | (Some(owner), None, _) => owned(owner),
            (Some(page), ..) if GITHUB_PAGES.contains(&page) => None,
            (Some(_), Some(_), Some("tree")) => in_repository(&parts[3..]),
            // A file stands for its folder.
            (Some(_), Some(_), Some("blob" | "raw" | "edit")) => in_repository(&parts[3..parts.len().max(4) - 1]),
            (Some(_), Some(_), Some("archive")) if zip => {
                let at: Vec<String> = parts[3..].iter().skip(if part(3) == Some("refs") { 2 } else { 0 }).cloned().collect();
                in_repository(&[at.join("/").trim_end_matches(".zip").to_owned()])
            }
            (Some(_), Some(_), Some("releases")) if zip => None,
            (Some(_), Some(_), _) => in_repository(&[]),
            _ => None,
        },
        "raw.githubusercontent.com" if parts.len() > 3 => {
            let from = if part(2) == Some("refs") && parts.len() > 5 { 4 } else { 2 };
            in_repository(&parts[from..parts.len() - 1])
        }
        _ => None,
    };
    found.unwrap_or(if zip { Pasted::Zip(url) } else { Pasted::Page(url) })
}

fn owned(owner: &str) -> Option<Pasted> {
    (is_repo_id(&format!("{owner}/x")) && !GITHUB_PAGES.contains(&owner)).then(|| Pasted::Owner(owner.to_owned()))
}

/// An `npx skills add` line (or another package runner's, or the line that adds a repository to
/// Claude Code), anywhere in a line of text, and the line itself without what surrounds it.
pub(crate) fn add_line(line: &str) -> Option<(Place, String)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    (0..words.len()).find_map(|at| add_words(&words[at..]))
}

fn add_words(words: &[&str]) -> Option<(Place, String)> {
    let first = words.first()?.trim_start_matches(['`', '"', '\'', '(', '$']);
    let mut rest = match (first, words.get(1).copied()) {
        ("npx" | "bunx" | "pnpx", _) => &words[1..],
        ("pnpm" | "yarn", Some("dlx")) | ("bun", Some("x")) => &words[2..],
        ("/plugin" | "plugin", Some("marketplace")) if words.get(2) == Some(&"add") => {
            let Pasted::Repository(place) = source(words.get(3)?)? else { return None };
            let line = format!("/plugin marketplace add {}", place.id());
            return Some((place, line));
        }
        _ => return None,
    };
    while rest.first().is_some_and(|w| w.starts_with('-')) { rest = &rest[1..]; }
    let program = rest.first()?;
    if !(*program == "skills" || program.starts_with("skills@")) || !matches!(*rest.get(1)?, "add" | "a" | "install" | "i") { return None; }
    let (mut place, mut given, mut skills, mut every) = (None, "", Vec::new(), false);
    let mut rest = rest[2..].iter().copied().peekable();
    let mut named = |name: &str| {
        let name = bare(name);
        if name == "*" { every = true } else if !name.is_empty() { skills.push(name.to_owned()) }
    };
    while let Some(word) = rest.next() {
        let one_more = |w: &&str| !w.starts_with('-') && !matches!(*w, "&&" | "|" | ";" | "#");
        match word {
            "-s" | "--skill" => {
                if let Some(name) = rest.next_if(one_more) { named(name); }
                // (More names can follow; before the repository only one is certain.)
                while place.is_some() && let Some(name) = rest.next_if(|w| one_more(w) && name_like(w)) { named(name); }
            }
            // Which agents to add it to: Kuvo gives a skill to all of them.
            "-a" | "--agent" => { while rest.next_if(|w| one_more(w) && name_like(w)).is_some() {} }
            _ if word.starts_with("--skill=") => named(&word["--skill=".len()..]),
            _ if word.starts_with('-') => {}
            _ if place.is_none() && !word.contains(['<', '{', '[']) => match source(word)? {
                Pasted::Repository(found) => { given = bare(word); place = Some(found); }
                _ => return None,
            },
            // The text around it.
            _ => break,
        }
    }
    let mut place = place?;
    let shown = skills.iter().map(|name| format!(" --skill {name}")).collect::<String>();
    if every { place.skills.clear(); } else { place.skills.extend(skills); }
    Some((place, format!("npx skills add {given}{shown}")))
}

fn name_like(word: &str) -> bool {
    let word = word.trim_matches(['"', '\'', '`']);
    word == "*" || (!word.is_empty() && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')))
}

/// What the text itself says, shown while Kuvo looks: no request is made for it.
pub(crate) fn glance(text: &str) -> Value {
    let looking = |title: &str, line: &str| json!({ "kind": "looking", "title": title, "line": line });
    match pasted(text) {
        Pasted::Repository(place) => {
            let mut at = looking(&place.name, &format!("by {}, looking for its skills…", place.owner));
            at["owner"] = json!(place.owner);
            at
        }
        Pasted::Owner(owner) => {
            let mut at = looking(&owner, "Looking for skills in these repositories…");
            at["owner"] = json!(owner);
            at
        }
        Pasted::Page(url) => {
            let mut at = looking(url.host_str().unwrap_or_default().trim_start_matches("www."), "Looking at the page and what it links to…");
            at["icon"] = json!("globe");
            at
        }
        Pasted::Zip(url) => file(url.path(), looking),
        Pasted::Local(path) => file(&path.replace('\\', "/"), looking),
        Pasted::Command(_) => {
            let mut at = looking("A command", "Reading it…");
            at["icon"] = json!("terminal");
            at
        }
        Pasted::Words(words) => json!({ "kind": "search", "title": words }),
    }
}

fn file(path: &str, looking: impl Fn(&str, &str) -> Value) -> Value {
    let mut at = looking(path.trim_end_matches('/').rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(path), "Opening it…");
    at["icon"] = json!("folder");
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(id: &str, at: &[&str], skills: &[&str]) -> Pasted {
        let place = Place::of(id).unwrap();
        Pasted::Repository(Place { at: at.iter().map(|s| s.to_string()).collect(), skills: skills.iter().map(|s| s.to_string()).collect(), ..place })
    }

    #[test]
    fn everything_people_paste_is_told_apart() {
        let page = |url: &str| Pasted::Page(Url::parse(url).unwrap());
        let zip = |url: &str| Pasted::Zip(Url::parse(url).unwrap());
        for (text, is) in [
            ("https://github.com/acme/notes", repository("acme/notes", &[], &[])),
            ("  <https://github.com/acme/notes>. ", repository("acme/notes", &[], &[])),
            ("http://www.github.com/acme/notes.git", repository("acme/notes", &[], &[])),
            ("github.com/acme/notes/", repository("acme/notes", &[], &[])),
            ("git@github.com:acme/notes.git", repository("acme/notes", &[], &[])),
            ("acme/notes", repository("acme/notes", &[], &[])),
            ("acme/notes@meeting", repository("acme/notes", &[], &["meeting"])),
            ("acme/notes/skills/meeting", repository("acme/notes", &["HEAD", "skills", "meeting"], &[])),
            ("https://github.com/acme/notes/issues/12", repository("acme/notes", &[], &[])),
            ("https://github.com/acme/notes?tab=readme-ov-file#install", repository("acme/notes", &[], &[])),
            ("https://github.com/acme/notes/tree/fix/wide/skills/a%20b", repository("acme/notes", &["fix", "wide", "skills", "a b"], &[])),
            ("https://github.com/acme/notes/blob/main/skills/meeting/SKILL.md", repository("acme/notes", &["main", "skills", "meeting"], &[])),
            ("https://github.com/acme/notes/blob/main/SKILL.md", repository("acme/notes", &["main"], &[])),
            ("https://raw.githubusercontent.com/acme/notes/main/skills/meeting/SKILL.md", repository("acme/notes", &["main", "skills", "meeting"], &[])),
            ("https://raw.githubusercontent.com/acme/notes/refs/heads/main/skills/meeting/SKILL.md", repository("acme/notes", &["main", "skills", "meeting"], &[])),
            ("https://github.com/acme/notes/archive/refs/heads/main.zip", repository("acme/notes", &["main"], &[])),
            ("https://github.com/acme/notes/releases/download/v1/notes.zip", zip("https://github.com/acme/notes/releases/download/v1/notes.zip")),
            ("Have a look at this one: https://github.com/acme/notes, it's good", repository("acme/notes", &[], &[])),
            ("npx skills add acme/notes", repository("acme/notes", &[], &[])),
            ("$ npx -y skills@latest add https://github.com/acme/notes --skill meeting -g", repository("acme/notes", &[], &["meeting"])),
            ("Run `npx skills add acme/notes` to install it.", repository("acme/notes", &[], &[])),
            ("npx skills add acme/notes --skill meeting recap -a claude-code cursor -y", repository("acme/notes", &[], &["meeting", "recap"])),
            ("npx skills add acme/notes --skill '*'", repository("acme/notes", &[], &[])),
            ("bunx skills add -s meeting acme/notes && echo done", repository("acme/notes", &[], &["meeting"])),
            ("pnpm dlx skills add acme/notes --skill=meeting", repository("acme/notes", &[], &["meeting"])),
            ("/plugin marketplace add acme/notes", repository("acme/notes", &[], &[])),
            ("Then:\n\n  npx skills add acme/notes\n", repository("acme/notes", &[], &[])),
            ("https://github.com/acme", Pasted::Owner("acme".into())),
            ("https://github.com/orgs/acme/repositories", Pasted::Owner("acme".into())),
            ("https://github.com/features", page("https://github.com/features")),
            ("example.com", page("https://example.com/")),
            ("https://example.com/writing/notes", page("https://example.com/writing/notes")),
            ("https://example.com/skills.zip", zip("https://example.com/skills.zip")),
            ("~/Downloads/team skills.zip", Pasted::Local("~/Downloads/team skills.zip".into())),
            ("/Users/mira/skills", Pasted::Local("/Users/mira/skills".into())),
            (r"C:\Users\mira\skills", Pasted::Local(r"C:\Users\mira\skills".into())),
            ("npx -y some-server --port 1", Pasted::Command("npx -y some-server --port 1".into())),
            ("server.exe", Pasted::Command("server.exe".into())),
            ("npx skills find notes", Pasted::Command("npx skills find notes".into())),
            ("meeting notes", Pasted::Words("meeting notes".into())),
            ("notes", Pasted::Words("notes".into())),
            ("SKILL.md", Pasted::Words("SKILL.md".into())),
            ("npx skills add <owner/repo>", Pasted::Command("npx skills add <owner/repo>".into())),
        ] {
            assert_eq!(pasted(text), is, "{text}");
        }
    }

    #[test]
    fn a_line_on_a_page_is_shown_without_what_surrounds_it() {
        let line = |text| add_line(text).map(|(_, line)| line);
        assert_eq!(line("Install: npx skills@latest add acme/notes -g --skill meeting. Then restart.").as_deref(), Some("npx skills add acme/notes --skill meeting"));
        assert_eq!(line("npx skills add [options] <source>"), None);
        assert_eq!(line("npx create-app acme/notes"), None);
    }

    #[test]
    fn what_the_text_says_is_there_at_once() {
        assert_eq!(glance("github.com/acme/notes"), json!({ "kind": "looking", "title": "notes", "line": "by acme, looking for its skills…", "owner": "acme" }));
        assert_eq!(glance("www.example.com/a")["title"], "example.com");
        assert_eq!(glance("~/Downloads/team.zip")["title"], "team.zip");
        assert_eq!(glance("meeting notes"), json!({ "kind": "search", "title": "meeting notes" }));
    }
}
