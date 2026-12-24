//! Your settings on this device, for agents: this computer's Kuvo asks for them and sends what an
//! agent wishes changed (`kuvo_box::app_settings`). What an agent may change, and what it and you
//! are told of it, is decided there. Here a wish is only made, as the control in Settings makes it.

use gpui::{App, Global, Task};
use kuvo_box::BoxClient;
use kuvo_box::app_settings::{Answered, Asked, Following, Wish, Wished};
use kuvo_box::notices::NoticeKind;
use kuvo_ui::Appearance as Side;
use serde_json::{Value, json};

use super::editors::{self, Editor};
use super::{Change, SendWith, Store, TextSize, Theme, Yours};
use crate::area::Area;

const THEME: &str = "theme";
const THEMES: [(&str, &str, Side); 2] = [("theme-light", "Theme when light", Side::Light), ("theme-dark", "Theme when dark", Side::Dark)];
const TEXT_SIZE: &str = "text-size";
const SEND_WITH: &str = "send-with";
const EDITOR: &str = "editor";
const NO_EDITOR: &str = "default";
const SHOWS: &str = "shows-";
const NOTIFIES: [(&str, &str, NoticeKind); 3] = [
    ("notify-finished", "A session finishes", NoticeKind::Finished),
    ("notify-needs-you", "A session needs you", NoticeKind::NeedsYou),
    ("notify-bots", "A bot or group chat writes", NoticeKind::Bots),
];
const SOUND: &str = "sound";

/// A choice's name in the file, which is its id here too.
fn id(choice: impl serde::Serialize) -> Value {
    json!(choice)
}

fn choice(row: &str, title: &str, value: Value, choices: impl IntoIterator<Item = (Value, String)>) -> Value {
    let choices: Vec<Value> = choices.into_iter().map(|(id, title)| json!({ "id": id, "title": title })).collect();
    json!({ "id": row, "title": title, "kind": "choice", "value": value, "choices": choices })
}

fn switch(row: &str, title: &str, on: bool) -> Value {
    json!({ "id": row, "title": title, "kind": "switch", "value": on })
}

/// Your settings as a page's rows, named as General and Notifications name them.
pub fn page(yours: &Yours, editors: &[Editor]) -> Value {
    let look = &yours.appearance;
    let mut general = vec![choice(THEME, "Light or dark", id(look.theme.unwrap_or(Theme::System)), Theme::ALL.map(|theme| (id(theme), theme.title().to_owned())))];
    general.extend(THEMES.map(|(row, title, side)| {
        choice(row, title, json!(look.picks().theme_for(side).id), kuvo_ui::theme::of_appearance(side).map(|theme| (json!(theme.id), theme.name.to_owned())))
    }));
    general.push(choice(TEXT_SIZE, "Text size", id(look.text_size), TextSize::ALL.map(|size| (id(size), size.ui().label().to_owned()))));
    general.extend(Area::HIDEABLE.map(|area| switch(&format!("{SHOWS}{}", area.slug()), &format!("Sidebar shows › {}", area.name()), look.shows_area(area.slug()))));
    general.push(choice(SEND_WITH, "Send with", id(yours.general.send_with), SendWith::ALL.map(|key| (id(key), key.title().to_owned()))));
    let picked = yours.general.editor.as_deref().filter(|picked| editors.iter().any(|editor| editor.id == *picked));
    let offered = std::iter::once((json!(NO_EDITOR), "Default text editor".to_owned())).chain(editors.iter().map(|editor| (json!(editor.id), editor.name.clone())));
    general.push(choice(EDITOR, "Open code and text in", json!(picked.unwrap_or(NO_EDITOR)), offered));
    let mut notifications: Vec<Value> = NOTIFIES.iter().map(|(row, title, kind)| switch(row, title, yours.notifications.notifies(*kind))).collect();
    notifications.push(switch(SOUND, "Play a sound", yours.notifications.sound));
    json!({ "groups": [{ "title": "General", "rows": general }, { "title": "Notifications", "rows": notifications }] })
}

/// What a wish asks for, where this app has that row and that value.
fn change_of(Wished { row, value }: &Wished, editors: &[Editor]) -> Option<Change> {
    let on = value.as_bool();
    if let Some((_, _, side)) = THEMES.iter().find(|(each, ..)| each == row) {
        let theme = kuvo_ui::theme::of_appearance(*side).find(|theme| value == theme.id)?;
        return Some(Change::ThemeFor(*side, theme.id.to_owned()));
    }
    if let Some((_, _, kind)) = NOTIFIES.iter().find(|(each, ..)| each == row) {
        return Some(Change::Notify(*kind, on?));
    }
    if let Some(slug) = row.strip_prefix(SHOWS) {
        let area = Area::HIDEABLE.into_iter().find(|area| area.slug() == slug)?;
        return Some(Change::ShowInSidebar(area.slug().to_owned(), on?));
    }
    Some(match row.as_str() {
        THEME => Change::Theme(Theme::ALL.into_iter().find(|each| id(each) == *value)?),
        TEXT_SIZE => Change::TextSize(TextSize::ALL.into_iter().find(|each| id(each) == *value)?),
        SEND_WITH => Change::SendWith(SendWith::ALL.into_iter().find(|each| id(each) == *value)?),
        EDITOR if value == NO_EDITOR => Change::Editor(None),
        EDITOR => Change::Editor(Some(editors.iter().find(|editor| *value == editor.id)?.id.clone())),
        SOUND => Change::Sound(on?),
        _ => return None,
    })
}

