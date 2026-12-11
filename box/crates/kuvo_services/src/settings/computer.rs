//! This computer's settings and the resident's existing restart/update routes.
use super::pages::computer_title;
use super::*;
use kuvo_agents::program_updates::notices::agents_update_themselves;
use kuvo_protocol::settings_pages::computer::{self, Computer, Devices};
use kuvo_store::files;

pub async fn read(ctx: &Context) -> Value {
    let (title, info, working, update, setup, work, permissions) = tokio::join!(
        computer_title(ctx),
        ctx.ask(Method::GET, "kuvo/info", None),
        tokio::time::timeout(Duration::from_secs(1), ctx.ask(Method::GET, "kuvo/box/at-work", None)),
        ctx.ask(Method::GET, "kuvo/update", None),
        ctx.ask(Method::GET, "kuvo/setup", None),
        ctx.ask(Method::GET, "kuvo/work/settings", None),
        ctx.ask(Method::GET, "kuvo/box/permissions", None)
    );
    let info = info.unwrap_or_default();
    let mac = info["kind"] == "mac";
    let devices = match () {
        _ if info.is_null() => Devices::Unread,
        _ if mac => Devices::Mac(mac_devices(&ctx.settings.home)),
        _ => Devices::Added,
    };
    let (update, work, permissions) = (update.unwrap_or_default(), work.ok(), permissions.ok());
    stamped(computer::page(&Computer {
        title: &title,
        name: info["name"].as_str().unwrap_or("this computer"),
        mac,
        here: from_here(ctx),
        running: info["engineState"].as_str().map(|state| state != "stopped"),
        working: working.ok().and_then(Result::ok).and_then(|at| at["working"].as_u64()).map(|n| n != 0),
        update: &update,
        main: setup.is_ok_and(|setup| setup["you"]["role"] != "member"),
        devices,
        agents_update: agents_update_themselves(&ctx.settings.home),
        work: work.as_ref(),
        permissions: permissions.as_ref(),
    }))
}

/// Whether a Mac lets your devices connect, as its app last said (`run/mac-link.json`: the
/// app keeps the relay and the switch, never `run/link.json`); none where it said nothing.
fn mac_devices(home: &std::path::Path) -> Option<bool> {
    let said: Value = serde_json::from_slice(&std::fs::read(home.join("run/mac-link.json")).ok()?).ok()?;
    said["relay"].as_str().filter(|relay| !relay.is_empty())?;
    said["phones"].as_bool()
}

/// Whether the page is asked for by the app on this computer itself.
fn from_here(ctx: &Context) -> bool {
    matches!(
        &ctx.request.caller,
        kuvo_server::Caller::Local(kuvo_server::Transport::Http {
            origin: kuvo_server::LocalOrigin::App,
            ..
        })
    )
}

pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    if at["id"] == "awake-on-battery" {
        let Some(on) = value.as_bool() else {
            return Err(bad("Say true or false."));
        };
        ctx.ask(Method::PATCH, "kuvo/work/settings", Some(json!({ "awakeOnBattery": on }))).await?;
        return Ok(());
    }
    if at["id"] == "keep-awake" {
        let Some(on) = value.as_bool() else {
            return Err(bad("Say true or false."));
        };
        ctx.ask(
            Method::PATCH,
            "kuvo/work/settings",
            Some(json!({ "keepsAwake": on })),
        )
        .await?;
        return Ok(());
    }
    if at["id"] != "agents-update" {
        return Err(bad("That isn't something to change."));
    }
    if value.as_bool().unwrap_or_default() != agents_update_themselves(&ctx.settings.home) {
        files::write_secret(
            &ctx.settings.home.join("box/agents-update-themselves.json"),
            &serde_json::to_vec(value).expect("boolean"),
        )
        .map_err(|e| {
            refused(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("It couldn't be saved: {e}"),
            )
        })?;
    }
    Ok(())
}
pub async fn act(ctx: &Context, at: &Value, action: &Value) -> Result<(), Refusal> {
    match (at["id"].as_str(), action["id"].as_str()) {
        (Some("state"), Some("restart")) => {
            ctx.ask(Method::POST, "kuvo/engine/restart", None).await?;
        }
        (Some("state"), Some("stop")) => {
            ctx.ask(Method::POST, "kuvo/box/stop", None).await?;
        }
        (Some("version"), Some("update")) => {
            ctx.ask(Method::POST, "kuvo/update", Some(json!({"now":true})))
                .await?;
        }
        _ => return Err(no_action()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::mac_devices;

    /// A Mac's switch is its app's: its relay and whether your devices connect are in what the
    /// app said, never in the link file (#5207).
    #[test]
    fn a_macs_devices_switch_is_what_its_app_said() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join("run")).unwrap();
        assert_eq!(mac_devices(home.path()), None, "no word from the app: no relay");
        let said = |phones: bool| serde_json::json!({"phones": phones, "relay": "wss://relay.example", "name": "Studio", "own": true});
        std::fs::write(home.path().join("run/mac-link.json"), said(true).to_string()).unwrap();
        assert_eq!(mac_devices(home.path()), Some(true));
        std::fs::write(home.path().join("run/mac-link.json"), said(false).to_string()).unwrap();
        assert_eq!(mac_devices(home.path()), Some(false));
    }
}
