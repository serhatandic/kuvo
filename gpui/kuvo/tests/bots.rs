//! The Bots area as someone uses it, against the stand-in box (nothing real is reached): a bot's
//! page (who it is, what it's doing, its sessions), its conversation, changing it through the
//! box's routes with the box's answer drawn after (the bot as it is now, an edit held for another
//! computer, or why not in the box's words), New Bot as the box offers it, and Delete asked first.
//! Clicks and keys go through the window as AppKit hands them on.

use gpui::{Bounds, Entity, Focusable, Modifiers, Pixels, TestAppContext, VisualTestContext, px, size};
use kuvo::area::Area;
use kuvo::bots::{BotsView, Sheet, Shown};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::workspace::Workspace;
use kuvo_box::{BoxClient, bots::BotChange};
use kuvo_ui::{Appearance, Theme};
use serde_json::{Value, json};

#[path = "bots/job.rs"]
mod job;
#[path = "bots/notes.rs"]
mod notes;

#[path = "bots/standing.rs"]
mod standing;

const NOW: f64 = 1_794_650_000_000.0;

fn open(cx: &mut TestAppContext, stand_in: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand_in);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(1600.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        // (As the app opens it: the keyboard is in the window.)
        window.focus(&workspace.focus_handle(cx), cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn bounds(cx: &mut VisualTestContext, selector: &str) -> Option<Bounds<Pixels>> {
    cx.debug_bounds(Box::leak(selector.to_owned().into_boxed_str()))
}

fn shown(cx: &mut VisualTestContext, selector: &str) -> bool {
    bounds(cx, selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector} isn't on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.run_until_parked();
}

fn page(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<BotsView> {
    workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).and_then(|view| view.read(cx).page().cloned()).expect("Bots"))
}

/// Bots, with `bot`'s row picked.
fn bot(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, bot: &str) -> Entity<BotsView> {
    // (Its button again would fold the sidebar away.)
    if workspace.read_with(cx, |workspace, _| workspace.area()) != Area::Bots {
        cx.dispatch_action(kuvo::area::ShowBots);
    }
    let pinned = format!("pin-{bot}");
    let row = if shown(cx, &pinned) { pinned } else { format!("bot-{bot}") };
    click(cx, &row);
    assert!(shown(cx, "bot-chat-title"));
    click(cx, "bot-chat-settings");
    page(workspace, cx)
}

fn title(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<String> {
    workspace.read_with(cx, |workspace, cx| workspace.title(cx).0.map(|title| title.to_string()))
}

/// The bodies sent to `route`, in order.
fn bodies(stand_in: &StandIn, method: &str, route: &str) -> Vec<Value> {
    stand_in.seen_at(method, route).into_iter().map(|seen| seen.body.unwrap_or(Value::Null)).collect()
}

/// Whether the sidebar has `bot`, on another computer, as waiting for that computer.
fn waiting(workspace: &Entity<Workspace>, cx: &mut VisualTestContext, bot: &str) -> bool {
    workspace.read_with(cx, |workspace, cx| {
        let view = workspace.area_view(Area::Bots).expect("Bots").read(cx);
        match view.bots() {
            kuvo::areas::Reading::Ready(bots) => bots.there().iter().any(|there| there.id == bot && there.waiting),
            _ => false,
        }
    })
}

/// What `kuvo/bots` says now, as the stand-in box answers it.
fn said(stand_in: &StandIn) -> Value {
    serde_json::from_slice(&kuvo_box::transport::Transport::send(stand_in, &kuvo_box::transport::Request::get("kuvo/bots")).expect("answered").body).expect("JSON")
}

/// The bots as the sidebar lists them, as what's picked names them: this computer's, then those
/// on your other computers.
fn sidebar_bots(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Vec<Shown> {
    let keys = workspace.read_with(cx, |workspace, cx| workspace.area_view(Area::Bots).unwrap().read(cx).listed_keys(cx));
    keys.iter().filter_map(|key| match key.split_once(':')? {
        ("bot", id) => Some(Shown::Bot(id.to_owned())),
        ("elsewhere", id) => Some(Shown::Elsewhere(id.to_owned())),
        _ => None,
    }).collect()
}

/// What deleting `gone` should pick: the bot below it in the sidebar, or above where it's last.
fn after(listed: &[Shown], gone: &Shown) -> Shown {
    let at = listed.iter().position(|each| each == gone).expect("listed");
    listed.get(at + 1).or_else(|| at.checked_sub(1).and_then(|above| listed.get(above))).cloned().unwrap_or(Shown::Nothing)
}

/// The bot shown, as the page has it from the box.
fn name_and_job(page: &Entity<BotsView>, cx: &mut VisualTestContext) -> (String, String, String) {
    page.read_with(cx, |page, _| page.bot().map(|bot| (bot.name.clone(), bot.job.clone(), bot.job_details.clone())).expect("a bot shown"))
}

/// Elsewhere and back in Bots: its list is read again.
fn away_and_back(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    for area in [Area::Queue, Area::Bots] {
        workspace.update_in(cx, |workspace, window, cx| workspace.show_area(area, window, cx));
        cx.run_until_parked();
    }
}

#[gpui::test]
fn a_bots_page_shows_who_it_is_what_its_doing_and_its_sessions(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    // Nothing picked yet: the area says what it's for; nothing is asked about any bot.
    assert!(shown(cx, "bots-empty"));
    assert!(stand_in.seen_at("GET", "kuvo/work").is_empty());

    let page = bot(&workspace, cx, "bot_mira");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Mira"));
    assert!(shown(cx, "bot-head") && !shown(cx, "bot-now"), "activity stays in the sidebar");
    assert_eq!(name_and_job(&page, cx).1, "Looks after the website");
    assert!(!stand_in.seen_at("GET", "kuvo/bots/bot_mira/page").is_empty());
    let order: Vec<Pixels> = ["work-ses_cms", "work-ses_signup", "work-ses_dark", "work-ses_lighthouse"].iter().map(|row| bounds(cx, row).unwrap_or_else(|| panic!("{row}")).top()).collect();
    assert!(order.windows(2).all(|pair| pair[0] < pair[1]), "what waits on you, what it does, then the latest");
    assert!(shown(cx, "work-working-ses_signup") && shown(cx, "work-asking-ses_cms"), "the one at work and the one waiting on you are marked");
    assert!(shown(cx,"bot-section-schedule") && shown(cx,"bot-section-from") && shown(cx,"work-queue") && shown(cx,"work-bots"));
    click(cx, "bot-tab-job");
    assert!(shown(cx,"bot-job-text") && !shown(cx,"work-ses_signup"));
    click(cx, "bot-tab-memory");
    assert!(shown(cx,"bot-note-MEMORY.md") && !shown(cx,"bot-job-text"));
    click(cx,"bot-tab-work");

    // A bot with nothing under way says so, with what to give it, and still where its work comes from.
    click(cx, "bot-bot_release");
    click(cx, "bot-chat-settings");
    assert!(shown(cx, "work-none") && !shown(cx, "bot-now") && !shown(cx, "bot-section-sessions") && !shown(cx, "bot-section-schedule"));
    assert!(shown(cx, "work-queue") && shown(cx, "work-bots"));
    click(cx, "work-open-chat");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(bot, _)| bot.to_owned())).as_deref(), Some("bot_release"));

    // A session opens where sessions are, and Back comes back to the bot's page.
    click(cx, "bot-bot_mira");
    click(cx, "bot-chat-settings");
    click(cx, "work-ses_cms");
    assert_eq!(workspace.read_with(cx, |workspace, _| (workspace.area(), workspace.opened().map(str::to_owned))), (Area::Sessions, Some("ses_cms".into())));
    cx.simulate_keystrokes("cmd-[");
    cx.run_until_parked();
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Bots);
    assert!(shown(cx, "bot-head"));
}

#[gpui::test]
fn a_bots_work_comes_from_the_bots_you_check(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    bot(&workspace, cx, "bot_mira");
    assert!(shown(cx, "bot-section-from") && shown(cx, "work-bots-None"));
    click(cx, "work-bots");
    let face = bounds(cx, "menu-leading-0").expect("the first row leads with a face");
    assert_eq!((face.size.width, face.size.height), (px(20.), px(20.)));
    assert!(face.right() <= bounds(cx, "menu-label-0").expect("its name").left(), "the face comes before the name");

    click(cx, "menu-item-Docs Keeper");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bots/bot_mira/sources"), [json!({"id":"bot_docs","add":true})]);
    assert!(shown(cx, "work-bots-Docs Keeper"));
    // Checked, it's pressed again to take it off.
    click(cx, "work-bots");
    click(cx, "menu-item-Docs Keeper");
    assert_eq!(bodies(&stand_in, "POST", "kuvo/bots/bot_mira/sources").last().unwrap(), &json!({"id":"bot_docs","add":false}));
    assert!(shown(cx, "work-bots-None"));

    click(cx, "bot-tab-job");
    assert!(!shown(cx, "bot-section-from") && !shown(cx, "work-bots"));
}

#[gpui::test]
fn a_bots_work_queue_opens_with_only_its_items(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    bot(&workspace, cx, "bot_mira");
    click(cx, "work-queue");
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.area()), Area::Queue);
    let asked = stand_in.seen_at("GET", "kuvo/work-queue").last().unwrap().path.clone();
    assert!(asked.contains("owners=bot_mira"), "{asked}");
    cx.simulate_keystrokes("cmd-[");
    cx.run_until_parked();
    assert!(shown(cx, "bot-head") && shown(cx, "work-queue"));
}

#[gpui::test]
fn a_bot_on_another_computer_takes_work_from_the_bots_you_check(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let owner = local.peer_box("key_devbox").unwrap();
    local.move_bot("bot_docs", "devbox");
    let look = json!({"color": "mint", "shape": "round", "face": "calm"});
    owner.add_bot("bot_docs", "Docs", look.clone());
    owner.add_bot("bot_other", "Other", look);
    let (_workspace, cx) = open(cx, local.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "elsewhere-bot_docs");
    click(cx, "bot-chat-settings");
    click(cx, "work-bots");
    click(cx, "menu-item-Other");
    assert_eq!(bodies(&owner, "POST", "kuvo/bots/bot_docs/sources"), [json!({"id":"bot_other","add":true})]);
    assert!(bodies(&local, "POST", "kuvo/bots/bot_docs/sources").is_empty() && shown(cx, "work-bots-Other"));
}

/// A bot with `count` sessions that ended, one at work and one waiting on you.
fn many_sessions(count: usize) -> Vec<Value> {
    let session = |id: String, state: &str, at: usize| json!({"session":id,"title":format!("Task {at}"),"folder":"/home/sam/website","project":"/home/sam/website","state":state,"started":NOW - at as f64 * 60_000.});
    let mut sessions = vec![session("ses_working".into(), "working", 1), session("ses_asking".into(), "asking", 2)];
    sessions.extend((0..count).map(|at| session(format!("ses_{at}"), if at == 1 { "failed" } else { "finished" }, at + 3)));
    sessions
}

#[gpui::test]
fn a_bot_with_thousands_of_sessions_lists_the_latest_and_the_others_a_page_at_a_time(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_work("bot_mira", many_sessions(2_312));
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    let tops: Vec<Pixels> = ["ses_asking", "ses_working", "ses_0", "ses_1", "ses_2"].iter().map(|id| bounds(cx, &format!("work-{id}")).unwrap_or_else(|| panic!("{id}")).top()).collect();
    assert!(tops.windows(2).all(|pair| pair[0] < pair[1]), "what waits on you, what's at work, then the latest");
    assert!(!shown(cx, "work-ses_3") && shown(cx, "more-sessions") && shown(cx, "work-queue"));
    let asked = stand_in.seen().len();
    click(cx, "more-sessions");
    assert_eq!(stand_in.seen().len(), asked + 1, "one page of them");
    assert!(shown(cx, "work-ses_3") && !shown(cx, "more-sessions"));
    page.read_with(cx, |page, _| page.scroll_to_end());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    assert!(shown(cx, "sessions-shown-62 of 2,314") && shown(cx, "bot-section-schedule"), "what's under them is a page away, not thousands of rows");
    click(cx, "sessions-show-older");
    assert_eq!(stand_in.seen().len(), asked + 2);
    let listed = page.read_with(cx, |page, _| page.listed_sessions());
    assert_eq!((listed.len(), listed.iter().collect::<std::collections::HashSet<_>>().len()), (122, 122), "each once");

    // One more ends: it comes first of those that ended, and none is lost or listed twice.
    let mut more = many_sessions(2_312);
    more[0]["state"] = json!("finished");
    stand_in.set_bot_work("bot_mira", more);
    page.update(cx, |page, cx| page.read(cx));
    cx.run_until_parked();
    let now = page.read_with(cx, |page, _| page.listed_sessions());
    assert_eq!(now[..4], ["ses_asking", "ses_working", "ses_0", "ses_1"].map(str::to_owned));
    assert!(listed.iter().all(|id| now.contains(id)) && now.iter().collect::<std::collections::HashSet<_>>().len() == now.len());

    // Another bot's page, and back: folded again.
    bot(&workspace, cx, "bot_docs");
    bot(&workspace, cx, "bot_mira");
    assert!(shown(cx, "more-sessions") && !shown(cx, "work-ses_3"));
}

#[gpui::test]
fn older_sessions_that_cant_be_read_say_so_and_are_asked_for_again(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_work("bot_mira", many_sessions(9));
    stand_in.older_rows_fail(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    bot(&workspace, cx, "bot_mira");
    click(cx, "more-sessions");
    assert!(shown(cx, "sessions-shown-Couldn’t load older sessions") && shown(cx, "work-ses_2") && !shown(cx, "work-ses_3"));
    stand_in.older_rows_fail(false);
    click(cx, "sessions-show-older");
    assert!(shown(cx, "work-ses_8") && !shown(cx, "sessions-show-older") && !shown(cx, "more-sessions"));
}

/// COMPAT(2027-06-22): a computer from before `work=short`.
#[gpui::test]
fn an_older_computers_page_reads_the_same(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let owner = local.peer_box("key_devbox").unwrap();
    owner.lists_bot_work_whole();
    owner.set_lacks(&[kuvo_box::background::PAGES]);
    owner.set_bot_work("bot_docs", many_sessions(9));
    let look = json!({"color": "mint", "shape": "round", "face": "calm"});
    local.move_bot("bot_docs", "devbox");
    owner.add_bot("bot_docs", "Docs", look.clone());
    owner.add_bot("bot_other", "Other", look);
    let (_workspace, cx) = open(cx, local.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "elsewhere-bot_docs");
    click(cx, "bot-chat-settings");
    assert!(shown(cx, "work-queue-None open") && shown(cx, "work-bots-None") && shown(cx, "work-ses_2") && !shown(cx, "work-ses_3"));
    click(cx, "more-sessions");
    assert!(shown(cx, "work-ses_8") && !shown(cx, "more-sessions"));
    click(cx, "work-bots");
    click(cx, "menu-item-Other");
    assert!(shown(cx, "work-bots-Other"));
}

#[gpui::test]
fn the_bot_header_keeps_open_chat_and_no_model_picker_or_edit_profile(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    bot(&workspace, cx, "bot_mira");
    assert!(shown(cx, "bot-head") && shown(cx, "bot-chat"));
    assert!(!shown(cx, "bot-edit-profile"));
    assert!(!shown(cx, "bot-model-menu") && !shown(cx, "bot-header-model"), "no model picker in the header");
    assert!(shown(cx, "bot-avatar-edit"), "the avatar is in the header");
    click(cx, "bot-avatar-edit");
    assert!(shown(cx, "bot-sheet") && shown(cx, "look-preview"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "bot-sheet"));
    click(cx, "bot-tab-settings");
    assert!(shown(cx, "bot-model-menu"), "Setup still holds the model picker");
}

#[gpui::test]
fn chat_opens_the_bots_conversation_in_bots_and_back_returns_to_its_page(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-chat");
    // Its own conversation, in its page's place, its row still picked; the keyboard is in its composer.
    assert!(shown(cx, "bot-chat-title") && !shown(cx, "bot-head"));
    assert_eq!(workspace.read_with(cx, |workspace, _| (workspace.area(), workspace.bot_chat().map(|(bot, _)| bot.to_owned()))), (Area::Bots, Some("bot_mira".into())));
    cx.simulate_input("How did it go?");
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).composer().clone());
    assert_eq!(composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "How did it go?");
    // Sessions keeps the conversation it had (none): the bot's isn't opened there.
    assert_eq!(workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)), None);

    // The strip's arrow goes to its page; Back, to the conversation again, what was written still there.
    click(cx, "bot-chat-settings");
    assert!(shown(cx, "bot-head") && !shown(cx, "bot-chat-title"));
    cx.simulate_keystrokes("cmd-[");
    cx.run_until_parked();
    assert!(shown(cx, "bot-chat-title"));
    assert_eq!(composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "How did it go?");
    // Another area and back: Bots shows the conversation it showed; its own row, its page.
    cx.simulate_keystrokes("ctrl-2");
    cx.simulate_keystrokes("ctrl-1");
    cx.run_until_parked();
    assert!(shown(cx, "bot-chat-title"));
    click(cx, "bot-bot_mira");
    assert!(shown(cx, "bot-chat-title"));
}

