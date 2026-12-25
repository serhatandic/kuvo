//! Skill metadata shared by the Marketplace and agent delivery.

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const SKILL_BYTES: usize = 20 * 1024 * 1024;
pub const SKILL_FILES: usize = 2_000;

pub const CLAUDE_SKILL_PLUGIN: &str = "kuvo";

/// Accept the plugin names used in current and earlier Claude Code conversations.
pub fn strip_claude_skill_plugin(name: &str) -> Option<&str> {
    let (plugin, skill) = name.split_once(':')?;
    matches!(plugin, CLAUDE_SKILL_PLUGIN | "kuvo-code").then_some(skill)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillAbout {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

pub fn skill_about(markdown: &str) -> SkillAbout {
    let normalized = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut about = SkillAbout::default();
    if lines.first().map(|l| l.trim()) != Some("---") {
        return about;
    }
    let mut i = 1;
    while i < lines.len() && lines[i].trim() != "---" {
        let line = lines[i];
        if !line.starts_with(' ')
            && let Some((k, v)) = line.split_once(':')
        {
            let key = k.trim();
            let mut val = v.trim().to_owned();
            if matches!(val.as_str(), ">" | "|" | ">-" | "|-") {
                let mut parts = Vec::new();
                while i + 1 < lines.len() && lines[i + 1].starts_with(' ') {
                    i += 1;
                    parts.push(lines[i].trim());
                }
                val = parts.join(" ");
            }
            if val.starts_with('"') && val.ends_with('"') && val.len() >= 2 {
                val = serde_json::from_str::<String>(&val)
                    .unwrap_or_else(|_| val[1..val.len() - 1].into());
            } else if val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2 {
                val = val[1..val.len() - 1].replace("''", "'");
            }
            if key == "name" {
                about.name = Some(val);
            } else if key == "description" {
                about.description = Some(val);
            }
        }
        i += 1;
    }
    about
}

/// A skill in Kuvo's own skill folder that agents on this computer may use: not removed in
/// Marketplace, not switched off here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usable {
    /// Its name (SKILL.md's, else its folder's).
    pub name: String,
    /// Its folder in what Kuvo delivers (`delivery_names`): Claude Code knows it as
    /// `kuvo:<delivery>`.
    pub delivery: String,
}

/// The skills agents here may use, by name: only each SKILL.md's name is read. In the order Kuvo
/// delivers them (by folder).
pub fn usable(home: &Path) -> Vec<Usable> {
    let root = store(home);
    if !plain_store_root(home, &root) {
        return Vec::new();
    }
    fn visit(folder: &Path, depth: usize, found: &mut Vec<(PathBuf, String, String)>) {
        let Ok(entries) = fs::read_dir(folder) else { return };
        for entry in entries.flatten() {
            let Some(base) = entry.file_name().to_str().filter(|name| safe_name(name)).map(str::to_owned) else {
                continue;
            };
            let path = entry.path();
            if !fs::symlink_metadata(&path).is_ok_and(|meta| real_directory(&meta)) {
                continue;
            }
            let readme = path.join("SKILL.md");
            if !readme.is_file() {
                if depth > 0 {
                    visit(&path, depth - 1, found);
                }
                continue;
            }
            let small = fs::symlink_metadata(&readme).is_ok_and(|meta| real_file(&meta) && meta.len() <= 1024 * 1024);
            let text = if small { fs::read_to_string(&readme).unwrap_or_default() } else { String::new() };
            let name = skill_about(&text).name.filter(|name| safe_name(name)).unwrap_or_else(|| base.clone());
            found.push((path, name, base));
        }
    }
    let mut found = Vec::new();
    visit(&root, 7, &mut found);
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let delivered = delivery_names(found.iter().map(|(_, name, _)| name.as_str()));
    let removed = removed(home);
    let rules: Vec<(String, String, String)> = crate::settings::value(home, kuvo_os::mac_box::mac_home(home))
        .ok()
        .and_then(|global| global["permissions"].as_array().cloned())
        .into_iter()
        .flatten()
        .filter_map(|rule| Some((rule["action"].as_str()?.to_owned(), rule["resource"].as_str()?.to_owned(), rule["effect"].as_str()?.to_owned())))
        .collect();
    let off = |name: &str| {
        removed.contains(name)
            || rules
                .iter()
                .rev()
                .find(|(action, resource, _)| matches_glob(action, "skill") && matches_glob(resource, name))
                .is_some_and(|(_, _, effect)| effect == "deny")
    };
    found
        .into_iter()
        .zip(delivered)
        .filter(|((_, name, base), _)| !off(name) && !off(base))
        .map(|((_, name, _), delivery)| Usable { name, delivery })
        .collect()
}

/// Where a bot keeps skills of its own, in its folder.
pub const BOT_SKILLS: &str = "skills";

/// A skill of a bot's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotSkill {
    /// Its name (SKILL.md's, else its folder's).
    pub name: String,
    pub description: String,
    /// Its SKILL.md.
    pub file: PathBuf,
}

