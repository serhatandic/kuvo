//! Advanced: this computer's logs, its
//! diagnostics to copy (versions and what runs, never your names, files or sessions), Reset
//! to Defaults for what these pages keep for it alone, and Remove Kuvo from it (`removal.rs`).

use super::pages::computer_title;
use super::*;

/// What Reset to Defaults takes away: the choices these pages keep for this computer alone.
const RESETS: [&str; 6] = [
    kuvo_store::new_sessions::FILE,
    "box/conversation-compaction.json",
    kuvo_agents::session_view::BOTS_FILE,
    kuvo_agents::session_view::SESSIONS_FILE,
    "box/clean-up.json",
    "box/agents-update-themselves.json",
];

/// A folder or file on this computer as an address its apps open.
pub(super) fn address(path: &std::path::Path) -> Option<String> {
    url::Url::from_file_path(path).ok().map(String::from)
}

/// Whether the page is asked for by the app on this computer itself.
pub(super) fn from_here(ctx: &Context) -> bool {
    matches!(
        &ctx.request.caller,
        kuvo_server::Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::App, .. })
    )
}

async fn diagnostics(ctx: &Context) -> String {
    let info = ctx.ask(Method::GET, "kuvo/info", None).await.unwrap_or_default();
    let update = ctx.ask(Method::GET, "kuvo/update", None).await.unwrap_or_default();
    let setup = ctx.ask(Method::GET, "kuvo/setup", None).await.unwrap_or_default();
    let engine = std::fs::read(ctx.settings.home.join("run/engine.json"))
        .ok()
        .and_then(|v| serde_json::from_slice::<Value>(&v).ok())
        .is_some_and(|v| v["port"].as_u64().is_some_and(|p| p > 0));
    let computers = setup["computers"].as_array().map_or(0, Vec::len);
    let role = match setup["you"]["role"].as_str() {
        Some("member") => format!("one of {computers} computers"),
        _ if computers > 1 => format!("the main computer of {computers}"),
        _ => "on its own".to_owned(),
    };
    let features = info["features"].as_array().map_or(0, Vec::len);
    [
        format!("Kuvo Code {}", update["version"].as_str().unwrap_or("(version not known)")),
        format!("{} · {} {}", if info["kind"] == "mac" { "Mac" } else { "Machine" }, std::env::consts::OS, std::env::consts::ARCH),
        format!("Box: Rust, {features} features"),
        format!("Engine: {}", if engine { "running" } else { "not running" }),
        format!("Setup: {role}"),
    ]
    .join("\n")
}

const DENIED: &str = "Only the Kuvo desktop app on this computer or a paired computer can read these logs.";

fn may_read_logs(ctx: &Context) -> bool {
    from_here(ctx) || ctx.request.caller.pairing().is_some_and(|p| p.desktop && p.is_current())
}

/// The same snapshot is shown and saved. Never list run/ or accept a path from the request.
/// Keep even very long lines bounded and the whole snapshot inside the text viewer's limit.
fn snapshot(folder: &std::path::Path) -> std::io::Result<String> {
    use std::io::{ErrorKind, Read, Seek, SeekFrom};

    const BYTES: u64 = 32 * 1024;
    let mut result = String::new();
    for name in ["serve.log", "keeper.log", "keeper-updates.log"] {
        let mut file = match kuvo_os::files::open_payload_in(folder, name) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let start = file.metadata()?.len().saturating_sub(BYTES);
        file.seek(SeekFrom::Start(start))?;
        let mut bytes = Vec::new();
        file.take(BYTES).read_to_end(&mut bytes)?;
        if bytes.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(&bytes);
        let cut = text.rmatch_indices('\n').nth(900).map_or(0, |(at, _)| at + 1);
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(name);
        result.push('\n');
        if start != 0 || cut != 0 {
            result.push_str("[Earlier text omitted]\n");
        }
        result.push_str(&text[cut..]);
        if !result.ends_with('\n') {
            result.push('\n');
        }
    }
    Ok(result)
}

pub(super) async fn logs(ctx: &Context) -> Result<String, Refusal> {
    if !may_read_logs(ctx) {
        return Err(refused(StatusCode::FORBIDDEN, DENIED));
    }
    let folder = ctx.settings.home.join("run");
    let logs = tokio::task::spawn_blocking(move || snapshot(&folder))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| refused(StatusCode::FORBIDDEN, "Kuvo couldn’t safely read the logs on this computer."))?;
    if logs.is_empty() {
        return Err(missing("Kuvo hasn’t written any logs on this computer yet."));
    }
    Ok(logs)
}

