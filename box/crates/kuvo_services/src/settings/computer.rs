//! This computer's settings and the resident's existing restart/update routes.
use super::*;
use kuvo_agents::program_updates::notices::agents_update_themselves;
use kuvo_protocol::settings_pages::computer::{self, AtScreen, Computer};
use kuvo_store::files;
use crate::mac_permissions::{self, Screen};

pub async fn read(ctx: &Context) -> Value {
    let (info, update, setup, work, permissions, approval, accounts) = tokio::join!(
        ctx.detail("kuvo/info"),
        ctx.detail("kuvo/update"),
        ctx.detail("kuvo/setup"),
        ctx.detail("kuvo/work/settings"),
        ctx.detail("kuvo/box/permissions"),
        ctx.detail("kuvo/approval"),
        ctx.detail("kuvo/accounts/catalog?layout=rows&passive=1")
    );
    let value = |answer: &Option<Result<Value, String>>| answer.clone().and_then(Result::ok);
    let info = value(&info).unwrap_or_default();
    let title = if from_here(ctx) { super::pages::local_title() } else { info["name"].as_str().unwrap_or("This Computer").to_owned() };
    let permissions_read = value(&permissions);
    let setup_read = value(&setup);
    // (Asked from elsewhere, a pane opens on this Mac's own screen: whose it is says if it can.)
    let asks_screen = !from_here(ctx) && permissions_read.as_ref().is_some_and(|permissions| permissions["applies"] == true);
    let screen = if asks_screen { ctx.settings.screen.at_screen() } else { None };
    let disk = super::storage::disk(ctx);
    // (What there is to win is worth looking at every worktree only where it's needed.)
    let done_with =
        if !ctx.searching && disk.as_ref().is_some_and(|disk| disk.almost_full) { super::storage::done_with(ctx).await } else { None };
    // (Not known whether there are others: it's kept here either way, and shown.)
    let alone = setup_read.as_ref().is_some_and(|setup| setup["computers"].as_array().is_none_or(|computers| computers.len() < 2));
    let others = (!alone).then(|| value(&approval).and_then(|approval| approval["otherComputers"].as_bool()).ok_or(()));
    let mut page = computer::page(&Computer {
        title: &title,
        name: info["name"].as_str().unwrap_or("this computer"),
        here: from_here(ctx),
        update: &value(&update).unwrap_or_default(),
        main: setup_read.is_some_and(|setup| setup["you"]["role"] != "member"),
        agents_update: agents_update_themselves(&ctx.settings.home),
        disk,
        done_with,
        work: value(&work).as_ref(),
        others,
        permissions: permissions_read.as_ref(),
        screen,
        opened: &opened_now(&ctx.settings.opened, asks_screen.then_some(screen)),
        idle: value(&accounts).as_ref().and_then(computer::no_agent),
    });
    // The same rows are used on a read, while it is pending and on a refusal.
    // Do not offer an update until this computer's role is known.
    for row in kuvo_protocol::settings_pages::rows_mut(&mut page) {
        let part = match row["id"].as_str() {
            Some("keep-awake") => &work,
            Some("other-computers") => &approval,
            Some("version") if matches!(update, Some(Ok(_))) => &setup,
            Some("version") => &update,
            _ => continue,
        };
        if !matches!(part, Some(Ok(_))) {
            *row = tabs::status(
                row["id"].as_str().unwrap(),
                row["title"].as_str().unwrap(),
                part.as_ref().and_then(|p| p.as_ref().err()).map(String::as_str),
            );
        }
    }
    for (id, title, part) in [("permissions", "System permissions", permissions), ("accounts", "Coding agents", accounts)] {
        if let Some(Err(why)) = part {
            page["groups"].as_array_mut().unwrap().push(json!({"id":id,"rows":[tabs::status(id,title,Some(&why))]}));
        }
    }
    // (What's beside its name or off Settings isn't on the page: an agent is told whose it is.)
    if ctx.for_agent
        && let Some(groups) = page["groups"].as_array_mut()
    {
        groups.push(computer::persons(kuvo_setup::leaving::rented(&ctx.settings.home)));
    }
    stamped(page)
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
fn open_and_keep(screen: &dyn Screen, opened: &Opened, permissions: &Value, id: &str, name: &str, here: bool) -> Result<(), Refusal> {
    let result = open_on_screen(screen, permissions, id, name, here);
    let mut opened = opened.lock().expect("opened panes");
    match &result {
        Ok(()) => opened.insert(id.to_owned(), std::time::Instant::now()),
        Err(_) => opened.remove(id),
    };
    result
}

/// Opens the System Settings pane where `id` is allowed on this Mac's own screen: only a pane
/// of a permission that applies here, from its fixed address, and only once this account is
/// known to be at the screen, as it is where this Mac's own app asks (`here`). Turning it on stays
/// the person's, in macOS.
fn open_on_screen(screen: &dyn Screen, permissions: &Value, id: &str, name: &str, here: bool) -> Result<(), Refusal> {
    let applies = permissions["applies"] == true
        && permissions["list"].as_array().into_iter().flatten().any(|each| each["id"] == id);
    let pane = mac_permissions::pane(id).filter(|_| applies).ok_or_else(|| {
        refused(StatusCode::CONFLICT, format!("This permission doesn’t apply to Kuvo on {name}."))
    })?;
    match if here { Some(AtScreen::You) } else { screen.at_screen() } {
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
    if at["id"] == "keep-awake" {
        let given = computer::awake_given(value).ok_or_else(|| bad("Pick one of its choices."))?;
        ctx.ask(Method::PATCH, "kuvo/work/settings", Some(given)).await?;
        return Ok(());
    }
    if at["id"] == "other-computers" {
        ctx.ask(Method::PATCH, "kuvo/approval", Some(json!({ "otherComputers": value }))).await?;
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
    if at["id"] == "before" {
        return everywhere::seen(ctx).await;
    }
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
        let (settings, id, here) = (ctx.settings.clone(), id.to_owned(), from_here(ctx));
        tokio::task::spawn_blocking(move || open_and_keep(&*settings.screen, &settings.opened, &permissions, &id, &name, here))
            .await
            .map_err(|_| refused(StatusCode::INTERNAL_SERVER_ERROR, "System Settings couldn’t be opened. Try again."))??;
        return Ok(());
    }
    match (at["id"].as_str(), action["id"].as_str()) {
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
    use super::{AtScreen, Computer, Opened, Screen, computer, mac_permissions, open_and_keep, open_on_screen, opened_now};
    use kuvo_protocol::settings_pages::storage::Disk;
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

    /// mini-local's page, with nothing out of the ordinary but what `change` makes of it.
    fn page<'a>(change: impl FnOnce(&mut Computer<'a>)) -> Value {
        static USUAL: std::sync::LazyLock<(Value, Value)> = std::sync::LazyLock::new(|| (json!({"version":"1.0.0","setUp":true}), json!({"keepsAwake":true,"awakeNow":false})));
        let mut computer = Computer {
            title: "mini-local",
            name: "mini-local",
            here: false,
            update: &USUAL.0,
            main: true,
            agents_update: false,
            disk: Some(Disk { free: 76_000_000_000, total: 494_000_000_000, almost_full: false }),
            done_with: None,
            work: Some(&USUAL.1),
            others: Some(Ok(true)),
            permissions: None,
            screen: None,
            opened: &[],
            idle: None,
        };
        change(&mut computer);
        computer::page(&computer)
    }

    fn group<'a>(page: &'a Value, id: &str) -> Vec<&'a Value> {
        page["groups"].as_array().unwrap().iter().find(|group| group["id"] == id).map(|group| group["rows"].as_array().unwrap().iter().collect()).unwrap_or_default()
    }

    /// The rows that say what macOS doesn't allow there.
    fn allows(permissions: &Value, here: bool, screen: Option<AtScreen>, opened: &[&str]) -> Vec<Value> {
        let opened: Vec<String> = opened.iter().map(|id| (*id).to_owned()).collect();
        let page = page(|computer| (computer.here, computer.permissions, computer.screen, computer.opened) = (here, Some(permissions), screen, &opened));
        group(&page, "macos").into_iter().cloned().collect()
    }

    fn row<'a>(rows: &'a [Value], id: &str) -> &'a Value {
        rows.iter().find(|row| row["id"] == format!("allows-{id}")).unwrap()
    }

    async fn words(refusal: kuvo_server::Refusal) -> (StatusCode, String) {
        (refusal.status(), super::super::pages::said(refusal, "").await)
    }

    /// All well, the page is three rows and what's updated: nothing about what macOS allows, what runs,
    /// or your other computers where there are none.
    #[test]
    fn all_well_the_page_says_only_what_can_be_changed() {
        let made = page(|_| {});
        assert!(group(&made, "macos").is_empty());
        let ids = |made: &Value| group(made, "computer").iter().map(|row| row["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(ids(&made), ["storage", "keep-awake", "other-computers"]);
        assert_eq!(group(&made, "computer")[0], &json!({"id":"storage","title":"Storage","kind":"open","section":"storage","line":"76 GB free"}));
        assert_eq!(ids(&page(|computer| computer.others = None)), ["storage", "keep-awake"]);
        // (Kuvo keeps only a Mac awake.)
        let linux = json!({"projectsFolder":null});
        assert_eq!(ids(&page(|computer| computer.work = Some(&linux))), ["storage", "other-computers"]);
        // What couldn't be read is said so, and offers nothing.
        let unread = page(|computer| (computer.disk, computer.work, computer.others) = (None, None, Some(Err(()))));
        assert_eq!(ids(&unread), ["storage", "keep-awake", "other-computers"]);
        assert_eq!(group(&unread, "computer")[0]["line"], "Kuvo couldn’t ask how much is free.");
        for row in &group(&unread, "computer")[1..] {
            assert_eq!((row["kind"].as_str(), row["value"].as_str(), row.get("can")), (Some("status"), Some("Couldn’t be read"), None));
        }
    }

    /// Where no coding agent can work, that comes first, with the way to sign one in; one that couldn't
    /// be checked may well be signed in, so then nothing is said.
    #[test]
    fn only_a_computer_certain_to_have_no_agent_signed_in_says_so() {
        use computer::{NoAgent, no_agent};
        let agent = |id: &str, state: &str| json!({"id":id,"state":state,"section":"codingAgents"});
        let catalog = |agents: Vec<Value>, engine: Vec<Value>| json!({"agents":agents,"engine":engine});
        let out = || vec![agent("opencode-agent", "signedOut"), agent("claude-code", "signedOut"), agent("codex-cli", "ended"), agent("cursor", "notInstalled")];
        assert_eq!(no_agent(&catalog(out(), vec![json!({"id":"openai","state":"signedOut"}), json!({"id":"github-work-queue","state":"signedIn"})])), Some(NoAgent::SignedOut));
        assert_eq!(no_agent(&catalog(vec![agent("codex-cli", "notInstalled"), agent("antigravity", "notInstalled")], vec![])), Some(NoAgent::NotInstalled));
        for one in ["signedIn", "unchecked", "of a newer Kuvo"] {
            let mut agents = out();
            agents.push(agent("antigravity", one));
            assert_eq!(no_agent(&catalog(agents, vec![])), None, "{one}");
        }
        assert_eq!(no_agent(&catalog(out(), vec![json!({"id":"openai","state":"signedIn"})])), None);
        assert_eq!(no_agent(&json!({"agents":[],"engine":[]})), None);
        assert_eq!(no_agent(&json!({"agents":out(),"engine":[],"agentsDown":{"message":"Starting"}})), None);
        // (OpenCode's providers are only known while it runs: they matter where it's installed.)
        let down = |agents: Vec<Value>| json!({"agents":agents,"engine":[],"engineDown":{"reason":"notRunning"}});
        assert_eq!(no_agent(&down(out())), None);
        assert_eq!(no_agent(&down(vec![agent("opencode-agent", "notInstalled"), agent("codex-cli", "signedOut")])), Some(NoAgent::SignedOut));

        let said = page(|computer| computer.idle = Some(NoAgent::SignedOut));
        let row = group(&said, "agents")[0].clone();
        assert_eq!((row["title"].as_str(), row["line"].as_str()), (Some("Agents can’t work on mini-local yet"), Some("Sign in to a coding agent there.")));
        assert_eq!((row["section"].as_str(), row["actions"][0]["title"].as_str()), (Some("accounts"), Some("Sign In…")));
        assert!(group(&page(|_| {}), "agents").is_empty());
    }

    #[test]
    fn an_almost_full_disk_says_what_there_is_to_win() {
        let low = |done| group(&page(|computer| {
            computer.disk = Some(Disk { free: 3_000_000_000, total: 494_000_000_000, almost_full: true });
            computer.done_with = done;
        }), "computer")[0].clone();
        assert_eq!(low(Some(13_300_000_000))["line"], "Only 3 GB free. Worktrees you’re done with take 13.3 GB.");
        assert_eq!(low(Some(13_300_000_000))["actions"][0]["title"], "Make Room");
        for nothing in [None, Some(0)] {
            assert_eq!((low(nothing)["line"].as_str(), low(nothing)["tone"].as_str()), (Some("Only 3 GB free."), Some("warning")));
        }
    }

    #[test]
    fn a_mac_with_a_battery_has_three_ways_to_stay_awake() {
        let shown = |on: bool, battery: bool| {
            let work = json!({"keepsAwake":on,"awakeOnBattery":battery,"awakeNow":false});
            group(&page(|computer| computer.work = Some(&work)), "computer")[1].clone()
        };
        assert_eq!(shown(true, false)["kind"], "choice");
        assert_eq!(shown(true, false)["choices"].as_array().unwrap().iter().map(|choice| choice["title"].as_str().unwrap()).collect::<Vec<_>>(), ["Off", "When plugged in", "Always"]);
        for (on, battery, id) in [(true, false, "plugged-in"), (true, true, "always"), (false, true, "never"), (false, false, "never")] {
            assert_eq!(shown(on, battery)["value"], id);
        }
    }

    /// What macOS doesn't allow is said by what it stops, with a button only where the pane it opens can
    /// be seen (#5772); with nobody there, by where to find it. What's allowed isn't said, nor what isn't known.
    #[test]
    fn what_macos_stops_is_said_with_the_way_on_that_works_there() {
        let permissions = json!({"applies":true,"name":"Kuvo Helper","known":true,"list":[
            {"id":"screenRecording","name":"Screen Recording","allowed":false},
            {"id":"accessibility","name":"Accessibility","allowed":true},
            {"id":"fullDiskAccess","name":"Files","allowed":false},
        ]});
        for (here, screen) in [(false, Some(AtScreen::You)), (true, None)] {
            let rows = allows(&permissions, here, screen, &["fullDiskAccess"]);
            assert_eq!(rows.len(), 2);
            assert_eq!((row(&rows, "screenRecording")["title"].as_str(), row(&rows, "screenRecording")["line"].as_str()), (Some("macOS hides the screen from agents"), Some("Allow it if you want agents to see the screen.")));
            assert_eq!(row(&rows, "screenRecording")["actions"], json!([{"id":"open-screenRecording","title":"Allow…","busyWords":"Opening…"}]));
            assert_eq!(row(&rows, "fullDiskAccess")["actions"][0]["title"], "Open Again");
            assert_eq!(row(&rows, "fullDiskAccess")["line"], if here { "Turn on Kuvo Helper in Full Disk Access. This line goes once you have." } else { "Turn on Kuvo Helper in Full Disk Access. System Settings is open on mini-local’s screen." });
        }
        for (now, who) in [(Some(AtScreen::Nobody), "Nobody is signed in at mini-local. "), (Some(AtScreen::Someone), "Someone else is signed in at mini-local. "), (None, "")] {
            let rows = allows(&permissions, false, now, &["fullDiskAccess"]);
            assert_eq!(row(&rows, "screenRecording")["line"], format!("{who}Do this there or by Screen Sharing: System Settings › Privacy & Security › Screen Recording."));
            assert!(rows.iter().all(|row| row["kind"] == "status" && row.get("actions").is_none()), "{now:?}");
        }
        let unknown = json!({"applies":true,"name":"Kuvo Helper","known":false,"list":[{"id":"fullDiskAccess","name":"Files","allowed":null}]});
        assert!(allows(&unknown, true, None, &[]).is_empty());
        assert!(allows(&json!({"applies":false,"list":[{"id":"fullDiskAccess","allowed":false}]}), true, None, &[]).is_empty());
    }

    /// Opened, then the person left that Mac's screen and came back: the pane may have closed with
    /// their session, so the row offers Open System Settings again rather than say it's open.
    #[test]
    fn coming_back_to_that_macs_screen_after_an_open_offers_it_again() {
        let mac = none_allowed(&["fullDiskAccess"]);
        for away in [Some(AtScreen::Nobody), Some(AtScreen::Someone), None] {
            let screen = ChangingScreen { at: Mutex::new(Some(AtScreen::You)), opened: Mutex::default() };
            let opened = Opened::default();
            assert!(open_and_keep(&screen, &opened, &mac, "fullDiskAccess", "mini-local", false).is_ok());
            assert_eq!(opened_now(&opened, Some(Some(AtScreen::You))), ["fullDiskAccess"]);
            // (Asked of this Mac's own app, the screen isn't looked at: nothing is forgotten.)
            assert_eq!(opened_now(&opened, None), ["fullDiskAccess"]);
            assert_eq!(row(&allows(&mac, false, away, &opened_now(&opened, Some(away)).iter().map(String::as_str).collect::<Vec<_>>()), "fullDiskAccess")["kind"], "status");
            let back = opened_now(&opened, Some(Some(AtScreen::You)));
            assert!(back.is_empty(), "{away:?}");
            let rows = allows(&mac, false, Some(AtScreen::You), &[]);
            assert_eq!(row(&rows, "fullDiskAccess")["line"], "Allow it if you want agents to open every folder.");
            assert_eq!(row(&rows, "fullDiskAccess")["actions"][0]["title"], "Allow…");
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
            assert!(open_on_screen(&screen, &mac, id, "mini-local", false).is_ok());
            assert_eq!(screen.opened(), [pane]);
        }
        // A machine's helper has only Files; nothing else, and nothing made up, opens.
        let machine = none_allowed(&["fullDiskAccess"]);
        let screen = FakeScreen::new(Some(AtScreen::You));
        for id in ["screenRecording", "x-apple.systempreferences:elsewhere", "../open"] {
            let refused = open_on_screen(&screen, &machine, id, "mini-local", false).err().unwrap();
            assert_eq!(words(refused).await, (StatusCode::CONFLICT, "This permission doesn’t apply to Kuvo on mini-local.".into()));
        }
        assert!(open_on_screen(&screen, &json!({"applies":false,"list":[]}), "fullDiskAccess", "mini-local", false).is_err());
        assert!(screen.opened().is_empty());

        // (Asked by this Mac's own app, whoever is at it is the person who asks.)
        let own = FakeScreen::new(None);
        assert!(open_on_screen(&own, &mac, "accessibility", "mini-local", true).is_ok());
        assert_eq!(own.opened().len(), 1);

        let nobody = FakeScreen::new(Some(AtScreen::Nobody));
        let refused = open_on_screen(&nobody, &mac, "fullDiskAccess", "mini-local", false).err().unwrap();
        assert_eq!(words(refused).await, (StatusCode::CONFLICT, "Nobody is signed in on mini-local’s screen, so System Settings can’t open there yet. Sign in on its screen or through Screen Sharing first.".into()));
        let someone = FakeScreen::new(Some(AtScreen::Someone));
        let refused = open_on_screen(&someone, &mac, "accessibility", "mini-local", false).err().unwrap();
        assert!(words(refused).await.1.starts_with("Another account is using mini-local’s screen"));
        assert!(nobody.opened().is_empty() && someone.opened().is_empty());

        // Who's at the screen can't be told: nothing opens, and it says where to find the pane.
        let unknown = FakeScreen::new(None);
        let refused = open_on_screen(&unknown, &mac, "fullDiskAccess", "mini-local", false).err().unwrap();
        assert_eq!(words(refused).await, (StatusCode::CONFLICT, "Kuvo couldn’t tell who is signed in on mini-local’s screen, so System Settings didn’t open there. Open it there, on its screen or through Screen Sharing, at Privacy & Security › Full Disk Access.".into()));
        assert!(unknown.opened().is_empty());

        // macOS didn't open it: where to find it there, not its error.
        let failing = FakeScreen { fails: true, ..FakeScreen::new(Some(AtScreen::You)) };
        let refused = open_on_screen(&failing, &mac, "screenRecording", "mini-local", false).err().unwrap();
        assert_eq!(words(refused).await, (StatusCode::BAD_GATEWAY, "System Settings couldn’t open on mini-local. Open it there, on its screen or through Screen Sharing, at Privacy & Security › Screen Recording.".into()));
    }

    /// Opened, then tried again once nobody, or another account, is at the screen: the earlier
    /// open isn't kept to be said, and nothing more opens.
    #[test]
    fn a_refused_retry_leaves_no_earlier_success_to_be_said() {
        let mac = none_allowed(&["fullDiskAccess"]);
        for then in [Some(AtScreen::Nobody), Some(AtScreen::Someone), None] {
            let screen = ChangingScreen { at: Mutex::new(Some(AtScreen::You)), opened: Mutex::default() };
            let opened = Opened::default();
            assert!(open_and_keep(&screen, &opened, &mac, "fullDiskAccess", "mini-local", false).is_ok());
            assert_eq!(opened_now(&opened, None), ["fullDiskAccess"]);
            *screen.at.lock().unwrap() = then;
            assert!(open_and_keep(&screen, &opened, &mac, "fullDiskAccess", "mini-local", false).is_err());
            assert!(opened_now(&opened, None).is_empty(), "{then:?}");
            assert_eq!(screen.opened.lock().unwrap().len(), 1, "nothing more opened");
        }
    }
}
