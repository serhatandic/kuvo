//! Real window, made-up transcript from the stand-in and the same page updates as a live follow.
use std::sync::Arc;

use gpui::{Entity, TestAppContext, VisualTestContext, px, size};
use kuvo::stand_in::{Replies, StandIn};
use kuvo::{Workspace, composer::Composer, entries::Fold};
use kuvo_box::{BoxClient, Conversation, ConversationUpdate, Where, pictures::Source, suggestion::Suggestion, typed::ModelRef};
use kuvo_ui::{Appearance, Theme};
use serde_json::json;

const NOW: f64 = 1_794_650_000_000.;
const SESSION: &str = "ses_signup";

fn open(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    with_box(cx, StandIn::at(Replies::Never, NOW))
}

fn with_box(cx: &mut TestAppContext, stand: StandIn) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        Theme::init(Appearance::Light, cx);
        kuvo::bind_keys(cx);
    });
    let client = BoxClient::new(stand);
    let window = cx.add_window(move |window, cx| Workspace::new(client, false, window, cx));
    let workspace = window.root(cx).unwrap();
    let cx = VisualTestContext::from_window(window.into(), cx).into_mut();
    cx.simulate_resize(size(px(1200.), px(800.)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_now(NOW, cx);
        workspace.read_at_once(cx);
        workspace.open_read_at_once(SESSION, window, cx);
    });
    cx.run_until_parked();
    (workspace, cx)
}

fn page(id: &str) -> ConversationUpdate {
    let mut chat = Conversation::new(SESSION, Where::Agents);
    let image = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
    let row = json!({"type":"user", "id":id, "time":{"created": NOW}, "text":"This screen",
        "files":[{"mime":"image/png", "name":"screen.png", "data":image}]});
    chat.catch_up(vec![serde_json::from_value(row).unwrap()], None, &[], Some(false));
    ConversationUpdate::Conversation(chat)
}

#[gpui::test]
fn pages_left_behind_release_their_pictures(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.update(cx, |view, cx| view.take(page("first"), cx));
    cx.run_until_parked();
    let first = view.read_with(cx, |view, _| {
        let Source::Inline(data) = &view.all_pictures()[0].source else { panic!("inline picture") };
        Arc::downgrade(data)
    });
    assert!(first.upgrade().is_some());
    view.update(cx, |view, cx| view.take(page("second"), cx));
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.all_pictures()[0].id.clone()), "second#0");
    assert!(first.upgrade().is_none(), "a picture of a message outside the loaded pages is still held");
}

#[gpui::test]
fn changing_chats_releases_the_previous_view_and_picture(cx: &mut TestAppContext) {
    let (workspace, cx) = open(cx);
    let view = workspace.read_with(cx, |workspace, _| workspace.conversation().unwrap().clone());
    view.update(cx, |view, cx| view.take(page("first"), cx));
    cx.run_until_parked();
    let picture = view.read_with(cx, |view, _| {
        let Source::Inline(data) = &view.all_pictures()[0].source else { panic!("inline picture") };
        Arc::downgrade(data)
    });
    let previous = view.downgrade();
    drop(view);
    workspace.update_in(cx, |workspace, window, cx| workspace.open_read_at_once("ses_dark", window, cx));
    cx.run_until_parked();
    assert!(previous.upgrade().is_none(), "previous conversation still alive");
    assert!(picture.upgrade().is_none(), "previous picture still alive");
}