#[gpui::test]
fn renaming_goes_to_the_box_and_its_answer_is_what_shows(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    let name = bounds(cx, "bot-name-field").unwrap();
    let jobs = bounds(cx, "bot-job-line").unwrap();
    assert!(!shown(cx, "bot-job-details"));
    let avatar = bounds(cx, "bot-avatar-edit").unwrap();
    let head = bounds(cx, "bot-head").unwrap();
    let name_row = bounds(cx, "bot-profile-name").unwrap();
    let description_row = bounds(cx, "bot-profile-description").unwrap();
    assert_eq!(avatar.size.width, avatar.size.height);
    assert!(avatar.bottom() <= head.bottom(), "the avatar is in the header");
    assert!(avatar.bottom() < name_row.top(), "the profile block has no avatar of its own");
    // One row each, under one another, their fields in one column.
    assert_eq!(description_row.top(), name_row.bottom());
    assert_eq!((description_row.left(), description_row.right()), (name_row.left(), name_row.right()));
    assert_eq!((name.left(), name.right()), (jobs.left(), jobs.right()));
    assert!(bounds(cx, "bot-model-menu").unwrap().top() >= description_row.bottom());
    click(cx, "bot-name-field");
    cx.simulate_keystrokes("cmd-a backspace enter");
    cx.run_until_parked();
    assert!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").is_empty());
    assert!(shown(cx, "bot-edit-error"));
    assert_eq!(name_and_job(&page, cx).0, "Mira");

    click(cx, "bot-name-field");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Mira Two");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![json!({ "name": "Mira Two" })]);
    assert_eq!(bounds(cx, "bot-name-field").unwrap(), name);
    assert_eq!(title(&workspace, cx).as_deref(), Some("Mira Two"), "the sidebar's list is read again");
    // A change answers without an activity update, so the sidebar keeps its state.
    assert_eq!(page.read_with(cx, |page, _| page.bot().unwrap().now.asking), 1);
}

/// Written in, a bot's name and its few words are the text they were, where they were, with the
/// caret: nothing is filled behind them (#6785).
#[gpui::test]
fn nothing_is_filled_behind_a_name_while_its_written_in(cx: &mut TestAppContext) {
    for appearance in [Appearance::Light, Appearance::Dark] {
        let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
        cx.update(|_, cx| Theme::init(appearance, cx));
        cx.update(|window, _| window.activate_window());
        let page = bot(&workspace, cx, "bot_mira");
        click(cx, "bot-tab-settings");
        let (name, line) = page.read_with(cx, |page, _| (page.name_field().clone(), page.job_fields().0.clone()));
        for (selector, field) in [("bot-name-field", name), ("bot-job-line", line)] {
            let at = bounds(cx, selector).unwrap();
            click(cx, selector);
            assert!(cx.update(|window, cx| field.focus_handle(cx).is_focused(window)));
            assert_eq!(bounds(cx, selector), Some(at));
            // (The caret is all that's painted there: anything wide is a fill.)
            let fills = cx.update(|window, _| {
                let scale = window.scale_factor();
                let within = at.scale(scale);
                window.painted_quads().iter()
                    .filter(|quad| within.contains(&quad.bounds.center()) && quad.bounds.size.height <= within.size.height * 1.5 && quad.bounds.size.width > px(8.).scale(scale))
                    .filter(|quad| quad.background.as_solid().is_some_and(|color| color.a > 0.))
                    .map(|quad| quad.bounds).collect::<Vec<_>>()
            });
            assert!(fills.is_empty(), "{selector}: {fills:?}");
        }
    }
}

#[gpui::test]
fn escape_and_cancel_close_editors_and_send_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    let (name, job) = page.read_with(cx, |page, _| (page.name_field().clone(), page.job_fields().0.clone()));
    for (selector, field) in [("bot-name-field", name), ("bot-job-line", job)] {
        let saved = field.read_with(cx, |field, _| field.text().to_owned());
        click(cx, selector);
        cx.simulate_input("Draft");
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert_eq!(field.read_with(cx, |field, _| field.text().to_owned()), saved);
    }
    for opener in ["bot-avatar-edit", "bot-delete-button"] {
        click(cx, opener);
        assert!(shown(cx, "bot-sheet"));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        assert!(!shown(cx, "bot-sheet"));
        click(cx, opener);
        click(cx, "sheet-cancel");
        assert!(!shown(cx, "bot-sheet"));
    }
    click(cx, "bot-personality-menu");
    assert!(shown(cx, "menu-item-Mentor") && !shown(cx, "bot-sheet"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shown(cx, "menu-item-Mentor"));
    assert!(stand_in.seen_at("PATCH", "kuvo/bots/bot_mira").is_empty() && stand_in.seen_at("DELETE", "kuvo/bots/bot_mira").is_empty());
}

#[gpui::test]
fn clicking_away_saves_inline_edits_only_when_they_changed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    click(cx, "bot-name-field");
    click(cx, "bot-works");
    assert!(shown(cx, "bot-name-field"));
    assert!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").is_empty());

    click(cx, "bot-name-field");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Mira Two");
    click(cx, "bot-works");
    assert_eq!(name_and_job(&page, cx).0, "Mira Two");

    click(cx, "bot-job-line");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Keeps the website working");
    click(cx, "bot-works");
    assert!(shown(cx, "bot-job-line"));
    assert_eq!(name_and_job(&page, cx).1, "Keeps the website working");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").len(), 2);
}

#[gpui::test]
fn its_job_and_look_change_through_the_box(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_release");
    click(cx, "bot-tab-settings");
    // Changing tabs saves Description.
    click(cx, "bot-job-line");
    assert!(!shown(cx, "bot-sheet"));
    assert!(!shown(cx, "bot-job-details"));
    cx.simulate_keystrokes("cmd-a backspace");
    cx.simulate_input("Ships a beta every Thursday");
    click(cx, "bot-tab-job");
    click(cx, "bot-job-write");
    let field = bounds(cx, "bot-job-details").unwrap();
    assert!(field.top() >= bounds(cx, "bot-head").unwrap().bottom());
    let job_patch = json!({ "jobLine": "Ships a beta every Thursday" });
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_release"), vec![job_patch.clone()]);
    assert_eq!(name_and_job(&page, cx).1, "Ships a beta every Thursday");
    cx.simulate_input("Tag it and wait for the build.");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Post the notes.");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Check the changelog.");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Tell the forum.");
    cx.simulate_keystrokes("enter");
    cx.simulate_input("Close the milestone.");
    assert!(bounds(cx, "bot-job-details").unwrap().size.height > field.size.height);
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_release"), vec![job_patch.clone()]);
    cx.simulate_keystrokes("cmd-enter");
    cx.run_until_parked();
    let instructions = "Tag it and wait for the build.\nPost the notes.\nCheck the changelog.\nTell the forum.\nClose the milestone.";
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_release"), vec![job_patch, json!({ "jobDetails": instructions, "jobBase": "" })]);
    assert_eq!(name_and_job(&page, cx), ("Release Captain".into(), "Ships a beta every Thursday".into(), instructions.into()));

    // The look: a colour and a shape among those the box offers; its face is kept.
    click(cx, "bot-avatar-pencil");
    assert!(shown(cx, "look-color-graphite") && shown(cx, "look-shape-bloom"), "the box's colours and shapes");
    click(cx, "look-color-amber");
    click(cx, "look-shape-gem");
    assert!(stand_in.seen_at("PATCH", "kuvo/bots/bot_release").len() == 2, "nothing is sent until Save");
    click(cx, "sheet-save");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_release").last(), Some(&json!({ "look": { "color": "amber", "shape": "gem", "face": "calm" } })));
    assert_eq!(page.read_with(cx, |page, _| page.bot().map(|bot| bot.look.color.clone())), Some("amber".into()));
}

#[gpui::test]
fn changing_job_keeps_instructions_changed_elsewhere(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    BoxClient::new(stand_in.clone()).change_bot("bot_mira", &BotChange {
        job_details: Some("Updated elsewhere.".into()), ..BotChange::default()
    }).unwrap();
    click(cx, "bot-job-line");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Keeps the website working");
    click(cx, "bot-works");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").last(), Some(&json!({ "jobLine": "Keeps the website working" })));
    assert_eq!(name_and_job(&page, cx).2, "Updated elsewhere.");
}

#[gpui::test]
fn an_older_computer_keeps_the_job_draft_and_asks_for_an_update(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&["bots.job-fields"]);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    click(cx, "bot-job-line");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Keeps the website working");
    cx.simulate_keystrokes("enter");
    assert!(shown(cx, "bot-edit-error-Couldn’t save the change. Its computer needs a newer Kuvo Code. It updates by itself: try again once it has."));
    // (Asked of the box, which answers as an older one does: this app refuses nothing itself.)
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").len(), 1);
    assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "Keeps the website working");
}

/// A computer whose Kuvo says it has the job fields is never told to update when an edit is
/// refused with nothing said: it's asked to try again.
#[gpui::test]
fn a_bare_refusal_from_a_computer_with_the_job_fields_never_asks_for_an_update(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.leave_job_edits_unanswered(true);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    click(cx, "bot-job-line");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Keeps the website working");
    cx.simulate_keystrokes("enter");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").len(), 1);
    assert!(!shown(cx, "bot-edit-error-Couldn’t save the change. Its computer needs a newer Kuvo Code. It updates by itself: try again once it has."), "its computer isn't behind");
    assert!(shown(cx, "bot-edit-error"), "it says it couldn't save");
    assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "Keeps the website working");
}

#[gpui::test]
fn settings_that_couldnt_be_read_say_so_once_and_loading_ones_all_say_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    let held = page(&workspace, cx).update(cx, |page, _| page.hold_offers());
    stand_in.bot_offers_fail(true);
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    assert!(shown(cx, "bot-model-busy") && shown(cx, "bot-personality-busy"));
    drop(held);
    cx.run_until_parked();
    assert!(shown(cx, "offers-failed") && !shown(cx, "bot-model-detail") && !shown(cx, "bot-personality-detail"));
    assert_eq!(page.read_with(cx, |page, _| page.lines_said()), ["Couldn’t load personalities and avatars."]);
}

#[gpui::test]
fn overlong_job_and_instructions_keep_their_drafts_and_name_the_limit(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in);
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    for (index, selector, submit, limit, message) in [
        (0, "bot-job-line", "enter", 200, "Shorten Job to 200 characters or fewer."),
        (1, "bot-job-details", "cmd-enter", 8000, "Shorten Instructions to 8,000 characters or fewer."),
    ] {
        if index == 1 {
            click(cx, "bot-tab-job");
            click(cx, "bot-job-edit");
        }
        let draft = "x".repeat(limit + 1);
        click(cx, selector);
        cx.simulate_keystrokes("cmd-a");
        page.update(cx, |page, cx| {
            let fields = page.job_fields();
            let field = if index == 0 { fields.0 } else { fields.1 };
            field.update(cx, |field, cx| field.set_text(draft.clone(), cx));
        });
        cx.simulate_keystrokes(submit);
        cx.run_until_parked();
        assert!(shown(cx, &format!("bot-edit-error-{message}")));
        assert_eq!(page.read_with(cx, |page, cx| {
            let fields = page.job_fields();
            if index == 0 { fields.0 } else { fields.1 }.read(cx).text().to_owned()
        }), draft);
    }
    click(cx, "bot-job-cancel");
    assert!(!shown(cx, "bot-edit-error-Shorten Instructions to 8,000 characters or fewer."));
    click(cx, "bot-tab-settings");
    assert!(shown(cx, "bot-edit-error-Shorten Job to 200 characters or fewer."));
}

#[gpui::test]
fn personality_and_model_are_picked_from_what_the_box_offers(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    click(cx, "bot-personality-menu");
    click(cx, "menu-item-Mentor");
    assert!(!shown(cx, "menu-item-Mentor"));
    assert!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").is_empty(), "the current personality needs no change");
    click(cx, "bot-personality-menu");
    let details = bounds(cx, "menu-item-Ship’s Cook-description").expect("the custom personality’s description");
    assert!(details.size.height > px(36.), "a long description wraps in the picker");
    click(cx, "menu-item-Straight Shooter");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![json!({ "personality": "preset.straight" })]);
    assert_eq!(page.read_with(cx, |page, _| page.bot().and_then(|bot| bot.personality.clone())), Some("preset.straight".into()));
    // None: the default tone, sent as null.
    click(cx, "bot-personality-menu");
    click(cx, "menu-item-Default tone");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").last(), Some(&json!({ "personality": null })));
    assert_eq!(page.read_with(cx, |page, _| page.bot().and_then(|bot| bot.personality.clone())), None);

    // From the model picker: OpenAI's models, then GPT-6.
    click(cx, "bot-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert!(shown(cx, "model-effort-xhigh"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").last(), Some(&json!({ "model": { "providerID": "openai", "id": "gpt-6" } })));
    assert_eq!(page.read_with(cx, |page, _| page.bot().and_then(|bot| bot.model.as_ref().map(|model| model.id.clone()))), Some("gpt-6".into()));
}

