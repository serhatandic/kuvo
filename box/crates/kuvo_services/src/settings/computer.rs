//! This computer's settings and the resident's existing restart/update routes.
use super::pages::computer_title;
use super::*;
use kuvo_agents::program_updates::notices::agents_update_themselves;
use kuvo_protocol::settings_pages::computer::{self, AtScreen, Computer, Devices};
use kuvo_store::files;
use crate::mac_permissions::{self, Screen};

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
    let here = from_here(ctx);
    // (Asked from elsewhere, a pane opens on this Mac's own screen: whose it is says if it can.)
    let asks_screen = !here && permissions.as_ref().is_some_and(|permissions| permissions["applies"] == true);
    let screen = if asks_screen { ctx.settings.screen.at_screen() } else { None };
    stamped(computer::page(&Computer {
        title: &title,
        name: info["name"].as_str().unwrap_or("this computer"),
        mac,
        here,
        running: info["engineState"].as_str().map(|state| state != "stopped"),
        working: working.ok().and_then(Result::ok).and_then(|at| at["working"].as_u64()).map(|n| n != 0),
        update: &update,
        main: setup.is_ok_and(|setup| setup["you"]["role"] != "member"),
        devices,
        agents_update: agents_update_themselves(&ctx.settings.home),
        work: work.as_ref(),
        permissions: permissions.as_ref(),
        screen,
        opened: &opened_now(&ctx.settings.opened, asks_screen.then_some(screen)),
    }))
}

/// The permissions whose System Settings pane was opened on this Mac's screen from another
/// computer, and when.
pub(super) type Opened = std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>;

/// How long a row says its pane was opened on this Mac, once it was opened from elsewhere.
const SAYS_OPENED: Duration = Duration::from_secs(10 * 60);

/// Those still to be said, given who is at the screen now (`seen`; none: not looked at): once
/// you aren't there, what was opened may be gone, and nothing is said of it on your return.
fn opened_now(opened: &Opened, seen: Option<Option<AtScreen>>) -> Vec<String> {
    let mut opened = opened.lock().expect("opened panes");
    let gone = seen.is_some_and(|at| at != Some(AtScreen::You));
    opened.retain(|_, when| !gone && when.elapsed() < SAYS_OPENED);
    opened.keys().cloned().collect()
}

/// Opens the pane for `id` on this Mac's screen (`open_on_screen`) and keeps whether it opened:
/// one that didn't leaves no earlier success to be said.
fn open_and_keep(screen: &dyn Screen, opened: &Opened, permissions: &Value, id: &str, name: &str) -> Result<(), Refusal> {
    let result = open_on_screen(screen, permissions, id, name);
    let mut opened = opened.lock().expect("opened panes");
    match &result {
        Ok(()) => opened.insert(id.to_owned(), std::time::Instant::now()),
        Err(_) => opened.remove(id),
    };
    result
}