fn editor(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<Composer> {
    ws.read_with(cx, |ws, cx| ws.conversation().unwrap().read(cx).composer().clone())
}

fn visit_others(ws: &Entity<Workspace>, cx: &mut VisualTestContext) {
    for n in 0..10 {
        ws.update_in(cx, |ws, window, cx| ws.open_session(&format!("ses_other_{n}"), window, cx));
    }
}

fn back_to(ws: &Entity<Workspace>, session: &str, cx: &mut VisualTestContext) -> Entity<Composer> {
    ws.update_in(cx, |ws, window, cx| ws.open_session(session, window, cx));
    editor(ws, cx)
}

#[gpui::test]
fn a_dismissed_suggestion_outlives_its_editor(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx);
    let offer = |id: &str| Some(Suggestion { id: id.into(), text: "Check the result".into() });
    let first = editor(&ws, cx);
    first.update(cx, |c, cx| {
        c.set_suggestion(offer("answer"), cx);
        assert!(c.dismiss_suggestion(cx));
    });
    let gone = first.downgrade();
    drop(first);
    visit_others(&ws, cx);
    cx.run_until_parked();
    assert!(gone.upgrade().is_none(), "a dismissal must not keep the editor");
    editor(&ws, cx).update(cx, |c, cx| {
        c.set_suggestion(offer("answer"), cx);
        assert!(c.suggestion(cx).is_some(), "a dismissal belongs to one session");
    });
    back_to(&ws, SESSION, cx).update(cx, |c, cx| {
        c.set_suggestion(offer("answer"), cx);
        assert!(c.suggestion(cx).is_none(), "Escape still applies to this answer");
        c.set_suggestion(offer("next"), cx);
        assert!(c.suggestion(cx).is_some());
    });
}

fn model() -> ModelRef {
    ModelRef { provider_id: "openai".into(), id: "gpt-6".into(), variant: None }
}

#[gpui::test]
fn a_model_pick_in_flight_keeps_its_editor(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx);
    let first = editor(&ws, cx);
    first.update(cx, |c, cx| c.pick(model(), cx));
    // All switches happen before the executor can deliver the result.
    visit_others(&ws, cx);
    assert_eq!(back_to(&ws, SESSION, cx), first);
    cx.run_until_parked();
}

#[gpui::test]
fn a_model_failure_while_away_stays_until_the_person_writes(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let (ws, cx) = with_box(cx, stand.clone());
    stand.set_down(true);
    editor(&ws, cx).update(cx, |c, cx| c.pick(model(), cx));
    ws.update_in(cx, |ws, window, cx| ws.open_session("ses_dark", window, cx));
    cx.run_until_parked();
    stand.set_down(false);
    visit_others(&ws, cx);
    cx.run_until_parked();
    let returned = back_to(&ws, SESSION, cx);
    let field = returned.read_with(cx, |c, _| {
        assert!(c.note().is_some_and(|note| note.warning), "the failed change was never seen");
        c.field().clone()
    });
    field.update(cx, |field, cx| field.set_text("Another question", cx));
    cx.run_until_parked();
    assert!(returned.read_with(cx, |c, _| c.note().is_none()));
}

#[gpui::test]
fn attachments_and_quotes_each_keep_an_empty_editor(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx);
    let path = std::path::PathBuf::from("review.txt");
    editor(&ws, cx).update(cx, |c, cx| c.attach([path.clone()], cx));
    back_to(&ws, "ses_dark", cx).update(cx, |c, cx| c.quote("Check this line", cx));
    cx.run_until_parked();
    visit_others(&ws, cx);
    cx.run_until_parked();
    back_to(&ws, SESSION, cx).read_with(cx, |c, _| assert_eq!(c.attached(), &[path]));
    back_to(&ws, "ses_dark", cx).read_with(cx, |c, _| assert_eq!(c.quotes()[0].text, "Check this line"));
}

