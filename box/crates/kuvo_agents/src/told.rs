//! What a conversation was last told of Kuvo's instructions. Claude Code and Codex take them
//! only as a conversation starts, and a conversation it goes on with keeps the ones it started with: so when they
//! changed (it moved to another computer, its worktree or project's folders changed), the next
//! message says what changed, once, ahead of yours.

use std::borrow::Cow;

/// How every agent is told its instructions changed: then what holds now (whole, or what's new),
/// and what no longer does.
const CHANGED: &str =
    "Kuvo changed your instructions. Where they differ from what you were told before, these hold:";
const PART: &str = "Only what changed follows; the rest still holds.";
/// What was dropped is named by how it starts, not said again: the conversation has it already.
const DROPPED: &str = "These earlier parts no longer hold at all, each named by how it starts:";
const REPLACED: &str = "A part above that starts like an earlier one replaces it whole: what it leaves out no longer holds.";
/// How much of a dropped part names it, in characters; a shorter one is named whole.
const NAME: usize = 80;

/// Around what a held project's own files say, which Kuvo hands over (`project_starts`).
pub(crate) const PROJECT: [&str; 2] = ["<project-instructions>", "</project-instructions>"];

/// What the conversation was told `before`, without the project's part where `now` has none: the
/// agent reads those files itself again, so they still hold.
pub(crate) fn still<'a>(before: &'a str, now: &str) -> Cow<'a, str> {
    let part = |text: &str| Some((text.find(PROJECT[0])?, text.rfind(PROJECT[1])? + PROJECT[1].len())).filter(|(from, to)| from < to);
    match part(before) {
        Some((from, to)) if part(now).is_none() => {
            let kept = [&before[..from], &before[to..]].map(str::trim);
            Cow::Owned(kept.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n"))
        }
        _ => Cow::Borrowed(before),
    }
}

/// What to say ahead of a message, when the instructions are `now` and the conversation was told
/// `before` (none: not known, so they're all said). Nothing when nothing changed.
pub(crate) fn instructions_note(before: Option<&str>, now: &str) -> Option<String> {
    if before == Some(now) {
        return None;
    }
    let Some(before) = before else {
        if now.trim().is_empty() {
            return None;
        }
        return Some(reminder(&[format!("{CHANGED}\n\n{}", now.trim())]));
    };
    let before = &still(before, now);
    let was = paragraphs(before);
    let is = paragraphs(now);
    let added = together(&is)
        .into_iter()
        .filter(|parts| parts.iter().any(|part| !was.contains(part)))
        .flatten()
        .copied()
        .collect::<Vec<_>>();
    let dropped = dropped(&was, &is);
    // (Only their spacing or order changed.)
    if added.is_empty() && dropped.is_none() {
        return None;
    }
    let mut parts = Vec::new();
    if !added.is_empty() {
        parts.push(format!("{CHANGED} ({PART})\n\n{}", added.join("\n\n")));
    } else {
        parts.push(format!("Kuvo changed your instructions. {PART}"));
    }
    parts.extend(dropped);
    Some(reminder(&parts))
}

/// The same with all of `now`, for an agent that keeps its instructions only as part of the
/// conversation, where a summary may have taken them.
pub(crate) fn whole_note(before: &str, now: &str) -> Option<String> {
    let before = &still(before, now);
    let dropped = dropped(&paragraphs(before), &paragraphs(now));
    let mut parts = Vec::new();
    if !now.trim().is_empty() {
        parts.push(format!("{CHANGED}\n\n{}", now.trim()));
    } else if dropped.is_some() {
        parts.push("Kuvo changed your instructions.".to_owned());
    }
    parts.extend(dropped);
    (!parts.is_empty()).then(|| reminder(&parts))
}

fn reminder(parts: &[String]) -> String {
    format!("<system-reminder>\n{}\n</system-reminder>", parts.join("\n\n"))
}