#[gpui::test]
fn settings_line_up_and_model_uses_the_provider_mark(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");

    for (top, bottom) in [
        ("bot-model-menu", "bot-personality-menu"),
        ("bot-lives-menu", "bot-works"),
    ] {
        let top = bounds(cx, top).unwrap();
        let bottom = bounds(cx, bottom).unwrap();
        assert_eq!(top.left(), bottom.left());
        assert_eq!(top.right(), bottom.right());
        // (The hairline between them is the upper row's own, at its foot.)
        assert_eq!(bottom.top() - top.bottom(), px(0.), "only a hairline between them");
    }

    let claude = bounds(cx, "bot-model-provider-anthropic").unwrap();
    let model = bounds(cx, "bot-model-menu").unwrap();
    assert_eq!(claude.left(), model.left() + kuvo_ui::row::LABEL_WIDTH + kuvo_ui::theme::space::S4, "the mark leads what the row says");
    click(cx, "bot-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert!(shown(cx, "model-effort-xhigh"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(shown(cx, "bot-model-provider-openai") && !shown(cx, "bot-model-provider-anthropic"));
}

#[gpui::test]
fn a_long_personality_description_keeps_to_its_line_in_settings(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    let short = bounds(cx, "bot-personality-detail").unwrap();
    let row = bounds(cx, "bot-personality-menu").unwrap();
    assert!(row.size.width > px(400.), "the whole row opens the picker");
    click(cx, "bot-personality-menu");
    click(cx, "menu-item-Ship’s Cook");
    let long = bounds(cx, "bot-personality-detail").unwrap();
    assert_eq!(long.size.height, short.size.height, "its picker says all of it");
    assert!(bounds(cx, "bot-personality-menu").unwrap().right() > long.right());
    assert_eq!(bounds(cx, "bot-personality-menu").unwrap().size, row.size);
}

#[gpui::test]
fn a_custom_personality_can_be_edited_from_the_picker(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    click(cx, "bot-personality-menu");
    assert!(!shown(cx, "menu-item-Edit personality…"), "the selected preset is read-only");
    click(cx, "menu-item-Ship’s Cook");
    click(cx, "bot-personality-menu");
    click(cx, "menu-item-Edit personality…");
    assert!(shown(cx, "personality-edit-name") && shown(cx, "personality-edit-description"));
    cx.simulate_keystrokes("shift-tab tab cmd-a");
    cx.simulate_input("Galley Guide");
    cx.simulate_keystrokes("tab cmd-a");
    cx.simulate_input("Keeps brief notes.");
    cx.simulate_keystrokes("tab tab enter");
    cx.simulate_event(gpui::KeyUpEvent { keystroke: gpui::Keystroke::parse("enter").unwrap() });
    cx.run_until_parked();
    assert!(!shown(cx, "bot-sheet"));
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/personalities/custom.pirate"), vec![
        json!({ "name": "Galley Guide", "description": "Keeps brief notes." })
    ]);
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").len(), 1, "the bot keeps its selected personality");
    click(cx, "bot-personality-menu");
    assert!(shown(cx, "menu-item-Galley Guide"));
}

#[gpui::test]
fn a_change_the_box_turns_down_shows_a_problem_and_changes_nothing(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    stand_in.bots_changeable(false);
    click(cx, "bot-personality-menu");
    click(cx, "menu-item-Cheerleader");
    assert!(shown(cx, "bots-problem"), "the box's refusal, over the page");
    assert_eq!(page.read_with(cx, |page, _| page.bot().and_then(|bot| bot.personality.clone())), Some("preset.mentor".into()), "as it was");
    click(cx, "bots-problem-close");
    assert!(!shown(cx, "bots-problem"));
}

#[gpui::test]
fn an_edit_for_a_bot_on_another_computer_is_held_and_says_waiting(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    // What the box already holds for a bot that lives elsewhere lists under its own header.
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "elsewhere-bot_scout");
    assert_eq!(page(&workspace, cx).read_with(cx, |page, _| page.shown().clone()), Shown::Elsewhere("bot_scout".into()));
    assert_eq!(title(&workspace, cx).as_deref(), Some("Scout"), "the name it's being given");
    assert!(shown(cx, "bot-held") && !shown(cx, "bot-name-field"));

    // A bot that moves to another computer while its page is open: the box takes the change
    // (202) and holds it for that computer, and the app keeps nothing itself.
    click(cx, "bot-bot_docs");
    click(cx, "bot-chat-settings");
    click(cx, "bot-tab-settings");
    stand_in.move_bot("bot_docs", "studio-mini");
    click(cx, "bot-name-field");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Docs Warden");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_docs"), vec![json!({ "name": "Docs Warden" })]);
    // The list read again no longer has it here: it's on the other computer, waiting.
    assert!(!shown(cx, "bot-bot_docs") && shown(cx, "elsewhere-bot_docs"));
    assert!(waiting(&workspace, cx, "bot_docs"));

    // While the box can't say what it holds (it leaves the lists out), what it last said stays.
    stand_in.bots_held_sayable(false);
    away_and_back(&workspace, cx);
    assert!(waiting(&workspace, cx, "bot_docs") && waiting(&workspace, cx, "bot_scout"), "kept, not taken for gone");
    stand_in.bots_held_sayable(true);

    // What that computer refuses comes back in the box's words.
    stand_in.refuse_bot_edit("bot_docs", "studio-mini", "studio-mini is full.");
    away_and_back(&workspace, cx);
    click(cx, "elsewhere-bot_docs");
    assert!(shown(cx, "bot-refused-0") && !shown(cx, "bot-held"));
}

#[gpui::test]
fn new_bot_is_made_as_the_box_offers_it_and_opens_its_conversation(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(stand_in.seen_at("GET", "kuvo/bots/templates").is_empty(), "asked only as New Bot opens");
    let reads = stand_in.seen_at("GET", "kuvo/bots").len();
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    assert_eq!(title(&workspace, cx).as_deref(), Some("New Bot"));
    assert!(shown(cx, "new-bot-page"));
    let look = page(&workspace, cx).read_with(cx, |page, _| page.form_look()).expect("a look shown");

    // Without a name the box says so; nothing is made, and what was picked stays.
    click(cx, "new-create");
    assert!(shown(cx, "new-error"));
    assert_eq!(stand_in.seen_at("GET", "kuvo/bots").len(), reads, "no bot was made: the list isn't read again");

    click(cx, "new-name-field");
    cx.simulate_input("Postie");
    click(cx, "new-create");
    let sent = bodies(&stand_in, "POST", "kuvo/bots");
    assert_eq!(sent.len(), 2);
    // Only what was picked is sent: the rest is the box's to give.
    let mut made = sent[1].clone();
    let request = made.as_object_mut().and_then(|made| made.remove("request")).and_then(|request| request.as_str().map(str::to_owned)).expect("a request id");
    assert_eq!(made, json!({ "name": "Postie", "look": look_json(&look) }));
    assert_eq!(sent[0]["request"], json!(request), "a retry carries the same request, so the bot is made once");

    // On to its conversation, in Bots.
    let bot = workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(bot, _)| bot.to_owned()).expect("its conversation"));
    assert!(shown(cx, &format!("bot-{bot}")), "listed in the sidebar");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Postie"));
}

#[gpui::test]
fn a_blank_bot_sends_what_was_chosen_and_cancel_makes_none(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-cancel");
    assert!(shown(cx, "bots-empty") && stand_in.seen_at("POST", "kuvo/bots").is_empty());

    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    cx.simulate_input("Scribe");
    // The face is picked where it shows: a colour and a shape under it.
    click(cx, "new-color-pink");
    click(cx, "new-shape-gem");
    let look = page(&workspace, cx).read_with(cx, |page, _| page.form_look()).expect("a look shown");
    assert_eq!((look.color.as_str(), look.shape.as_str()), ("pink", "gem"));
    click(cx, "new-personality-menu");
    click(cx, "menu-item-Mentor");
    click(cx, "new-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    click(cx, "new-create");
    let mut made = bodies(&stand_in, "POST", "kuvo/bots").pop().expect("made");
    made.as_object_mut().map(|made| made.remove("request"));
    assert_eq!(made, json!({ "name": "Scribe", "look": look_json(&look), "personality": "preset.mentor", "model": { "providerID": "openai", "id": "gpt-6" } }));
    // No template: nothing waits in its composer (the bot writes first).
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().expect("its conversation").1.read(cx).composer().clone());
    assert_eq!(composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned()), "");
}

/// A look as a box takes it.
fn look_json(look: &kuvo_box::areas::Look) -> Value {
    json!({ "color": look.color, "shape": look.shape, "face": look.face })
}

/// What was last sent to make a bot, without its request id.
fn made(stand_in: &StandIn) -> Value {
    let mut made = bodies(stand_in, "POST", "kuvo/bots").pop().expect("made");
    made.as_object_mut().map(|made| made.remove("request"));
    made
}

/// The text in the composer of the bot conversation shown.
fn composer_text(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> String {
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().expect("its conversation").1.read(cx).composer().clone());
    composer.read_with(cx, |composer, cx| composer.field().read(cx).text().to_owned())
}

#[gpui::test]
fn each_picker_shows_its_default_and_only_whats_changed_is_sent(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.catalog_bots((1..=7).map(|i| {
        let mut bot = StandIn::catalog_bot();
        bot["id"] = json!(format!("garden-{i}"));
        bot["title"] = json!(format!("Garden {i}"));
        bot
    }).collect());
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    // Face first, then the fields, one row of pickers, Create Bot, then the suggestions.
    let order = ["new-face", "new-name-field", "new-job-field", "new-pickers", "new-create", "new-suggestions"].map(|selector| bounds(cx, selector).unwrap_or_else(|| panic!("{selector}")));
    assert!(order.windows(2).all(|pair| pair[0].bottom() <= pair[1].top()), "{order:?}");
    // The model the box starts a bot on, the default tone and this computer. A bot always gets a
    // folder of its own: there's no folder to pick.
    for default in ["new-model-value-Claude Opus 5.5", "new-personality-value-Default tone", "new-runs-on-value-This Mac"] {
        assert!(shown(cx, default), "{default}");
    }
    assert!(!shown(cx, "new-project-menu"), "no folder picker");
    let row: Vec<_> = ["new-model-menu", "new-personality-menu", "new-runs-on-menu"].iter().map(|selector| bounds(cx, selector).unwrap()).collect();
    // (One row where there's room, as the shots show; each in its order, none over another.)
    let pickers = bounds(cx, "new-pickers").unwrap();
    assert!(row.windows(2).all(|pair| pair[0].right() <= pair[1].left() || pair[0].bottom() <= pair[1].top()), "{row:?}");
    assert!(row.iter().all(|pill| pill.left() >= pickers.left() && pill.right() <= pickers.right()), "{row:?} in {pickers:?}");
    // Six suggestions, the rest behind Show All.
    assert!(shown(cx, "new-suggestion-garden-6") && !shown(cx, "new-suggestion-garden-7"));
    click(cx, "new-show-all");
    assert!(shown(cx, "new-suggestion-garden-7"));

    click(cx, "new-name-field");
    cx.simulate_input("Plain");
    let look = page(&workspace, cx).read_with(cx, |page, _| page.form_look()).expect("a look shown");
    click(cx, "new-create");
    // The defaults are the box's to give: none is sent, and with no job it writes first.
    assert_eq!(made(&stand_in), json!({ "name": "Plain", "look": look_json(&look) }));
    assert_eq!(composer_text(&workspace, cx), "");
}

#[gpui::test]
fn create_bot_keeps_the_job_on_refusal_then_starts_it_once(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    let job = "Watch new bug reports.\n\nCheck whether each reproduces on main. Report the affected project, steps and expected result.\nSend a short morning summary with the files likely involved. Flag any reports that need more details.";
    click(cx, "new-job-field");
    cx.simulate_input(job);
    click(cx, "new-create");
    assert!(shown(cx, "new-error"));
    assert_eq!(page(&workspace, cx).read_with(cx, |page, cx| page.new_fields().1.read(cx).text().to_owned()), job);

    click(cx, "new-name-field");
    cx.simulate_input("Bug Watch");
    click(cx, "new-create");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Bug Watch"));
    assert_eq!(composer_text(&workspace, cx), "");
    let listed = said(&stand_in);
    let bot = listed["bots"].as_array().unwrap().iter().find(|bot| bot["name"] == "Bug Watch").unwrap();
    assert_eq!(bot["jobDetails"], job);
    let messages = stand_in.messages_of(bot["session"].as_str().unwrap());
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["text"], job);
    assert_eq!(bot["now"]["state"], "working");
}

#[gpui::test]
fn a_suggestion_fills_the_fields_each_yours_to_change(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    let bots = page(&workspace, cx);
    let offered = BoxClient::new(stand_in.clone()).bot_templates().expect("templates");
    let garden = offered.templates.iter().find(|template| template.id == "garden-log").expect("Garden Log").clone();
    click(cx, "new-suggestion-garden-log");
    let fields = bots.read_with(cx, |page, cx| {
        let (name, job) = page.new_fields();
        (name.read(cx).text().to_owned(), job.read(cx).text().to_owned(), page.form_look())
    });
    assert_eq!(fields, ("Garden Log".to_owned(), garden.instructions.clone(), garden.look.clone()));
    assert!(shown(cx, "new-personality-value-Straight Shooter") && shown(cx, "new-from"), "its personality, and where it started from");

    // Made as it was suggested: its job keeps the suggestion's short line.
    click(cx, "new-create");
    assert_eq!(made(&stand_in), json!({
        "name": "Garden Log", "look": garden.look.as_ref().map(look_json), "template": "garden-log", "personality": "preset.straight",
        "startJob": true, "job": { "line": garden.job, "details": garden.instructions },
    }));
    assert_eq!(composer_text(&workspace, cx), "");

    // Changed: the name, face and job as typed (the job's line is the box's to take from it).
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-suggestion-garden-log");
    bots.update(cx, |page, cx| {
        let (name, job) = page.new_fields();
        name.update(cx, |field, cx| field.set_text("Morning", cx));
        job.update(cx, |field, cx| field.set_text("Only my calendar, at 7.", cx));
    });
    click(cx, "new-color-lime");
    click(cx, "new-create");
    let made = made(&stand_in);
    assert_eq!((&made["name"], &made["look"]["color"], &made["job"], &made["template"]), (&json!("Morning"), &json!("lime"), &json!({ "details": "Only my calendar, at 7." }), &json!("garden-log")));

    // Clear goes back to a blank bot.
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-suggestion-garden-log");
    click(cx, "new-template-clear");
    let fields = bots.read_with(cx, |page, cx| {
        let (name, job) = page.new_fields();
        (name.read(cx).text().to_owned(), job.read(cx).text().to_owned())
    });
    assert_eq!(fields, (String::new(), String::new()));
    assert!(!shown(cx, "new-from") && shown(cx, "new-personality-value-Default tone"));
}

/// A suggestion made to work in a project asks for no folder either: the bot gets its own, and no
/// project is sent (#5454).
#[gpui::test]
fn a_suggestion_made_for_a_project_asks_for_no_folder(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let mut bot = StandIn::catalog_bot();
    bot["wantsProject"] = json!(true);
    stand_in.catalog_bots(vec![bot]);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-suggestion-garden-log");
    assert!(!shown(cx, "new-project-menu") && shown(cx, "new-runs-on-menu"));
    // Changed since: Clear keeps a colour picked after it, and lets the rest go.
    click(cx, "new-color-pink");
    click(cx, "new-template-clear");
    assert!(shown(cx, "new-personality-value-Default tone"));
    let look = page(&workspace, cx).read_with(cx, |page, _| page.form_look()).expect("a look");
    assert_eq!(look.color, "pink");
    click(cx, "new-suggestion-garden-log");
    click(cx, "new-create");
    assert!(bodies(&stand_in, "POST", "kuvo/bots").iter().all(|made| made.get("project").is_none()), "no project sent");
}

/// Cancel is Back: to where New Bot was opened from, a bot's conversation here, never an empty
/// page (#5454).
#[gpui::test]
fn cancel_goes_back_to_where_new_bot_was_opened_from(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "bot-bot_mira");
    assert!(shown(cx, "bot-chat-title"));
    let before = title(&workspace, cx);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    assert_eq!(title(&workspace, cx).as_deref(), Some("New Bot"));
    click(cx, "new-cancel");
    assert!(shown(cx, "bot-chat-title") && !shown(cx, "new-bot-page") && !shown(cx, "bots-empty"));
    assert_eq!(title(&workspace, cx), before);
    assert!(stand_in.seen_at("POST", "kuvo/bots").is_empty());
    // And Forward comes back to New Bot, as after Back.
    assert!(workspace.read_with(cx, |workspace, _| workspace.can_go_forward()));
}