pub async fn read(ctx: &Context) -> Value {
    let title = computer_title(ctx).await;
    let where_ = super::pages::in_words(&title);
    let mut show = json!({"id": "show", "title": "Show Logs", "busyWords": "Reading logs…"});
    if !may_read_logs(ctx) {
        show["can"] = json!({"why": DENIED});
    }
    let mut diagnosis = group("diagnostics", vec![
        json!({"id": "diagnostics", "title": "Diagnostics",
            "line": "Versions and what runs here, to send with a problem you report. Never your names, files or sessions.", "kind": "actions",
            "actions": [{"id": "copy", "title": "Copy", "copies": diagnostics(ctx).await}]}),
        json!({"id": "logs-folder", "title": "Logs", "line": "Recent Kuvo logs. Check for private details before sharing.", "kind": "actions",
            "actions": [show]}),
    ]);
    diagnosis["title"] = json!("When Something’s Wrong");
    let mut reset = group("reset", vec![json!({"id": "reset", "title": "Reset to defaults",
        "line": format!("What these pages keep for {where_} alone goes back to how it starts."), "kind": "actions",
        "actions": [{"id": "reset", "title": "Reset to Defaults…", "style": "destructive", "confirm": {
            "title": format!("Reset {where_}’s settings to their defaults?"),
            "body": "New sessions’ agent, thinking and mode, when conversations are summarized, Clean Up’s age and whether coding agents update themselves go back to how they start. Your sessions, sign-ins, keys, projects, worktrees and what’s the same on all your computers stay.",
            "button": "Reset"}}]})]);
    reset["title"] = json!("Reset");
    // (A client opens Remove Kuvo's sheet for it, which this box describes: `kuvo/removal`;
    // named as the sheet names it.)
    let info = ctx.ask(Method::GET, "kuvo/info", None).await.unwrap_or_default();
    let name = info["name"].as_str().filter(|name| !name.is_empty()).unwrap_or(where_.as_str()).to_owned();
    let remove = leaving_group(&name, kuvo_setup::leaving::rented(&ctx.settings.home));
    page("advanced", "Advanced", vec![diagnosis, reset, remove])
}

/// How Kuvo leaves this computer, last on the tab: Remove Kuvo (a sheet the client opens, which
/// this box describes: `kuvo/removal`, named as the sheet names it), or on a rented sandbox,
/// which is never removed, Cancel Sandbox… (its cancel and export, on its page in Computers).
fn leaving_group(name: &str, rented: bool) -> Value {
    if rented {
        let mut cancel = group("cancel-sandbox", vec![json!({"id": "cancel-sandbox", "title": "Cancel Sandbox…",
            "line": "It keeps working until the end of what you paid for, then it and everything on it are deleted. You can export its data first.",
            "kind": "actions",
            "actions": [{"id": "cancel-sandbox", "title": "Cancel Sandbox…", "style": "destructive", "sheet": "cancel-sandbox"}]})]);
        cancel["title"] = json!("Sandbox");
        return cancel;
    }
    let mut remove = group("remove-kuvo", vec![json!({"id": "remove-kuvo", "title": format!("Take Kuvo off {name}"),
        "line": "Keep its data for a reinstall, or erase it all. Your project folders and your own coding agents are never touched.",
        "kind": "actions",
        "actions": [{"id": "remove-kuvo", "title": "Remove Kuvo…", "style": "destructive", "sheet": "remove-kuvo"}]})]);
    remove["title"] = json!("Remove Kuvo");
    remove
}

pub async fn act(ctx: &Context, at: &Value, action: &Value) -> Result<(), Refusal> {
    // (An app that doesn't open these sheets asks for them here.)
    if at["id"] == "remove-kuvo" {
        return Err(refused(StatusCode::CONFLICT, "Update Kuvo Code to remove Kuvo from a computer."));
    }
    if at["id"] == "cancel-sandbox" {
        return Err(refused(StatusCode::CONFLICT, kuvo_setup::leaving::RENTED));
    }
    if at["id"] != "reset" || action["id"] != "reset" {
        return Err(no_action());
    }
    let home = &ctx.settings.home;
    for file in RESETS {
        match std::fs::remove_file(home.join(file)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(refused(StatusCode::INTERNAL_SERVER_ERROR, format!("They couldn't all be reset: {error}")));
            }
            _ => {}
        }
    }
    // (The mode new sessions start in: the approvals keep it, beside what you confirmed.)
    kuvo_store::new_sessions::forget_mode(home)
        .map_err(|error| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("They couldn't all be reset: {error}")))?;
    // (A Mac kept awake while agents work, as it starts.)
    let work = ctx.ask(Method::GET, "kuvo/work/settings", None).await.unwrap_or_default();
    if work["keepsAwake"] == false {
        ctx.ask(Method::PATCH, "kuvo/work/settings", Some(json!({"keepsAwake": true}))).await?;
    }
    Ok(())
}

#[cfg(test)]
mod leaving_tests {
    use super::*;

    /// A rented sandbox's tab offers Cancel Sandbox…, in exactly those words, and never Remove
    /// Kuvo; any other computer's offers Remove Kuvo.
    #[test]
    fn a_rented_sandbox_offers_cancel_sandbox_never_remove_kuvo() {
        let rented = leaving_group("Sandbox", true).to_string();
        assert!(rented.contains("\"sheet\":\"cancel-sandbox\"") && rented.contains("\"title\":\"Cancel Sandbox…\""), "{rented}");
        assert!(!rented.contains("remove-kuvo") && !rented.contains("Cancel Sandbox\"") && !rented.contains("Cancel Sandbox?"), "{rented}");
        let own = leaving_group("devbox", false).to_string();
        assert!(own.contains("\"sheet\":\"remove-kuvo\"") && !own.contains("cancel-sandbox"), "{own}");
    }
}
