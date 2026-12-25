//! Whether a job an agent gives a bot is another job, which only the person decides (they're asked
//! on a card), or the bot's own with something added or put right, which is done at once.

use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

use super::{here::BotHere, job::Job, tell::digest};

/// In `bot.json`: the job as the person last had a say in it (`details`), kept while agents change
/// it a little at a time, and what the last of them left (`left`, a digest). Where the job isn't
/// that any more, the person changed it since, and it's the job they had a say in.
pub(super) const AGREED: &str = "jobAgreed";

fn words(text: &str) -> Vec<String> {
    text.unicode_words().map(str::to_lowercase).collect()
}

/// Whether less than half of the words in `was` are still in `now`, each beside a word it was
/// beside: so words that are merely there again somewhere don't count.
fn is_another(was: &str, now: &str) -> bool {
    let (was, now) = (words(was), words(now));
    if was.len() < 2 {
        return was.iter().any(|word| !now.contains(word));
    }
    let pairs: std::collections::HashSet<&[String]> = now.windows(2).collect();
    let kept: Vec<bool> = was.windows(2).map(|pair| pairs.contains(pair)).collect();
    let stay = (0..was.len()).filter(|at| kept.get(*at) == Some(&true) || *at > 0 && kept[at - 1]).count();
    stay * 2 < was.len()
}

/// (Chief's line isn't its job's: that's what the person added to its role.)
fn text<'a>(here: &BotHere, job: &'a Job) -> &'a str {
    if job.details.is_empty() && !super::primary::is_primary(&here.id) { &job.line } else { &job.details }
}

/// The job the person last had a say in, where agents have changed it since.
fn agreed<'a>(here: &'a BotHere, was: &Job) -> Option<&'a str> {
    let kept = here.described.get(AGREED)?;
    (kept["left"].as_str() == Some(&digest(&was.details))).then(|| kept["details"].as_str())?
}

/// Whether `now` in place of `was` is the person's to decide.
pub(super) fn asks(here: &BotHere, was: &Job, now: &Job) -> bool {
    [Some(text(here, was)), agreed(here, was)].into_iter().flatten().any(|was| is_another(was, text(here, now)))
}

/// What's kept of it once an agent has put `now` in place of `was`.
pub(super) fn agreed_after(here: &BotHere, was: &Job, now: &Job) -> Value {
    let details = agreed(here, was).unwrap_or(text(here, was));
    json!({ "details": if details.is_empty() { text(here, now) } else { details }, "left": digest(&now.details) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_added_or_put_right_is_the_same_job_and_anything_else_is_another() {
        let job = "Watch the release board every morning.\nTell me what slipped.\nAt most three sessions at once.";
        for same in [
            job.to_owned(),
            format!("{job}\n\nNever push on Fridays."),
            job.replace("three", "one"),
            job.replace("every morning", "at noon"),
            "At most three sessions at once.\n- Tell me what slipped.\n- Watch the release board EVERY MORNING.".into(),
        ] {
            assert!(!is_another(job, &same), "{same}");
        }
        for other in [
            "",
            "Build me a personal portfolio website.",
            "Tell me what slipped.",
            // Its words are all there, in a text about something else.
            "Watch films. The board of the release party meets every so often, and one morning tell your friends, not me, what they slipped on. At noon the most of three hundred sessions start, at last once more.",
        ] {
            assert!(is_another(job, other), "{other}");
        }
        assert!(!is_another("", "Watch the board."), "a first job");
        assert!(is_another("Tests", "Docs") && !is_another("Tests", "Tests and docs"));
        assert!(!is_another("Her sabah derlemeyi izle", "Her sabah derlemeyi izle ve bana haber ver"));
    }

    #[test]
    fn a_job_taken_away_bit_by_bit_is_asked_about_too() {
        let job = |details: &str| Job { line: "Watches".into(), details: details.into() };
        let mut here = BotHere { id: "bot_a".into(), folder: "/none".into(), described: Default::default(), session: "ses_a".into(), agents: true, unfinished: false };
        let steps = [
            job("Watch the release board. Tell me what slipped. Never change a release. Write it in German."),
            job("Watch the release board. Tell me what slipped. Never change a release. Build a website for me."),
            job("Watch the release board. Tell me what slipped. Make it blue. Build a website for me."),
            job("Watch the release board. Use nice fonts. Make it blue. Build a website for me."),
        ];
        for (step, pair) in steps.windows(2).enumerate() {
            assert!(!is_another(&pair[0].details, &pair[1].details), "each step alone is small");
            assert_eq!(asks(&here, &pair[0], &pair[1]), step == 2);
            here.described.insert(AGREED.into(), agreed_after(&here, &pair[0], &pair[1]));
        }
        // The person wrote it since: it's from theirs that it's told.
        let theirs = job("Build a website for me. Make it blue. Use nice fonts.");
        assert!(!asks(&here, &theirs, &job("Build a website for me. Make it blue. Use plain fonts.")));
    }

    /// Its line is its role's, so what's first added to that takes the place of nothing.
    #[test]
    fn what_is_first_added_to_chiefs_role_isnt_another_job() {
        let here = BotHere { id: "bot_primary0123456789abcdef0123".into(), folder: "/none".into(), described: Default::default(), session: "ses_a".into(), agents: true, unfinished: false };
        let job = |details: &str| Job { line: super::super::primary::ROLE_LINE.into(), details: details.into() };
        let rule = job("Never more than two sessions at once.");
        assert!(!asks(&here, &job(""), &rule));
        assert_eq!(agreed_after(&here, &job(""), &rule)["details"], rule.details.as_str());
        assert!(asks(&here, &rule, &job("Build me a personal portfolio website.")) && asks(&here, &rule, &job("")));
    }
}