/// Makes all of a wish, or none of it where this app can't make one of its changes.
fn make(wish: &Wish, editors: &[Editor], cx: &mut App) -> Answered {
    let changes: Option<Vec<Change>> = wish.changes.iter().map(|each| change_of(each, editors)).collect();
    let refused = match changes {
        Some(changes) => {
            changes.into_iter().for_each(|change| super::change(change, cx));
            cx.try_global::<Store>().and_then(Store::problem).map(|why| format!("It's changed until the app closes, but couldn't be kept for next time: {why}"))
        }
        None => Some("The app there doesn't have that setting or that value, so nothing was changed.".into()),
    };
    Answered { wish: wish.id.clone(), refused }
}

/// Kept for as long as the app runs.
struct Telling(#[allow(dead_code)] Following, #[allow(dead_code)] Task<()>);
impl Global for Telling {}

/// Tells this computer's Kuvo your settings from now on, and makes what it wishes changed (once: a
/// window made again changes nothing).
pub fn start(nearest: BoxClient, cx: &mut App) {
    if cx.has_global::<Telling>() {
        return;
    }
    enum Heard {
        Asked(Asked),
        Changed,
    }
    let (tell, heard) = async_channel::unbounded();
    let changed = tell.clone();
    cx.observe_global::<Store>(move |_| drop(changed.try_send(Heard::Changed))).detach();
    let app = format!("app-{}-{}", std::process::id(), crate::at_computer::now());
    let follows = nearest.follow_app_settings(&app, move |asked| drop(tell.try_send(Heard::Asked(asked))));
    let telling = cx.spawn(async move |cx| {
        let mut said = None;
        while let Ok(heard) = heard.recv().await {
            // (Which editors are here is looked up off the window's thread.)
            let editors = cx.background_executor().spawn(async { editors::installed() }).await;
            let answered = match &heard {
                Heard::Asked(Asked::Wish(wish)) => Some(cx.update(|cx| make(wish, &editors, cx))),
                _ => None,
            };
            let page = cx.update(|cx| page(&super::now(cx), &editors));
            if matches!(heard, Heard::Changed) && said.as_ref() == Some(&page) {
                continue;
            }
            let (client, app, says) = (nearest.clone(), app.clone(), page.clone());
            let told = cx.background_executor().spawn(async move { client.say_app_settings(&app, &says, answered.as_ref()) }).await;
            // (Its line gone, it asks once it's back.)
            said = told.is_ok().then_some(page);
        }
    });
    cx.set_global(Telling(follows, telling));
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    fn editor() -> Editor {
        Editor { id: "dev.zed.Zed".into(), name: "Zed".into() }
    }

    fn rows(page: &Value) -> Vec<Value> {
        page["groups"].as_array().unwrap().iter().flat_map(|group| group["rows"].as_array().unwrap().clone()).collect()
    }

    /// Every row an agent reads can be changed to each of its values, and then says that value.
    #[gpui::test]
    fn each_row_takes_each_of_its_values(cx: &mut TestAppContext) {
        cx.update(|cx| {
            super::super::init(None, cx);
            kuvo_ui::Theme::init(Side::Light, cx);
            let editors = [editor()];
            for row in rows(&page(&super::super::now(cx), &editors)) {
                let values: Vec<Value> = match row["choices"].as_array() {
                    Some(choices) => choices.iter().map(|each| each["id"].clone()).collect(),
                    None => vec![json!(false), json!(true)],
                };
                for value in values {
                    let id = row["id"].as_str().unwrap().to_owned();
                    let wish = Wish { id: "w".into(), changes: vec![Wished { row: id.clone(), value: value.clone() }] };
                    assert_eq!(make(&wish, &editors, cx).refused, None, "{id} = {value}");
                    let now = rows(&page(&super::super::now(cx), &editors)).into_iter().find(|each| each["id"] == id.as_str()).unwrap();
                    assert_eq!(now["value"], value, "{id}");
                }
            }
        });
    }

    /// What an agent tells you to look for is there under that name.
    #[test]
    fn its_rows_are_named_as_in_settings() {
        use crate::settings::own_titles;
        let yours = Yours::default();
        for (group, page) in [("general", 0), ("notifications", 1)] {
            let titles = own_titles(group, &yours);
            for row in super::page(&yours, &[])["groups"][page]["rows"].as_array().unwrap() {
                let title = row["title"].as_str().unwrap();
                // (Themes and the sidebar's areas are each one row there, with all of them in it.)
                let named = title.split(" › ").next().unwrap();
                assert!(titles.iter().any(|each| each == named) || named.starts_with("Theme when ") && titles.iter().any(|each| each == "Themes"), "{title}");
            }
        }
    }

    #[gpui::test]
    fn a_wish_with_something_this_app_lacks_changes_nothing(cx: &mut TestAppContext) {
        cx.update(|cx| {
            super::super::init(None, cx);
            let before = super::super::now(cx);
            for (row, value) in [("share-usage", json!(false)), ("text-size", json!("huge")), ("sound", json!("off")), ("shows-settings", json!(false)), ("editor", json!("com.example.none"))] {
                let changes = vec![Wished { row: "sound".into(), value: json!(false) }, Wished { row: row.into(), value }];
                assert!(make(&Wish { id: "w".into(), changes }, &[editor()], cx).refused.is_some(), "{row}");
                assert_eq!(super::super::now(cx), before, "{row}");
            }
        });
    }
}