/// New Bot's model picker: its first row is the model the box starts a bot on, read plainly with
/// its provider's mark, no explanation crowding its name out (#5454).
#[gpui::test]
fn the_default_model_row_reads_plainly(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (_workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-model-menu");
    assert!(shown(cx, "model-row-unset"));
    assert!(shown(cx, "model-unset-says-Default · Claude Opus 5.5"), "the default, by its model's name");
    assert!(shown(cx, "model-unset-mark"), "its provider's mark, as the other rows");
    assert!(!shown(cx, "model-unset-line"), "no explanation in the row");
    // Its name is whole: as wide as the row's room needs, not cut short.
    let row = bounds(cx, "model-row-unset").unwrap();
    let name = bounds(cx, "model-unset-says-Default · Claude Opus 5.5").unwrap();
    assert!(name.right() < row.right() && name.size.width > px(120.), "{name:?} in {row:?}");
}

/// New Bot picks how hard its model thinks with the composer's picker, as Edit Bot does: the
/// effort goes with its model and the bot is made at it. Default, and a model with no efforts,
/// have none to pick; another model starts again at its own.
#[gpui::test]
fn new_bot_is_made_at_the_effort_picked_for_its_model(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-name-field");
    cx.simulate_input("Watchman");
    // Default, the box's model: Reasoning shows, with nothing to pick until a model is.
    click(cx, "new-model-menu");
    assert!(shown(cx, "model-reasoning") && !shown(cx, "model-effort-default"));
    // A model picked: its own efforts, Default first.
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert!(shown(cx, "new-model-value-GPT-6"));
    assert!(shown(cx, "model-picker"));
    assert!(shown(cx, "model-effort-default") && shown(cx, "model-effort-xhigh") && !shown(cx, "model-effort-max"), "its model's own efforts");
    click(cx, "model-effort-xhigh");
    assert!(shown(cx, "new-model-value-GPT-6 · Extra"), "the effort shows beside it");
    // The same model picked again keeps it.
    click(cx, "new-model-menu");
    click(cx, "model-row-openai/gpt-6");
    assert!(shown(cx, "new-model-value-GPT-6 · Extra"));
    // Another, with no efforts of its own, has none to pick and carries none over.
    assert!(shown(cx, "model-picker"));
    click(cx, "model-rail-google");
    click(cx, "model-row-google/gemini-3-pro");
    assert!(shown(cx, "new-model-value-Gemini 3 Pro"));
    assert!(shown(cx, "model-picker"));
    assert!(shown(cx, "model-reasoning") && !shown(cx, "model-effort-default"));
    // Back to GPT-6: at its own until one's picked.
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert!(shown(cx, "new-model-value-GPT-6"));
    assert!(shown(cx, "model-picker"));
    assert!(shown(cx, "model-effort-default"));
    click(cx, "model-effort-high");
    click(cx, "new-create");
    assert_eq!(made(&stand_in)["model"], json!({ "providerID": "openai", "id": "gpt-6", "variant": "high" }));
    // Made at it, as the box says.
    let bot = workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(bot, _)| bot.to_owned()).expect("its conversation"));
    let listed = said(&stand_in)["bots"].as_array().unwrap().iter().find(|each| each["id"] == json!(bot)).cloned().expect("listed");
    assert_eq!(listed["model"]["variant"], "high", "{listed}");

    // Default picked again leaves the effort to the model: none is sent.
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-name-field");
    cx.simulate_input("Plain");
    click(cx, "new-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    assert!(shown(cx, "model-picker"));
    click(cx, "model-effort-low");
    click(cx, "new-model-menu");
    click(cx, "model-effort-default");
    assert!(shown(cx, "new-model-value-GPT-6"));
    click(cx, "new-create");
    assert_eq!(made(&stand_in)["model"], json!({ "providerID": "openai", "id": "gpt-6" }));
}

/// A bot isn't made at an effort its model doesn't have: the box says so in words.
#[test]
fn a_bot_isnt_made_at_an_effort_its_model_lacks() {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let client = BoxClient::new(stand_in.clone());
    let new = |name: &str, variant: Option<&str>, model: &str| kuvo_box::bots::NewBot {
        name: name.into(), look: None, personality: None, project: None, template: None, job: None, request: format!("request-{name}"),
        model: Some(kuvo_box::typed::ModelRef { provider_id: "openai".into(), id: model.into(), variant: variant.map(str::to_owned) }),
    };
    let refused = client.make_bot(&new("Max", Some("max"), "gpt-6")).expect_err("GPT-6 has no max");
    assert!(refused.to_string().contains("GPT-6 has no “max” effort"), "{refused}");
    let made = client.make_bot(&new("Extra", Some("xhigh"), "gpt-6")).expect("one of its own");
    assert_eq!(made.bot.model.and_then(|model| model.variant).as_deref(), Some("xhigh"));
    assert!(said(&stand_in)["bots"].as_array().unwrap().iter().all(|bot| bot["name"] != "Max"), "nothing made");
}

#[gpui::test]
fn clearing_a_suggestions_personality_sends_null(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-suggestion-garden-log");
    assert!(shown(cx, "new-personality-value-Straight Shooter"));
    click(cx, "new-personality-menu");
    click(cx, "menu-item-Default tone");
    assert!(shown(cx, "new-personality-value-Default tone"));
    click(cx, "new-create");
    let made = made(&stand_in);
    assert_eq!((&made["template"], &made["personality"]), (&json!("garden-log"), &Value::Null), "{made}");
    // The box made it with the default tone, not the suggestion's.
    let bot = workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(bot, _)| bot.to_owned()).expect("its conversation"));
    let listed = said(&stand_in)["bots"].as_array().unwrap().iter().find(|each| each["id"] == json!(bot)).cloned().expect("listed");
    assert!(listed.get("personality").is_none(), "{listed}");
}

#[gpui::test]
fn an_older_computer_gets_the_job_the_way_it_takes_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_lacks(&[kuvo_box::bots::MAKE_JOB]);
    stand_in.catalog_bots(vec![StandIn::catalog_bot()]);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    let offered = BoxClient::new(stand_in.clone()).bot_templates().expect("templates");
    let garden = offered.templates.iter().find(|template| template.id == "garden-log").expect("Garden Log").clone();
    click(cx, "new-suggestion-garden-log");
    click(cx, "new-personality-menu");
    click(cx, "menu-item-Default tone");
    click(cx, "new-create");
    // It would keep a template's job over the one typed, and its personality over none: the
    // template stays out, and what it gave is sent as picked.
    assert_eq!(made(&stand_in), json!({ "name": "Garden Log", "look": garden.look.as_ref().map(look_json), "job": { "line": garden.job, "details": garden.instructions } }));
    let bot = workspace.read_with(cx, |workspace, _| workspace.bot_chat().map(|(bot, _)| bot.to_owned()).expect("its conversation"));
    let listed = said(&stand_in)["bots"].as_array().unwrap().iter().find(|each| each["id"] == json!(bot)).cloned().expect("listed");
    assert!(listed.get("personality").is_none(), "the default tone: {listed}");
    assert_eq!(composer_text(&workspace, cx), garden.instructions, "its job waits in the composer");

    // Untouched but for the tone kept: still without the template, with its personality named.
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    click(cx, "new-suggestion-garden-log");
    click(cx, "new-create");
    let made = made(&stand_in);
    assert_eq!((made.get("template"), &made["personality"]), (None, &json!("preset.straight")), "{made}");
}

#[gpui::test]
fn a_bot_without_an_owner_read_has_no_edit_controls(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    // One nothing waits for: listed all the same, as its computer last told the box.
    assert!(shown(cx, "elsewhere-bot_wren") && !waiting(&workspace, cx, "bot_wren"));
    click(cx, "elsewhere-bot_wren");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Wren"));
    assert!(shown(cx,"elsewhere-head-bot_wren"));
    assert!(!shown(cx,"bot-name-field") && !shown(cx,"bot-delete-button") && !shown(cx,"work-none"));
    let view=page(&workspace,cx);
    view.update(cx,|view,cx|view.act(kuvo::bots::Act::Delete,cx));
    assert!(!shown(cx,"bot-sheet"));
}

#[gpui::test]
fn the_page_reads_its_owner_and_keeps_the_last_read_without_editing_offline(cx:&mut TestAppContext){
    let local=StandIn::at(Replies::Never,NOW);
    let owner=local.peer_box("key_devbox").unwrap();
    local.move_bot("bot_docs","devbox");
    owner.add_bot("bot_docs","Docs",json!({"color":"mint","shape":"round","face":"calm"}));
    owner.set_bot_work("bot_docs", vec![
        json!({"session":"ses_docs_working","title":"Draft docs","folder":"/home/sam/docs","project":"/home/sam/docs","state":"working","started":NOW - 60_000.}),
        json!({"session":"ses_docs_asking","title":"Ask docs","folder":"/home/sam/docs","project":"/home/sam/docs","state":"asking","started":NOW - 120_000.}),
    ]);
    owner.set_bot_wakes("bot_docs",vec![json!({"id":"wake1","due":NOW/1000.+60.,"summary":"note1","cancelKey":"abc"})],vec![]);
    let (workspace,cx)=open(cx,local.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx,"elsewhere-bot_docs");
    click(cx,"bot-chat-settings");
    assert!(!owner.seen_at("GET","kuvo/bots/bot_docs/page").is_empty());
    assert!(shown(cx,"bot-tab-memory") && !shown(cx,"bot-model-menu"));
    assert!(shown(cx,"work-wake1"));
    click(cx,"action-work-wake1");
    click(cx,"menu-item-Cancel This Wake-up");
    assert!(shown(cx,"bot-keep") && shown(cx,"bot-stop"));
    click(cx,"bot-keep");
    assert!(!shown(cx,"bot-stop") && owner.seen_at("POST","kuvo/wakes/ses_docs/cancel").is_empty());
    click(cx,"bot-tab-settings");
    assert!(shown(cx,"bot-job-line"));
    owner.bots_readable(false);
    local.bot_computer_away("bot_docs",Some(NOW-60000.));
    let view=page(&workspace,cx);
    let said=BoxClient::new(local.clone()).bots_said().unwrap();
    view.update(cx,|view,cx|view.set_said(kuvo::areas::Reading::Ready(said),cx));
    cx.run_until_parked();
    assert!(shown(cx,"bot-standing-Read only until devbox is back"));
    assert!(shown(cx,"bot-job-line") && !shown(cx,"bot-model-menu"));
    assert!(view.read_with(cx, |view, cx| {
        view.name_field().read(cx).is_read_only()
            && view.job_fields().0.read(cx).is_read_only()
            && view.job_fields().1.read(cx).is_read_only()
    }));
    click(cx,"bot-delete-button");
    assert!(!shown(cx,"bot-sheet"));
    click(cx,"bot-tab-memory");
    click(cx,"bot-note-MEMORY.md");
    // Memory wasn't opened while its computer was there: the note says where its words are.
    assert!(shown(cx,"bot-note-away-MEMORY.md") && !shown(cx,"bot-note-text-MEMORY.md") && !shown(cx,"bot-note-edit"));

    // They come once it's back, and stay when it goes away again.
    let now_away = |cx: &mut VisualTestContext, seen: Option<f64>| {
        owner.bots_readable(seen.is_none());
        local.bot_computer_away("bot_docs", seen);
        let said = BoxClient::new(local.clone()).bots_said().unwrap();
        view.update(cx, |view, cx| view.set_said(kuvo::areas::Reading::Ready(said), cx));
        cx.run_until_parked();
    };
    now_away(cx, None);
    assert!(shown(cx,"bot-note-text-MEMORY.md") && shown(cx,"bot-note-edit"));
    now_away(cx, Some(NOW-60000.));
    assert!(shown(cx,"bot-note-text-MEMORY.md") && !shown(cx,"bot-note-edit"));
    assert!(owner.seen_at("DELETE","kuvo/bots/bot_docs").is_empty());
}

#[gpui::test]
fn a_slow_or_failed_read_while_connected_keeps_the_page_normal_and_editable(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let owner = local.peer_box("key_devbox").unwrap();
    local.move_bot("bot_docs", "devbox");
    owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
    let (workspace, cx) = open(cx, local.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "elsewhere-bot_docs");
    click(cx, "bot-chat-settings");
    click(cx, "bot-tab-settings");
    let view = page(&workspace, cx);
    assert!(shown(cx, "bot-name-field") && shown(cx, "bot-model-menu"));
    assert!(!shown(cx, "bot-standing-Read only until devbox is back"));

    // Its computer is still connected to this box, but stops answering a read for now.
    owner.set_down(true);
    view.update(cx, |view, cx| view.read(cx));
    cx.run_until_parked();
    assert!(!shown(cx, "bot-standing-Read only until devbox is back"));
    assert!(shown(cx, "bot-name-field") && shown(cx, "bot-model-menu"));
    assert!(view.read_with(cx, |view, cx| {
        !view.name_field().read(cx).is_read_only()
            && !view.job_fields().0.read(cx).is_read_only()
            && !view.job_fields().1.read(cx).is_read_only()
    }));
    assert!(view.read_with(cx, |view, _| view.shown() == &Shown::Elsewhere("bot_docs".into())));

    // Once it answers, an edit goes through as usual.
    owner.set_down(false);
    click(cx, "bot-name-field");
    cx.simulate_keystrokes("cmd-a");
    cx.simulate_input("Docs Two");
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"name": "Docs Two"})]);
}

#[gpui::test]
fn an_offline_bot_page_keeps_its_last_copy_read_only_with_a_quiet_line_and_offline_sidebar_row(cx: &mut TestAppContext) {
    let local = StandIn::at(Replies::Never, NOW);
    let owner = local.peer_box("key_devbox").unwrap();
    local.forget_bot_elsewhere("bot_scout");
    local.move_bot("bot_docs", "devbox");
    owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
    owner.set_bot_work("bot_docs", vec![
        json!({"session":"ses_docs_working","title":"Draft docs","folder":"/home/sam/docs","project":"/home/sam/docs","state":"working","started":NOW - 60_000.}),
        json!({"session":"ses_docs_asking","title":"Ask docs","folder":"/home/sam/docs","project":"/home/sam/docs","state":"asking","started":NOW - 120_000.}),
    ]);
    let (workspace, cx) = open(cx, local.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "elsewhere-bot_docs");
    click(cx, "bot-chat-settings");
    click(cx, "bot-tab-settings");
    let view = page(&workspace, cx);
    assert!(shown(cx, "bot-name-field") && !shown(cx, "bot-standing-Read only until devbox is back"));
    assert!(!shown(cx, "bot-avatar-offline"));

    owner.set_down(true);
    local.bot_computer_away("bot_docs", Some(NOW - 60_000.));
    let area = workspace.read_with(cx, |workspace, _| workspace.area_view(Area::Bots).expect("Bots").clone());
    area.update(cx, |area, cx| area.shown(cx));
    cx.run_until_parked();

    assert!(shown(cx, "bot-standing-Read only until devbox is back"));
    assert!(shown(cx, "bot-name-field") && shown(cx, "bot-job-line") && !shown(cx, "bot-job-details"));
    assert!(view.read_with(cx, |view, cx| {
        view.name_field().read(cx).is_read_only()
            && view.job_fields().0.read(cx).is_read_only()
            && view.job_fields().1.read(cx).is_read_only()
    }));
    assert!(!shown(cx, "bot-model-menu") && !shown(cx, "bot-avatar-edit"));

    // Editing is disabled: typing changes nothing and sends nothing.
    click(cx, "bot-name-field");
    cx.simulate_input("Changed");
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, cx| view.name_field().read(cx).text().to_owned()), "Docs");
    assert!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs").is_empty());

    // Its row in the sidebar is offline, never at work with a green dot.
    let row = bounds(cx, "elsewhere-bot_docs").expect("its sidebar row");
    let mark = bounds(cx, "bot-avatar-offline").expect("its offline mark");
    assert!(mark.center().x >= row.left() && mark.center().x <= row.right() && mark.center().y >= row.top() && mark.center().y <= row.bottom());
    assert!(bounds(cx, "bot-avatar-at-work").is_none_or(|work| {
        work.center().x < row.left() || work.center().x > row.right() || work.center().y < row.top() || work.center().y > row.bottom()
    }));
}