/// Opens the System Settings pane where `id` is allowed on this Mac's own screen: only a pane
/// of a permission that applies here, from its fixed address, and only once this account is
/// known to be at the screen. Turning it on stays the person's, in macOS.
fn open_on_screen(screen: &dyn Screen, permissions: &Value, id: &str, name: &str) -> Result<(), Refusal> {
    let applies = permissions["applies"] == true
        && permissions["list"].as_array().into_iter().flatten().any(|each| each["id"] == id);
    let pane = mac_permissions::pane(id).filter(|_| applies).ok_or_else(|| {
        refused(StatusCode::CONFLICT, format!("This permission doesn’t apply to Kuvo on {name}."))
    })?;
    match screen.at_screen() {
        Some(AtScreen::Nobody) => return Err(refused(StatusCode::CONFLICT, computer::nobody_at(name))),
        Some(AtScreen::Someone) => return Err(refused(StatusCode::CONFLICT, computer::someone_at(name))),
        None => return Err(refused(StatusCode::CONFLICT, computer::screen_unknown(name, id))),
        Some(AtScreen::You) => {}
    }
    screen.open(pane).map_err(|error| {
        eprintln!("System Settings didn't open for {id}: {error}");
        refused(StatusCode::BAD_GATEWAY, computer::not_opened(name, id))
    })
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
        let (settings, id) = (ctx.settings.clone(), id.to_owned());
        tokio::task::spawn_blocking(move || open_and_keep(&*settings.screen, &settings.opened, &permissions, &id, &name))
            .await
            .map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "System Settings couldn’t be opened. Try again."))??;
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
    use super::{AtScreen, Computer, Devices, Opened, Screen, computer, mac_devices, mac_permissions, open_and_keep, open_on_screen, opened_now};
    use http::StatusCode;
    use serde_json::{Value, json};
    use std::path::Path;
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

    /// Who is at the screen now, as a test changes it.
    struct ChangingScreen {
        at: Mutex<Option<AtScreen>>,
        opened: Mutex<Vec<String>>,
    }
    impl Screen for ChangingScreen {
        fn at_screen(&self) -> Option<AtScreen> {
            *self.at.lock().unwrap()
        }
        fn open(&self, address: &str) -> std::io::Result<()> {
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

    /// The rows of mini-local's "What macOS Allows" card, as its page is made.
    fn allows(permissions: &Value, here: bool, screen: Option<AtScreen>, opened: &[&str]) -> Vec<Value> {
        let opened: Vec<String> = opened.iter().map(|id| (*id).to_owned()).collect();
        let update = json!({"version":"1.0.0","setUp":true});
        let page = computer::page(&Computer {
            title: if here { "This Mac" } else { "mini-local" },
            name: "mini-local",
            mac: true,
            here,
            running: Some(true),
            working: Some(false),
            update: &update,
            main: true,
            devices: Devices::Mac(Some(true)),
            agents_update: false,
            work: None,
            permissions: Some(permissions),
            screen,
            opened: &opened,
        });
        page["groups"].as_array().unwrap().iter().find(|group| group["id"] == "macos").unwrap()["rows"].as_array().unwrap().clone()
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
        let there = allows(&permissions, false, Some(AtScreen::You), &[]);
        for id in ["screenRecording", "accessibility", "fullDiskAccess"] {
            let action = &row(&there, id)["actions"][0];
            assert_eq!(action["id"], format!("open-{id}"));
            assert_eq!(action["title"], "Open System Settings");
            assert!(action.get("can").is_none() && action.get("opens").is_none(), "{action}");
        }
        assert_eq!(row(&there, "fullDiskAccess")["line"], "Not allowed. Agents may be blocked from opening protected files.");
        assert!(!json!(there).to_string().contains("itself"));

        let here = allows(&permissions, true, None, &[]);
        assert_eq!(
            row(&here, "fullDiskAccess")["actions"][0],
            json!({"id":"open-fullDiskAccess","title":"Open System Settings","opens":"x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles"})
        );
    }

    /// Opened, the row says where and what's left to do there, in macOS's words. Where System
    /// Settings can't open on that Mac (nobody or another account at its screen, or who's there
    /// isn't known), a row not allowed reads like one allowed: "Not allowed", its usual line, no
    /// warning and no button (#5772, Dec 12).
    #[test]
    fn where_settings_cant_open_there_the_row_only_says_not_allowed() {
        let permissions = json!({"applies":true,"name":"Kuvo Helper","known":true,"list":[
            {"id":"screenRecording","name":"Screen Recording","line":"For agents that look at the screen.","allowed":false,"settings":mac_permissions::pane("screenRecording").unwrap()},
            {"id":"accessibility","name":"Accessibility","line":"For agents that click and type in other apps.","allowed":true,"settings":mac_permissions::pane("accessibility").unwrap()},
            {"id":"fullDiskAccess","name":"Files","line":"For agents that open protected files.","allowed":false,"settings":mac_permissions::pane("fullDiskAccess").unwrap()},
        ]});
        let rows = allows(&permissions, false, Some(AtScreen::You), &["fullDiskAccess"]);
        assert_eq!(row(&rows, "fullDiskAccess")["line"], "System Settings opened on mini-local, at Privacy & Security › Full Disk Access. Turn on Kuvo Helper there, on its screen or through Screen Sharing.");
        assert_eq!(row(&rows, "screenRecording")["line"], "Not allowed. Agents can’t look at the screen.");
        assert_eq!(row(&rows, "screenRecording")["actions"][0]["title"], "Open System Settings");

        // (An earlier open is said by no one who isn't at the screen now.)
        for now in [Some(AtScreen::Nobody), Some(AtScreen::Someone), None] {
            for opened in [&[][..], &["fullDiskAccess"][..]] {
                let rows = allows(&permissions, false, now, opened);
                for (id, line) in [("screenRecording", "For agents that look at the screen."), ("fullDiskAccess", "For agents that open protected files.")] {
                    assert_eq!(row(&rows, id), &json!({"id":format!("allows-{id}"),"title":row(&rows, id)["title"],"line":line,"kind":"status","value":"Not allowed"}), "{now:?}");
                }
                assert_eq!(row(&rows, "accessibility")["value"], "Allowed");
                let said = json!(rows).to_string();
                assert!(!said.contains("System Settings") && !said.contains("signed in") && !said.contains("Another account"), "{said}");
            }
        }
        // This Mac's own app opens the pane itself, whoever the box sees at the screen.
        let here = allows(&permissions, true, Some(AtScreen::Nobody), &["fullDiskAccess"]);
        assert_eq!(row(&here, "fullDiskAccess")["line"], "Not allowed. Agents may be blocked from opening protected files.");
        assert_eq!(row(&here, "fullDiskAccess")["actions"][0]["opens"], mac_permissions::pane("fullDiskAccess").unwrap());
        // Not known whether it's allowed: said so, nothing offered.
        let unknown = json!({"applies":true,"name":"Kuvo Helper","known":false,"list":[{"id":"fullDiskAccess","name":"Files","line":"For agents that open protected files.","allowed":null,"unknownLine":"Kuvo Helper hasn’t said yet."}]});
        for (here, screen) in [(false, Some(AtScreen::You)), (false, Some(AtScreen::Nobody)), (true, None)] {
            let rows = allows(&unknown, here, screen, &[]);
            assert_eq!((rows[0]["value"].as_str(), rows[0].get("actions")), (Some("Not known yet"), None));
        }
    }

    /// Opened, then the person left that Mac's screen and came back: the pane may have closed with
    /// their session, so the row offers Open System Settings again rather than say it's open.
    #[test]
    fn coming_back_to_that_macs_screen_after_an_open_offers_it_again() {
        let mac = none_allowed(&["fullDiskAccess"]);
        for away in [Some(AtScreen::Nobody), Some(AtScreen::Someone), None] {
            let screen = ChangingScreen { at: Mutex::new(Some(AtScreen::You)), opened: Mutex::default() };
            let opened = Opened::default();
            assert!(open_and_keep(&screen, &opened, &mac, "fullDiskAccess", "mini-local").is_ok());
            assert_eq!(opened_now(&opened, Some(Some(AtScreen::You))), ["fullDiskAccess"]);
            // (Asked of this Mac's own app, the screen isn't looked at: nothing is forgotten.)
            assert_eq!(opened_now(&opened, None), ["fullDiskAccess"]);
            assert_eq!(row(&allows(&mac, false, away, &opened_now(&opened, Some(away)).iter().map(String::as_str).collect::<Vec<_>>()), "fullDiskAccess")["value"], "Not allowed");
            let back = opened_now(&opened, Some(Some(AtScreen::You)));
            assert!(back.is_empty(), "{away:?}");
            let rows = allows(&mac, false, Some(AtScreen::You), &[]);
            assert_eq!(row(&rows, "fullDiskAccess")["line"], "Not allowed. Agents may be blocked from opening protected files.");
            assert_eq!(row(&rows, "fullDiskAccess")["actions"][0]["title"], "Open System Settings");
        }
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

        // Who's at the screen can't be told: nothing opens, and it says where to find the pane.
        let unknown = FakeScreen::new(None);
        let refused = open_on_screen(&unknown, &mac, "fullDiskAccess", "mini-local").err().unwrap();
        assert_eq!(words(refused).await, (StatusCode::CONFLICT, "Kuvo couldn’t tell who is signed in on mini-local’s screen, so System Settings didn’t open there. Open it there, on its screen or through Screen Sharing, at Privacy & Security › Full Disk Access.".into()));
        assert!(unknown.opened().is_empty());

        // macOS didn't open it: where to find it there, not its error.
        let failing = FakeScreen { fails: true, ..FakeScreen::new(Some(AtScreen::You)) };
        let refused = open_on_screen(&failing, &mac, "screenRecording", "mini-local").err().unwrap();
        assert_eq!(words(refused).await, (StatusCode::BAD_GATEWAY, "System Settings couldn’t open on mini-local. Open it there, on its screen or through Screen Sharing, at Privacy & Security › Screen Recording.".into()));
    }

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
            screen: None,
            opened: &[],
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

    /// Opened, then tried again once nobody, or another account, is at the screen: the earlier
    /// open isn't kept to be said, and nothing more opens.
    #[test]
    fn a_refused_retry_leaves_no_earlier_success_to_be_said() {
        let mac = none_allowed(&["fullDiskAccess"]);
        for then in [Some(AtScreen::Nobody), Some(AtScreen::Someone), None] {
            let screen = ChangingScreen { at: Mutex::new(Some(AtScreen::You)), opened: Mutex::default() };
            let opened = Opened::default();
            assert!(open_and_keep(&screen, &opened, &mac, "fullDiskAccess", "mini-local").is_ok());
            assert_eq!(opened_now(&opened, None), ["fullDiskAccess"]);
            *screen.at.lock().unwrap() = then;
            assert!(open_and_keep(&screen, &opened, &mac, "fullDiskAccess", "mini-local").is_err());
            assert!(opened_now(&opened, None).is_empty(), "{then:?}");
            assert_eq!(screen.opened.lock().unwrap().len(), 1, "nothing more opened");
        }
    }
}
