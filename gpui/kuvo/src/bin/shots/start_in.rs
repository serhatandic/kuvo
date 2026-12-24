//! Start in, where a new session starts: every project of every computer in one list, with 3, 40
//! and 300 of them, and each state it can be in (`start-in-<state>`, light and dark).

use gpui::{AppContext as _, HeadlessAppContext, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, Window, px, size};
use kuvo::Workspace;
use kuvo::stand_in::{Replies, StandIn};
use kuvo_box::BoxClient;
use kuvo_box::models::StartIn;
use kuvo_ui::{Appearance, Theme};
use std::time::{Duration, Instant};

/// A state, its window, and what's typed in it.
type Shot = (&'static str, (f32, f32), &'static str);

const SIZE: (f32, f32) = (1280., 820.);
const HOUR: f64 = 3_600_000.;
const WEBSITE: &str = "/Users/sam/Projects/website";

const SHOTS: &[Shot] = &[
    ("3", SIZE, ""),
    ("40", SIZE, ""),
    ("300", SIZE, ""),
    ("300-top", SIZE, ""),
    ("300-find", SIZE, "shop"),
    ("300-none", SIZE, "zebra"),
    ("away", SIZE, ""),
    ("300-away-find", SIZE, "shop"),
    ("same-name", SIZE, "website"),
    ("one-computer", SIZE, ""),
    ("no-projects", SIZE, ""),
    ("no-project", SIZE, ""),
    ("narrow", (620., 820.), ""),
    ("short", (1280., 480.), ""),
    ("sheet", SIZE, ""),
    ("made", SIZE, ""),
    ("there", SIZE, ""),
];

const WHAT: &[&str] = &[
    "Shop", "Bakery", "Choir", "Garden", "Library", "Harbour", "Museum", "Orchard", "Cinema", "Weather", "Bicycle", "Festival", "Pottery", "Trail", "Ferry", "Market", "Theatre", "Island", "Lantern", "Meadow",
    "Atlas", "Beacon", "Canyon", "Delta", "Ember", "Fable", "Glacier", "Heron", "Juniper", "Kite", "Lagoon", "Maple", "Nectar", "Otter", "Pebble", "Quarry", "Raven", "Saffron", "Tundra", "Umbra", "Violet", "Willow", "Yonder", "Zephyr", "Comet",
];
const PART: &[&str] = &["Website", "App", "API", "Newsletter", "Booking", "Dashboard", "Docs"];

/// `count` made-up projects on `on`, in folders under `home`, from the `from`th on.
fn fill(on: &StandIn, home: &str, from: usize, count: usize) {
    for at in from..from + count {
        let name = format!("{} {}", WHAT[at % WHAT.len()], PART[at / WHAT.len() % PART.len()]);
        let folder = name.to_lowercase().replace(' ', "-");
        on.add_project(&format!("{home}/{folder}"), &name);
    }
}

fn boxes(state: &str) -> StandIn {
    if state == "no-projects" {
        return StandIn::empty(Replies::Never);
    }
    let mac = StandIn::at(Replies::Never, super::NOW);
    if state == "one-computer" {
        return mac;
    }
    mac.share_setup_lists();
    let mini = mac.peer_box("key_devbox").expect("its peer");
    mini.set_computer_name("studio-mini");
    mini.add_project("/Users/sam/Projects/recipes", "Recipes");
    let lab = || {
        let lab = StandIn::empty(Replies::Never);
        lab.set_elsewhere(true);
        lab.set_computer_name("lab");
        mac.add_peer("key_lab", lab.clone());
        lab
    };
    match state {
        "40" | "narrow" | "short" => {
            fill(&mac, "/Users/sam/Projects", 0, 14);
            fill(&mini, "/Users/sam/Projects", 14, 13);
            fill(&lab(), "/home/sam", 27, 9);
        }
        _ if state.starts_with("300") => {
            fill(&mac, "/Users/sam/Projects", 0, 100);
            fill(&mini, "/Users/sam/Projects", 92, 100);
            fill(&lab(), "/home/sam", 184, 94);
        }
        "same-name" => {
            mac.add_project("/Users/sam/old/website", "Website");
            mini.add_project("/Users/sam/Projects/website", "Website");
        }
        _ => {}
    }
    if state.contains("away") {
        mac.setup_away("key_devbox", super::NOW - 3. * HOUR, false);
    }
    mac
}