#[gpui::test]
fn a_bot_held_for_a_computer_shows_as_itself_by_the_name_and_look_the_box_gives(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    // A delete held for a bot (no name in what's held), which its computer then refuses: both name
    // it as the box does.
    click(cx, "elsewhere-bot_wren");
    BoxClient::new(stand_in.clone()).delete_bot("bot_wren").unwrap();
    assert_eq!(title(&workspace, cx).as_deref(), Some("Wren"));
    stand_in.refuse_bot_edit("bot_wren", "lab", "lab didn’t delete the bot.");
    stand_in.forget_bot_elsewhere("bot_wren");
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.dispatch_action(kuvo::area::ShowBots);
    // No computer lists it now: known by the refusal alone, still as itself, and not changed from here.
    assert!(shown(cx, "elsewhere-bot_wren"));
    click(cx, "elsewhere-bot_wren");
    assert_eq!(title(&workspace, cx).as_deref(), Some("Wren"));
    assert!(shown(cx, "bot-refused-0") && !shown(cx, "bot-name-field") && !shown(cx, "bot-delete-button"));
}

#[gpui::test]
fn its_effort_is_picked_from_its_models_own_and_sent_alone(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    let variant = |cx: &mut VisualTestContext| page.read_with(cx, |page, _| page.bot().and_then(|bot| bot.model.as_ref().and_then(|model| model.variant.clone())));
    assert_eq!(variant(cx), Some("high".into()));
    click(cx, "bot-model-menu");
    assert!(shown(cx, "model-effort-max") && !shown(cx, "model-effort-extra"), "its model's own efforts, as the box lists them");
    click(cx, "model-effort-low");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![json!({ "effort": "low" })]);
    assert_eq!(variant(cx), Some("low".into()), "the box's answer");
    // None: the model's own, sent as null.
    click(cx, "bot-model-menu");
    click(cx, "model-effort-default");
    assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").last(), Some(&json!({ "effort": null })));
    assert_eq!(variant(cx), None);
    assert!(shown(cx, "bot-model-value-Claude Opus 5.5 · Default"));
    // A model with no efforts of its own has no Effort row.
    click(cx, "bot-model-menu");
    click(cx, "model-rail-google");
    click(cx, "model-row-google/gemini-3-pro");
    assert!(shown(cx, "model-picker") && !shown(cx, "model-effort-default"));
}

#[gpui::test]
fn deleting_a_bot_is_asked_first(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_docs");
    click(cx, "bot-tab-settings");
    click(cx, "bot-delete-button");
    assert_eq!(page.read_with(cx, |page, _| page.sheet().cloned()), Some(Sheet::Delete));
    // The confirm shows what the box says deleting it takes with it, each line as it is.
    let lines = page.read_with(cx, |page, _| page.deletes());
    let listed = said(&stand_in)["bots"].as_array().and_then(|all| all.iter().find(|bot| bot["id"] == json!("bot_docs")).cloned()).expect("listed");
    assert_eq!(lines.iter().map(|line| json!(line.words)).collect::<Vec<_>>(), listed["deletes"].as_array().unwrap().iter().map(|line| line["words"].clone()).collect::<Vec<_>>());
    assert!(lines.len() >= 4 && lines.iter().any(|line| line.words.contains("goes to the Trash")) && lines.last().is_some_and(|line| line.kept));
    assert!(shown(cx, "sheet-delete-0") && shown(cx, &format!("sheet-delete-{}", lines.len() - 1)) && !shown(cx, &format!("sheet-delete-{}", lines.len())));
    // Return doesn't delete: only its button does.
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(stand_in.seen_at("DELETE", "kuvo/bots/bot_docs").is_empty() && shown(cx, "bot-sheet"));
    let next = after(&sidebar_bots(&workspace, cx), &Shown::Bot("bot_docs".into()));
    // (Docs is the last here: the one below it is the first on your other computers.)
    click(cx, "sheet-save");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/bots/bot_docs").len(), 1);
    // Its page doesn't stay on it: the bot below it in the sidebar is picked (#5335).
    assert!(!shown(cx, "bot-bot_docs") && !shown(cx, "bots-empty") && !shown(cx, "elsewhere-done"), "gone from the list, its page with it");
    assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), next);
    let head = match &next { Shown::Elsewhere(id) => format!("elsewhere-head-{id}"), _ => "bot-head".to_owned() };
    assert!(shown(cx, &head), "its page");
    // Back doesn't come back to a page for a bot that's gone: it passes over it.
    cx.simulate_keystrokes("cmd-[");
    cx.run_until_parked();
    assert!(!shown(cx, "bot-gone") && title(&workspace, cx).as_deref() != Some("Docs"));
}

/// Deleting each of this computer's bots in turn, from the last, picks the one below it in the
/// sidebar (the first on your other computers, for the last of this one's), never a page for one
/// that's gone (#5335).
#[gpui::test]
fn deleting_bots_one_after_another_always_picks_the_next_in_the_sidebar(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    loop {
        let listed = sidebar_bots(&workspace, cx);
        let Some(Shown::Bot(last)) = listed.iter().filter(|each| matches!(each, Shown::Bot(_))).last().cloned() else { break };
        let expected = after(&listed, &Shown::Bot(last.clone()));
        let page = bot(&workspace, cx, &last);
        click(cx, "bot-tab-settings");
        click(cx, "bot-delete-button");
        click(cx, "sheet-save");
        assert!(!shown(cx, &format!("bot-{last}")) && !shown(cx, "elsewhere-done"), "{last} gone, its page with it");
        assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), expected, "after {last}");
    }
}

#[gpui::test]
fn deleting_a_bot_that_moved_away_is_held_for_its_computer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    bot(&workspace, cx, "bot_docs");
    click(cx, "bot-tab-settings");
    stand_in.move_bot("bot_docs", "studio-mini");
    click(cx, "bot-delete-button");
    click(cx, "sheet-save");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/bots/bot_docs").len(), 1);
    // Taken and held (202): it waits under the other computers, and its page says what waits.
    assert!(!shown(cx, "bot-sheet") && shown(cx, "elsewhere-bot_docs"));
    click(cx, "elsewhere-bot_docs");
    assert!(shown(cx, "bot-held"));
}

#[gpui::test]
fn bots_that_cant_be_read_and_a_box_with_none_say_so(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bots_readable(false);
    let (_workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(shown(cx, "bots-failed") && !shown(cx, "bots-empty"));
    // Its Try Again reads them again, in place (it said "Reopen Bots to try again").
    stand_in.bots_readable(true);
    click(cx, "bots-failed-retry");
    assert!(shown(cx, "bot-bot_mira") && shown(cx, "bots-empty"));
}

#[gpui::test]
fn a_work_queue_that_failed_can_be_asked_again_and_a_partial_one_says_who_didnt_answer(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_page_queue(Some(Value::Null));
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    // Its read failed: said in its row, with Try Again, and no count.
    let words = |cx: &VisualTestContext| page.read_with(cx, |page, _| page.work_said("queue"));
    assert_eq!(words(cx), Some(("Couldn’t load the Work Queue.".into(), String::new())));
    assert!(shown(cx, "bot-section-from-retry") && !shown(cx, "bot-section-from-meta"));

    // Now one computer didn't answer: what came is counted, with one quiet line naming it.
    let items: Vec<Value> = (0..5).map(|i| json!({"id":format!("i{i}"),"title":format!("Item {i}"),"status":"todo"})).collect();
    stand_in.bot_page_queue(Some(json!({"items":items,"statuses":[{"id":"todo","name":"Todo","closed":false}],
        "pendingComputers":[{"id":"key_windows","name":"Windows PC"}]})));
    let reads = stand_in.seen_at("GET", "kuvo/bots/bot_mira/page").len();
    click(cx, "bot-section-from-retry");
    assert_eq!(stand_in.seen_at("GET", "kuvo/bots/bot_mira/page").len(), reads + 1);
    assert_eq!(words(cx), Some(("Items you hand it".into(), "5 open".into())));
    assert_eq!(page.read_with(cx, |page, _| page.section_line("from")).as_deref(), Some("Windows PC didn’t answer."));

    // Every computer answered: no line at all.
    stand_in.bot_page_queue(Some(json!({"items":[],"statuses":[],"pendingComputers":[]})));
    click(cx, "bot-section-from-retry");
    assert!(!shown(cx, "bot-section-from-retry") && !shown(cx, "bot-section-from-meta") && shown(cx, "work-queue-None open"));
}

#[gpui::test]
fn a_partial_bot_page_fills_in_when_another_computer_returns(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.bot_page_queue(Some(json!({"items":[],"statuses":[],"pendingComputers":[{"id":"key_windows","name":"Windows PC"}]})));
    let (workspace, cx) = open(cx, stand_in.clone());
    let page = bot(&workspace, cx, "bot_mira");
    let computer = |away: bool| kuvo_box::models::RunsOnComputer {
        computer: kuvo_box::models::NamedComputer { id: "key_windows".into(), name: "Windows PC".into() },
        here: false, away, last_seen: None, updating: false,
    };
    page.update(cx, |page, cx| page.set_runs_on(vec![computer(true)], NOW, cx));
    assert!(shown(cx, "bot-section-from-meta") && !shown(cx, "work-queue-None open"), "Windows PC may have some");
    stand_in.bot_page_queue(Some(json!({"items":[{"id":"back","title":"From Windows","status":"todo"}],
        "statuses":[{"id":"todo","name":"Todo","closed":false}],"pendingComputers":[]})));
    page.update(cx, |page, cx| page.set_runs_on(vec![computer(false)], NOW, cx));
    cx.run_until_parked();
    assert!(shown(cx, "work-queue-1 open"), "the open page should fill in without a click");
    assert!(!shown(cx, "bot-section-from-meta") && !shown(cx, "bot-section-from-retry"));
}

#[gpui::test]
fn a_first_run_offers_a_new_bot_and_a_narrow_window_keeps_the_page(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx, StandIn::empty(Replies::Never));
    cx.dispatch_action(kuvo::area::ShowBots);
    assert!(shown(cx, "bots-empty"));
    click(cx, "bots-empty-new");
    assert_eq!(title(&workspace, cx).as_deref(), Some("New Bot"));
    // Narrow, New Bot's column and its pickers stay inside the window.
    cx.simulate_resize(size(px(550.), px(900.)));
    cx.run_until_parked();
    for selector in ["new-name-field", "new-pickers", "new-model-menu", "new-runs-on-menu"] {
        let at = bounds(cx, selector).unwrap_or_else(|| panic!("{selector}"));
        assert!(at.left() >= px(0.) && at.right() <= px(550.), "{selector}: {at:?}");
    }

    let (workspace, cx) = open(cx, StandIn::at(Replies::Never, NOW));
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    cx.simulate_resize(size(px(550.), px(820.)));
    cx.run_until_parked();
    assert!(!shown(cx, "area-sidebar") && shown(cx, "bot-head") && shown(cx, "bot-chat"), "the sidebar folds away; the page and its Chat stay");
    let name = bounds(cx, "bot-name-field").unwrap();
    let avatar = bounds(cx, "bot-avatar-edit").unwrap();
    assert!(!shown(cx, "bot-job-details"));
    let name_row = bounds(cx, "bot-profile-name").unwrap();
    let description_row = bounds(cx, "bot-profile-description").unwrap();
    assert_eq!(description_row.top(), name_row.bottom());
    click(cx, "bot-tab-job");
    let edit = bounds(cx, "bot-job-edit").unwrap();
    click(cx, "bot-job-edit");
    let (job, save) = (bounds(cx, "bot-job-details").unwrap(), bounds(cx, "bot-job-save").unwrap());
    for at in [avatar, name, name_row, description_row, edit, job, save] {
        assert!(at.left() >= px(0.) && at.right() <= px(550.), "the column fits the window: {at:?}");
    }
}

/// The app's way: the box asked off the window's thread, its answers coming in later, perhaps
/// after you've gone on to something else.
mod live {
    use super::*;
    use gpui::{AppContext as _, Context, IntoElement, ParentElement, Render, Styled, Window, div};
    use kuvo::areas::Reading;
    use kuvo::bots::Act;

