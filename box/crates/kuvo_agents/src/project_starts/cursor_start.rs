//! What Grok Build has of a project that's held. Its SDK takes all of a project's files or none
//! (`settingSources`), and Kuvo's own skills reach it as a project's too. So a held one starts without
//! any, and what's harmless goes with Kuvo's instructions: the project's own and its rules, and where
//! its skills and Kuvo's are. Its agents are handed over as Kuvo's are.

use std::{io, path::{Path, PathBuf}};

use serde_json::{Map, Value, json};

use kuvo_store::home::Home;

use super::{Found, contents, listed, markdown, marked, text, view_at_turn};
use crate::{accounts::AgentKind, custom_subagents::READS};

/// In the order the SDK looks through them.
const SKILLS: &[&str] = &[".cursor/skills", ".agents/skills", ".claude/skills", ".codex/skills"];

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct CursorStart {
    /// Whether it starts without the project's files.
    pub held: bool,
    /// Said with Kuvo's own.
    pub instructions: String,
    /// The project's agents by name, for the SDK's `agents`.
    pub agents: Map<String, Value>,
    /// The person's own servers whose names the project has too, for the SDK to have first.
    pub servers: Map<String, Value>,
}

/// For the next turn in `folder`: a yes or a change counts from that one. `skills`: the folder Kuvo's
/// are in; `given`: the servers Kuvo gives it, by name.
pub(crate) async fn at_turn(home: &Home, folder: &Path, session: &str, skills: Option<PathBuf>, given: Map<String, Value>) -> io::Result<CursorStart> {
    let view = view_at_turn(home, folder, session).await?;
    if !view.concerns(AgentKind::Cursor) {
        return Ok(CursorStart::default());
    }
    Ok(tokio::task::spawn_blocking(move || {
        let servers = if view.held() { None } else { super::own_servers::cursor(&view.found, super::person().as_deref(), &given) };
        match servers {
            Some(servers) => CursorStart { servers, ..CursorStart::default() },
            None => cursor_start(&view.found, skills.as_deref()),
        }
    }).await?)
}

pub(super) fn cursor_start(found: &Found, skills: Option<&Path>) -> CursorStart {
    let mut start = CursorStart { held: true, ..CursorStart::default() };
    let mut said = Vec::new();
    let (mut rules, mut listing) = (Vec::new(), Vec::new());
    for level in &found.levels {
        said.extend(["AGENTS.md", "CLAUDE.md", "CLAUDE.local.md", ".cursorrules"].map(|name| level.join(name)));
        for file in listed(&level.join(".cursor/rules"), |file| file.extension().is_some_and(|end| end == "mdc")) {
            let Some(header) = header(&file) else { continue };
            if header.field("alwaysApply").as_deref() == Some("true") {
                said.push(file);
                continue;
            }
            // (One with neither is only for when the person names it.)
            let about = header.field("description");
            let globs = header.field("globs").map(|globs| format!("for {globs}"));
            let when: Vec<_> = about.into_iter().chain(globs).collect();
            if !when.is_empty() {
                rules.push(format!("- {}: {}", file.display(), when.join(", ")));
            }
        }
        for folder in SKILLS {
            listing.extend(skill_lines(&level.join(folder)));
        }
        for folder in [".claude/agents", ".cursor/agents"].map(|name| level.join(name)) {
            for file in listed(&folder, markdown::is) {
                if let Some((name, agent)) = agent(&file, &folder) {
                    start.agents.insert(name, agent);
                }
            }
        }
    }
    if let Some(folder) = skills {
        listing.extend(skill_lines(&folder.join("skills")));
    }
    let mut parts = vec![contents(&said)];
    if !rules.is_empty() {
        parts.push(format!("This project's rules for some of its work. Before you do what one is for, read it and follow it:\n{}", rules.join("\n")));
    }
    if !listing.is_empty() {
        parts.push(format!("More skills you have here. When one fits the task or the user names it, read its file and follow it:\n{}", listing.join("\n")));
    }
    parts.retain(|part| !part.is_empty());
    start.instructions = marked(&parts.join("\n\n"));
    start
}

/// Each skill in `folder` as a line: its name, what it's for and its file.
fn skill_lines(folder: &Path) -> Vec<String> {
    listed(folder, |file| file.ends_with("SKILL.md")).iter().filter_map(|file| {
        let header = header(file)?;
        let name = header.field("name").unwrap_or_else(|| markdown::name(file, folder));
        let only = if header.field("disable-model-invocation").as_deref() == Some("true") { " (only when the user names it)" } else { "" };
        Some(format!("- {name}: {}{only} ({})", header.field("description").unwrap_or_default(), file.display()))
    }).collect()
}

/// An agent without its servers and hooks. One that may only read is told so: the SDK has no such
/// switch for an agent it's given.
fn agent(file: &Path, folder: &Path) -> Option<(String, Value)> {
    let whole = text(file).ok()??;
    let header = Header::of(&whole)?;
    let mut prompt = markdown::parts(&whole).text.trim().to_owned();
    if header.field("readonly").as_deref() == Some("true") {
        prompt = format!("{prompt}\n\n{READS}");
    }
    let model = header.field("model").filter(|model| model != "inherit").map_or_else(|| json!("inherit"), |model| json!({"id": model}));
    let name = header.field("name").unwrap_or_else(|| markdown::name(file, folder));
    Some((name, json!({"description": header.field("description")?, "prompt": prompt, "model": model})))
}

struct Header(Vec<(String, String)>);

impl Header {
    fn of(whole: &str) -> Option<Self> {
        Some(Self(markdown::parts(whole).header.ok()?.into_iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect()))
    }

    /// A field's text in one line.
    fn field(&self, name: &str) -> Option<String> {
        let (_, value) = self.0.iter().find(|(field, _)| field == name)?;
        let said = markdown::said(value).split_whitespace().collect::<Vec<_>>().join(" ");
        (!said.is_empty()).then_some(said)
    }
}

fn header(file: &Path) -> Option<Header> {
    Header::of(&text(file).ok()??)
}
