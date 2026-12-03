//! Skill metadata shared by the Marketplace and agent delivery.

use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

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
