//! Browse's skills by others: repositories many people take skills from. Kuvo lists them and
//! hasn't checked them; pressing one looks at its link, as pasting it would.

use super::*;

/// Owner, repository, name, and what it's for in a few words.
const COLLECTIONS: &[(&str, &str, &str, &str)] = &[
    ("anthropics", "skills", "Anthropic", "Documents, spreadsheets, slides, PDFs and design."),
    ("openai", "skills", "OpenAI", "Codex’s curated skills."),
    ("obra", "superpowers", "Superpowers", "Test-driven development, debugging, planning and code review."),
    ("mattpocock", "skills", "Matt Pocock", "Engineering and productivity, TypeScript-minded."),
    ("addyosmani", "agent-skills", "Addy Osmani", "Performance, accessibility and testing."),
    ("vercel-labs", "agent-skills", "Vercel", "React, Next.js and deploying to Vercel."),
    ("huggingface", "skills", "Hugging Face", "Models, datasets and training."),
    ("cloudflare", "skills", "Cloudflare", "Workers, Pages and the rest of the platform."),
    ("trailofbits", "skills", "Trail of Bits", "Security audits and code review."),
];

/// Browse's last section, in the order above: `look` is the text its row looks at.
pub(super) fn section() -> Value {
    let rows: Vec<Value> = COLLECTIONS.iter().map(|(owner, name, title, line)| {
        let id = format!("{owner}/{name}");
        json!({
            "id": format!("collection:{id}"), "kind": "collection", "title": title, "by": id, "line": line, "icon": "folder",
            "picture": look::picture_route(owner), "look": format!("https://github.com/{id}"),
            "find": format!("{title}\n{id}\n{line}").to_lowercase(),
        })
    }).collect();
    json!({ "id": "collections", "title": "Skills by others", "line": "Published on GitHub. Kuvo hasn’t checked them.", "rows": rows })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_collection_leads_to_a_repository_the_field_understands() {
        let section = section();
        let rows = section["rows"].as_array().unwrap();
        assert_eq!(rows.len(), COLLECTIONS.len());
        for row in rows {
            let look = str_at(row, "look");
            assert!(matches!(crate::skills::pasted::pasted(look), crate::skills::pasted::Pasted::Repository(_)), "{look}");
            assert!(row.get("action").is_none(), "nothing is added from the row: the skills are chosen after a look");
        }
    }
}