    struct Host {
        page: Entity<BotsView>,
    }

    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.page.clone())
        }
    }

    fn host<'a>(cx: &'a mut TestAppContext, stand_in: &StandIn) -> (Entity<BotsView>, &'a mut VisualTestContext) {
        cx.update(|cx| {
            Theme::init(Appearance::Light, cx);
            kuvo::bind_keys(cx);
        });
        let client = BoxClient::new(stand_in.clone());
        let said = client.bots_said().expect("the stand-in's bots");
        let (host, cx) = cx.add_window_view(|_, cx| Host { page: cx.new(|cx| BotsView::new(client, true, cx)) });
        let page = host.read_with(cx, |host, _| host.page.clone());
        cx.simulate_resize(size(px(1280.), px(1600.)));
        page.update(cx, |page, cx| page.set_said(Reading::Ready(said), cx));
        cx.run_until_parked();
        (page, cx)
    }

    #[gpui::test]
    fn memory_drafts_restore_each_file_with_its_original_revision(app: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let local = StandIn::at(Replies::Never, NOW);
        app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let (page, cx) = host(app, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-memory");
        let write = |cx: &mut VisualTestContext, file: &str, words: &str| {
            click(cx, &format!("bot-note-{file}"));
            click(cx, "bot-note-edit");
            cx.simulate_keystrokes("cmd-a backspace");
            cx.simulate_input(words);
            cx.run_until_parked();
        };
        write(cx, "MEMORY.md", "My index");
        // The next one's edit leaves this one's words in it.
        write(cx, "memory/releases.md", "");
        cx.update(|window, cx| {
            kuvo::unsent::write_now(cx).unwrap();
            window.remove_window();
        });
        drop(page);

        local.write_bot_note("bot_mira", "MEMORY.md", "Changed by the bot", 0.);
        app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let (page, cx) = host(app, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-memory");
        // Each waits in its note, a deletion too; what the bot wrote since is what's read there.
        for (file, revision, words) in [("MEMORY.md", "revision-# Notes", "My index"), ("memory/releases.md", "revision-Ship on Friday.", "")] {
            click(cx, &format!("bot-note-{file}"));
            assert!(shown(cx, &format!("bot-note-text-{file}")));
            click(cx, "bot-note-edit");
            assert_eq!(page.read_with(cx, |page, cx| page.note_words(cx)).as_deref(), Some(words));
            click(cx, "bot-memory-save");
            let sent = bodies(&local, "PUT", "kuvo/bots/bot_mira/memory").pop().unwrap();
            assert_eq!((&sent["file"], &sent["revision"], &sent["text"]), (&json!(file), &json!(revision), &json!(words)));
            if shown(cx, "bot-memory-conflict") {
                assert_eq!(file, "MEMORY.md");
                click(cx, "bot-memory-mine");
            }
            assert_eq!(local.bot_note("bot_mira", file).as_deref(), Some(words));
            click(cx, &format!("bot-note-{file}"));
        }
        cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
        let stored = std::fs::read(folder.path().join("unsent.json")).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&stored).unwrap(), json!({}));
    }

    #[gpui::test]
    fn a_partial_bot_page_rechecks_a_late_answer_until_complete(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        stand_in.bot_page_queue(Some(json!({"items":[],"pendingComputers":[{"id":"key_windows","name":"Windows PC"}]})));
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        assert!(shown(cx, "bot-section-from-meta") && !shown(cx, "work-queue-None open"));
        stand_in.bot_page_queue(None);
        cx.executor().advance_clock(std::time::Duration::from_secs(30));
        cx.run_until_parked();
        assert!(shown(cx, "work-queue-None open") && !shown(cx, "bot-section-from-meta"));
        let reads = stand_in.seen_at("GET", "kuvo/bots/bot_mira/page").len();
        cx.executor().advance_clock(std::time::Duration::from_secs(60));
        cx.run_until_parked();
        assert_eq!(stand_in.seen_at("GET", "kuvo/bots/bot_mira/page").len(), reads);
    }

    /// Docs, a bot on devbox, with its page's read held where `held`.
    fn docs_on_devbox<'a>(cx: &'a mut TestAppContext, held: bool, ready: impl FnOnce(&StandIn)) -> (StandIn, StandIn, Entity<BotsView>, Option<async_channel::Sender<()>>, &'a mut VisualTestContext) {
        let local = StandIn::at(Replies::Never, NOW);
        let owner = local.peer_box("key_devbox").unwrap();
        local.move_bot("bot_docs", "devbox");
        owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
        ready(&owner);
        let (page, cx) = host(cx, &local);
        let release = held.then(|| page.update(cx, |page, _| page.hold_page_read()));
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        (local, owner, page, release, cx)
    }

    fn pass(cx: &mut VisualTestContext, seconds: u64) {
        cx.executor().advance_clock(std::time::Duration::from_secs(seconds));
        cx.run_until_parked();
    }

    const DOCS_PAGE: &str = "kuvo/bots/bot_docs/page";

    #[gpui::test]
    fn a_page_its_computer_cant_open_says_so_and_opens_by_itself_once_it_can(cx: &mut TestAppContext) {
        let (_local, owner, _page, _, cx) = docs_on_devbox(cx, false, |owner| owner.bots_readable(false));
        assert!(shown(cx, "elsewhere-head-bot_docs") && shown(cx, "page-failed") && !shown(cx, "page-loading"));
        // Pressed while it still can't: the same line, with its button back.
        click(cx, "page-failed-retry");
        cx.run_until_parked();
        assert!(shown(cx, "elsewhere-head-bot_docs") && shown(cx, "page-failed-retry"));
        owner.bots_readable(true);
        pass(cx, 10);
        assert!(shown(cx, "bot-section-sessions") && !shown(cx, "page-failed"));
        let reads = owner.seen_at("GET", DOCS_PAGE).len();
        pass(cx, 120);
        assert_eq!(owner.seen_at("GET", DOCS_PAGE).len(), reads, "a page that's there isn't asked for again");
    }

    #[gpui::test]
    fn a_page_nobody_answers_for_says_so_and_a_late_answer_still_opens_it(cx: &mut TestAppContext) {
        let (local, owner, page, release, cx) = docs_on_devbox(cx, true, |_| {});
        assert!(shown(cx, "elsewhere-head-bot_docs") && shown(cx, "page-loading"));
        // A bot at work changes its row all the time: neither the read nor the wait starts over.
        let mut said = BoxClient::new(local.clone()).bots_said().unwrap();
        for step in 0..4 {
            pass(cx, 4);
            said.elsewhere.iter_mut().find(|bot| bot.id == "bot_docs").unwrap().last_reply = Some(format!("Step {step}"));
            page.update(cx, |page, cx| page.set_said(Reading::Ready(said.clone()), cx));
            cx.run_until_parked();
        }
        assert_eq!(owner.seen_at("GET", DOCS_PAGE).len(), 1);
        assert!(shown(cx, "elsewhere-head-bot_docs") && shown(cx, "page-failed-retry") && !shown(cx, "page-loading"));
        drop(release);
        cx.run_until_parked();
        assert!(shown(cx, "bot-section-sessions") && !shown(cx, "page-failed"));
    }

    #[gpui::test]
    fn a_page_that_never_comes_is_asked_for_again(cx: &mut TestAppContext) {
        let (_local, owner, page, release, cx) = docs_on_devbox(cx, true, |_| {});
        // It's called slow first, on every tab, with nothing else changed.
        pass(cx, 5);
        for tab in ["bot-tab-job", "bot-tab-settings", "bot-tab-memory", "bot-tab-work"] {
            click(cx, tab);
            assert!(shown(cx, "bot-standing-devbox is taking longer than usual") && !shown(cx, "page-failed"), "{tab}");
        }
        pass(cx, 10);
        assert!(shown(cx, "page-failed-retry") && !shown(cx, "bot-standing-devbox is taking longer than usual"));
        // Try Again says it's at it, in place, until it's too long again.
        let again = page.update(cx, |page, _| page.hold_page_read());
        click(cx, "page-failed-retry");
        cx.run_until_parked();
        assert!(shown(cx, "page-failed"));
        // (It turns where it was, and another press asks nothing more.)
        click(cx, "page-failed-retry");
        cx.run_until_parked();
        assert_eq!(owner.seen_at("GET", DOCS_PAGE).len(), 2);
        pass(cx, 15);
        assert!(shown(cx, "page-failed-retry"));
        pass(cx, 60);
        assert!(shown(cx, "bot-section-sessions") && !shown(cx, "page-failed"));
        drop((release, again));
    }

    #[gpui::test]
    fn a_computer_still_being_reached_isnt_called_silent_yet(cx: &mut TestAppContext) {
        let (_local, owner, page, _, cx) = docs_on_devbox(cx, false, |owner| owner.set_down(true));
        pass(cx, 4);
        assert!(shown(cx, "page-loading") && !shown(cx, "page-failed") && !shown(cx, "bot-standing-devbox is taking longer than usual"));
        owner.set_down(false);
        pass(cx, 2);
        assert!(shown(cx, "bot-section-sessions"));
        // One that stays silent is, and a bot opened after it starts afresh.
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        assert!(!shown(cx, "page-failed"));
    }

    #[gpui::test]
    fn a_computer_that_stays_unreached_is_said_to_be_and_opens_once_its_back(cx: &mut TestAppContext) {
        let (_local, owner, _page, _, cx) = docs_on_devbox(cx, false, |owner| owner.set_down(true));
        for _ in 0..8 {
            pass(cx, 2);
        }
        assert!(shown(cx, "elsewhere-head-bot_docs") && shown(cx, "page-failed-retry"));
        owner.set_down(false);
        pass(cx, 10);
        assert!(shown(cx, "bot-section-sessions") && !shown(cx, "page-failed"));
    }

    #[gpui::test]
    fn a_bot_with_thousands_of_sessions_opens_from_another_computer(cx: &mut TestAppContext) {
        let (_local, _owner, _page, _, cx) = docs_on_devbox(cx, false, |owner| {
            owner.set_bot_work("bot_docs", (0..3000).map(|n| json!({
                "session":format!("ses_{n}"),"title":format!("Task {n}"),"folder":"/home/sam/docs","project":"/home/sam/docs","state":"finished","started":NOW - 60_000. * n as f64,
            })).collect());
        });
        assert!(shown(cx, "bot-section-sessions") && !shown(cx, "page-failed"));
    }

    #[gpui::test]
    fn an_answer_that_comes_after_youve_gone_to_another_bot_is_its_own_bots(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        click(cx, "bot-name-field");
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_input("Mira Two");
        // Save, and before the box answers: on to another bot, and its Delete asked.
        page.update(cx, |page, cx| {
            page.save_editor(cx);
            page.show(Some("bot:bot_docs"), cx);
            page.act(Act::Delete, cx);
        });
        cx.run_until_parked();
        // Mira's answer renamed Mira; Docs Keeper's confirm is still asked, and nothing was deleted.
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![json!({ "name": "Mira Two" })]);
        assert_eq!(page.read_with(cx, |page, _| (page.sheet().cloned(), page.bot().map(|bot| bot.name.clone()))), (Some(Sheet::Delete), Some("Docs Keeper".into())));
        assert!(stand_in.seen_at("DELETE", "kuvo/bots/bot_docs").is_empty());
        // Its Delete still works (nothing was left saving).
        click(cx, "sheet-save");
        assert_eq!(stand_in.seen_at("DELETE", "kuvo/bots/bot_docs").len(), 1);
        assert!(!shown(cx, "bot-sheet"));
    }

    #[gpui::test]
    fn another_setting_waits_for_an_inline_save(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        click(cx, "bot-name-field");
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_input("Mira Two");
        page.update(cx, |page, cx| {
            page.save_editor(cx);
            page.act(Act::SetEffort(Some("low".into())), cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![json!({ "name": "Mira Two" })]);
        click(cx, "bot-model-menu");
        click(cx, "model-effort-low");
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").last(), Some(&json!({ "effort": "low" })));
    }

    #[gpui::test]
    fn a_profile_draft_survives_a_held_edit_refused_by_the_new_computer(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let local = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        local.move_bot("bot_docs", "studio-mini");
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text("New description", cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"New description"})]);
        cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
        let stored: Value = serde_json::from_slice(&std::fs::read(folder.path().join("unsent.json")).unwrap()).unwrap();
        assert_eq!(stored["sent-edit:bot:bot_docs:jobLine"]["words"], "New description");
        // Blurring, switching tabs or switching bots does not send the held text again.
        click(cx, "bot-tab-job");
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);
        // The new computer refuses the held change later: the draft stays, unsent.
        local.refuse_bot_edit("bot_docs", "studio-mini", "The description is too long.");
        page.update(cx, |page, cx| {
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
        let stored: Value = serde_json::from_slice(&std::fs::read(folder.path().join("unsent.json")).unwrap()).unwrap();
        assert_eq!(stored["sent-edit:bot:bot_docs:jobLine"]["words"], "New description");
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);
    }

    #[gpui::test]
    fn reverting_a_held_profile_edit_sends_the_saved_text(cx: &mut TestAppContext) {
        let local = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        let saved = page.read_with(cx, |page, _| page.bot().unwrap().job.clone());
        local.move_bot("bot_docs", "studio-mini");
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text("New description", cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"New description"})]);
        // Typing the saved text back replaces the held edit at the box; it is not
        // skipped just because it matches what is saved there.
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text(&saved, cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs"), vec![
            json!({"jobLine":"New description"}),
            json!({"jobLine":saved}),
        ]);
    }

    #[gpui::test]
    fn a_refused_held_profile_edit_stays_unsent_on_blur_and_retries_on_enter(cx: &mut TestAppContext) {
        let local = StandIn::at(Replies::Never, NOW);
        let owner = local.peer_box("key_devbox").unwrap();
        let (page, cx) = host(cx, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        local.move_bot("bot_docs", "devbox");
        owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text("New description", cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"New description"})]);
        // The list catches up: the bot lives on devbox and the box holds the edit for it.
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        page.update(cx, |page, cx| {
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        // Blurring does not send the held edit again.
        click(cx, "bot-tab-job");
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);
        assert!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs").is_empty());
        // devbox refuses it: the words stay, marked unsaved, so blur doesn't resend but Enter retries.
        local.refuse_bot_edit("bot_docs", "devbox", "The description is too long.");
        page.update(cx, |page, cx| {
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        cx.run_until_parked();
        assert!(shown(cx, "bot-edit-error"));
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "New description");
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);
        assert!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs").is_empty());
        click(cx, "bot-job-line");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"New description"})]);
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);
        assert!(!shown(cx, "bot-edit-error"));
    }

    #[gpui::test]
    fn a_reverted_held_profile_edit_survives_a_list_refresh_before_save(cx: &mut TestAppContext) {
        let local = StandIn::at(Replies::Never, NOW);
        let owner = local.peer_box("key_devbox").unwrap();
        let (page, cx) = host(cx, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        local.move_bot("bot_docs", "devbox");
        owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text("New description", cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"New description"})]);
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        page.update(cx, |page, cx| {
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        let saved = page.read_with(cx, |page, _| page.bot().unwrap().job.clone());
        page.update(cx, |page, cx| page.job_fields().0.update(cx, |field, cx| field.set_text(&saved, cx)));
        cx.run_until_parked();
        // A list refresh between typing the saved text and Save must not drop the held edit.
        local.add_bot("bot_other", "Other", json!({"color":"mint","shape":"round","face":"calm"}));
        page.update(cx, |page, cx| {
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), saved);
        page.update(cx, |page, cx| page.save_editor(cx));
        cx.run_until_parked();
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":saved})]);
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);
    }

    #[gpui::test]
    fn escape_on_a_held_profile_edit_keeps_it_held_and_sends_nothing(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let local = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        local.move_bot("bot_docs", "studio-mini");
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text("New description", cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"New description"})]);
        // Typing over the held words and pressing Escape goes back to them, and sends nothing.
        for typed in ["Something else", "New description"] {
            page.update(cx, |page, cx| {
                page.job_fields().0.update(cx, |field, cx| field.set_text(typed, cx));
                page.job_fields().0.update(cx, |_, cx| cx.emit(kuvo_ui::text_field::TextFieldEvent::Cancel));
            });
            cx.run_until_parked();
            assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "New description");
        }
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);
        assert!(!shown(cx, "bot-edit-error"));
        // The held words keep their slot, so a refusal later can't lose them.
        cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
        let stored: Value = serde_json::from_slice(&std::fs::read(folder.path().join("unsent.json")).unwrap()).unwrap();
        assert_eq!(stored["sent-edit:bot:bot_docs:jobLine"]["words"], "New description");
    }

    #[gpui::test]
    fn a_held_profile_edit_survives_a_restart_and_a_later_refusal(app: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let local = StandIn::at(Replies::Never, NOW);
        let owner = local.peer_box("key_devbox").unwrap();
        let (page, cx) = host(app, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        local.move_bot("bot_docs", "devbox");
        owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text("New description", cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"New description"})]);
        cx.update(|window, cx| {
            kuvo::unsent::write_now(cx).unwrap();
            window.remove_window();
        });
        drop(page);

        // Reload from disk, as on an app restart: the box still holds the edit, so the words
        // show as waiting, not as unsaved, and aren't sent again.
        let mut previous = BoxClient::new(local.clone()).bots_said().unwrap();
        previous.held.clear();
        local.bots_held_sayable(false);
        app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let (page, cx) = host(app, &local);
        page.update(cx, |page, cx| {
            let partial = BoxClient::new(local.clone()).bots_said().unwrap().keeping(Some(&previous));
            page.set_said(Reading::Ready(partial), cx);
            page.show(Some("elsewhere:bot_docs"), cx);
        });
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "New description");
        // The bot page arrived before the list of held changes.
        click(cx, "bot-job-line");
        cx.simulate_keystrokes("enter escape");
        cx.run_until_parked();
        assert!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs").is_empty());
        cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
        let stored: Value = serde_json::from_slice(&std::fs::read(folder.path().join("unsent.json")).unwrap()).unwrap();
        assert_eq!(stored["sent-edit:bot:bot_docs:jobLine"]["words"], "New description");
        local.bots_held_sayable(true);
        page.update(cx, |page, cx| {
            page.set_said(Reading::Ready(BoxClient::new(local.clone()).bots_said().unwrap()), cx);
        });
        cx.run_until_parked();
        assert!(shown(cx, "bot-held"));
        assert!(!shown(cx, "bot-edit-error"));
        click(cx, "bot-tab-job");
        click(cx, "bot-tab-settings");
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);

        // devbox refuses it: the words stay, unsent and marked, until Enter.
        local.refuse_bot_edit("bot_docs", "devbox", "The description is too long.");
        page.update(cx, |page, cx| {
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        click(cx, "bot-tab-job");
        click(cx, "bot-tab-settings");
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "New description");
        assert!(shown(cx, "bot-edit-error"));
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);
        assert!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs").is_empty());
        click(cx, "bot-job-line");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"New description"})]);
    }

    #[gpui::test]
    fn a_peer_holds_an_edit_across_a_second_move_and_restart(app: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let local = StandIn::at(Replies::Never, NOW);
        let peer = local.peer_box("key_devbox").unwrap();
        let look = json!({"color":"mint","shape":"round","face":"calm"});
        local.move_bot("bot_docs", "devbox");
        peer.add_bot("bot_docs", "Docs", look.clone());
        let (page, cx) = host(app, &local);
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        // Before the save reaches devbox the bot moves back here.
        peer.move_bot("bot_docs", "home");
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text("Held there", cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&peer, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"Held there"})]);
        cx.update(|window, cx| {
            kuvo::unsent::write_now(cx).unwrap();
            window.remove_window();
        });
        drop(page);

        local.add_bot("bot_docs", "Docs", look);
        app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let (page, cx) = host(app, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        assert!(shown(cx, "bot-held"));
        assert!(!shown(cx, "bot-edit-error"));
        click(cx, "bot-job-line");
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_input("A later draft");
        cx.simulate_keystrokes("escape enter");
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "Held there");
        assert!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").is_empty());
        peer.refuse_bot_edit("bot_docs", "home", "Refused");
        page.update(cx, |page, cx| page.read(cx));
        cx.run_until_parked();
        assert!(!shown(cx, "bot-held"));
        assert!(shown(cx, "bot-edit-error"));
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "Held there");
    }

    #[gpui::test]
    fn a_held_profile_edit_the_bots_computer_takes_stays_saved_while_its_copy_catches_up(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        cx.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let local = StandIn::at(Replies::Never, NOW);
        let owner = local.peer_box("key_devbox").unwrap();
        let (page, cx) = host(cx, &local);
        page.update(cx, |page, cx| page.show(Some("bot:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        local.move_bot("bot_docs", "devbox");
        owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text("New description", cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"New description"})]);
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        // devbox takes it; the page's copy of the bot is still the one read before.
        local.take_held_bot_edit("bot_docs");
        let reread = |page: &Entity<BotsView>, cx: &mut VisualTestContext| {
            page.update(cx, |page, cx| {
                let said = BoxClient::new(local.clone()).bots_said().unwrap();
                page.set_said(Reading::Ready(said), cx);
            });
            cx.run_until_parked();
        };
        reread(&page, cx);
        click(cx, "bot-tab-job");
        click(cx, "bot-tab-settings");
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "New description");
        assert!(!shown(cx, "bot-edit-error"));
        assert_eq!(bodies(&local, "PATCH", "kuvo/bots/bot_docs").len(), 1);
        assert!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs").is_empty());
        // Its copy catches up: the words are saved there, and their slot is let go.
        BoxClient::new(owner.clone()).change_bot("bot_docs", &BotChange { job_line: Some("New description".into()), ..Default::default() }).unwrap();
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        reread(&page, cx);
        click(cx, "bot-tab-settings");
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "New description");
        assert!(!shown(cx, "bot-edit-error"));
        cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
        let stored: Value = std::fs::read(folder.path().join("unsent.json")).ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        assert!(stored.get("sent-edit:bot:bot_docs:jobLine").is_none(), "{stored}");
    }

    #[gpui::test]
    fn escape_leaves_a_read_only_profile_field_as_it_is(cx: &mut TestAppContext) {
        let local = StandIn::at(Replies::Never, NOW);
        let owner = local.peer_box("key_devbox").unwrap();
        local.move_bot("bot_docs", "devbox");
        owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
        let (page, cx) = host(cx, &local);
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        page.update(cx, |page, cx| page.job_fields().0.update(cx, |field, cx| field.set_text("Draft notes", cx)));
        cx.run_until_parked();
        page.update(cx, |page, cx| {
            local.bot_computer_away("bot_docs", Some(NOW - 60000.));
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        assert!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).is_read_only()));
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |_, cx| cx.emit(kuvo_ui::text_field::TextFieldEvent::Cancel));
        });
        cx.run_until_parked();
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned()), "Draft notes");
        // Once the computer is back, the draft can still be saved.
        page.update(cx, |page, cx| {
            local.bot_computer_away("bot_docs", None);
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        page.update(cx, |page, cx| page.save_editor(cx));
        cx.run_until_parked();
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"jobLine":"Draft notes"})]);
    }

    #[gpui::test]
    fn a_queued_profile_field_is_not_lost_without_warning_on_reopen(app: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        let local = StandIn::at(Replies::Never, NOW);
        let owner = local.peer_box("key_devbox").unwrap();
        local.move_bot("bot_docs", "devbox");
        owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
        let (page, cx) = host(app, &local);
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        page.update(cx, |page, cx| {
            page.name_field().update(cx, |field, cx| field.set_text("Docs Two", cx));
            page.job_fields().0.update(cx, |field, cx| field.set_text("Draft notes", cx));
            page.save_editor(cx);
            local.bot_computer_away("bot_docs", Some(NOW - 60000.));
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        assert!(shown(cx, "bot-standing-Read only until devbox is back"));
        assert!(shown(cx, "bot-job-line"));
        assert!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).is_read_only()));
        assert!(shown(cx, "bot-edit-error"));
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"name":"Docs Two"})]);
        cx.update(|window, cx| {
            kuvo::unsent::write_now(cx).unwrap();
            window.remove_window();
        });
        drop(page);

        // Reload from disk, as on an app restart.
        app.update(|cx| kuvo::unsent::init(folder.path().to_owned(), None, cx));
        local.bot_computer_away("bot_docs", None);
        let (page, cx) = host(app, &local);
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        assert!(shown(cx, "bot-job-line"));
        let draft = page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned());
        assert!(shown(cx, "bot-edit-error"));
        assert_eq!(draft, "Draft notes");
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs").len(), 1);
        click(cx, "bot-job-line");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs").last(), Some(&json!({"jobLine":"Draft notes"})));
        assert!(!shown(cx, "bot-edit-error"));
        cx.update(|_, cx| kuvo::unsent::write_now(cx).unwrap());
        let stored = std::fs::read(folder.path().join("unsent.json")).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&stored).unwrap(), json!({}));
    }

    #[gpui::test]
    fn a_queued_profile_field_can_be_retried_when_the_owner_reconnects(cx: &mut TestAppContext) {
        let local = StandIn::at(Replies::Never, NOW);
        let owner = local.peer_box("key_devbox").unwrap();
        local.move_bot("bot_docs", "devbox");
        owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
        let (page, cx) = host(cx, &local);
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        page.update(cx, |page, cx| {
            page.name_field().update(cx, |field, cx| field.set_text("Docs Two", cx));
            page.job_fields().0.update(cx, |field, cx| field.set_text("Draft notes", cx));
            page.save_editor(cx);
            local.bot_computer_away("bot_docs", Some(NOW - 60000.));
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        assert!(shown(cx, "bot-standing-Read only until devbox is back"));
        assert!(shown(cx, "bot-job-line"));
        assert!(page.read_with(cx, |page, cx| page.job_fields().0.read(cx).is_read_only()));
        local.bot_computer_away("bot_docs", None);
        page.update(cx, |page, cx| {
            let said = BoxClient::new(local.clone()).bots_said().unwrap();
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        assert!(!shown(cx, "bot-standing-Read only until devbox is back"));
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"), vec![json!({"name":"Docs Two"})]);
        assert!(local.seen_at("PATCH", "kuvo/bots/bot_docs").is_empty());
        assert!(shown(cx, "bot-job-line"));
        assert!(page.read_with(cx, |page, cx| !page.job_fields().0.read(cx).is_read_only()));
        let draft = page.read_with(cx, |page, cx| page.job_fields().0.read(cx).text().to_owned());
        assert!(shown(cx, "bot-edit-error"));
        assert_eq!(draft, "Draft notes");
        click(cx, "bot-job-line");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"),
            vec![json!({"name":"Docs Two"}), json!({"jobLine":"Draft notes"})]);
        assert!(!shown(cx, "bot-edit-error"));
        assert!(local.seen_at("PATCH", "kuvo/bots/bot_docs").is_empty());
    }

    #[gpui::test]
    fn a_queued_profile_field_survives_an_online_list_refresh(cx: &mut TestAppContext) {
        let local = StandIn::at(Replies::Never, NOW);
        let owner = local.peer_box("key_devbox").unwrap();
        local.move_bot("bot_docs", "devbox");
        owner.add_bot("bot_docs", "Docs", json!({"color":"mint","shape":"round","face":"calm"}));
        let (page, cx) = host(cx, &local);
        page.update(cx, |page, cx| page.show(Some("elsewhere:bot_docs"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        page.update(cx, |page, cx| {
            page.name_field().update(cx, |field, cx| field.set_text("Docs Two", cx));
            page.job_fields().0.update(cx, |field, cx| field.set_text("Draft notes", cx));
            page.save_editor(cx);
            let mut said = BoxClient::new(local.clone()).bots_said().unwrap();
            let docs = said.elsewhere.iter_mut().find(|bot| bot.id == "bot_docs").unwrap();
            assert!(!docs.away && !docs.updating);
            docs.name = Some("Docs Two".into());
            page.set_said(Reading::Ready(said), cx);
        });
        cx.run_until_parked();
        assert!(shown(cx, "bot-job-line"));
        assert_eq!(bodies(&owner, "PATCH", "kuvo/bots/bot_docs"),
            vec![json!({"name":"Docs Two"}), json!({"jobLine":"Draft notes"})]);
    }

    #[gpui::test]
    fn profile_saves_keep_a_new_draft_while_a_response_is_pending(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        let (_, _, instructions) = name_and_job(&page, cx);
        page.update(cx, |page, cx| {
            page.name_field().update(cx, |field, cx| field.set_text("Mira Two", cx));
            page.save_editor(cx);
            page.job_fields().0.update(cx, |field, cx| field.set_text("Keeps the website working", cx));
            page.save_editor(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![
            json!({ "name": "Mira Two" }),
            json!({ "jobLine": "Keeps the website working" }),
        ]);
        let (name, line, details) = name_and_job(&page, cx);
        assert_eq!((name.as_str(), line.as_str(), details), ("Mira Two", "Keeps the website working", instructions));
    }

    #[gpui::test]
    fn navigating_drains_a_draft_behind_a_pending_save(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        // Both edits and the switch happen before the first response can be dispatched.
        page.update(cx, |page, cx| {
            page.name_field().update(cx, |field, cx| field.set_text("Mira Two", cx));
            page.save_editor(cx);
            page.job_fields().0.update(cx, |field, cx| field.set_text("Keep this on the way out.", cx));
            page.show(Some("bot:bot_docs"), cx);
        });
        cx.run_until_parked();
        assert_eq!(name_and_job(&page, cx).0, "Docs Keeper");
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![
            json!({ "name": "Mira Two" }), json!({ "jobLine": "Keep this on the way out." }),
        ]);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        assert_eq!(name_and_job(&page, cx).1, "Keep this on the way out.");
    }

    #[gpui::test]
    fn a_failed_profile_save_survives_navigation_and_can_be_retried(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        stand_in.bots_changeable(false);
        page.update(cx, |page, cx| {
            page.name_field().update(cx, |field, cx| field.set_text("Mira Two", cx));
            page.save_editor(cx);
            page.show(Some("bot:bot_docs"), cx);
        });
        cx.run_until_parked();
        assert!(!shown(cx, "bot-edit-error"));
        stand_in.bots_changeable(true);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        assert!(shown(cx, "bot-edit-error"));
        assert_eq!(page.read_with(cx, |page, cx| page.name_field().read(cx).text().to_owned()), "Mira Two");
        click(cx, "bot-name-field");
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(name_and_job(&page, cx).0, "Mira Two");
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira").len(), 2);
        assert!(!shown(cx, "bot-edit-error"));
    }

    #[gpui::test]
    fn a_response_preserves_a_new_name_equal_to_the_old_one(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        page.update(cx, |page, cx| {
            page.name_field().update(cx, |field, cx| field.set_text("Mira Two", cx));
            page.save_editor(cx);
            page.name_field().update(cx, |field, cx| field.set_text("Mira", cx));
        });
        cx.run_until_parked();
        assert_eq!(name_and_job(&page, cx).0, "Mira Two");
        assert_eq!(page.read_with(cx, |page, cx| page.name_field().read(cx).text().to_owned()), "Mira");
        page.update(cx, |page, cx| page.save_editor(cx));
        cx.run_until_parked();
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![
            json!({ "name": "Mira Two" }), json!({ "name": "Mira" }),
        ]);
    }

    #[gpui::test]
    fn letting_the_job_go_leaves_a_description_on_its_way(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-job");
        let instructions = name_and_job(&page, cx).2;
        click(cx, "bot-job-edit");
        page.update(cx, |page, cx| {
            page.job_fields().0.update(cx, |field, cx| field.set_text("Saving this job", cx));
            page.save_editor(cx);
            page.job_fields().1.update(cx, |field, cx| field.set_text("Discard these instructions.", cx));
            page.cancel_job(cx);
        });
        cx.run_until_parked();
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![json!({ "jobLine": "Saving this job" })]);
        assert_eq!(name_and_job(&page, cx).1, "Saving this job");
        assert_eq!(page.read_with(cx, |page, cx| page.job_fields().1.read(cx).text().to_owned()), instructions);
    }

    #[gpui::test]
    fn a_refusal_that_comes_after_youve_gone_shows_over_no_other_bots_page(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("bot:bot_mira"), cx));
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        stand_in.bots_changeable(false);
        page.update(cx, |page, cx| {
            page.act(Act::SetPersonality(None), cx);
            page.show(Some("bot:bot_docs"), cx);
        });
        // Meanwhile Docs Keeper's rows aren't busy with Mira's change.
        cx.run_until_parked();
        click(cx, "bot-tab-settings");
        assert_eq!(bodies(&stand_in, "PATCH", "kuvo/bots/bot_mira"), vec![json!({ "personality": null })]);
        assert!(!shown(cx, "bots-problem") && !shown(cx, "bot-personality-busy") && shown(cx, "bot-personality-menu"));
    }

    #[gpui::test]
    fn a_failed_create_keeps_the_job_when_you_return_to_new_bot(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        page.update(cx, |page, cx| page.show(Some("new"), cx));
        cx.run_until_parked();
        cx.simulate_input("Watcher");
        click(cx, "new-job-field");
        cx.simulate_input("Watch the build.");
        stand_in.bots_changeable(false);
        page.update(cx, |page, cx| {
            page.act(Act::Create, cx);
            page.show(Some("bot:bot_mira"), cx);
        });
        cx.run_until_parked();
        page.update(cx, |page, cx| page.show(Some("new"), cx));
        cx.run_until_parked();
        assert!(shown(cx, "new-error"));
        assert_eq!(page.read_with(cx, |page, cx| page.new_fields().1.read(cx).text().to_owned()), "Watch the build.");
        stand_in.bots_changeable(true);
        click(cx, "new-create");
        let sent = bodies(&stand_in, "POST", "kuvo/bots");
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0], sent[1]);
    }

    #[gpui::test]
    fn a_bot_made_after_youve_left_new_bot_moves_nothing(cx: &mut TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, NOW);
        let (page, cx) = host(cx, &stand_in);
        let chats = std::rc::Rc::new(std::cell::Cell::new(0));
        let counted = chats.clone();
        let _events = cx.update(|_, cx| {
            cx.subscribe(&page, move |_, event: &kuvo::bots::BotsEvent, _| {
                if matches!(event, kuvo::bots::BotsEvent::Chat { .. }) {
                    counted.set(counted.get() + 1);
                }
            })
        });
        page.update(cx, |page, cx| page.show(Some("new"), cx));
        cx.run_until_parked();
        cx.simulate_input("Scribe");
        page.update(cx, |page, cx| {
            page.act(Act::Create, cx);
            page.show(Some("bot:bot_mira"), cx);
            // Back to New Bot while it's being made: the same form, so Create can't make another.
            page.show(Some("new"), cx);
            page.act(Act::Create, cx);
            page.show(Some("bot:bot_mira"), cx);
        });
        cx.run_until_parked();
        assert_eq!(stand_in.seen_at("POST", "kuvo/bots").len(), 1, "made once");
        assert_eq!(chats.get(), 0, "you've gone to Mira's page: the window isn't pulled to the new bot");
        assert_eq!(page.read_with(cx, |page, _| page.shown().clone()), Shown::Bot("bot_mira".into()));
    }
}

