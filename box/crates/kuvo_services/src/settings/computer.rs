//! This computer's settings and the resident's existing restart/update routes.
use super::pages::computer_title;
use super::*;
use kuvo_agents::program_updates::notices::agents_update_themselves;
use kuvo_store::files;
use crate::mac_permissions::{self, AtScreen, Screen};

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
        // (Asked from elsewhere, the pane opens on this Mac's own screen: whose it is says if it can.)
        let screen = if here { None } else { ctx.settings.screen.at_screen() };
        let opened = |id: &str| still_open(&ctx.settings.opened, id);
        let rows = permission_rows(&permissions, here, name, screen, &opened);
        let mut card = group("macos", rows);
        card["title"] = json!(format!("What macOS Allows {helper}"));
        card["note"] = json!(format!(
            "{helper} is the program your agents run under. Only you allow these, in System Settings."
        ));
        groups.push(card);
    }
    page("computer", &title, groups)
}

/// The permissions whose System Settings pane was opened on this Mac's screen from another
/// computer, and when.
pub(super) type Opened = std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>;

/// How long a row says its pane was opened on this Mac, once it was opened from elsewhere.
const STILL_OPEN: Duration = Duration::from_secs(10 * 60);

fn still_open(opened: &Opened, id: &str) -> bool {
    opened
        .lock()
        .expect("opened panes")
        .get(id)
        .is_some_and(|when| when.elapsed() < STILL_OPEN)
}

