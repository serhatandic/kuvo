//! This computer's settings and the resident's existing restart/update routes.
use super::pages::computer_title;
use super::*;
use kuvo_agents::program_updates::notices::agents_update_themselves;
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
    let name = info["name"].as_str().unwrap_or("this computer");
    let where_ = super::pages::in_words(&title);
    let mac = info["kind"] == "mac";
    let known_running = info["engineState"].as_str().map(|state| state != "stopped");
    let running = known_running == Some(true);
    let working = working.ok().and_then(Result::ok).and_then(|v| v["working"].as_u64()).map(|n| n != 0);
    let stops = match working {
        Some(true) => format!("Agents are at work on {where_} now: what they’re doing stops."),
        Some(false) => format!("Nothing is at work on {where_} now."),
        None => format!("What agents are doing on {where_} now stops."),
    };
    let mut state = json!({"id":"state","title":if running{"Running"}else{"Not running"},"kind":"actions","value":running,"line":if !running{"OpenCode isn’t running here. Other coding agents can still work."}else if mac{"Kuvo Helper keeps it running, and starts it at login."}else{"It runs whether or not an app is open."},"actions":[{"id":"restart","title":"Restart…","confirm":{"title":format!("Restart Kuvo on {where_}?"),"body":format!("{stops} Kuvo is back in a moment."),"button":"Restart"}}]});
    if known_running.is_none() {
        state = json!({"id":"state","title":"Kuvo’s state couldn’t be read","kind":"status","tone":"warning"});
    }
    if !running {
        state["tone"] = json!("warning");
    }
    // A Mac's Kuvo, run by Kuvo Helper, stops until it next starts; only on the Mac itself.
    if mac && let Some(actions) = state["actions"].as_array_mut() {
        let mut stop = json!({"id":"stop","title":"Stop Kuvo Here…","style":"destructive","confirm":{
            "title":format!("Stop Kuvo on {where_}?"),
            "body":format!("{stops} Your other computers and devices can’t reach {where_} until Kuvo Helper starts it again, at your next login. Your sessions, settings and files stay."),
            "button":"Stop Kuvo"}});
        if !from_here(ctx) {
            stop = json!({"id":"stop","title":"Stop Kuvo Here…","can":{"why":format!("Stop it on {name} itself.")}});
        }
        actions.push(stop);
    }
    let update = update.unwrap_or_default();
    let version = update["version"]
        .as_str()
        .map(|v| format!("Kuvo Code {v}"))
        .unwrap_or_else(|| "Kuvo Code".into());
    let mut version_row = json!({"id":"version","title":version,"kind":"status"});
    if update.is_null() {
        version_row["line"] = json!("Updates couldn’t be read just now.");
        version_row["tone"] = json!("warning");
    } else if let Some(updating) = update["updating"].as_str() {
        version_row["line"] = json!(if updating == "checking" {
            "Looking for a newer version."
        } else {
            "Getting the release ready."
        });
        version_row["busy"] = json!(if updating == "checking" {
            "Checking…"
        } else {
            "Updating…"
        });
    } else if update["setUp"] != true || update["blocked"].is_string() {
        version_row["line"] = json!(
            update["blocked"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Updates aren’t set up for {where_} yet."))
        );
    } else {
        let main = setup.is_ok_and(|setup| setup["you"]["role"] != "member");
        version_row["line"] = json!(if update["last"]["result"] == "failed" {
            update["last"]["message"]
                .as_str()
                .unwrap_or("This computer updates with your setup.")
        } else {
            "This computer updates with your setup."
        });
        version_row["kind"] = json!(if main { "actions" } else { "status" });
        if let Some(v) = update.get("version") {
            version_row["value"] = v.clone();
        }
        version_row["actions"] = if main {
            json!([{"id":"update","title":"Update Now"}])
        } else {
            json!([])
        };
    }
    let reach = format!("Your other computers reach {where_}, end to end encrypted.");
    let devices = if info.is_null() {
        json!({"id":"devices","title":"Let my devices connect","kind":"status","value":"Couldn’t be read","tone":"warning"})
    } else if mac {
        match mac_devices(&ctx.settings.home) {
            Some(on) => json!({"id":"devices","title":"Let my devices connect","line":reach,"kind":"switch","value":on,"can":{"why":format!("Change it in Kuvo Code on {name}.")}}),
            None => json!({"id":"devices","title":"Let my devices connect","line":reach,"kind":"switch","value":false,"can":{"why":"This copy of Kuvo has no relay for your devices to connect through."}}),
        }
    } else {
        json!({"id":"devices","title":"Let my devices connect","line":format!("{reach} A computer you added always lets them in."),"kind":"status","value":"On"})
    };
    let mut agents = group(
        "agents",
        vec![
            json!({"id":"agents-update","title":"Update coding agents automatically","kind":"switch","value":agents_update_themselves(&ctx.settings.home),"can":true,"line":"Off: each agent keeps its version until you update it in Accounts. On: agents update themselves as they run."}),
        ],
    );
    agents["title"] = json!("Coding Agents");
    let mut computer = group("computer", vec![state, version_row, devices]);
    computer["title"] = json!("Kuvo Code");
    let mut groups = vec![computer];
    // A Mac's box keeps its Mac awake while agents work, unless you turn it off.
    let work_failed = work.is_err();
    let work = work.unwrap_or_default();
    if let Some(on) = work["keepsAwake"].as_bool() {
        let line = if work["awakeNow"] == true {
            "Awake now: agents are at work. The display can still sleep."
        } else {
            "Only while agents work. The display can still sleep."
        };
        let mut rows = vec![json!({"id":"keep-awake","title":format!("Keep {where_} awake while agents work"),"line":line,"kind":"switch","value":on,"can":true})];
        // (A laptop's: on battery too, or only while it's plugged in.)
        if let Some(battery) = work["awakeOnBattery"].as_bool() {
            let mut also = json!({"id":"awake-on-battery","title":"Also on battery","line":"Off: only while it’s plugged in.","kind":"switch","value":battery,"can":true});
            if !on {
                also["can"] = json!({"why":"Keep it awake while agents work first."});
            }
            rows.push(also);
        }
        let mut awake = group("awake", rows);
        awake["title"] = json!("While Agents Work");
        groups.push(awake);
    }
    if work_failed {
        let mut card = group("awake", vec![json!({"id":"keep-awake","title":"Couldn’t read in time","kind":"status","tone":"warning"})]);
        card["title"] = json!("While Agents Work");
        groups.push(card);
    }
    groups.push(agents);
    if let Ok(permissions) = permissions
        && permissions["applies"] == true
    {
        let helper = permissions["name"].as_str().unwrap_or("Kuvo Helper");
        let here = from_here(ctx);
        let mut rows = Vec::new();
        for each in permissions["list"].as_array().into_iter().flatten() {
            let id = each["id"].as_str().unwrap_or_default();
            let line = each["line"].as_str().unwrap_or_default();
            let mut row = json!({"id":format!("allows-{id}"),"title":each["name"],"line":line,"kind":"status","value":"Allowed"});
            if each["allowed"] == false {
                row["tone"] = json!("warning");
                row["kind"] = json!("actions");
                row["value"] = json!("Not allowed");
                row["line"] = json!(match id {
                    "screenRecording" => "Not allowed. Agents can’t look at the screen.",
                    "accessibility" => "Not allowed. Agents can’t click or type in other apps.",
                    "fullDiskAccess" =>
                        "Not allowed. Agents may be blocked from opening protected files.",
                    _ => line,
                });
                let action = if here {
                    json!({"id":format!("open-{id}"),"title":"Open System Settings","opens":each["settings"]})
                } else {
                    json!({"id":format!("open-{id}"),"title":"Open System Settings","can":{"why":format!("Open it on {name} itself.")}})
                };
                row["actions"] = json!([action]);
            } else if each["allowed"] != true {
                row["value"] = json!("Not known yet");
                row["line"] = json!(
                    format!(
                        "{} {line}",
                        each["unknownLine"].as_str().unwrap_or_default()
                    )
                    .trim()
                );
            }
            rows.push(row);
        }
        let mut card = group("macos", rows);
        card["title"] = json!(format!("What macOS Allows {helper}"));
        card["note"] = json!(format!(
            "{helper} is the program your agents run under. Only you allow these, in System Settings."
        ));
        groups.push(card);
    }
    page("computer", &title, groups)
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
