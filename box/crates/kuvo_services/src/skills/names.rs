//! Skill name normalization, path/ID validation, YAML frontmatter parsing, and trash IDs.

use unicode_normalization::UnicodeNormalization;

pub use kuvo_store::skills::{SkillAbout, skill_about};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillTrashEntry {
    pub folder: String,
    pub deleted: i64,
}

pub use kuvo_setup::marketplace_data::{is_skill_folder, is_item_id, is_relative_file, is_github_folder};

/// Strict `decodeURIComponent` equivalent (rejects malformed `%XX` escapes and invalid UTF-8).
pub fn decode_uri_component(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = (bytes.get(i + 1).copied()? as char).to_digit(16)?;
            let lo = (bytes.get(i + 2).copied()? as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn skill_name(text: &str) -> String {
    let lower = text.nfc().collect::<String>().to_lowercase();
    let (mut words, mut cur) = (Vec::new(), String::new());
    for ch in lower.chars() {
        if ch.is_alphabetic() || ch.is_numeric() {
            if (ch as u32) < 128 { cur.push(ch); }
        } else if !cur.is_empty() {
            words.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() { words.push(cur); }
    let joined = words.join("-");
    joined[..joined.len().min(64)].trim_end_matches('-').to_owned()
}

pub fn skill_trash_entry(entry: &str) -> Option<SkillTrashEntry> {
    if entry.encode_utf16().count() > 141 { return None; }
    let (folder, secs) = entry.rsplit_once('-')?;
    if !(1..=12).contains(&secs.len()) || !secs.bytes().all(|b| b.is_ascii_digit()) || !is_skill_folder(folder) {
        return None;
    }
    Some(SkillTrashEntry { folder: folder.into(), deleted: secs.parse().ok()? })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_names_match_route_fixture_vectors() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test/fixtures/routes/names/skill-names.json");
        let parsed: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for case in parsed["cases"].as_array().unwrap() {
            assert_eq!(skill_name(case["typed"].as_str().unwrap()), case["name"].as_str().unwrap());
        }
    }

    #[test]
    fn parses_frontmatter_and_trash_ids() {
        let about = skill_about("---\nname: \"release-notes\"\ndescription: >-\n  Writes the\n  release notes\n---\nBody\n");
        assert_eq!(about.name.as_deref(), Some("release-notes"));
        assert_eq!(about.description.as_deref(), Some("Writes the release notes"));
        assert_eq!(skill_trash_entry("release-notes-1761400000"), Some(SkillTrashEntry { folder: "release-notes".into(), deleted: 1761400000 }));
        assert!(skill_trash_entry(".hidden-1761400000").is_none());
        assert!(decode_uri_component("a+b%20c").as_deref() == Some("a+b c"));
        assert!(decode_uri_component("%ZZ").is_none());
    }
}