/// Which of the paragraphs `was` no longer hold, in a sentence. One that's there with some of its
/// lines gone (a list) is named by those lines. One that `is` has a new version of, starting the
/// same, isn't named: that it's replaced is said instead.
fn dropped(was: &[&str], is: &[&str]) -> Option<String> {
    let (before, after) = (lines(was), lines(is));
    let starts = is.iter().map(|part| flat(part)).chain(after.iter().map(|line| line.text.clone())).collect::<Vec<_>>();
    let held = |start: &String| before.iter().any(|line| line.text == *start) || was.iter().any(|part| flat(part) == *start);
    let (kept, new): (Vec<_>, Vec<_>) = starts.iter().cloned().partition(held);
    let count = |parts: &[&str], part: &str| parts.iter().filter(|each| **each == part).count();
    let mut names: Vec<String> = Vec::new();
    let mut replaced = false;
    for (at, part) in was.iter().enumerate() {
        let its = before.iter().filter(|line| line.part == at).collect::<Vec<_>>();
        let Some(first) = its.first() else { continue };
        let whole = Line { text: flat(part), ..(*first).clone() };
        let gone = if is.contains(part) {
            // (Said in several places, and in one fewer now: this is the one that's gone.)
            let here = after.iter().any(|line| is[line.part] == *part && line.under == first.under);
            if here || count(is, part) >= count(was, part) { continue }
            vec![whole]
        } else {
            let stays = |line: &Line| after.iter().any(|now| now.text == line.text && now.under == line.under);
            if its.iter().any(|line| stays(line)) {
                its.into_iter().filter(|line| !stays(line)).cloned().collect()
            } else {
                vec![whole]
            }
        };
        for Line { text, under, .. } in gone {
            let name = if starts.contains(&text) {
                // The same words hold in another place.
                match under {
                    Some(under) => format!("{} under {}", quoted(&text, NAME), quoted(&under, NAME)),
                    None => format!("{} where it's under no heading", quoted(&text, NAME)),
                }
            } else {
                let name = name(&text, &kept);
                if name.len() < text.len() && new.iter().any(|new| new.starts_with(name)) {
                    replaced = true;
                    continue;
                }
                let longer = starts.iter().filter(|start| start.starts_with(&text)).min_by_key(|start| start.len());
                let name = quoted(&text, name.chars().count());
                match longer {
                    Some(longer) => format!("{name} ({} holds)", quoted(longer, text.chars().count() + NAME)),
                    None => name,
                }
            };
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    let mut said = Vec::new();
    if !names.is_empty() {
        said.push(format!("{DROPPED} {}.", names.join(", ")));
    }
    if replaced {
        said.push(REPLACED.to_owned());
    }
    (!said.is_empty()).then(|| said.join(" "))
}

/// A line of the instructions, as it's named.
#[derive(Clone)]
struct Line {
    text: String,
    /// The heading it's under, in its paragraph or one before it (none for a heading).
    under: Option<String>,
    /// Which paragraph it's in.
    part: usize,
}

fn lines(parts: &[&str]) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut heading: Option<String> = None;
    for (part, words) in parts.iter().enumerate() {
        for text in words.lines().map(flat).filter(|line| !line.is_empty()) {
            let heads = text.starts_with('#') || (text.ends_with(':') && !text.starts_with(['-', '*']));
            let under = if heads { None } else { heading.clone() };
            if heads {
                heading = Some(text.clone());
            }
            lines.push(Line { text, under, part });
        }
    }
    lines
}

/// How `part` starts: `NAME` characters of it, or as many more as it takes to tell it from every
/// one that still holds.
fn name<'a>(part: &'a str, kept: &[String]) -> &'a str {
    part.char_indices()
        .skip(NAME)
        .map(|(at, _)| &part[..at])
        .find(|start| !kept.iter().any(|kept| kept.starts_with(start)))
        .unwrap_or(part)
}

/// `text` in quotation marks, its first `most` characters.
fn quoted(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("“{}…”", text[..at].trim_end()),
        None => format!("“{text}”"),
    }
}

/// On one line, as it's named, without the marks around a bot's memory.
fn flat(part: &str) -> String {
    let words = part.split_whitespace().filter(|word| !matches!(*word, "<memory>" | "</memory>"));
    words.collect::<Vec<_>>().join(" ")
}

