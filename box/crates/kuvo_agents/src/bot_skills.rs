//! A bot's skills of its own (`bots/<id>/skills`), the same with every agent: a line for each in its
//! conversation's instructions, as its folder has them when a turn starts. Coding agents share what
//! they find skills in between conversations, so a bot's own aren't put there.

use kuvo_store::skills::{BotSkill, of_bot};
use serde_json::Value;
use std::path::Path;

/// How much of a skill's description its line has, in characters.
const DESCRIPTION: usize = 160;
/// The most skills with a line of their own.
const LISTED: usize = 50;

/// `text` on one line, with at most `limit` characters.
fn short(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= limit {
        return line;
    }
    let cut: String = line.chars().take(limit - 1).collect();
    format!("{}…", cut.trim_end())
}

/// What the bot in `folder` is told of its own skills; none for one without any.
pub(crate) fn told(home: &Path, folder: &Path) -> Option<String> {
    let skills = of_bot(folder);
    if skills.is_empty() {
        return None;
    }
    let words = kuvo_store::files::text_of(&kuvo_store::home::carried(home, "bot-words.json"))?;
    let words: Value = serde_json::from_str(&words).ok()?;
    let word = |key: &str| words["skillWords"][key].as_str();
    let line = |skill: &BotSkill| {
        let description = short(&skill.description, DESCRIPTION);
        let line = word(if description.is_empty() { "bare" } else { "line" })?;
        // (Its own words last: they're text, not places to fill.)
        Some(line
            .replace("⟦file⟧", &skill.file.display().to_string())
            .replace("⟦name⟧", &short(&skill.name, DESCRIPTION))
            .replace("⟦description⟧", &description))
    };
    let mut lines = vec![word("list")?.to_owned()];
    lines.extend(skills.iter().take(LISTED).filter_map(line));
    if skills.len() > LISTED {
        lines.push(word("more")?
            .replace("⟦count⟧", &(skills.len() - LISTED).to_string())
            .replace("⟦folder⟧", &folder.join(kuvo_store::skills::BOT_SKILLS).display().to_string()));
    }
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_bot_is_told_a_line_for_each_skill_it_can_read() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path();
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::write(home.join("bin/bot-words.json"), include_str!("../../../resources/shared/bot-words.json")).unwrap();
        let bot = home.join("bots/bot_ada");
        fs::create_dir_all(&bot).unwrap();
        assert_eq!(told(home, &bot), None, "a bot without any is told nothing");
        let keep = |name: &str, text: &[u8]| {
            fs::create_dir_all(bot.join("skills").join(name)).unwrap();
            fs::write(bot.join("skills").join(name).join("SKILL.md"), text).unwrap();
        };
        fs::create_dir_all(bot.join("skills")).unwrap();
        assert_eq!(told(home, &bot), None, "nor one whose folder is empty");

        let long = format!("---\nname: notes\ndescription: >-\n  Sorts\n  notes {}\n---\nSort.", "é".repeat(400));
        keep("notes", long.as_bytes());
        keep("bare", b"No front matter.");
        // What can't be read as a skill isn't one: no SKILL.md, an empty one, one that isn't text.
        fs::create_dir_all(bot.join("skills/unfinished")).unwrap();
        keep("empty", b" \n");
        keep("broken", &[0xff, 0xfe, 0x00]);
        #[cfg(unix)]
        {
            fs::create_dir_all(home.join("elsewhere")).unwrap();
            fs::write(home.join("elsewhere/SKILL.md"), "Not the bot's.").unwrap();
            std::os::unix::fs::symlink(home.join("elsewhere"), bot.join("skills/linked")).unwrap();
        }
        let said = told(home, &bot).unwrap();
        let lines: Vec<&str> = said.lines().collect();
        assert_eq!(lines.len(), 3, "{said}");
        assert_eq!(lines[1], format!("- bare ({})", bot.join("skills/bare/SKILL.md").display()));
        let file = format!(" ({})", bot.join("skills/notes/SKILL.md").display());
        let about = lines[2].strip_prefix("- notes: ").unwrap().strip_suffix(&file).unwrap();
        assert!(about.starts_with("Sorts notes é") && about.ends_with('…'), "{about}");
        assert_eq!(about.chars().count(), DESCRIPTION);

        fs::remove_dir_all(bot.join("skills/notes")).unwrap();
        assert_eq!(told(home, &bot).unwrap().lines().count(), 2, "one that's gone is left out");
        for each in 0..LISTED + 1 {
            keep(&format!("many-{each:02}"), b"One of many.");
        }
        let said = told(home, &bot).unwrap();
        assert_eq!(said.lines().count(), LISTED + 2);
        assert_eq!(said.lines().last().unwrap(), format!("- 2 more in {}", bot.join("skills").display()));
    }
}
