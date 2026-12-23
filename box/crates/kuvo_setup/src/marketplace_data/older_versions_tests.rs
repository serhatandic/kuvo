//! A list with a larger GitHub skill, read by the versions before 0.8.0: `Before` is their skill
//! and what they check, as released.

use super::*;

#[derive(Debug, Serialize, Deserialize)]
struct Before {
    name: String,
    files: Vec<SkillFile>,
    origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<SkillSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
}

impl Before {
    fn valid(&self) -> bool {
        let (count, bytes) = if self.origin == "github" { (160, 3 * 1024 * 1024) } else { (2_000, 20 * 1024 * 1024) };
        let sizes = self.files.iter().map(|f| f.data.strip_prefix('@').and_then(|n| n.parse().ok()).unwrap_or_else(|| decoded_size(&f.data)));
        self.files.len() <= count && sizes.sum::<usize>() <= bytes && (self.origin == "github") == self.source.is_some()
    }
    fn revision(&self) -> String { sha256_hex(serde_json::to_string(self).unwrap().as_bytes()) }
}

fn from_github(name: &str, files: usize, bytes: usize) -> InstalledSkill {
    let mut all = vec![pack_file("SKILL.md", format!("---\nname: {name}\ndescription: Test\n---\n").as_bytes())];
    all.extend((1..files).map(|i| pack_file(&format!("shared/{i}.md"), &vec![b'x'; bytes / files])));
    InstalledSkill {
        name: name.into(), files: all, origin: "github".into(), version: None,
        source: Some(SkillSource { repository: "acme/skills".into(), path: format!("skills/{name}"), commit: "a".repeat(40), r#ref: Some("main".into()) }),
    }
}

#[test]
fn an_older_computer_takes_the_whole_list_whatever_the_size_of_a_github_skill() {
    let home = tempfile::tempdir().unwrap();
    // (The large one is just over what they took from GitHub, and fits a list with its files in it.)
    let state = Installations {
        format: 1,
        skills: vec![from_github("small", 3, 300), from_github("many", 552, 5_520), from_github("large", 5, 3_980_000)],
        ..Installations::default()
    };
    for list in [json!(state), blobs::store(home.path(), &state).unwrap()] {
        let theirs: Vec<Before> = serde_json::from_value(list["skills"].clone()).unwrap();
        assert!(theirs.iter().all(Before::valid));
        assert_eq!(theirs.iter().map(|s| s.origin.as_str()).collect::<Vec<_>>(), ["github", "folder", "folder"]);
        // This version still knows where each came from, so it can look for updates.
        assert_eq!(blobs::load(home.path(), Some(&list)).unwrap(), state);
    }
    // Both name the same revision, so an edit from either is accepted by the other.
    for skill in &state.skills {
        let theirs: Before = serde_json::from_value(json!(skill)).unwrap();
        assert_eq!(theirs.revision(), skill_revision(skill), "{}", skill.name);
    }
}

#[test]
fn a_skill_from_a_folder_stays_one() {
    let mut own = from_github("own", 200, 2_000);
    (own.origin, own.source) = ("folder".into(), None);
    assert_eq!(serde_json::from_value::<InstalledSkill>(json!(own)).unwrap(), own);
    assert!(json!(own).get("githubSource").is_none());
}
