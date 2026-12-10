//! Artifact storage rows use the same store's budget and deletion guards.
use super::pages::{computer_title, said};
use super::*;
use crate::artifacts::budget::{budget_confirmation, file_size, file_size_unit};
use kuvo_store::files;

fn encoded(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
}

fn unit(bytes: u64) -> Value {
    let unit = file_size_unit(bytes);
    json!({"name":unit.name,"factor":unit.factor,"decimals":unit.decimals,"rounding":unit.rounding})
}

/// Where the age Clean Up's old sessions go by is kept, and the ages it offers, in days.
const CLEAN_UP: &str = "box/clean-up.json";
const AGES: [(u64, &str); 3] = [(30, "30 days"), (90, "90 days"), (365, "A year")];
const DAY_MS: u64 = 86_400_000;

fn age(ctx: &Context) -> u64 {
    files::text_of(&ctx.settings.home.join(CLEAN_UP))
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|kept| kept["days"].as_u64())
        .filter(|days| AGES.iter().any(|(each, _)| each == days))
        .unwrap_or(90)
}

/// The sessions here not used in `days`, as they were read (`id`, `was`): never a pinned one, a
/// bot's, a subagent (it goes with its session) or one at work.
async fn old_sessions(ctx: &Context, days: u64) -> Result<Vec<Value>, Refusal> {
    let list = ctx.ask(Method::GET, "kuvo/sessions/list", None).await?;
    let before = kuvo_store::now_ms().max(0) as u64 - days * DAY_MS;
    let mut old = Vec::new();
    for (id, facts) in list["sessions"].as_object().into_iter().flatten() {
        let updated = facts["updated"].as_u64().unwrap_or(u64::MAX);
        let keeps = ["pinned", "running", "bot", "parent"].iter().any(|kept| facts.get(*kept).is_some_and(|value| !value.is_null() && value != &json!(false)));
        if keeps || updated >= before {
            continue;
        }
        old.push(json!({"id": id, "was": {"updated": facts["updated"], "archived": facts["archived"] == true}}));
    }
    old.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(old)
}

/// A part of what Kuvo keeps, in words: its size, and the Library's copies with the limit they stop at.
fn part_words(id: &Value, bytes: u64) -> String {
    if id == "library" {
        format!("{} of {}", file_size(bytes), file_size(crate::library::store::IMAGE_STORE_LIMIT))
    } else {
        file_size(bytes)
    }
}

fn sessions_words(n: usize) -> String {
    if n == 1 { "1 session".into() } else { format!("{n} sessions") }
}

