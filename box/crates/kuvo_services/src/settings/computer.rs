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
    let devices = match info["kind"].as_str() {
        Some("mac") => Devices::Mac(mac_devices(&ctx.settings.home)),
        Some("machine") => Devices::Added,
        _ => Devices::Unread,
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

/// The old Mac app or migration may have saved a preference. It has no freshness
/// signal and says nothing about a desktop app being present or a live connection.
fn mac_devices(home: &std::path::Path) -> Option<bool> {
    let said: Value = serde_json::from_slice(&std::fs::read(home.join("run/mac-link.json")).ok()?).ok()?;
    let relay = url::Url::parse(said["relay"].as_str()?).ok()?;
    if !matches!(relay.scheme(), "ws" | "wss") {
        return None;
    }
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
    use super::{Computer, Devices, computer, mac_devices};
    use serde_json::{Value, json};
    use std::path::Path;

    fn overview_devices(home: &Path, here: bool) -> Value {
        let page = computer::page(&Computer {
            title: if here { "This Mac" } else { "Studio" },
            name: "Studio",
            mac: true,
            here,
            running: Some(true),
            working: None,
            update: &Value::Null,
            main: false,
            devices: Devices::Mac(mac_devices(home)),
            agents_update: false,
            work: None,
            permissions: None,
        });
        page["groups"][0]["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == "devices")
            .unwrap()
            .clone()
    }

    #[test]
    fn a_remote_mac_can_have_a_saved_setting_without_an_app() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        std::fs::create_dir(&run).unwrap();
        // A helper can keep running long after the app that wrote this file is gone.
        std::fs::write(run.join("app.json"), r#"{"at":1,"desktop":"/Missing.app"}"#).unwrap();
        for on in [true, false] {
            let saved =
                json!({"phones": on, "relay": "wss://relay.example", "own": true, "app": "0.8.0"});
            std::fs::write(run.join("mac-link.json"), saved.to_string()).unwrap();
            let remote = overview_devices(home.path(), false);
            assert_eq!(remote["kind"], "status");
            assert_eq!(
                remote["value"],
                if on {
                    "On when saved"
                } else {
                    "Off when saved"
                }
            );
            assert!(remote.get("can").is_none() && remote.get("actions").is_none());
            assert_eq!(
                remote["line"],
                "You can’t change this setting here. Check Computers to see if Studio is connected."
            );

            let local = overview_devices(home.path(), true);
            assert_eq!(local["kind"], "switch");
            assert_eq!(local["value"], on);
            assert_eq!(local["can"]["why"], "You can’t change this setting here.");
            assert_eq!(
                local["line"],
                "This switch shows the last saved setting. Check Computers to see which computers are connected."
            );
        }
    }

    #[test]
    fn a_mac_without_a_readable_setting_never_shows_off() {
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        std::fs::create_dir(&run).unwrap();
        std::fs::write(run.join("link.json"), r#"{"phones":false}"#).unwrap();
        for saved in [
            None,
            Some("{"),
            Some(r#"{"phones":false,"relay":"bad"}"#),
            Some(r#"{"phones":true,"relay":""}"#),
            Some(r#"{"phones":"false","relay":"wss://relay.example"}"#),
            Some(r#"{"relay":"wss://relay.example"}"#),
        ] {
            if let Some(saved) = saved {
                std::fs::write(run.join("mac-link.json"), saved).unwrap();
            }
            for here in [true, false] {
                let row = overview_devices(home.path(), here);
                assert_eq!(row["kind"], "status");
                assert_eq!(row["value"], "Unknown");
                assert!(row.get("can").is_none() && row.get("actions").is_none());
            }
        }
    }
}
