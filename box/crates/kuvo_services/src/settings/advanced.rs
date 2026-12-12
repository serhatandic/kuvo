//! Advanced: this computer's logs, its
//! diagnostics to copy (versions and what runs, never your names, files or sessions), Reset
//! to Defaults for what these pages keep for it alone, and Remove Kuvo from it (`removal.rs`).

use super::pages::computer_title;
use super::*;
use kuvo_protocol::settings_pages::advanced;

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
    // (Remove Kuvo is named as its sheet names the computer.)
    let info = ctx.ask(Method::GET, "kuvo/info", None).await.unwrap_or_default();
    let where_ = super::pages::in_words(&title);
    let name = info["name"].as_str().filter(|name| !name.is_empty()).unwrap_or(where_.as_str()).to_owned();
    stamped(advanced::page(&advanced::Advanced {
        title: &title,
        name: &name,
        diagnostics: &diagnostics(ctx).await,
        logs_denied: (!may_read_logs(ctx)).then_some(DENIED),
        rented: kuvo_setup::leaving::rented(&ctx.settings.home),
    }))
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