pub async fn read(ctx: &Context) -> Value {
    // Snapshot measurement standing first; it never waits for a disk walk.
    let (sizes, measuring, problem) = if ctx.searching { (super::sizes::kept(&ctx.settings.home), false, None) } else { ctx.settings.measurement.read(&ctx.settings.home, false) };
    let unmeasured = ctx.searching && sizes.is_none();
    let days = age(ctx);
    let (title, kept, old) = tokio::join!(
        computer_title(ctx),
        ctx.ask(Method::GET,"kuvo/artifacts/storage",None),
        async { if ctx.searching { None } else { Some(old_sessions(ctx, days).await) } }
    );
    let where_ = super::pages::in_words(&title);
    let sizes = sizes.map(|s| serde_json::to_value(s).expect("sizes"));
    let mut meter = unmeasured_meter();
    if let Some(sizes) = &sizes {
        if let Some(at) = sizes["at"].as_i64() {
            let minutes = kuvo_store::now_ms().saturating_sub(at).max(0) / 60_000;
            meter["line"] = json!(if minutes == 0 { "Measured just now".into() } else if minutes < 60 { format!("Measured {minutes} min ago") } else if minutes < 120 { "Measured 1 hour ago".into() } else { format!("Measured {} hours ago", minutes / 60) });
        }
        meter["title"] = json!(format!(
            "{} used by Kuvo",
            file_size(sizes["total"].as_u64().expect("serialized total"))
        ));
        meter["parts"] = json!(sizes["parts"].as_array().into_iter().flatten().map(|p| {
            let bytes = p["bytes"].as_u64().unwrap_or(0);
            let mut part = json!({"id":p["id"],"title":p["title"],"value":bytes,"words":part_words(&p["id"], bytes)});
            if let Some(folders) = p["folders"].as_array().filter(|f|!f.is_empty()) {
                part["parts"] = json!(folders.iter().map(|f| json!({"title":f["title"],"value":f["bytes"],"words":file_size(f["bytes"].as_u64().unwrap_or(0))})).collect::<Vec<_>>());
            }
            part
        }).collect::<Vec<_>>());
    }
    if measuring {
        meter["busy"] = json!("Measuring…");
    } else {
        meter.as_object_mut().unwrap().remove("busy");
    }
    if !measuring && let Some(problem) = problem {
        meter.as_object_mut().unwrap().remove("busy");
        if sizes.is_none() { meter["title"] = json!("Storage size not known"); }
        let age = meter["line"].as_str().map(|line| format!("{line}. ")).unwrap_or_default();
        meter["line"] = json!(format!("{age}It couldn’t be measured just now: {problem}"));
        meter["tone"] = json!("warning");
    }
    let mut computer = group("computer", vec![meter]);
    computer["title"] = json!(title);
    computer["note"] = json!(format!("What Kuvo keeps on {where_}."));
    // (The app on this Mac shows each folder in Finder; elsewhere it's only named.)
    let finder = kuvo_os::platform::ON_MAC && super::advanced::from_here(ctx);
    let folder_row = |id: String, title: String, path: &std::path::Path, bytes: Option<u64>| {
        let mut row = json!({"id":id,"title":title,"line":crate::config::shown_root(path),"kind":"status"});
        if let Some(bytes) = bytes {
            row["value"] = json!(bytes);
            row["unit"] = unit(bytes);
        } else {
            row["value"] = json!(if measuring { "Measuring…" } else { "Size not known" });
        }
        if finder && let Some(opens) = super::advanced::address(path) {
            row["kind"] = json!("actions");
            row["actions"] = json!([{"id":"show","title":"Show in Finder","opens":opens}]);
        }
        row
    };
    let home_bytes = sizes.as_ref().and_then(|s| s["home"].as_u64());
    let mut rows = vec![folder_row("home-folder".into(), "Kuvo’s folder".into(), &ctx.settings.home, home_bytes)];
    if let Some(sizes) = sizes {
        for (index, each) in sizes["outside"]
            .as_array()
            .into_iter()
            .flatten()
            .enumerate()
        {
            let n = each["trees"].as_u64().unwrap_or(0);
            let bytes = each["bytes"].as_u64().unwrap_or(0);
            let path = std::path::Path::new(each["path"].as_str().unwrap_or_default());
            rows.push(folder_row(format!("worktree-folder-{index}"), format!("{n} {} in", if n == 1 { "worktree" } else { "worktrees" }), path, Some(bytes)));
        }
    }
    else if !ctx.searching {
        for (index, (path, n)) in super::sizes::outside_folders(&ctx.settings.home).into_iter().enumerate() {
            rows.push(folder_row(format!("worktree-folder-{index}"), format!("{n} {} in", if n == 1 { "worktree" } else { "worktrees" }), &path, None));
        }
    }
    let mut folders = group("folders", rows);
    folders["title"] = json!("Storage by Folder");
    let mut groups = if unmeasured { vec![folders] } else { vec![computer, folders] };
    let mut notes = Vec::new();
    match kept {
        Ok(kept) => {
            let copies = kept["copies"].as_u64().unwrap_or(0);
            let budget = kept["budget"].as_u64().unwrap_or(0);
            let older = kept["older"].as_u64().unwrap_or(0);
            let confirmation = budget_confirmation(older);
            let unit_budget = if budget < 1_000_000_000 {json!({"name":"MB","factor":1_000_000,"decimals":2,"rounding":"nearest"})}else{json!({"name":"GB","factor":1_000_000_000,"decimals":2,"rounding":"nearest"})};
            let mut made = group("agents-made",vec![
                json!({"id":"copies","title":"Copies of what agents made","line":"Each version of the files agents write or change, so you can see what changed and put one back. Never what looks like a secret, and only the changes for code git keeps.","kind":"status","value":copies,"unit":unit(copies)}),
                json!({"id":"older-budget","title":"Older versions keep up to","line":"Past it, the oldest go first. The newest version of each file, memory, skills and what’s kept always stay.","kind":"number","value":budget,"unit":unit_budget,"min":0,"can":true,"suggestions":[{"value":250000000,"title":"0.25 GB"},{"value":500000000,"title":"0.5 GB"},{"value":1000000000,"title":"1 GB"},{"value":2000000000u64,"title":"2 GB"},{"value":5000000000u64,"title":"5 GB"},{"value":10000000000u64,"title":"10 GB"}],"confirmBelow":{"value":older,"confirm":{"title":confirmation.title,"body":confirmation.body,"button":confirmation.button}}}),
                json!({"id":"older-copies","title":"Older versions","line":if older == 0 {"None kept.".into()}else{format!("{} now.",file_size(older))},"kind":"actions","value":older,"actions":[{"id":"clear","title":"Clear…","style":"destructive","can":if older > 0 {json!(true)} else {json!({"why":"None kept."})},"confirm":{"title":"Clear older versions?","body":"Their copies go; each stays listed, without one. The newest version of each file, memory, skills and what’s kept stay.","button":"Clear"}}]}),
            ]);
            made["title"] = json!("What Agents Made"); groups.push(made);
            if kept["low"] == true {notes.push(json!({"words":format!("The disk is nearly full, so only the newest version of each file keeps a copy until {} is free again.",file_size(kept["floor"].as_u64().unwrap_or(0))),"tone":"warning"}));}
        }
        Err(e) => { let mut card = group("agents-made",vec![json!({"id":"copies","title":said(e,"What agents made couldn’t be read.").await,"kind":"status","tone":"warning"})]); card["title"] = json!("What Agents Made"); groups.push(card); },
    }
    // Clean up: old sessions, by age; Kuvo's logs.
    let since = AGES.iter().find(|(each, _)| *each == days).map_or("90 days", |(_, words)| words).to_lowercase();
    let mut clean = vec![json!({"id":"older-than","title":"Sessions not used for","kind":"choice","value":days.to_string(),"can":true,
        "choices":AGES.iter().map(|(days, words)| json!({"id":days.to_string(),"title":words})).collect::<Vec<_>>()})];
    // (A search doesn't read through every session for how many are old.)
    match old {
        None => {}
        Some(Ok(old)) => {
            let words = sessions_words(old.len());
            let mut row = json!({"id":"old-sessions","title":if old.is_empty() { format!("No sessions older than {since}") } else { format!("{words} not used in {since}") },
                "line":"Pinned sessions, bots’ sessions and ones at work always stay.","kind":"actions","value":old,
                "actions":[{"id":"clean-up","title":"Delete…","style":"destructive","can":true,
                    "confirm":{"title":format!("Delete {words} not used in {since}?"),"body":format!("Their conversations, wake-ups and watches go from {where_}, for good. Pinned sessions, bots’ sessions, ones at work and the files in your projects stay."),"button":"Delete"}}]});
            if old.is_empty() {
                row["actions"][0]["can"] = json!({"why":format!("None older than {since}.")});
            }
            clean.push(row);
        }
        Some(Err(e)) => clean.push(json!({"id":"old-sessions","title":"Old sessions","line":said(e,"The sessions here couldn’t be read.").await,"kind":"status","tone":"warning"})),
    }
    let logs: u64 = super::sizes::log_files(&ctx.settings.home).iter().map(|(_, bytes)| bytes).sum();
    clean.push(json!({"id":"logs","title":"Logs","line":if logs == 0 { "None now.".to_owned() } else { format!("{} now. What Kuvo and its engine write down as they run, to find what went wrong.", file_size(logs)) },"kind":"actions","value":logs,
        "actions":[{"id":"delete","title":"Delete…","style":"destructive","can":if logs > 0 {json!(true)} else {json!({"why":"None now."})},
            "confirm":{"title":format!("Delete Kuvo’s logs on {where_}?"),"body":"Logs being written start again from nothing. Your sessions, settings and files stay.","button":"Delete Logs"}}]}));
    let mut cleaning = group("clean-up", clean);
    cleaning["title"] = json!("Clean Up");
    groups.push(cleaning);
    let mut manage = group("manage",vec![
        json!({"id":"manage-worktrees","title":"Worktrees","line":"Sessions’ own copies of a project, and where they go.","kind":"open","section":"worktrees"}),
        json!({"id":"manage-archived","title":"Archived Sessions","line":"Bring sessions back, or delete them for good.","kind":"open","section":"archived"}),
    ]);
    manage["title"] = json!("Manage");
    groups.push(manage);
    let mut page = page("storage", "Storage", groups);
    if !notes.is_empty() {
        page["notes"] = json!(notes);
    }
    page
}

