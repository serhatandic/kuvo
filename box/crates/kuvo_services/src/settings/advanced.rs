//! Advanced: this computer's settings file and logs (opened on the computer itself), its
//! diagnostics to copy (versions and what runs, never your names, files or sessions), and Reset
//! to Defaults for what these pages keep for it alone.

use super::pages::computer_title;
use super::*;

/// What Reset to Defaults takes away: the choices these pages keep for this computer alone.
const RESETS: [&str; 4] = [
    kuvo_store::new_sessions::FILE,
    "box/conversation-compaction.json",
    "box/clean-up.json",
    "box/agents-update-themselves.json",
];

/// A folder or file on this computer as an address its apps open.
fn address(path: &std::path::Path) -> Option<String> {
    url::Url::from_file_path(path).ok().map(String::from)
}

/// Whether the page is asked for by the app on this computer itself.
fn from_here(ctx: &Context) -> bool {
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

pub async fn read(ctx: &Context) -> Value {
    let title = computer_title(ctx).await;
    let where_ = match title.as_str() {
        "This Mac" => "this Mac".to_owned(),
        "This Computer" => "this computer".to_owned(),
        other => other.to_owned(),
    };
    let here = from_here(ctx);
    let opens = |id: &str, words: &str, path: &std::path::Path| match address(path) {
        Some(address) if here => json!({"id": id, "title": words, "opens": address}),
        _ => json!({"id": id, "title": words, "can": {"why": format!("Open it on {title} itself.")}}),
    };
    let settings_file = &ctx.settings.config_file;
    let logs = ctx.settings.home.join("run");
    let files = group("files", vec![
        json!({"id": "settings-file", "title": "Settings file", "line": crate::config::shown_root(settings_file), "kind": "actions",
            "actions": [opens("open", "Open Settings File", settings_file)]}),
        json!({"id": "logs-folder", "title": "Logs", "line": crate::config::shown_root(&logs), "kind": "actions",
            "actions": [opens("show", "Show Logs", &logs)]}),
    ]);
    let mut diagnosis = group("diagnostics", vec![json!({"id": "diagnostics", "title": "Diagnostics",
        "line": "Versions and what runs here, to send with a problem you report. Never your names, files or sessions.", "kind": "actions",
        "actions": [{"id": "copy", "title": "Copy Diagnostics", "copies": diagnostics(ctx).await}]})]);
    diagnosis["title"] = json!("When Something’s Wrong");
    let mut reset = group("reset", vec![json!({"id": "reset", "title": "Reset to defaults",
        "line": format!("What these pages keep for {where_} alone goes back to how it starts."), "kind": "actions",
        "actions": [{"id": "reset", "title": "Reset to Defaults…", "style": "destructive", "confirm": {
            "title": format!("Reset {where_}’s settings to their defaults?"),
            "body": "New sessions’ agent, thinking and mode, when conversations are summarized, Clean Up’s age and whether coding agents update themselves go back to how they start. Your sessions, sign-ins, keys, projects, worktrees and what’s the same on all your computers stay.",
            "button": "Reset"}}]})]);
    reset["title"] = json!("Reset");
    page("advanced", "Advanced", vec![files, diagnosis, reset])
}

pub async fn act(ctx: &Context, at: &Value, action: &Value) -> Result<(), Refusal> {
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
