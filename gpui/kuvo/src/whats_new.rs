//! What's New: every version's news on one page, newest first, as the box has them (`kuvo/help`).
//! The sidebar works beside it, so what moved can be found while its new place is read.

use gpui::{AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder as _, px};
use kuvo_box::help::{Help, News, Release};
use kuvo_ui::{ActiveTheme, Divider, ListRow, StyledType, TextRole, TypeSize, theme::space};

use crate::{area::Area, workspace::Workspace};

const PAGE_WIDTH: f32 = 720.;
/// Lines end here, so they're read without following them across the page.
const LINE_WIDTH: f32 = 600.;
/// The groups' names, in a column of their own; their lines go under them where there's no room.
const GROUP_WIDTH: f32 = 112.;
const GROUP_LINES: f32 = 280.;

pub fn page(help: &Help, cx: &mut Context<Workspace>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let news = &help.news;
    let changelog = help.links.changelog.clone();
    let year = news.releases.iter().find_map(|release| release.date.clone()).unwrap_or_default();
    let releases: Vec<AnyElement> = news.releases.iter().enumerate().map(|(ix, each)| release(ix, each, news, &year, cx)).collect();
    div()
        .id("whats-new")
        .debug_selector(|| "whats-new".into())
        .size_full()
        .overflow_y_scroll()
        .child(
            div().w_full().flex().justify_center().px(space::S8).child(
                div()
                    .w_full()
                    .max_w(px(PAGE_WIDTH))
                    .pt(space::S8)
                    .pb(px(56.))
                    .flex()
                    .flex_col()
                    .children(releases)
                    .child(
                        div()
                            .mt(space::S10)
                            .flex()
                            .flex_wrap()
                            .gap_x(space::S1)
                            .text_ui(TypeSize::Small)
                            .text_color(c.text_muted)
                            .child("0.7 and earlier are in the")
                            .child(kuvo_ui::small::words_action(
                                "whats-new-changelog",
                                "changelog on GitHub ↗",
                                move |_, _, cx| kuvo_ui::links::open(&changelog, kuvo_ui::links::Place::WhatsNew, cx),
                                cx,
                            )),
                    ),
            ),
        )
        .into_any_element()
}

fn release(ix: usize, release: &Release, news: &News, near: &str, cx: &mut Context<Workspace>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let newest = ix == 0;
    let version = release.version.clone();
    // The first of those this computer had already.
    let had = news.had.as_ref().filter(|had| *had == &release.version && !newest).map(|had| {
        div()
            .debug_selector(|| "whats-new-had".into())
            .mt(space::S10)
            .flex()
            .items_center()
            .gap(space::S3)
            .child(div().flex_1().child(Divider::horizontal()))
            .child(div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(format!("You had {had}")))
            .child(div().flex_1().child(Divider::horizontal()))
    });
    let title = div()
        .debug_selector(move || format!("whats-new-{version}"))
        .when(!newest, |d| d.mt(space::S10))
        .flex()
        .items_baseline()
        .justify_between()
        .gap(space::S4)
        .child(div().map(|d| if newest { d.text_ui(TypeSize::Title) } else { d.text_role(TextRole::PaneTitle) }).medium().text_color(c.text).child(format!("Kuvo {}", release.version)))
        .children(release.date.as_ref().map(|date| div().flex_none().text_ui(TypeSize::Small).text_color(c.text_faint).child(day(date, near))));
    let under = |words: &str| div().mt(space::S1_5).max_w(px(LINE_WIDTH)).text_ui(TypeSize::Body).text_color(c.text_muted).child(here(words));
    let behind = news.behind.as_deref().filter(|_| newest).map(|words| under(words).debug_selector(|| "whats-new-behind".into()));
    // (A heading only where the parts have to be told apart.)
    let big = !release.moved.is_empty();
    let heading = |words: String| div().mt(space::S8).text_ui(TypeSize::Small).medium().text_color(c.text_faint).child(words);
    let new = release.new.iter().enumerate().map(|(at, new)| {
        let selector = format!("whats-new-{ix}-new-{at}");
        div()
            .debug_selector(move || selector)
            .mt(match at { 0 if big => space::S2, 0 => space::S5, _ => space::S4 })
            .max_w(px(LINE_WIDTH))
            .text_ui(TypeSize::Body)
            .child(div().medium().text_color(c.text).child(new.title.clone()))
            .child(div().mt(space::S0_5).text_color(c.text_muted).child(here(&new.body)))
    });
    let also = release.also.iter().enumerate().map(|(at, group)| {
        let lines = group.lines.iter().map(|line| div().max_w(px(LINE_WIDTH)).child(here(line)));
        let lines = div().flex().flex_col().gap(space::S1_5).text_ui(TypeSize::Body).text_color(c.text_muted).children(lines);
        div()
            .mt(if at == 0 && big { space::S2 } else { space::S4 })
            .flex()
            .flex_wrap()
            .gap_x(space::S4)
            .gap_y(space::S1)
            .children(group.group.clone().map(|name| div().w(px(GROUP_WIDTH)).flex_none().text_ui(TypeSize::Small).text_color(c.text_faint).child(name)))
            .child(lines.flex_1().min_w(px(GROUP_LINES)))
    });
    div()
        .flex()
        .flex_col()
        .children(had)
        .child(title)
        .children(release.intro.as_deref().map(under))
        .children(behind)
        .when(big, |d| d.child(moved(ix, release, cx)))
        .children(release.gone.as_deref().map(|words| div().mt(space::S3).px(space::S5).text_ui(TypeSize::Small).text_color(c.text_muted).child(here(words))))
        .when(big && !release.new.is_empty(), |d| d.child(heading("New".into())))
        .children(new)
        .when(big && !release.also.is_empty(), |d| d.child(heading(format!("Also in {}", release.version))))
        .children(also)
        .into_any_element()
}