pub async fn change(ctx: &Context, at: &Value, given: &Value) -> Result<(), Refusal> {
    if at["id"] == "older-than" {
        let days = given["value"].as_str().and_then(|days| days.parse::<u64>().ok()).filter(|days| AGES.iter().any(|(each, _)| each == days)).ok_or_else(|| bad("Pick one of its choices."))?;
        return files::write_secret(&ctx.settings.home.join(CLEAN_UP), json!({"days": days}).to_string().as_bytes())
            .map_err(|e| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn't be saved: {e}")));
    }
    if at["id"] != "older-budget" {
        return Err(bad("That isn't something to change."));
    }
    let mut body = json!({"budget":given["value"].as_f64().unwrap_or_default().floor(),"was":at["value"],"wasOlder":at["confirmBelow"]["value"]});
    if let Some(confirmed) = given.get("confirmed") {
        body["confirmed"] = confirmed.clone();
    }
    ctx.ask(Method::POST, "kuvo/artifacts/storage", Some(body))
        .await?;
    Ok(())
}
pub async fn act(ctx: &Context, at: &Value, action: &Value) -> Result<(), Refusal> {
    if at["id"] == "used" && action["id"] == "refresh" {
        ctx.settings.measurement.read(&ctx.settings.home, true);
        return Ok(());
    }
    if at["id"] == "logs" && action["id"] == "delete" {
        super::sizes::delete_logs(&ctx.settings.home).map_err(|e| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("They couldn't all be deleted: {e}")))?;
        ctx.settings.measurement.read(&ctx.settings.home, true);
        return Ok(());
    }
    if at["id"] == "old-sessions" && action["id"] == "clean-up" {
        // (As read: one used since, or changed meanwhile, is left.)
        for each in at["value"].as_array().into_iter().flatten() {
            let id = each["id"].as_str().ok_or_else(no_action)?;
            let menu = ctx.ask(Method::GET, &format!("kuvo/sessions/{}/actions", encoded(id)), None).await?;
            let mut was = each["was"].clone();
            if let Some(confirm) = menu["actions"].as_array().into_iter().flatten().find(|action| action["id"] == "delete").and_then(|action| action.get("confirm")) {
                was["confirm"] = confirm.clone();
            }
            match ctx.ask(Method::DELETE, &format!("kuvo/sessions/{}", encoded(id)), Some(json!({"was": was}))).await {
                Ok(_) => {}
                Err(refusal) if refusal.status() == StatusCode::CONFLICT => {}
                Err(refusal) => return Err(refusal),
            }
        }
        ctx.settings.measurement.read(&ctx.settings.home, true);
        return Ok(());
    }
    if at["id"] == "older-copies" && action["id"] == "clear" {
        ctx.ask(
            Method::POST,
            "kuvo/artifacts/storage/clear",
            Some(json!({"was":at["value"]})),
        )
        .await?;
        return Ok(());
    }
    Err(no_action())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_librarys_copies_are_said_with_their_limit() {
        assert_eq!(part_words(&json!("library"), 1_200_000_000), "1.2 GB of 5.4 GB");
        assert_eq!(part_words(&json!("browser"), 300_000_000), "300 MB");
    }
}

fn unmeasured_meter() -> Value {
    json!({"id":"used","title":"Measuring what Kuvo keeps…","kind":"meter","busy":"Measuring…","actions":[{"id":"refresh","title":"Refresh"}]})
}

#[cfg(test)]
mod reading_tests {
    use super::*;
    #[test]
    fn an_unmeasured_size_is_not_zero() {
        let meter = row(unmeasured_meter());
        assert_eq!(meter["busy"], "Measuring…");
        assert!(meter.get("value").is_none());
        assert!(meter.get("parts").is_none());
    }
}