/// Paragraphs, as the instructions' entries are joined (an entry may hold several).
fn paragraphs(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find("\n\n") {
        parts.push(&rest[..at]);
        rest = rest[at..].trim_start_matches('\n');
    }
    parts.push(rest);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// `parts` as they're said: a line that introduces what follows (it ends in a colon) goes with it,
/// and with all of it when that's a block in tags. Alone, it would read as introducing nothing.
fn together<'a, 'b>(mut parts: &'b [&'a str]) -> Vec<&'b [&'a str]> {
    let mut said = Vec::new();
    while !parts.is_empty() {
        let next = parts.iter().position(|part| !part.ends_with(':')).unwrap_or(parts.len() - 1);
        let tag = parts[next].strip_prefix('<').and_then(|rest| rest.split_once('>')).map(|(tag, _)| format!("</{tag}>"));
        let end = tag.and_then(|tag| parts[next..].iter().position(|part| part.ends_with(&tag))).unwrap_or(0);
        let (one, rest) = parts.split_at(next + end + 1);
        said.push(one);
        parts = rest;
    }
    said
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKTREE: &str = "You work in a git worktree of this project, on the branch kuvo/one, so your changes stay apart from the user's own checkout until they merge them. Make your changes here, not there.";

    #[test]
    fn says_what_changed_once() {
        let old = "You work in the worktree at /old.\n\nYou moved here.";
        let new = "You work in the worktree at /new.\n\nYou moved here.";
        assert_eq!(
            instructions_note(Some(old), new).unwrap(),
            format!("<system-reminder>\n{CHANGED} ({PART})\n\nYou work in the worktree at /new.\n\n{DROPPED} “You work in the worktree at /old.”.\n</system-reminder>")
        );
        assert_eq!(instructions_note(Some(new), new), None);
        assert_eq!(instructions_note(Some("a\n\nb"), "b\n\n\na"), None);
        assert!(
            instructions_note(None, "a")
                .unwrap()
                .contains(&format!("{CHANGED}\n\na"))
        );
        assert_eq!(instructions_note(None, " "), None);
    }

    #[test]
    fn a_projects_part_that_goes_is_no_instruction_that_no_longer_holds() {
        let [from, to] = PROJECT;
        let held = format!("Never push.\n\n{from}\nBe brief.\n\nBe kind.\n{to}");
        assert_eq!(instructions_note(Some(&held), "Never push."), None);
        assert_eq!(still(&held, "Never push."), "Never push.");
        let note = instructions_note(Some(&held), "Push.").unwrap();
        assert!(note.contains("Never push.") && !note.contains("Be kind."), "{note}");
        // Held still, and changed: the whole of it is said, as any block.
        let note = instructions_note(Some(&held), &held.replace("kind", "quick")).unwrap();
        assert!(note.contains(&format!("{from}\nBe brief.\n\nBe quick.\n{to}")) && note.contains("“Be kind.”"), "{note}");
        assert!(instructions_note(Some("Never push."), &held).unwrap().contains("Be brief."));
    }

    #[test]
    fn a_line_that_introduces_a_block_is_said_with_it_or_not_at_all() {
        let lead = |home: &str| format!("Your memory, {home}/MEMORY.md, as it was when this conversation started:");
        let block = |line: &str| format!("<memory>\n# Notes\n\nSam likes:\n\n- {line}\n\n- It short.\n</memory>");
        let all = |home: &str, line: &str, last: &str| format!("You're a bot.\n\n{}\n\n{}\n\n{last}", lead(home), block(line));
        let old = all("/old", "Tea.", "Never push.");
        // It moved, and nothing in it changed; or a line in it did.
        for (home, line) in [("/new", "Tea."), ("/old", "Coffee.")] {
            let note = instructions_note(Some(&old), &all(home, line, "Never push.")).unwrap();
            let said = format!("({PART})\n\n{}\n\n{}\n\n{DROPPED}", lead(home), block(line));
            assert!(note.contains(&said), "{note}");
        }
        let note = instructions_note(Some(&old), &all("/old", "Tea.", "Ask first.")).unwrap();
        assert!(note.contains(&format!("({PART})\n\nAsk first.\n\n{DROPPED}")) && !note.contains("memory"), "{note}");
    }

    #[test]
    fn what_goes_with_nothing_in_its_place_is_named_without_being_said_again() {
        let old = format!("You moved here.\n\n{WORKTREE}\n\nNever push.");
        for (now, named) in [
            (format!("You moved here.\n\n{WORKTREE}"), "“Never push.”"),
            ("You moved here.\n\nNever push.".to_owned(), "“You work in a git worktree of this project, on the branch kuvo/one, so your chan…”"),
        ] {
            let said = format!("<system-reminder>\nKuvo changed your instructions. {PART}\n\n{DROPPED} {named}.\n</system-reminder>");
            assert_eq!(instructions_note(Some(&old), &now), Some(said));
        }
        let gone = instructions_note(Some(&old), "").unwrap();
        assert!(gone.contains("“You moved here.”, “You work in a git worktree") && gone.contains("“Never push.”"), "{gone}");
    }

    #[test]
    fn a_line_taken_out_of_a_list_or_a_job_is_named() {
        let list = |lines: &[&str]| format!("Your memory:\n\n<memory>\n# Notes\n\n{}\n</memory>", lines.join("\n"));
        let long = "- Deploys go to staging first, then to production once the checks there are green, on any day.";
        let old = list(&["- Ask before a release.", long, "- Sam likes it short."]);
        let note = instructions_note(Some(&old), &list(&["- Ask before a release.", "- Sam likes it short."])).unwrap();
        assert!(note.ends_with(&format!("{DROPPED} “{}…”.\n</system-reminder>", &long[..80])), "{note}");
        // Its last line gone, and all of it.
        let note = instructions_note(Some(&old), &list(&["- Ask before a release.", long])).unwrap();
        assert!(note.ends_with(&format!("{DROPPED} “- Sam likes it short.”.\n</system-reminder>")), "{note}");
        let note = instructions_note(Some(&old), "Your memory:\n\n<memory>\n</memory>").unwrap();
        assert!(note.contains("“# Notes”, “- Ask before a release. - Deploys go to staging"), "{note}");
        let note = instructions_note(Some("Your job:\nShip on Fridays.\nTell Sam."), "Your job:\nShip on Fridays.").unwrap();
        assert!(note.contains(&format!("{DROPPED} “Tell Sam.”.")), "{note}");
    }

    #[test]
    fn a_part_said_anew_replaces_the_whole_of_the_one_that_starts_like_it() {
        let now = "You work in a git worktree of this project, on the branch kuvo/one, so your changes stay apart.";
        let note = instructions_note(Some(WORKTREE), now).unwrap();
        assert_eq!(note, format!("<system-reminder>\n{CHANGED} ({PART})\n\n{now}\n\n{REPLACED}\n</system-reminder>"));
    }

    #[test]
    fn a_dropped_part_is_never_named_as_one_that_still_holds() {
        let stays = format!("{WORKTREE} Ask before you merge.");
        let goes = format!("{WORKTREE} Never ask.");
        let note = instructions_note(Some(&format!("{stays}\n\n{goes}")), &stays).unwrap();
        let named = note.split('“').nth(1).unwrap().split('”').next().unwrap();
        assert!(!stays.starts_with(named.trim_end_matches('…')) && goes.starts_with(named.trim_end_matches('…')), "{named}");
    }

    #[test]
    fn a_dropped_rule_that_starts_one_that_stays_is_told_from_it() {
        let note = instructions_note(Some("Never push.\n\nNever push. Ask Sam first."), "Never push. Ask Sam first.").unwrap();
        assert!(note.ends_with(&format!("{DROPPED} “Never push.” (“Never push. Ask Sam first.” holds).\n</system-reminder>")), "{note}");
        // One of its lines, in a list.
        let note = instructions_note(Some("- Never push.\n- Never push. Ask Sam first.\n- Be brief."), "- Never push. Ask Sam first.\n- Be brief.").unwrap();
        assert!(note.ends_with(&format!("{DROPPED} “- Never push.” (“- Never push. Ask Sam first.” holds).\n</system-reminder>")), "{note}");
    }

    #[test]
    fn a_rule_said_in_two_places_and_dropped_in_one_is_named_by_its_place() {
        let named = format!("{DROPPED} “- Ask first.” under “## Staging”.\n</system-reminder>");
        let one = |staging: &str| format!("## Staging\n{staging}- Log it.\n\n## Production\n- Ask first.");
        let note = instructions_note(Some(&one("- Ask first.\n")), &one("")).unwrap();
        assert!(note.ends_with(&named), "{note}");
        // The headings apart from what's under them.
        let apart = |staging: &str| format!("## Staging\n\n{staging}## Production\n\n- Ask first.");
        let note = instructions_note(Some(&apart("- Ask first.\n\n")), &apart("")).unwrap();
        assert!(note.ends_with(&named), "{note}");
        // A list parted in two keeps all it said, and one said twice in one place is still said there.
        for (before, now) in [("## Rules\n- One.\n- Two.", "## Rules\n- One.\n\n- Two."), ("- One.\n- One.\n- Two.", "- One.\n- Two.")] {
            let note = instructions_note(Some(before), now).unwrap();
            assert!(!note.contains(DROPPED), "{note}");
        }
    }

    #[test]
    fn an_agent_told_all_of_them_again_hears_what_was_dropped_too() {
        let note = whole_note("Never push.\n\nYou moved here.", "You moved here.\n\nYou work in /new.").unwrap();
        assert_eq!(note, format!("<system-reminder>\n{CHANGED}\n\nYou moved here.\n\nYou work in /new.\n\n{DROPPED} “Never push.”.\n</system-reminder>"));
        assert_eq!(whole_note("Never push.", "").unwrap(), format!("<system-reminder>\nKuvo changed your instructions.\n\n{DROPPED} “Never push.”.\n</system-reminder>"));
        assert_eq!(whole_note("", " "), None);
    }
}