pub fn shots(cx: &mut HeadlessAppContext, only: &[String], out: &std::path::Path) -> anyhow::Result<()> {
    for (state, (width, height), typed) in SHOTS {
        let slug = format!("start-in-{state}");
        if !only.is_empty() && !only.contains(&slug) {
            continue;
        }
        for appearance in [Appearance::Light, Appearance::Dark] {
            cx.update(|cx| Theme::set_appearance(appearance, cx));
            let client = BoxClient::new(boxes(state));
            let window = cx.open_window(size(px(*width), px(*height)), |window, cx| cx.new(|cx| Workspace::new(client, false, window, cx)))?;
            let with = |cx: &mut HeadlessAppContext, does: &mut dyn FnMut(&mut Workspace, &mut Window, &mut gpui::Context<Workspace>)| -> anyhow::Result<()> {
                cx.update_window(window.into(), |root, window, cx| root.downcast::<Workspace>().expect("the workspace").update(cx, |workspace, cx| does(workspace, window, cx)))?;
                cx.run_until_parked();
                Ok(())
            };
            with(cx, &mut |workspace, window, cx| {
                workspace.set_now(super::NOW, cx);
                workspace.read_at_once(cx);
                workspace.read_bots_at_once(cx);
                workspace.skip_first_run(cx);
                workspace.new_session(None, window, cx);
            })?;
            with(cx, &mut |workspace, _, cx| match *state {
                "no-projects" => {}
                "no-project" => workspace.pick_place(StartIn::Chat, cx),
                "300" => drop(workspace.pick_project("key_devbox:/Users/sam/Projects/harbour-api", cx)),
                "there" => drop(workspace.pick_project("key_devbox:/Users/sam/Projects/recipes", cx)),
                _ => drop(workspace.pick_project(WEBSITE, cx)),
            })?;
            match *state {
                "sheet" | "made" => {
                    with(cx, &mut |workspace, window, cx| {
                        workspace.add_project(window, cx);
                        let sheet = workspace.create_project().expect("its sheet").clone();
                        sheet.update(cx, |sheet, cx| sheet.add_folder("/Users/sam/Projects/garden-planner".into(), cx));
                        if *state == "made" {
                            sheet.update(cx, |sheet, cx| sheet.create(cx));
                        }
                    })?;
                }
                "there" => {}
                _ => {
                    cx.update(|cx| cx.set_global(kuvo::shot_points::ShotPoints::default()));
                    cx.update_window(window.into(), |_, window, _| window.refresh())?;
                    cx.capture_screenshot(window.into())?;
                    let position = cx.update(|cx| cx.global::<kuvo::shot_points::ShotPoints>().0.borrow().get("project-chip").copied()).expect("the project's name is drawn").center();
                    cx.update(|cx| drop(cx.remove_global::<kuvo::shot_points::ShotPoints>()));
                    let pressed = Instant::now();
                    cx.update_window(window.into(), |_, window, cx| {
                        window.dispatch_event(PlatformInput::MouseDown(MouseDownEvent { position, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1, first_mouse: false }), cx);
                        window.dispatch_event(PlatformInput::MouseUp(MouseUpEvent { position, button: MouseButton::Left, modifiers: Modifiers::default(), click_count: 1 }), cx);
                    })?;
                    cx.run_until_parked();
                    println!("{slug}: open after {:?} (this build isn't optimized)", pressed.elapsed());
                    for key in typed.chars() {
                        cx.update_window(window.into(), |_, window, cx| window.dispatch_keystroke(gpui::Keystroke { key: key.to_string(), key_char: Some(key.to_string()), modifiers: Modifiers::default() }, cx))?;
                        cx.run_until_parked();
                    }
                }
            }
            cx.advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            for _ in 0..2 {
                cx.update_window(window.into(), |_, window, _| window.refresh())?;
                cx.capture_screenshot(window.into())?;
            }
            let image = cx.capture_screenshot(window.into())?;
            let name = format!("screens-{slug}-{}.png", appearance.slug());
            image.save(out.join(&name))?;
            println!("{name}: {}x{}", image.width(), image.height());
            cx.update_window(window.into(), |_, window, _| window.remove_window())?;
            cx.run_until_parked();
        }
    }
    Ok(())
}