/// Where things went, each row opening its new place.
fn moved(ix: usize, release: &Release, cx: &mut Context<Workspace>) -> impl IntoElement {
    let c = cx.theme().colors.clone();
    let last = release.moved.len() - 1;
    let rows = release.moved.iter().enumerate().map(|(at, moved)| {
        let id = format!("whats-new-{ix}-moved-{at}");
        let row = ListRow::new(SharedString::from(id.clone()), moved.what.clone())
            .selector(id)
            .wrap_title()
            .end_slot(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(moved.place.clone()))
            .in_card(at == 0, at == last);
        let row = match &moved.detail {
            Some(detail) => row.description(detail.clone()),
            None => row,
        };
        // (A place a newer box names that this app doesn't know is still said.)
        match moved.opens.as_deref().and_then(Opens::of) {
            Some(opens) => row.opens(cx.listener(move |this, _, window, cx| match opens {
                Opens::Computers => this.show_in_computers("this", window, cx),
                Opens::Vault => this.show_setting("Vault", window, cx),
                Opens::Area(area) => this.open_by_name(area, window, cx),
            })),
            None => row,
        }
    });
    div().mt(space::S6).flex().flex_col().children(rows)
}

#[derive(Clone, Copy)]
enum Opens {
    Computers,
    Vault,
    Area(Area),
}

impl Opens {
    fn of(place: &str) -> Option<Self> {
        Some(match place {
            "computers" => Self::Computers,
            "vault" => Self::Vault,
            "marketplace" => Self::Area(Area::Marketplace),
            "insights" => Self::Area(Area::Insights),
            _ => return None,
        })
    }
}

/// The day a version came out: "Feb 9", with its year where that isn't the newest one's.
fn day(date: &str, newest: &str) -> String {
    let words = crate::time::due_words(date, "0001-01-01");
    let same = date.split('-').next() == newest.split('-').next();
    words.split_once(", ").filter(|_| same).map_or(words.clone(), |(day, _)| day.to_owned())
}

fn here(words: &str) -> String {
    keys(words, cfg!(target_os = "macos"))
}

/// The words with only this system's keys: "⌘K (Ctrl+K on Windows and Linux)" names both.
fn keys(words: &str, mac: bool) -> String {
    const OTHERS: &str = " on Windows and Linux)";
    let mut said = String::new();
    let mut rest = words;
    while let Some(end) = rest.find(OTHERS) {
        let before = &rest[..end];
        let Some(open) = before.rfind(" (") else { break };
        let (upto, theirs) = (&before[..open], &before[open + 2..]);
        // The Mac's own start at the first ⌘ of their sentence.
        let sentence = upto.rfind(". ").map_or(0, |at| at + 2);
        let start = upto[sentence..].find(['⌘', '⌥', '⌃', '⇧']).map_or(upto.len(), |at| sentence + at);
        if mac {
            said.push_str(upto);
        } else {
            said.push_str(&upto[..start]);
            said.push_str(theirs);
        }
        rest = &rest[end + OTHERS.len()..];
    }
    said + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_has_its_year_only_in_another() {
        assert_eq!(day("2027-02-09", "2027-02-09"), "Feb 9");
        assert_eq!(day("2026-12-30", "2027-02-09"), "Dec 30, 2026");
    }

    #[test]
    fn each_system_reads_its_own_keys() {
        let search = "Press ⌘K (Ctrl+K on Windows and Linux) to find any chat.";
        assert_eq!(keys(search, true), "Press ⌘K to find any chat.");
        assert_eq!(keys(search, false), "Press Ctrl+K to find any chat.");
        let pins = "Tabs are gone. ⌘1 to ⌘9 (Alt+1 to Alt+9 on Windows and Linux) now open the bots you pin.";
        assert_eq!(keys(pins, true), "Tabs are gone. ⌘1 to ⌘9 now open the bots you pin.");
        assert_eq!(keys(pins, false), "Tabs are gone. Alt+1 to Alt+9 now open the bots you pin.");
        assert_eq!(keys("Drop a file (any kind) in.", false), "Drop a file (any kind) in.");
        assert_eq!(keys("Kuvo runs on Windows and Linux too.", false), "Kuvo runs on Windows and Linux too.");
    }
}