#[gpui::test]
fn returning_to_a_trimmed_page_keeps_picture_sizes_on_the_first_frame(cx: &mut TestAppContext) {
    let stand = StandIn::at(Replies::Never, NOW);
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbaImage::new(360, 90).write_to(&mut png, image::ImageFormat::Png).unwrap();
    stand.put_file("/home/sam/plot.png", png.into_inner());
    let (ws, cx) = with_box(cx, stand);
    let view = ws.read_with(cx, |ws, _| ws.conversation().unwrap().clone());
    let mut chat = Conversation::new(SESSION, Where::Agents);
    let row = json!({"type":"assistant","id":"plot","time":{"created":1,"completed":2},"agent":"build","finish":"stop","content":[
        {"type":"tool","id":"t","name":"kuvo-browser_show_file","state":{"status":"completed","input":{"path":"/home/sam/plot.png"},"content":[]}},
        {"type":"text","text":"The result\n\n![](/home/sam/plot.png)"},
        {"type":"tool","id":"generated","name":"generate_image","state":{"status":"completed","content":[
            {"type":"file","uri":"file:///home/sam/plot.png","mime":"image/png"}]}}
    ]});
    chat.catch_up(vec![serde_json::from_value(row).unwrap()], None, &[], Some(false));
    view.update(cx, |v, cx| v.take(ConversationUpdate::Conversation(chat.clone()), cx));
    cx.run_until_parked();
    let sizes = |cx: &mut VisualTestContext| {
        ["picture-plot:0-shown", "picture-plot:1~0", "picture-plot:2-0"].map(|key| cx.debug_bounds(key).expect(key).size)
    };
    let loaded = sizes(cx);
    assert_eq!(loaded, [size(px(360.), px(90.)); 3]);
    view.update(cx, |v, cx| v.take(page("other"), cx));
    cx.run_until_parked();
    view.update_in(cx, |v, _, cx| v.take(ConversationUpdate::Conversation(chat), cx));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(sizes(cx), loaded, "the layout changed while the picture was being read again");
    cx.run_until_parked();
    assert_eq!(sizes(cx), loaded);
}

#[gpui::test]
fn a_folded_picture_follows_its_step_from_working_to_the_count(cx: &mut TestAppContext) {
    let (ws, cx) = open(cx);
    let view = ws.read_with(cx, |ws, _| ws.conversation().unwrap().clone());
    let update = |running: bool| {
        let mut chat = Conversation::new(SESSION, Where::Engine);
        let mut rows = vec![
            json!({"type":"user","id":"ask","time":{"created":1},"text":"Read this"}),
            json!({"type":"assistant","id":"check","time":{"created":2,"completed":3},"agent":"build","finish":"tool-calls","content":[
                {"type":"tool","id":"t","name":"read","state":{"status":"completed","content":[
                    {"type":"file","uri":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=","mime":"image/png"}]}}
            ]}),
        ];
        if !running {
            rows.push(json!({"type":"assistant","id":"reply","time":{"created":4,"completed":5},"agent":"build","finish":"stop","content":[{"type":"text","text":"Read it."}]}));
        }
        chat.catch_up(rows.into_iter().rev().map(|row| serde_json::from_value(row).unwrap()).collect(), None, &[], Some(running));
        ConversationUpdate::Conversation(chat)
    };
    view.update(cx, |v, cx| {
        v.take(update(true), cx);
        v.open_step("check", 0, cx);
    });
    cx.run_until_parked();
    let source = view.update(cx, |v, cx| {
        assert!(v.entries().iter().any(|row| row.key() == "working"));
        let Source::Inline(bytes) = &v.all_pictures()[0].source else { panic!("inline") };
        let source = Arc::downgrade(bytes);
        v.toggle(Fold::Step("check".into(), 0), cx);
        assert!(v.all_pictures().is_empty());
        source
    });
    assert!(source.upgrade().is_some());
    view.update(cx, |v, cx| v.take(update(false), cx));
    cx.run_until_parked();
    assert!(source.upgrade().is_some(), "the fold moved, but its picture still belongs to the same step");
    view.update(cx, |v, cx| v.open_step("check", 0, cx));
    assert!(source.upgrade().is_some());
    view.update(cx, |v, cx| v.take(page("other"), cx));
    cx.run_until_parked();
    assert!(source.upgrade().is_none());
}