/// What macOS allows the helper, a row each (`kuvo/box/permissions`). One not allowed opens its
/// System Settings pane: this computer's app opens it itself; asked from anywhere else, this Mac
/// opens it on its own screen (`open_on_screen`), and the row says what's left to do there.
fn permission_rows(
    permissions: &Value,
    here: bool,
    name: &str,
    screen: Option<AtScreen>,
    opened: &dyn Fn(&str) -> bool,
) -> Vec<Value> {
    let helper = permissions["name"].as_str().unwrap_or("Kuvo Helper");
    let mut rows = Vec::new();
    for each in permissions["list"].as_array().into_iter().flatten() {
        let id = each["id"].as_str().unwrap_or_default();
        let line = each["line"].as_str().unwrap_or_default();
        let mut row = json!({"id":format!("allows-{id}"),"title":each["name"],"line":line,"kind":"status","value":"Allowed"});
        if each["allowed"] == false {
            row["tone"] = json!("warning");
            row["kind"] = json!("actions");
            row["value"] = json!("Not allowed");
            let not = match id {
                "screenRecording" => "Not allowed. Agents can’t look at the screen.",
                "accessibility" => "Not allowed. Agents can’t click or type in other apps.",
                "fullDiskAccess" => "Not allowed. Agents may be blocked from opening protected files.",
                _ => line,
            };
            row["line"] = json!(match screen {
                _ if here => not.to_owned(),
                _ if opened(id) => format!("System Settings opened on {name}, at Privacy & Security › {}. Turn on {helper} there, on its screen or through Screen Sharing.", pane_words(id)),
                Some(AtScreen::Nobody) => format!("{not} {}", nobody_at(name)),
                Some(AtScreen::Someone) => format!("{not} {}", someone_at(name)),
                Some(AtScreen::You) | None => not.to_owned(),
            });
            let action = if here {
                json!({"id":format!("open-{id}"),"title":"Open System Settings","opens":each["settings"]})
            } else {
                json!({"id":format!("open-{id}"),"title":"Open System Settings","busyWords":"Opening System Settings…"})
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
    rows
}

fn nobody_at(name: &str) -> String {
    format!("Nobody is signed in on {name}’s screen, so System Settings can’t open there yet. Sign in on its screen or through Screen Sharing first.")
}

fn someone_at(name: &str) -> String {
    format!("Another account is using {name}’s screen, so System Settings can’t open there for you. Switch to yours on its screen or through Screen Sharing first.")
}

/// Opens the System Settings pane where `id` is allowed on this Mac's own screen: only a pane
/// of a permission that applies here, from its fixed address, and only for the account at the
/// screen. Turning it on stays the person's, in macOS.
fn open_on_screen(screen: &dyn Screen, permissions: &Value, id: &str, name: &str) -> Result<(), Refusal> {
    let applies = permissions["applies"] == true
        && permissions["list"].as_array().into_iter().flatten().any(|each| each["id"] == id);
    let pane = mac_permissions::pane(id).filter(|_| applies).ok_or_else(|| {
        refused(StatusCode::CONFLICT, format!("This permission doesn’t apply to Kuvo on {name}."))
    })?;
    match screen.at_screen() {
        Some(AtScreen::Nobody) => return Err(refused(StatusCode::CONFLICT, nobody_at(name))),
        Some(AtScreen::Someone) => return Err(refused(StatusCode::CONFLICT, someone_at(name))),
        Some(AtScreen::You) | None => {}
    }
    screen.open(pane).map_err(|error| {
        eprintln!("System Settings didn't open for {id}: {error}");
        refused(
            StatusCode::BAD_GATEWAY,
            format!("System Settings couldn’t open on {name}. Open it there, on its screen or through Screen Sharing, at Privacy & Security › {}.", pane_words(id)),
        )
    })
}

/// Where in Privacy & Security a permission is, in macOS's words.
fn pane_words(id: &str) -> &'static str {
    match id {
        "screenRecording" => "Screen Recording",
        "accessibility" => "Accessibility",
        _ => "Full Disk Access",
    }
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
    if let (Some(row), Some(asked)) = (at["id"].as_str(), action["id"].as_str())
        && let Some(id) = asked.strip_prefix("open-")
        && row.strip_prefix("allows-") == Some(id)
    {
        let (info, permissions) = tokio::join!(
            ctx.ask(Method::GET, "kuvo/info", None),
            ctx.ask(Method::GET, "kuvo/box/permissions", None)
        );
        let name = info.unwrap_or_default()["name"].as_str().unwrap_or("this Mac").to_owned();
        let permissions = permissions?;
        let (screen, id) = (ctx.settings.screen.clone(), id.to_owned());
        let kept = id.clone();
        tokio::task::spawn_blocking(move || open_on_screen(&*screen, &permissions, &id, &name))
            .await
            .map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "System Settings couldn’t be opened. Try again."))??;
        ctx.settings.opened.lock().expect("opened panes").insert(kept, std::time::Instant::now());
        return Ok(());
    }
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
    use super::{AtScreen, Screen, mac_devices, mac_permissions, open_on_screen, permission_rows};
    use http::StatusCode;
    use serde_json::{Value, json};
    use std::sync::Mutex;

    /// This Mac's screen as a test has it: who's at it, and what was opened on it.
    struct FakeScreen {
        at: Option<AtScreen>,
        fails: bool,
        opened: Mutex<Vec<String>>,
    }
    impl FakeScreen {
        fn new(at: Option<AtScreen>) -> Self {
            Self { at, fails: false, opened: Mutex::default() }
        }
        fn opened(&self) -> Vec<String> {
            self.opened.lock().unwrap().clone()
        }
    }
    impl Screen for FakeScreen {
        fn at_screen(&self) -> Option<AtScreen> {
            self.at
        }
        fn open(&self, address: &str) -> std::io::Result<()> {
            if self.fails {
                return Err(std::io::Error::other("LSOpenURLsWithRole() failed with error -10810"));
            }
            self.opened.lock().unwrap().push(address.into());
            Ok(())
        }
    }

    /// What `kuvo/box/permissions` says on a Mac that allows none of `ids`.
    fn none_allowed(ids: &[&str]) -> Value {
        let list: Vec<Value> = ids
            .iter()
            .map(|id| json!({"id":id,"name":id,"line":"For agents.","allowed":false,"settings":mac_permissions::pane(id).unwrap(),"byHand":true,"byHandLine":"","unknownLine":"","asks":true}))
            .collect();
        json!({"applies":true,"name":"Kuvo Helper","known":true,"list":list})
    }

    fn row<'a>(rows: &'a [Value], id: &str) -> &'a Value {
        rows.iter().find(|row| row["id"] == format!("allows-{id}")).unwrap()
    }

    async fn words(refusal: kuvo_server::Refusal) -> (StatusCode, String) {
        (refusal.status(), super::super::pages::said(refusal, "").await)
    }

    /// From another computer, Open System Settings is something mini-local does: it isn't a dead
    /// end telling you to open it on a Mac that has no Kuvo window (#5772). This Mac's own app
    /// still opens the pane itself.
    #[test]
    fn open_system_settings_from_another_computer_is_done_by_that_mac() {
        let permissions = none_allowed(&["screenRecording", "accessibility", "fullDiskAccess"]);
        let never = |_: &str| false;
        let there = permission_rows(&permissions, false, "mini-local", Some(AtScreen::You), &never);
        for id in ["screenRecording", "accessibility", "fullDiskAccess"] {
            let action = &row(&there, id)["actions"][0];
            assert_eq!(action["id"], format!("open-{id}"));
            assert_eq!(action["title"], "Open System Settings");
            assert!(action.get("can").is_none() && action.get("opens").is_none(), "{action}");
        }
        assert_eq!(row(&there, "fullDiskAccess")["line"], "Not allowed. Agents may be blocked from opening protected files.");
        assert!(!json!(there).to_string().contains("itself"));

        let here = permission_rows(&permissions, true, "mini-local", None, &never);
        assert_eq!(
            row(&here, "fullDiskAccess")["actions"][0],
            json!({"id":"open-fullDiskAccess","title":"Open System Settings","opens":"x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles"})
        );
    }

    /// Opened, the row says where and what's left to do there, in macOS's words. With nobody at
    /// that Mac's screen, or another account at it, the row says so and how to go on.
    #[test]
    fn the_row_says_what_is_left_on_that_mac_and_when_nobody_is_at_its_screen() {
        let permissions = none_allowed(&["screenRecording", "fullDiskAccess"]);
        let files = |id: &str| id == "fullDiskAccess";
        let rows = permission_rows(&permissions, false, "mini-local", Some(AtScreen::You), &files);
        assert_eq!(row(&rows, "fullDiskAccess")["line"], "System Settings opened on mini-local, at Privacy & Security › Full Disk Access. Turn on Kuvo Helper there, on its screen or through Screen Sharing.");
        assert_eq!(row(&rows, "screenRecording")["line"], "Not allowed. Agents can’t look at the screen.");

        let never = |_: &str| false;
        let nobody = permission_rows(&permissions, false, "mini-local", Some(AtScreen::Nobody), &never);
        assert_eq!(row(&nobody, "fullDiskAccess")["line"], "Not allowed. Agents may be blocked from opening protected files. Nobody is signed in on mini-local’s screen, so System Settings can’t open there yet. Sign in on its screen or through Screen Sharing first.");
        assert!(row(&nobody, "fullDiskAccess")["actions"][0].get("can").is_none(), "the button stays, to try once someone signs in");
        let someone = permission_rows(&permissions, false, "mini-local", Some(AtScreen::Someone), &never);
        assert!(row(&someone, "screenRecording")["line"].as_str().unwrap().ends_with("Another account is using mini-local’s screen, so System Settings can’t open there for you. Switch to yours on its screen or through Screen Sharing first."));
        // (This Mac's own app: the screen is its own.)
        let here = permission_rows(&permissions, true, "mini-local", Some(AtScreen::Nobody), &files);
        assert_eq!(row(&here, "fullDiskAccess")["line"], "Not allowed. Agents may be blocked from opening protected files.");
    }

    /// Only the fixed pane of a permission that applies here opens, and only for the account at
    /// the screen; nothing opens otherwise, each with plain words.
    #[tokio::test]
    async fn only_a_permissions_own_pane_opens_and_only_for_whoever_is_at_the_screen() {
        let mac = none_allowed(&["screenRecording", "accessibility", "fullDiskAccess"]);
        for (id, pane) in [
            ("fullDiskAccess", "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles"),
            ("screenRecording", "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"),
            ("accessibility", "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"),
        ] {
            let screen = FakeScreen::new(Some(AtScreen::You));
            assert!(open_on_screen(&screen, &mac, id, "mini-local").is_ok());
            assert_eq!(screen.opened(), [pane]);
        }
        // A machine's helper has only Files; nothing else, and nothing made up, opens.
        let machine = none_allowed(&["fullDiskAccess"]);
        let screen = FakeScreen::new(Some(AtScreen::You));
        for id in ["screenRecording", "x-apple.systempreferences:elsewhere", "../open"] {
            let refused = open_on_screen(&screen, &machine, id, "mini-local").err().unwrap();
            assert_eq!(words(refused).await, (StatusCode::CONFLICT, "This permission doesn’t apply to Kuvo on mini-local.".into()));
        }
        assert!(open_on_screen(&screen, &json!({"applies":false,"list":[]}), "fullDiskAccess", "mini-local").is_err());
        assert!(screen.opened().is_empty());

        let nobody = FakeScreen::new(Some(AtScreen::Nobody));
        let refused = open_on_screen(&nobody, &mac, "fullDiskAccess", "mini-local").err().unwrap();
        assert_eq!(words(refused).await, (StatusCode::CONFLICT, "Nobody is signed in on mini-local’s screen, so System Settings can’t open there yet. Sign in on its screen or through Screen Sharing first.".into()));
        let someone = FakeScreen::new(Some(AtScreen::Someone));
        let refused = open_on_screen(&someone, &mac, "accessibility", "mini-local").err().unwrap();
        assert!(words(refused).await.1.starts_with("Another account is using mini-local’s screen"));
        assert!(nobody.opened().is_empty() && someone.opened().is_empty());

        // macOS didn't open it: where to find it there, not its error.
        let failing = FakeScreen { fails: true, ..FakeScreen::new(None) };
        let refused = open_on_screen(&failing, &mac, "screenRecording", "mini-local").err().unwrap();
        assert_eq!(words(refused).await, (StatusCode::BAD_GATEWAY, "System Settings couldn’t open on mini-local. Open it there, on its screen or through Screen Sharing, at Privacy & Security › Screen Recording.".into()));
    }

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
