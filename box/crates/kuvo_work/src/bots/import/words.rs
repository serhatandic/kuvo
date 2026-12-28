//! What a client shows of a preview and an import run, in words the box decides: each bot's
//! standing, its chips (only what's missing, for one brought over before), its quiet line, a
//! source's group with its history note said once, a wake-up's schedule, folded up-to-date bots,
//! and run titles, subtitles and needs. Clients draw these as they come; none counts.
use super::{BotPlan, Content, Plan, State};
use serde::Serialize;
use serde_json::{Value, json};

/// The quiet pill of a bot brought over before.
pub(super) const ALREADY: &str = "Already in Kuvo";
/// Where its toggle would be, for one with nothing new.
pub(super) const UP_TO_DATE: &str = "Up to date";

pub(super) fn counted(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// How a bot stands against what's in Kuvo already.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "camelCase")]
pub(super) enum Standing {
    /// Not brought over before: it comes over unless left out.
    New,
    /// Brought over before, with something it hasn't yet: on by default.
    Update,
    /// Brought over before, with nothing new.
    UpToDate,
}

/// Its chips, non-zero only: `Persona` · `12 memories` · `4 skills` · `2 schedules`; for a bot
/// brought over before only what's missing (`+3 memories`); none when it's up to date.
pub(super) fn chips(bot: &BotPlan, standing: Standing) -> Vec<String> {
    let plus = if standing == Standing::Update { "+" } else { "" };
    let items: Vec<&super::Item> = match standing {
        Standing::New => bot.items.iter().filter(|i| i.state == State::Ready).collect(),
        Standing::Update => bot.missing().collect(),
        Standing::UpToDate => Vec::new(),
    };
    let count = |kind: &str| items.iter().filter(|i| i.kind == kind).count();
    let mut chips = Vec::new();
    if count("persona") > 0 {
        chips.push(if standing == Standing::Update {
            "New persona".to_owned()
        } else {
            "Persona".to_owned()
        });
    }
    for (kind, one, many) in [
        ("memory", "memory", "memories"),
        ("skill", "skill", "skills"),
        ("wake", "schedule", "schedules"),
        ("integration", "integration", "integrations"),
        ("chat", "chat", "chats"),
    ] {
        let n = count(kind);
        if n > 0 {
            chips.push(format!("{plus}{}", counted(n, one, many)));
        }
    }
    chips
}

/// The quiet line under a new bot's chips, only when it's needed: "2 Vault keys · 1 left out".
/// Channels are left out for now (listed only under Details as skipped).
pub(super) fn note(bot: &BotPlan, standing: Standing) -> Option<String> {
    if bot.wake_changes.review_time {
        return Some("A time differs from an earlier import. Updating replaces the schedule in Kuvo.".into());
    }
    if standing != Standing::New {
        return None;
    }
    let keys = bot
        .items
        .iter()
        .filter(|i| i.kind == "secret" && i.state == State::Skipped)
        .count();
    let mut parts = Vec::new();
    if keys > 0 {
        parts.push(counted(keys, "Vault key", "Vault keys"));
    }
    let left = bot
        .items
        .iter()
        .filter(|i| {
            i.state == State::Skipped
                && !matches!(i.kind.as_str(), "secret" | "channel" | "history")
        })
        .count();
    if left > 0 {
        parts.push(format!("{left} left out"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// A source's group: "OpenClaw · 3 bots", its history note said once, and its bots.
pub(super) fn group(plan: &Plan) -> Value {
    let name = plan.source.name();
    // (Said so only where a chat does come over.)
    let chats = plan
        .bots
        .iter()
        .any(|b| b.items.iter().any(|i| i.kind == "chat" && i.state == State::Ready));
    let history = if chats {
        "Past chats come over as conversations.".to_owned()
    } else {
        format!("Past chats stay in {name}. Its memories keep what it learned.")
    };
    let active: Vec<&BotPlan> = plan
        .bots
        .iter()
        .filter(|b| b.standing() != Standing::UpToDate)
        .collect();
    let has_new = active.iter().any(|b| b.standing() == Standing::New);
    let choose_title = if has_new {
        format!("{name} · {}", counted(active.len(), "bot", "bots"))
    } else {
        name.to_owned()
    };
    let mut out = json!({
        "source": plan.source,
        "name": name,
        "title": format!("{name} · {}", counted(plan.bots.len(), "bot", "bots")),
        "chooseTitle": choose_title,
        "history": history,
        "bots": plan.bots.iter().map(BotPlan::said).collect::<Vec<_>>(),
    });
    if has_new {
        out["chooseHistory"] = json!(history);
    }
    out
}

/// Up-to-date bots folded into one line: "4 bots already in Kuvo", opening to their names.
pub(super) fn up_to_date(plans: &[Plan]) -> Option<Value> {
    let bots: Vec<Value> = plans
        .iter()
        .flat_map(|plan| {
            let source_name = plan.source.name();
            plan.bots
                .iter()
                .filter(|b| b.standing() == Standing::UpToDate)
                .map(move |b| {
                    json!({
                        "key": b.wire,
                        "name": b.name,
                        "look": b.look,
                        "sourceName": source_name,
                    })
                })
        })
        .collect();
    if bots.is_empty() {
        return None;
    }
    let count = bots.len();
    let label = format!("{} already in Kuvo", counted(count, "bot", "bots"));
    Some(json!({
        "count": count,
        "label": label,
        "bots": bots,
    }))
}

/// One quiet line when every bot found on this computer is already up to date.
pub(super) fn nothing_new(plans: &[Plan], has_problems: bool, computer: &str) -> Option<String> {
    if has_problems {
        return None;
    }
    let total: usize = plans.iter().map(|p| p.bots.len()).sum();
    if total == 0 {
        return None;
    }
    let all_up_to_date = plans
        .iter()
        .all(|p| p.bots.iter().all(|b| b.standing() == Standing::UpToDate));
    if !all_up_to_date {
        return None;
    }
    Some(if total == 1 {
        let name = plans
            .iter()
            .flat_map(|p| p.bots.iter())
            .next()
            .map(|b| b.name.as_str())
            .unwrap_or("Your bot");
        format!("Nothing new to bring over. {name} on {computer} is up to date.")
    } else {
        format!("Nothing new to bring over. All {total} bots on {computer} are up to date.")
    })
}

/// A repeat as a person reads it: "Every day at 09:00", "Weekdays at 08:30", "Every 2 hours".
pub(in crate::bots) fn schedule(every: &str) -> String {
    let (repeat, at) = every.split_once('@').unwrap_or((every, ""));
    let (day, time) = if at.len() > 4 {
        at.split_at(at.len() - 4)
    } else {
        ("", at)
    };
    let time = (time.len() == 4).then(|| format!("{}:{}", &time[..2], &time[2..]));
    let day = match day {
        "Mon" => "Monday",
        "Tue" => "Tuesday",
        "Wed" => "Wednesday",
        "Thu" => "Thursday",
        "Fri" => "Friday",
        "Sat" => "Saturday",
        "Sun" => "Sunday",
        _ => "",
    };
    let period = if repeat == "weekdays" {
        "Weekdays".to_owned()
    } else if repeat == "1w" && !day.is_empty() {
        format!("Every {day}")
    } else {
        let (count, unit) = repeat.split_at(repeat.len().saturating_sub(1));
        let (one, many) = match unit {
            "m" => ("minute", "minutes"),
            "h" => ("hour", "hours"),
            "d" => ("day", "days"),
            "w" => ("week", "weeks"),
            _ => return every.to_owned(),
        };
        match count {
            "1" => format!("Every {one}"),
            n => format!("Every {n} {many}"),
        }
    };
    match time {
        Some(time) => format!("{period} at {time}"),
        None => period,
    }
}

/// An item as a preview says it: with a wake-up's schedule and what it asks, and whether the
/// bot it was brought over as has it already.
pub(super) fn item(i: &super::Item) -> Value {
    let mut v = json!({"id":i.id,"kind":i.kind,"name":i.name,"state":i.state,"reason":i.reason});
    if let Content::Wake(routine) = &i.content {
        let note: String = routine.note.chars().take(300).collect();
        v["detail"] = json!(format!("{} · {}", schedule(&routine.every), note.trim()));
    }
    if i.have {
        v["have"] = json!(true);
        v["reason"] = json!("Already in Kuvo.");
    }
    v
}

/// What's said of a bot that came over without some of its chats.
pub(super) fn chats_missed(n: usize) -> String {
    format!(
        "{} couldn’t come over now. Bring it over again to add them.",
        counted(n, "chat", "chats")
    )
}

/// The Vault API key names a bot needs set up, each once. Channels are left out for now.
pub(super) fn needs(bot: &BotPlan) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for i in &bot.items {
        if i.kind == "secret" && !out.contains(&i.name) {
            out.push(i.name.clone());
        }
    }
    out
}

/// Button text for a needed key: "Add OPENAI_API_KEY".
pub(super) fn need_label(name: &str) -> String {
    format!("Add {name}")
}

/// One Vault key left to set up: its row's words, button label, and state (`todo` or `done`).
pub(super) fn need(name: &str, done: bool, shared: Vec<Value>) -> Value {
    let label = need_label(name);
    let mut out = json!({
        "kind": "key",
        "name": name,
        "title": format!("Add {name} to Vault"),
        "action": "Add",
        "label": label,
        "state": if done { "done" } else { "todo" },
    });
    if !shared.is_empty() {
        out["bots"] = json!(shared);
    }
    out
}

/// A needed key button on a finished bot row inside an import run.
pub(super) fn run_need(name: &str, shared: Vec<Value>) -> Value {
    let mut out = json!({
        "kind": "key",
        "name": name,
        "label": need_label(name),
    });
    if !shared.is_empty() {
        out["bots"] = json!(shared);
    }
    out
}

/// A bot's own reminder, as its chat composer bar shows it until everything is done or dismissed.
pub(super) fn reminder(
    bot_id: &str,
    name: &str,
    look: Option<&Value>,
    items: Vec<Value>,
) -> Value {
    let mut out = json!({
        "bot": bot_id,
        "name": name,
        "title": format!("Finish bringing {name} over"),
        "items": items,
    });
    if let Some(look) = look {
        out["look"] = look.clone();
    }
    out
}

/// Title, subtitle, and first-run words for an import run.
pub(super) struct RunWords {
    pub title: String,
    pub subtitle: String,
    pub first_run_subtitle: String,
    pub first_run_note: Option<String>,
}

pub(super) fn run_words(
    running: bool,
    total: usize,
    ok: usize,
    failed_names: &[String],
    has_needs: bool,
    all_updates: bool,
    single_name: Option<&str>,
) -> RunWords {
    let one = single_name.unwrap_or("Your bot");
    if running {
        let title = if total == 1 {
            if all_updates {
                format!("Updating {one}…")
            } else {
                format!("Bringing {one} over…")
            }
        } else if all_updates {
            format!("Updating {}…", counted(total, "bot", "bots"))
        } else {
            format!("Bringing {} over…", counted(total, "bot", "bots"))
        };
        let subtitle = if total == 1 {
            format!("You can keep using Kuvo — {one} will appear in your sidebar.")
        } else {
            "You can keep using Kuvo. Bots appear in your sidebar as they finish.".to_owned()
        };
        return RunWords {
            title,
            subtitle,
            first_run_subtitle: "Copying their personas, memories and skills to Kuvo.".to_owned(),
            first_run_note: None,
        };
    }

    let first_run_note = (has_needs && ok > 0).then(|| {
        "Some still need a key. You’ll see it in their chat.".to_owned()
    });
    if failed_names.is_empty() {
        let title = if total == 1 {
            format!("{one} is in Kuvo")
        } else {
            format!("All {total} bots are in Kuvo")
        };
        let subtitle = if has_needs {
            "Open a bot to start talking, or add what’s still needed below.".to_owned()
        } else {
            "Open a bot to start talking.".to_owned()
        };
        let first_run_subtitle = if total == 1 {
            "It’ll be waiting in Bots when setup finishes.".to_owned()
        } else {
            "They’ll be waiting in Bots when setup finishes.".to_owned()
        };
        RunWords {
            title,
            subtitle,
            first_run_subtitle,
            first_run_note,
        }
    } else if ok > 0 {
        let title = format!("{ok} of {total} bots are in Kuvo");
        let subtitle = if failed_names.len() == 1 {
            format!(
                "{} didn’t come over. You can try it again below.",
                failed_names[0]
            )
        } else {
            format!(
                "{} bots didn’t come over. You can try them again below.",
                failed_names.len()
            )
        };
        RunWords {
            title,
            first_run_subtitle: subtitle.clone(),
            subtitle,
            first_run_note,
        }
    } else {
        let title = if total == 1 {
            format!("{one} didn’t come over")
        } else {
            format!("0 of {total} bots are in Kuvo")
        };
        let subtitle = if failed_names.len() == 1 {
            format!(
                "{} didn’t come over. You can try it again below.",
                failed_names[0]
            )
        } else {
            "You can try them again below.".to_owned()
        };
        RunWords {
            title,
            first_run_subtitle: subtitle.clone(),
            subtitle,
            first_run_note,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schedule_reads_as_a_person_says_it() {
        assert_eq!(schedule("1d@0900"), "Every day at 09:00");
        assert_eq!(schedule("weekdays@0830"), "Weekdays at 08:30");
        assert_eq!(schedule("1w@Mon0900"), "Every Monday at 09:00");
        assert_eq!(schedule("1h"), "Every hour");
        assert_eq!(schedule("2h"), "Every 2 hours");
        assert_eq!(schedule("30m"), "Every 30 minutes");
        assert_eq!(schedule("2w"), "Every 2 weeks");
    }

    fn fixture(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../protocol/conformance/fixtures/bot-import")
            .join(name)
            .canonicalize()
            .expect("fixture")
    }

    fn read(source: super::super::Source, name: &str) -> super::super::Plan {
        let account = tempfile::tempdir().expect("account");
        super::super::read::read(source, &fixture(name), account.path(), &jiff::tz::TimeZone::UTC).expect("read")
    }

    #[test]
    fn a_new_bot_says_what_comes_over_as_chips_and_what_stays_behind_in_one_quiet_line() {
        let plan = read(super::super::Source::Hermes, "hermes");
        let said = plan.bots[0].said();
        assert_eq!(said["state"], "new");
        assert_eq!(said["selected"], true);
        assert_eq!(
            said["chips"],
            json!(["Persona", "2 memories", "2 skills", "1 schedule", "1 integration"])
        );
        assert_eq!(said["note"], "1 Vault key · 1 left out");
        // Scripts and schedules come over with the bot: nothing waits for an OK.
        let item = |name: &str| {
            said["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["name"] == name)
                .cloned()
                .unwrap_or_else(|| panic!("{name} in {said}"))
        };
        assert_eq!(item("scripted")["state"], "ready");
        assert_eq!(item("Garden round")["state"], "ready");
        assert_eq!(
            item("Garden round")["detail"],
            "Every hour · Review garden notes each hour."
        );
        assert_eq!(
            item("Chat history")["reason"],
            "Past chats stay behind. Its memories keep what it learned."
        );
        let group = group(&plan);
        assert_eq!(group["title"], "Hermes Agent · 1 bot");
        assert_eq!(
            group["history"],
            "Past chats stay in Hermes Agent. Its memories keep what it learned."
        );
    }

    #[test]
    fn a_bot_brought_over_before_shows_only_whats_missing_is_on_by_default_and_folds_when_up_to_date() {
        let mut plan = read(super::super::Source::Hermes, "hermes");
        let bot = &mut plan.bots[0];
        bot.existing = Some("bot_herald".into());
        for i in &mut bot.items {
            i.have = !(i.kind == "memory" || i.name == "plain");
        }
        let said = bot.said();
        assert_eq!(said["state"], "update");
        assert_eq!(said["selected"], true, "updates are on by default");
        assert_eq!(said["chips"], json!(["+2 memories", "+1 skill"]));
        assert!(
            said.get("note").is_none(),
            "keys were said when it first came over"
        );
        assert_eq!(group(&plan)["chooseTitle"], "Hermes Agent");
        assert!(group(&plan).get("chooseHistory").is_none());

        for i in &mut plan.bots[0].items {
            i.have = true;
        }
        let said = plan.bots[0].said();
        assert_eq!(
            (
                said["state"].clone(),
                said["selected"].clone(),
                said["chips"].clone()
            ),
            (json!("upToDate"), json!(false), json!([]))
        );
        let folded = up_to_date(&[plan]).expect("folded");
        assert_eq!(folded["count"], 1);
        assert_eq!(folded["label"], "1 bot already in Kuvo");
    }

    #[test]
    fn an_openbot_transfers_chats_come_over_as_conversations() {
        let plan = read(super::super::Source::OpenBot, "openbot-transfer.zip");
        let bot = &plan.bots[0];
        let chats: Vec<&super::super::Item> =
            bot.items.iter().filter(|i| i.kind == "chat").collect();
        assert_eq!(chats.len(), 2);
        let super::super::Content::Chat { id, messages } = &chats[0].content else {
            panic!("a chat")
        };
        assert_eq!((id.as_str(), chats[0].name.as_str()), ("t-water", "Watering plan"));
        assert_eq!(
            messages,
            &vec![
                (
                    true,
                    "When should I water the tomatoes?".to_owned(),
                    1_794_873_600_000
                ),
                (
                    false,
                    "Tuesdays, early in the morning.".to_owned(),
                    1_794_873_660_000
                ),
            ]
        );
        assert_eq!(
            chats[1].state,
            State::Skipped,
            "a chat that may hold a secret stays behind"
        );
        assert!(
            !bot.items.iter().any(|i| i.kind == "history"),
            "its past chats come over instead"
        );
        assert_eq!(
            bot.said()["chips"],
            json!(["Persona", "1 memory", "1 skill", "1 schedule", "1 integration", "1 chat"])
        );
        assert_eq!(
            group(&plan)["history"],
            "Past chats come over as conversations."
        );
    }

    #[test]
    fn a_bot_keyed_in_any_script_has_a_preview_key() {
        assert_eq!(
            super::super::wire(super::super::Source::Hermes, "日本語のボットのプロフィール"),
            "hermes-日本語のボットのプロフィール"
        );
        assert_eq!(
            super::super::wire(super::super::Source::OpenClaw, "abcdefghijklmnopqrstuvwxyz"),
            "open-claw-abcdefghijklmnop"
        );
    }

    #[test]
    fn everyday_words_are_not_taken_for_secrets_but_tokens_are() {
        let s = super::super::read::Secrets::default();
        for plain in [
            "Make a task-list for the week.",
            "Ask-me-anything night.",
            "Aizawa sent the risk-free plan.",
            "Use the bearer of good news.",
        ] {
            assert!(s.clean(plain), "{plain}");
        }
        for secret in [
            "Use Bearer fixture-only-token for the shed lock.",
            "key sk-proj-abcdefghijklmnopqrst",
            "AIzaSyA1234567890abcdefghij",
            "token: abc",
        ] {
            assert!(!s.clean(secret), "{secret}");
        }
    }

    #[test]
    fn a_picked_zip_is_recognised_by_what_it_holds() {
        use super::super::{Source, read::sniff};
        assert_eq!(sniff(&fixture("grok-bot.zip")), Ok(Source::GrokBot));
        assert_eq!(sniff(&fixture("openbot-transfer.zip")), Ok(Source::OpenBot));
    }

    #[test]
    fn a_zip_holding_neither_export_is_refused_by_name() {
        use super::super::read::sniff;
        let folder = tempfile::tempdir().expect("folder");
        let path = folder.path().join("notes.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).expect("zip"));
        zip.start_file("notes.txt", zip::write::SimpleFileOptions::default())
            .expect("entry");
        std::io::Write::write_all(&mut zip, b"Nothing to import.").expect("text");
        zip.finish().expect("written");
        assert_eq!(
            sniff(&path),
            Err("Kuvo can’t read that file. Choose a Grok Bot export or an OpenBot transfer file.".into())
        );
    }

    #[test]
    fn run_words_match_the_approved_titles_and_subtitles() {
        let working = run_words(true, 5, 3, &[], false, false, None);
        assert_eq!(working.title, "Bringing 5 bots over…");
        assert_eq!(
            working.subtitle,
            "You can keep using Kuvo. Bots appear in your sidebar as they finish."
        );
        let done = run_words(false, 5, 5, &[], true, false, None);
        assert_eq!(done.title, "All 5 bots are in Kuvo");
        assert_eq!(
            done.subtitle,
            "Open a bot to start talking, or add what’s still needed below."
        );
        assert_eq!(
            done.first_run_note.as_deref(),
            Some("Some still need a key. You’ll see it in their chat.")
        );
        let partial = run_words(false, 5, 4, &["Quill".into()], true, false, None);
        assert_eq!(partial.title, "4 of 5 bots are in Kuvo");
        assert_eq!(
            partial.subtitle,
            "Quill didn’t come over. You can try it again below."
        );
        let one = run_words(false, 1, 1, &[], true, false, Some("Herald"));
        assert_eq!(one.title, "Herald is in Kuvo");
    }
}
