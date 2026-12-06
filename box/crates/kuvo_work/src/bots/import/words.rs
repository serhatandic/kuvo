//! What a client shows of a preview, in words the box decides: each bot's standing, its chips
//! (only what's missing, for one brought over before), its quiet line, a source's group with its
//! history note said once, a wake-up's schedule, and Still to do merged across bots. Clients draw
//! these as they come; none counts.
use super::{BotPlan, Content, Plan, State};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The quiet pill of a bot brought over before.
pub(super) const ALREADY: &str = "Already in Kuvo";
/// Where its toggle would be, for one with nothing new.
pub(super) const UP_TO_DATE: &str = "Up to date";

fn counted(n: usize, one: &str, many: &str) -> String {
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
    /// Brought over before, with something it hasn't yet.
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
        chips.push(if standing == Standing::Update { "New persona".to_owned() } else { "Persona".to_owned() });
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

/// The quiet line under a new bot's chips, only when it's needed: "2 Vault keys · Telegram to
/// reconnect · 1 left out".
pub(super) fn note(bot: &BotPlan, standing: Standing) -> Option<String> {
    if standing != Standing::New {
        return None;
    }
    let skipped = |kind: &str| {
        bot.items
            .iter()
            .filter(|i| i.kind == kind && i.state == State::Skipped)
            .collect::<Vec<_>>()
    };
    let mut parts = Vec::new();
    let keys = skipped("secret").len();
    if keys > 0 {
        parts.push(counted(keys, "Vault key", "Vault keys"));
    }
    match skipped("channel").as_slice() {
        [] => {}
        [one] => parts.push(format!("{} to reconnect", one.name)),
        many => parts.push(format!("{} channels to reconnect", many.len())),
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
    json!({
        "source": plan.source,
        "name": name,
        "title": format!("{name} · {}", counted(plan.bots.len(), "bot", "bots")),
        "history": history,
        "bots": plan.bots.iter().map(BotPlan::said).collect::<Vec<_>>(),
    })
}

/// A repeat as a person reads it: "Every day at 09:00", "Weekdays at 08:30", "Every 2 hours".
pub(super) fn schedule(every: &str) -> String {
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
    if let Content::Wake { every, note, .. } = &i.content {
        let note: String = note.chars().take(300).collect();
        v["detail"] = json!(format!("{} · {}", schedule(every), note.trim()));
    }
    if i.have {
        v["have"] = json!(true);
        v["reason"] = json!("Already in Kuvo.");
    }
    v
}

/// What's said of a bot that came over without some of its chats.
pub(super) fn chats_missed(n: usize) -> String {
    format!("{} couldn’t come over now. Bring it over again to add them.", counted(n, "chat", "chats"))
}

pub(super) const KEY: u8 = 0;
pub(super) const CHANNEL: u8 = 1;

/// The keys and channels a bot needs set up again, each once.
pub(super) fn needs(bot: &BotPlan) -> Vec<(u8, String)> {
    let mut out: Vec<(u8, String)> = Vec::new();
    for i in &bot.items {
        let kind = match i.kind.as_str() {
            "secret" => KEY,
            "channel" => CHANNEL,
            _ => continue,
        };
        if !out.iter().any(|(k, n)| *k == kind && *n == i.name) {
            out.push((kind, i.name.clone()));
        }
    }
    out
}

/// One key or channel left to set up: its row's words, and its state (`todo` or `done`).
pub(super) fn need(kind: u8, name: &str, done: bool) -> Value {
    if kind == KEY {
        json!({"kind":"key","name":name,"title":format!("Add {name} to Vault"),"action":"Add","state":if done {"done"} else {"todo"}})
    } else {
        json!({"kind":"channel","name":name,"title":format!("Reconnect {name}"),"action":"Connect","state":if done {"done"} else {"todo"}})
    }
}

/// Still to do, merged across bots: each key or channel once, naming every bot that needs it.
pub(super) fn todo(needs: &[(String, String, u8, String, bool)]) -> Vec<Value> {
    // (bot id, bot name, kind, name, done)
    let mut merged: BTreeMap<(u8, String), (Vec<String>, Vec<String>, bool)> = BTreeMap::new();
    for (bot, bot_name, kind, name, done) in needs {
        let entry = merged.entry((*kind, name.clone())).or_insert((Vec::new(), Vec::new(), *done));
        if !entry.0.contains(bot) {
            entry.0.push(bot.clone());
            entry.1.push(bot_name.clone());
        }
        entry.2 &= *done;
    }
    merged
        .into_iter()
        .map(|((kind, name), (bots, names, done))| {
            let mut row = need(kind, &name, done);
            row["id"] = json!(format!("{}:{name}", if kind == KEY { "key" } else { "channel" }));
            row["line"] = json!(names.join(", "));
            row["bots"] = json!(bots);
            row
        })
        .collect()
}

/// Still to do's count, over its rows: "2 left", or "All done".
pub(super) fn left(items: &[Value]) -> String {
    match items.iter().filter(|row| row["state"] != "done").count() {
        0 => "All done".into(),
        n => format!("{n} left"),
    }
}

/// A bot's own reminder, as its page shows it until everything is done or it's dismissed.
pub(super) fn reminder(bot_id: &str, name: &str, needs: &[(u8, String, bool)]) -> Value {
    json!({
        "bot": bot_id,
        "title": format!("Finish bringing {name} over"),
        "items": needs.iter().map(|(kind, need_name, done)| need(*kind, need_name, *done)).collect::<Vec<_>>(),
    })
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
        super::super::read::read(source, &fixture(name), account.path()).expect("read")
    }

    #[test]
    fn a_new_bot_says_what_comes_over_as_chips_and_what_stays_behind_in_one_quiet_line() {
        let plan = read(super::super::Source::Hermes, "hermes");
        let said = plan.bots[0].said();
        assert_eq!(said["state"], "new");
        assert_eq!(said["selected"], true);
        assert_eq!(said["chips"], json!(["Persona", "2 memories", "2 skills", "1 schedule", "1 integration"]));
        assert_eq!(said["note"], "1 Vault key · telegram to reconnect · 1 left out");
        // Scripts and schedules come over with the bot: nothing waits for an OK.
        let item = |name: &str| said["items"].as_array().unwrap().iter().find(|i| i["name"] == name).cloned().unwrap_or_else(|| panic!("{name} in {said}"));
        assert_eq!(item("scripted")["state"], "ready");
        assert_eq!(item("Garden round")["state"], "ready");
        assert_eq!(item("Garden round")["detail"], "Every hour · Review garden notes each hour.");
        assert_eq!(item("Chat history")["reason"], "Past chats stay behind. Its memories keep what it learned.");
        let group = group(&plan);
        assert_eq!(group["title"], "Hermes Agent · 1 bot");
        assert_eq!(group["history"], "Past chats stay in Hermes Agent. Its memories keep what it learned.");
    }

    #[test]
    fn a_bot_brought_over_before_shows_only_whats_missing_and_is_up_to_date_with_nothing() {
        let mut plan = read(super::super::Source::Hermes, "hermes");
        let bot = &mut plan.bots[0];
        bot.existing = Some("bot_herald".into());
        for i in &mut bot.items {
            i.have = !(i.kind == "memory" || i.name == "plain");
        }
        let said = bot.said();
        assert_eq!(said["state"], "update");
        assert_eq!(said["selected"], false);
        assert_eq!(said["chips"], json!(["+2 memories", "+1 skill"]));
        assert!(said.get("note").is_none(), "keys were said when it first came over");
        for i in &mut bot.items {
            i.have = true;
        }
        let said = bot.said();
        assert_eq!((said["state"].clone(), said["chips"].clone()), (json!("upToDate"), json!([])));
    }

    #[test]
    fn an_openbot_transfers_chats_come_over_as_conversations() {
        let plan = read(super::super::Source::OpenBot, "openbot-transfer.zip");
        let bot = &plan.bots[0];
        let chats: Vec<&super::super::Item> = bot.items.iter().filter(|i| i.kind == "chat").collect();
        assert_eq!(chats.len(), 2);
        let super::super::Content::Chat { id, messages } = &chats[0].content else { panic!("a chat") };
        assert_eq!((id.as_str(), chats[0].name.as_str()), ("t-water", "Watering plan"));
        assert_eq!(messages, &vec![
            (true, "When should I water the tomatoes?".to_owned(), 1_794_873_600_000),
            (false, "Tuesdays, early in the morning.".to_owned(), 1_794_873_660_000),
        ]);
        assert_eq!(chats[1].state, State::Skipped, "a chat that may hold a secret stays behind");
        assert!(!bot.items.iter().any(|i| i.kind == "history"), "its past chats come over instead");
        assert_eq!(bot.said()["chips"], json!(["Persona", "1 memory", "1 skill", "1 schedule", "1 integration", "1 chat"]));
        assert_eq!(group(&plan)["history"], "Past chats come over as conversations.");
    }

    #[test]
    fn a_bot_keyed_in_any_script_has_a_preview_key() {
        assert_eq!(super::super::wire(super::super::Source::Hermes, "日本語のボットのプロフィール"), "hermes-日本語のボットのプロフィール");
        assert_eq!(super::super::wire(super::super::Source::OpenClaw, "abcdefghijklmnopqrstuvwxyz"), "open-claw-abcdefghijklmnop");
    }

    #[test]
    fn everyday_words_are_not_taken_for_secrets_but_tokens_are() {
        let s = super::super::read::Secrets::default();
        for plain in ["Make a task-list for the week.", "Ask-me-anything night.", "Aizawa sent the risk-free plan.", "Use the bearer of good news."] {
            assert!(s.clean(plain), "{plain}");
        }
        for secret in ["Use Bearer fixture-only-token for the shed lock.", "key sk-proj-abcdefghijklmnopqrst", "AIzaSyA1234567890abcdefghij", "token: abc"] {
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
        zip.start_file("notes.txt", zip::write::SimpleFileOptions::default()).expect("entry");
        std::io::Write::write_all(&mut zip, b"Nothing to import.").expect("text");
        zip.finish().expect("written");
        assert_eq!(
            sniff(&path),
            Err("Kuvo can’t read that file. Choose a Grok Bot export or an OpenBot transfer file.".into())
        );
    }

    #[test]
    fn still_to_do_names_each_key_and_channel_once_with_every_bot_and_ticks_off_when_all_are_done() {
        let needs = vec![
            ("bot_herald".to_owned(), "Herald".to_owned(), KEY, "OPENAI_API_KEY".to_owned(), true),
            ("bot_herald".to_owned(), "Herald".to_owned(), CHANNEL, "Telegram".to_owned(), false),
            ("bot_sage".to_owned(), "Sage".to_owned(), KEY, "OPENAI_API_KEY".to_owned(), true),
        ];
        assert_eq!(
            json!(todo(&needs)),
            json!([
                {"id":"key:OPENAI_API_KEY","kind":"key","name":"OPENAI_API_KEY","title":"Add OPENAI_API_KEY to Vault","line":"Herald, Sage","action":"Add","state":"done","bots":["bot_herald","bot_sage"]},
                {"id":"channel:Telegram","kind":"channel","name":"Telegram","title":"Reconnect Telegram","line":"Herald","action":"Connect","state":"todo","bots":["bot_herald"]},
            ])
        );
    }
}
