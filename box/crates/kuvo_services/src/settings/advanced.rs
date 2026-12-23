//! Advanced: this computer's logs, and its diagnostics to copy (versions and what runs, never your
//! names, files or sessions).

use super::*;
use kuvo_protocol::settings_pages::advanced;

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

async fn diagnostics(ctx: &Context) -> Result<Value, Refusal> {
    let info = ctx.ask(Method::GET, "kuvo/info", None).await?;
    let update = ctx.ask(Method::GET, "kuvo/update", None).await?;
    let setup = ctx.ask(Method::GET, "kuvo/setup", None).await?;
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
    Ok(Value::String(
        [
            format!("Kuvo {}", update["version"].as_str().unwrap_or("(version not known)")),
            format!("{} · {} {}", if info["kind"] == "mac" { "Mac" } else { "Machine" }, std::env::consts::OS, std::env::consts::ARCH),
            format!("Box: Rust, {features} features"),
            format!("Engine: {}", if engine { "running" } else { "not running" }),
            format!("Setup: {role}"),
        ]
        .join("\n"),
    ))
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
    let read = ctx.deferred("diagnostics", |ctx| async move { diagnostics(&ctx).await }).await;
    let mut page = advanced::page(&advanced::Advanced {
        diagnostics: read.as_ref().and_then(|a| a.as_ref().ok()).and_then(Value::as_str).unwrap_or_default(),
        logs_denied: (!may_read_logs(ctx)).then_some(DENIED),
    });
    if !matches!(read, Some(Ok(_)))
        && let Some(row) = kuvo_protocol::settings_pages::rows_mut(&mut page).find(|row| row["id"] == "diagnostics")
    {
        let problem = read.and_then(Result::err);
        *row = tabs::status("diagnostics", "Diagnostics", problem.as_deref());
    }
    stamped(page)
}