#[gpui::test]
fn bot_composer_uses_the_box_catalog_and_refreshes_after_credentials_change(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand_in.clone());
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-chat");
    let composer = workspace.read_with(cx, |workspace, cx| workspace.bot_chat().unwrap().1.read(cx).composer().clone());
    let client = workspace.read_with(cx, |workspace, _| workspace.client().clone());
    let offered = client.offered_models(None, None).unwrap();
    let engine_models = |offered: kuvo_box::models::Offered| offered.models.into_iter().filter(|model| model.side == kuvo_box::models::Side::Engine).collect::<Vec<_>>();
    let before = engine_models(offered);
    assert_eq!(composer.read_with(cx, |composer, _| composer.menu_models()), before);
    stand_in.more_models(1);
    let view = workspace.read_with(cx, |workspace, _| workspace.bot_chat().unwrap().1.clone());
    let mut conversation = kuvo::conversation::read_now(&client, "ses_mira").unwrap();
    conversation.apply(&json!({ "type": "credential.updated", "data": {} }));
    view.update(cx, |view, cx| view.take(kuvo_box::ConversationUpdate::Conversation(conversation), cx));
    cx.run_until_parked();
    assert_eq!(composer.read_with(cx, |composer, _| composer.menu_models()), engine_models(client.offered_models(None, None).unwrap()));
    assert_eq!(composer.read_with(cx, |composer, _| composer.menu_models().len()), before.len() + 1);
}