/// The skills of its own that the bot in `folder` has, by folder. One without a SKILL.md that can
/// be read is left out, and nothing is followed through a link.
pub fn of_bot(folder: &Path) -> Vec<BotSkill> {
    let root = folder.join(BOT_SKILLS);
    let plain = |path: &Path| fs::symlink_metadata(path).is_ok_and(|meta| real_directory(&meta));
    if !plain(&root) {
        return Vec::new();
    }
    let mut found: Vec<BotSkill> = fs::read_dir(&root)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let base = entry.file_name().to_str().filter(|name| safe_name(name))?.to_owned();
            let file = entry.path().join("SKILL.md");
            let kept = fs::symlink_metadata(&file).is_ok_and(|meta| real_file(&meta) && meta.len() <= 1024 * 1024);
            if !plain(&entry.path()) || !kept {
                return None;
            }
            let text = fs::read_to_string(&file).ok().filter(|text| !text.trim().is_empty())?;
            let about = skill_about(&text);
            Some(BotSkill {
                name: about.name.filter(|name| safe_name(name)).unwrap_or(base),
                description: about.description.unwrap_or_default(),
                file,
            })
        })
        .collect();
    found.sort_by(|a, b| a.file.cmp(&b.file));
    found
}

/// The names of skills removed in Marketplace (`box/marketplace/removed-skills.json`, as this
/// computer's projection writes it).
pub fn removed(home: &Path) -> std::collections::BTreeSet<String> {
    fs::read(home.join("box/marketplace/removed-skills.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Each skill's folder in what Kuvo delivers, for skills named so in delivery order: safe
/// characters, and distinct (`name-2`) where two would share one.
pub fn delivery_names<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut taken = std::collections::HashSet::new();
    names
        .map(|name| {
            let base: String = name
                .chars()
                .map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') { ch } else { '-' })
                .collect();
            let base = base.trim_start_matches(['.', '-']);
            let base = if base.is_empty() { "skill" } else { base };
            let mut name = base.to_owned();
            let mut n = 2;
            while !taken.insert(name.to_ascii_lowercase()) {
                name = format!("{base}-{n}");
                n += 1;
            }
            name
        })
        .collect()
}

/// A name a skill folder may have.
pub fn safe_name(name: &str) -> bool {
    (1..=128).contains(&name.encode_utf16().count()) && !name.starts_with('.') && !name.contains(['/', '\\', '\0'])
}

/// A permission rule's pattern (`*`, `?`) against a name.
pub fn matches_glob(pattern: &str, name: &str) -> bool {
    if pattern == "*" || pattern == name || pattern.strip_suffix(" *") == Some(name) {
        return true;
    }
    let pattern = pattern.chars().collect::<Vec<_>>();
    let name = name.chars().collect::<Vec<_>>();
    let (mut pat, mut at) = (0, 0);
    let mut backtrack = None;
    while at < name.len() {
        match pattern.get(pat) {
            Some('*') => {
                backtrack = Some((pat + 1, at));
                pat += 1;
            }
            Some(ch) if *ch == '?' || *ch == name[at] => {
                pat += 1;
                at += 1;
            }
            _ => match &mut backtrack {
                Some((after, used)) => {
                    *used += 1;
                    at = *used;
                    pat = *after;
                }
                None => return false,
            },
        }
    }
    pattern[pat..].iter().all(|ch| *ch == '*')
}

/// Kuvo's own skills; never a vendor's account directories.
pub fn store(home: &Path) -> PathBuf {
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    let config = std::env::var_os("KUVO_ENGINE_CONFIG")
        .filter(|value| !value.is_empty())
        .filter(|_| {
            std::env::var_os("KUVO_HOME")
                .filter(|value| !value.is_empty())
                .is_none_or(|given| canonical(Path::new(&given)) == canonical(home))
        });
    config
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("config"))
        .join("opencode/skills")
}

pub fn real_directory(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.is_dir() && meta.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    {
        meta.is_dir()
    }
}

pub fn real_file(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.is_file() && meta.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    {
        meta.is_file()
    }
}

/// A configured store can live beside the current box in an older layout.
/// Allow the common system prefix (e.g. /var on macOS), but never follow a
/// directory link between Kuvo's home and the configured store.
pub fn plain_store_root(home: &Path, skills: &Path) -> bool {
    let Some(anchor) = home
        .ancestors()
        .find(|ancestor| skills.starts_with(ancestor))
    else {
        return false;
    };
    if !home.is_absolute()
        || !skills.is_absolute()
        || skills
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return false;
    }
    [home, skills].into_iter().all(|end| {
        end.ancestors()
            .take_while(|p| *p != anchor)
            .chain(std::iter::once(anchor))
            .all(|path| match fs::symlink_metadata(path) {
                Ok(meta) => real_directory(&meta),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
                _ => false,
            })
    })
}