#[gpui::test]
fn moved_bot_wakes_come_from_this_computers_box(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let stand_in = StandIn::at(Replies::Never, NOW);
    let peer = stand_in.peer_box("key_devbox").expect("destination computer");
    let client = BoxClient::new(stand_in.clone());
    let window = cx.add_window(move |window, cx| Workspace::new(client, true, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1280.), px(900.)));
    workspace.update_in(cx, |workspace, _, cx| workspace.set_now(NOW, cx));
    cx.run_until_parked();
    stand_in.move_bot("bot_mira", "devbox");
    peer.add_bot("bot_mira", "Mira", json!({"color":"mint","shape":"round","face":"calm"}));
    // Its schedule there, as devbox tells this computer's box of it.
    for at in [&peer, &stand_in] {
        at.set_bot_wakes("bot_mira", vec![json!({
            "id": "at-build", "due": NOW / 1000. + 180., "summary": "Read the latest build report", "cancelKey": "build",
        })], vec![]);
    }
    cx.run_until_parked();
    // This computer's box follows the bot where it went and lists it with that computer's
    // schedule: the app asks only its own box, never the other computer.
    assert!(workspace.read_with(cx, |workspace, _| workspace.area() == Area::Sessions));
    assert!(peer.seen_at("GET", "kuvo/bots/events").is_empty() && peer.seen_at("GET", "kuvo/bots").is_empty());
    assert!(peer.seen_at("GET", "kuvo/wakes/ses_mira/events").is_empty());
    cx.dispatch_action(kuvo::area::ShowBots);
    for _ in 0..400 {
        cx.run_until_parked();
        if shown(cx, "bot-avatar-wake") { break; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(shown(cx, "bot-avatar-wake"), "the destination's schedule marks its avatar with the clock icon");

    // One already due isn't planned any more: its mark goes.
    for at in [&peer, &stand_in] {
        at.set_bot_wakes("bot_mira", vec![json!({
            "id": "at-due", "due": NOW / 1000. - 60., "summary": "Overdue check", "cancelKey": "due",
        })], vec![]);
    }
    for _ in 0..400 {
        cx.run_until_parked();
        if !shown(cx, "bot-avatar-wake") { break; }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!shown(cx, "bot-avatar-wake"));
}

/// The wake-ups' list says each whole, a long one over two lines.
#[gpui::test]
fn a_long_wake_up_is_told_over_two_lines(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    let long = "Review the deployment across every region, compare it with previous releases, and flag anything unusual for another look.";
    let wakes = (0..12).map(|index| json!({
        "id": index.to_string(), "due": NOW / 1000. + 180. + 60. * index as f64,
        "summary": if index == 0 { long } else { "Check the build" }, "cancelKey": index.to_string(),
    })).collect();
    stand_in.set_bot_wakes("bot_mira", wakes, vec![]);
    let (workspace, cx) = open(cx, stand_in);
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-chat");
    click(cx, "conversation-activity-button");
    click(cx, "activity-wake-ups");
    let first = bounds(cx, "wake-0").unwrap();
    let second = bounds(cx, "wake-1").unwrap();
    assert!(first.size.height > second.size.height);
    assert!(second.top() >= first.bottom() - px(1.));
}

#[gpui::test]
fn status_marks_sit_in_trailing_column_without_covering_bot_faces(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    for id in ["bot_mira", "bot_inbox", "bot_docs"] {
        stand_in.set_bot_wakes(id, vec![json!({
            "id": "at-build", "due": NOW / 1000. + 180., "summary": "Check the build", "cancelKey": "build",
        })], vec![]);
    }
    stand_in.set_bot_now("bot_mira", json!({"working":0,"asking":0,"state":"idle"}));
    stand_in.set_bot_now("bot_docs", json!({"working":1,"asking":0,"state":"working","waking":true}));
    stand_in.add_bot("bot_ops", "Ops", json!({"color":"orange","shape":"capsule","face":"bright"}));
    stand_in.set_bot_now("bot_ops", json!({"working":0,"asking":0,"blocked":1,"blockedBy":"limit","state":"blocked"}));
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);

    let wake = bounds(cx, "bot-avatar-wake").unwrap();
    let mira = bounds(cx, "bot-bot_mira-avatar").unwrap();
    assert!(wake.left() >= mira.right(), "wake mark should sit in trailing column, not on face");
    assert_eq!(mira.size, size(px(40.), px(40.)));

    let needs_you = bounds(cx, "bot-avatar-needs-you").unwrap();
    let inbox = bounds(cx, "bot-bot_inbox-avatar").unwrap();
    assert!(needs_you.left() >= inbox.right(), "needs-you mark should sit in trailing column");

    let at_work = bounds(cx, "bot-avatar-at-work").unwrap();
    let docs = bounds(cx, "bot-bot_docs-avatar").unwrap();
    assert!(at_work.left() >= docs.right(), "at-work mark should sit in trailing column");

    let blocked = bounds(cx, "bot-avatar-blocked").unwrap();
    let ops = bounds(cx, "bot-bot_ops-avatar").unwrap();
    assert!(blocked.left() >= ops.right(), "blocked mark should sit in trailing column");

    let offline = bounds(cx, "bot-avatar-offline").unwrap();
    let scout = bounds(cx, "bot-bot_scout-avatar").unwrap();
    assert!(
        offline.left() >= scout.right() && offline.center().y >= scout.top() && offline.center().y <= scout.bottom(),
        "offline mark should sit in Scout's trailing column"
    );
}

#[gpui::test]
fn bot_rows_show_the_last_reply_below_the_name_unless_attention_is_needed(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_reply("bot_release", "I checked the release.");
    stand_in.set_bot_reply("bot_wren", "The backup finished.");
    stand_in.set_bot_now("bot_wren", json!({"state":"working","working":1}));
    stand_in.set_bot_reply("bot_mira", "Older reply");
    stand_in.set_bot_reply("bot_scout", "Older reply");
    stand_in.set_bot_reply("bot_docs", "Older reply");
    stand_in.set_bot_now("bot_docs", json!({"state":"blocked","blocked":1,"blockedBy":"limit"}));
    let (_, cx) = open(cx, stand_in);
    cx.dispatch_action(kuvo::area::ShowBots);
    for line in ["bot_release-I checked the release.", "bot_wren-The backup finished.",
        "bot_mira-1 waiting on you · 1 at work", "bot_scout-Waiting for studio-mini", "bot_docs-Hit a usage limit"] {
        assert!(shown(cx, &format!("bot-line-{line}")), "{line}");
    }
    let computer = bounds(cx, "bot-computer-bot_wren-lab").unwrap();
    let dot = bounds(cx, "bot-avatar-at-work").unwrap();
    assert!(computer.center().y < dot.center().y);
    assert!(bounds(cx, "bot-line-bot_wren-The backup finished.").unwrap().right() <= dot.left());
}

/// What each bot's row says, here and on your other computers, is its box's words; one from before
/// it worded them reads the same (COMPAT(2027-03-11)).
#[gpui::test]
fn a_bots_row_says_what_its_box_says_and_reads_the_same_from_an_older_one(cx: &mut TestAppContext) {
    for older in [false, true] {
        let stand_in = StandIn::at(Replies::Never, NOW);
        if older {
            stand_in.bots_unworded();
        }
        let listed = said(&stand_in);
        assert_eq!(listed["bots"][0]["line"]["words"].is_string(), !older, "{listed}");
        assert_eq!(listed["elsewhere"][0]["mark"]["words"].is_string(), !older, "{listed}");
        let (_, cx) = open(cx, stand_in);
        cx.dispatch_action(kuvo::area::ShowBots);
        for line in [
            "bot_mira-1 waiting on you · 1 at work", "bot_inbox-Waiting on you", "bot_docs-Last active 3h ago",
            // With nothing to say of it: its job.
            "bot_release-Ships a beta every Friday",
            "bot_scout-Waiting for studio-mini", "bot_wren-Last active 40m ago",
        ] {
            assert!(shown(cx, &format!("bot-line-{line}")), "{line} (older: {older})");
        }
        for mark in ["needs-you", "unread", "offline"] {
            assert!(shown(cx, &format!("bot-avatar-{mark}")), "{mark} (older: {older})");
        }
    }
}

#[gpui::test]
fn a_bots_model_is_in_its_boxs_words_until_another_is_picked(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_model_words("bot_mira", "Opus, as its box says it");
    let (workspace, cx) = open(cx, stand_in);
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    assert!(shown(cx, "bot-model-value-Opus, as its box says it"));
    click(cx, "bot-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    click(cx, "model-effort-default");
    assert!(!shown(cx, "bot-model-value-Opus, as its box says it"), "the old model's words go with it");
}

#[gpui::test]
fn a_bot_whose_making_never_finished_says_so_offers_only_delete_and_a_refused_delete_says_why_on_its_page(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.set_bot_unfinished("bot_wren");
    stand_in.set_bot_unfinished("bot_docs");
    let (_workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    // Each row says so, in place of its job or where it lives.
    assert!(shown(cx, "bot-line-bot_wren-Unfinished") && shown(cx, "bot-line-bot_docs-Unfinished"));

    // On another computer: said so, where it lives, and only Delete: nothing to change or move.
    click(cx, "elsewhere-bot_wren");
    assert!(shown(cx, "bot-line-Unfinished · Lives on lab") && shown(cx, "bot-unfinished") && shown(cx, "bot-delete-button"));
    assert!(!shown(cx, "bot-name-field") && !shown(cx, "bot-lives") && !shown(cx, "bot-lives-menu") && !shown(cx, "elsewhere-note"));
    click(cx, "bot-delete-button");
    click(cx, "sheet-save");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/bots/bot_wren").len(), 1);
    // Its computer turns the delete down: why, in its words, on the bot's own page.
    stand_in.refuse_bot_edit("bot_wren", "lab", "Its folder couldn’t go to the trash on lab.");
    cx.dispatch_action(kuvo::area::ShowSessions);
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "elsewhere-bot_wren");
    assert!(shown(cx, "bot-refused-0") && shown(cx, "bot-delete-button"));

    // Here: the same, on this computer.
    click(cx, "bot-bot_docs");
    assert!(shown(cx, "bot-unfinished") && shown(cx, "bot-delete-button"));
    assert!(!shown(cx, "bot-name-field") && !shown(cx, "bot-model-menu") && !shown(cx, "bot-lives") && !shown(cx, "bot-lives-menu"));
    click(cx, "bot-delete-button");
    click(cx, "sheet-save");
    assert_eq!(stand_in.seen_at("DELETE", "kuvo/bots/bot_docs").len(), 1);
}

#[gpui::test]
fn flow_edit_bot_picks_model_and_thinking_together(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (workspace, cx) = open(cx, stand.clone());
    bot(&workspace, cx, "bot_mira");
    click(cx, "bot-tab-settings");
    click(cx, "bot-model-menu");
    click(cx, "model-rail-openai");
    click(cx, "model-row-openai/gpt-6");
    click(cx, "model-effort-high");
    assert!(!shown(cx, "model-picker"));
    assert_eq!(bodies(&stand, "PATCH", "kuvo/bots/bot_mira"), vec![json!({"model":{"providerID":"openai","id":"gpt-6"},"effort":"high"})]);
}

/// New Bot takes a sentence: the box says who it goes to. Chief's chat opens with it sent.
#[gpui::test]
fn a_described_bot_goes_to_chief_in_your_words(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.with_chief(true);
    stand_in.describe_bots(Some(json!({ "to": "chief", "words": "Describe it to Chief. You see the bot before it’s made.", "button": "Ask Chief", "asks": "Make a bot: ", "bot": "bot_chief", "session": "ses_chief" })));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    assert!(shown(cx, "new-describe-field"));
    let field = page(&workspace, cx).read_with(cx, |page, _| page.describe_field().clone());
    cx.simulate_input("Every Monday, tell me what changed");
    cx.run_until_parked();
    click(cx, "new-describe");
    assert!(!shown(cx, "new-describe-field"));
    assert!(workspace.read_with(cx, |workspace, _| workspace.bot_chat().is_some_and(|(bot, _)| bot == "bot_chief")), "Chief's chat");
    let sent = bodies(&stand_in, "POST", "kuvo/sessions/ses_chief/send");
    assert!(sent.iter().any(|body| body.to_string().contains("Make a bot: Every Monday, tell me what changed")), "{sent:?}");
    assert!(field.read_with(cx, |field, _| field.text().is_empty()));
}

/// Chief can't: the box offers a session instead, and one that couldn't start keeps the sentence.
#[gpui::test]
fn a_described_bot_starts_a_session_where_chief_cant(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.describe_bots(Some(json!({ "to": "session", "words": "Describe it in a session. You see the bot before it’s made.", "button": "Start a Session", "asks": "Make a bot: " })));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    cx.simulate_input("Watch the build");
    cx.run_until_parked();
    click(cx, "new-describe");
    let session = workspace.read_with(cx, |workspace, _| workspace.opened().map(str::to_owned)).expect("the session");
    let sent = bodies(&stand_in, "POST", &format!("kuvo/sessions/{session}/send"));
    assert!(sent.iter().any(|body| body.to_string().contains("Make a bot: Watch the build")), "{sent:?}");
}

/// While it isn't known who takes it there's nothing to press, and an older computer has no field.
#[gpui::test]
fn describing_a_bot_waits_until_its_known_who_takes_it(cx: &mut TestAppContext) {
    let stand_in = StandIn::at(Replies::Never, NOW);
    stand_in.describe_bots(Some(json!({ "looking": true, "words": "Looking for Chief" })));
    let (workspace, cx) = open(cx, stand_in.clone());
    cx.dispatch_action(kuvo::area::ShowBots);
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    let field = page(&workspace, cx).read_with(cx, |page, _| page.describe_field().clone());
    field.update(cx, |field, cx| field.set_text("Watch the build", cx));
    cx.run_until_parked();
    click(cx, "new-describe");
    assert!(shown(cx, "new-describe-field") && field.read_with(cx, |field, _| field.text() == "Watch the build"));
    stand_in.describe_bots(None);
    click(cx, "new-cancel");
    click(cx, "new-menu");
    click(cx, "menu-item-New Bot");
    assert!(!shown(cx, "new-describe-field") && shown(cx, "new-create"));
    cx.simulate_input("Scout");
    assert!(page(&workspace, cx).read_with(cx, |page, cx| page.new_fields().0.read(cx).text() == "Scout"));
}
