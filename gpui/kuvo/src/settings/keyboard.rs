//! Settings › Keyboard: the app's own keymap, grouped by where its shortcuts work, one card per
//! group, each shortcut a row with its keys as caps in a right-aligned column.
//!
//! The shortcuts can't be changed in the app (there is no user keymap), so nothing here offers to.
use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, Styled, div, prelude::FluentBuilder as _, px};
use kuvo_ui::{ActiveTheme, StyledType, TypeSize, theme::{radius, space}};

use super::shortcuts::Shortcut;

/// How a row's keys read.
#[derive(Clone, Debug, PartialEq)]
pub enum Keys {
    One(String),
    /// Either works.
    Or(Vec<String>),
    /// Previous / next.
    Pair(String, String),
    /// The first and last of a run of numbered ones.
    Range(String, String),
}

/// One line of a group: what it does, where (only if that isn't its group's place), and its keys.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyRow {
    /// The row's key, for scrolling to it from the search.
    pub key: String,
    pub title: String,
    pub place: Option<String>,
    pub keys: Keys,
    /// What search looks in beyond the title: the unfolded titles, the place, the keys.
    words: String,
}

impl KeyRow {
    /// Whether `query` (lowercase) is in what it does, where, or its keys.
    pub fn matches(&self, query: &str) -> bool {
        self.title.to_lowercase().contains(query) || self.words.to_lowercase().contains(query)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct KeyGroup {
    pub title: String,
    /// Where the group's shortcuts work.
    pub words: String,
    pub rows: Vec<KeyRow>,
}

/// The groups, in the order the page shows them: their title, where they work, and the place their
/// rows share (not repeated on them).
const GROUPS: &[(&str, &str, &str)] = &[
    ("General", "", ""),
    ("Going places", "", ""),
    ("Writing a message", "In the message box.", "Message box"),
    ("Model picker", "While the model picker is open.", "Model picker"),
    ("Sidebar & sessions", "In the sidebar, or with a session open.", "Sidebar"),
    ("Work Queue", "", ""),
    ("Changes & Files", "In the side panel.", ""),
];

/// The group a shortcut's area (named in `shortcuts::title`) is in.
fn group_of(area: &str) -> Option<usize> {
    GROUPS.iter().position(|(title, _, _)| *title == area)
}

/// Whether `area` is one of the groups.
pub fn is_group(area: &str) -> bool {
    group_of(area).is_some()
}

/// Where a binding works, in words; empty for the main window as a whole.
fn place(context: &str) -> &'static str {
    if context.contains("MentionList") { "Suggestions open" }
    else if context.contains("EditSent") { "Editing a sent message" }
    else if context.contains("Composer") { "Message box" }
    else if context.contains("QueueReferences") { "Item suggestions open" }
    else if context.contains("QueueEditor") { "Editing an item" }
    else if context.contains("QueueItemPage") { "An item open" }
    else if context.contains("QueueList") { "The item list" }
    else if context.contains("WakeSchedule") { "Wake-up schedule" }
    else if context.contains("ModelPicker") { "Model picker" }
    else if context.contains("Sidebar") || context.contains("QuickSearch") { "Sidebar" }
    else if context.contains("!KuvoTextField") { "Outside text fields" }
    else { "" }
}

/// Keyboard's groups for `shortcuts` (in the keymap's order), with the rows `query` (lowercase)
/// finds; groups with none are left out. The same action on several keys, a numbered run and a
/// previous / next pair are each one row.
pub fn groups(shortcuts: &[Shortcut], query: &str) -> Vec<KeyGroup> {
    // (Each group's rows: title, place, every key that does it there.)
    let mut raw: Vec<Vec<(String, &'static str, Vec<String>)>> = vec![Vec::new(); GROUPS.len()];
    for shortcut in shortcuts {
        let rows = &mut raw[group_of(&shortcut.area).unwrap_or(0)];
        let place = place(&shortcut.context);
        match rows.iter_mut().find(|(title, at, _)| *title == shortcut.title && *at == place) {
            Some((_, _, all)) if !all.contains(&shortcut.keys) => all.push(shortcut.keys.clone()),
            Some(_) => {}
            None => rows.push((shortcut.title.clone(), place, vec![shortcut.keys.clone()])),
        }
    }
    let mut count = 0;
    let mut groups = Vec::new();
    for (ix, rows) in raw.into_iter().enumerate() {
        let (title, words, shared) = GROUPS[ix];
        let mut folded: Vec<(Option<String>, String, Keys, String)> = Vec::new();
        let mut taken = vec![false; rows.len()];
        for i in 0..rows.len() {
            if taken[i] {
                continue;
            }
            taken[i] = true;
            let (row_title, at, keys) = &rows[i];
            let shown_place = (!at.is_empty() && *at != shared).then(|| at.to_string());
            // A numbered run: "Choose model 1" … "Choose model 9", one key each, none missing.
            if let Some(stem) = row_title.strip_suffix(" 1") {
                let numbered = |j: usize| rows[j].0.strip_prefix(stem).and_then(|n| n.trim().parse::<u32>().ok()).filter(|_| rows[j].1 == *at);
                let run: Vec<usize> = (i..rows.len()).filter(|&j| numbered(j).is_some()).collect();
                if run.len() > 2 && run.iter().enumerate().all(|(n, &j)| numbered(j) == Some(n as u32 + 1) && rows[j].2.len() == 1) {
                    run.iter().for_each(|&j| taken[j] = true);
                    let last = &rows[*run.last().unwrap()];
                    let words = run.iter().map(|&j| rows[j].0.clone()).collect::<Vec<_>>().join(" ");
                    folded.push((shown_place, format!("{stem} 1–{}", run.len()), Keys::Range(keys[0].clone(), last.2[0].clone()), format!("{words} {at} {} {}", keys[0], last.2[0])));
                    continue;
                }
            }
            // Next and previous of the same thing.
            if let Some(thing) = row_title.strip_prefix("Next ").or_else(|| row_title.strip_prefix("Previous "))
                && keys.len() == 1
                && let Some(j) = (0..rows.len()).find(|&j| !taken[j] && rows[j].1 == *at && rows[j].2.len() == 1 && (rows[j].0 == format!("Next {thing}") || rows[j].0 == format!("Previous {thing}")))
            {
                taken[j] = true;
                let (previous, next) = if row_title.starts_with("Previous") { (keys[0].clone(), rows[j].2[0].clone()) } else { (rows[j].2[0].clone(), keys[0].clone()) };
                folded.push((shown_place, format!("Previous / next {thing}"), Keys::Pair(previous.clone(), next.clone()), format!("{row_title} {} {at} {previous} {next}", rows[j].0)));
                continue;
            }
            let words = format!("{at} {}", keys.join(" "));
            let keys = if keys.len() == 1 { Keys::One(keys[0].clone()) } else { Keys::Or(keys.clone()) };
            folded.push((shown_place, row_title.clone(), keys, words));
        }
        // (Rows that work wherever their group does first; those that need more after. Each
        // otherwise as the keymap registers them.)
        folded.sort_by_key(|(place, ..)| place.is_some());
        let found = title.to_lowercase().contains(query);
        let rows: Vec<KeyRow> = folded
            .into_iter()
            .map(|(place, title, keys, words)| {
                count += 1;
                KeyRow { key: format!("row-shortcut-{}", count - 1), title, place, keys, words }
            })
            .filter(|row| found || row.matches(query))
            .collect();
        if !rows.is_empty() {
            groups.push(KeyGroup { title: title.into(), words: words.into(), rows });
        }
    }
    groups
}

/// One row of a group's card: what it does, where if that's not the group's, and the keys.
pub fn line(row: KeyRow, first: bool, last: bool, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let KeyRow { key, title, place, keys, .. } = row;
    // (The card's edge drawn a side at a time, as Settings' other rows do.)
    div()
        .debug_selector(move || key)
        .w_full()
        .bg(c.card)
        .border_color(c.border)
        .border_l_1()
        .border_r_1()
        .when(first, |d| d.rounded_t(radius::POPOVER).border_t_1())
        .when(last, |d| d.rounded_b(radius::POPOVER).border_b_1())
        .px(space::S5)
        .child(
            div()
                .flex()
                .items_center()
                .gap(space::S3)
                .min_h(px(44.))
                .py(space::S2)
                .when(!last, |d| d.border_b_1().border_color(c.border))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_baseline()
                        .gap(space::S2)
                        .child(div().min_w_0().truncate().text_ui(TypeSize::Body).text_color(c.text).child(title))
                        .when_some(place, |d, place| d.child(div().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text_faint).child(place))),
                )
                .child(caps(keys, cx)),
        )
        .into_any_element()
}

/// A row's keys: each keystroke's caps, with "or", "/" or "…" between.
fn caps(keys: Keys, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    let between = |words: &'static str| div().px(space::S0_5).text_ui(TypeSize::Small).text_color(c.text_faint).child(words).into_any_element();
    let parts: Vec<AnyElement> = match keys {
        Keys::One(keys) => vec![stroke(&keys, cx)],
        Keys::Or(all) => {
            let mut parts = Vec::new();
            for (ix, keys) in all.iter().enumerate() {
                if ix > 0 {
                    parts.push(between("or"));
                }
                parts.push(stroke(keys, cx));
            }
            parts
        }
        Keys::Pair(previous, next) => vec![stroke(&previous, cx), between("/"), stroke(&next, cx)],
        Keys::Range(first, last) => vec![stroke(&first, cx), between("…"), stroke(&last, cx)],
    };
    div().flex_none().flex().items_center().gap(space::S1).children(parts).into_any_element()
}

/// One shortcut's keystrokes (a chord is several, spaced): a cap for each modifier, then one for
/// the key, in a cluster for each keystroke.
fn stroke(keys: &str, cx: &App) -> AnyElement {
    let clusters = keys.split(' ').map(|keystroke| {
        let mut caps = Vec::new();
        let mut rest = keystroke;
        while let Some(first) = rest.chars().next().filter(|ch| matches!(ch, '⌃' | '⌥' | '⇧' | '⌘')) {
            caps.push(first.to_string());
            rest = &rest[first.len_utf8()..];
        }
        if !rest.is_empty() {
            caps.push(rest.to_owned());
        }
        div().flex().items_center().gap(px(3.)).children(caps.into_iter().map(|key| cap(key, cx))).into_any_element()
    });
    div().flex().items_center().gap(space::S1).children(clusters).into_any_element()
}

/// A key as macOS draws one: a rounded square, filled, a firmer edge at its foot. Off a Mac, by
/// the name the system's keyboards give it (Ctrl, Shift, Enter).
fn cap(key: String, cx: &App) -> AnyElement {
    // (A held key alone is "Ctrl+" said off a Mac: its cap is "Ctrl". The "+" key stays "+".)
    let key = if cfg!(target_os = "macos") || key == "+" { key } else { kuvo_ui::button::keys_off_the_mac(&key).trim_end_matches('+').to_owned() };
    let c = cx.theme().colors.clone();
    let word = key.chars().count() > 2;
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(kuvo_ui::theme::scaled(px(22.)))
        .min_w(kuvo_ui::theme::scaled(px(22.)))
        .px(if word { space::S1_5 } else { space::S1 })
        .rounded(px(5.))
        .bg(c.element)
        .border_1()
        .border_color(c.border)
        .shadow(vec![gpui::BoxShadow { color: c.border_strong, offset: gpui::point(px(0.), px(1.)), blur_radius: px(0.), spread_radius: px(0.), inset: false }])
        .text_ui(if word { TypeSize::Caption } else { TypeSize::Small })
        .text_color(c.text)
        .child(key)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bound(area: &str, title: &str, keys: &str, context: &str) -> Shortcut {
        Shortcut { area: area.into(), title: title.into(), keys: keys.into(), context: context.into() }
    }

    fn titles(groups: &[KeyGroup], group: &str) -> Vec<String> {
        groups.iter().find(|each| each.title == group).map(|each| each.rows.iter().map(|row| row.title.clone()).collect()).unwrap_or_default()
    }

    #[test]
    fn a_numbered_run_is_one_row_only_when_it_has_no_gap_and_one_key_each() {
        let run = |numbers: &[u32]| numbers.iter().map(|n| bound("Model picker", &format!("Choose model {n}"), &format!("⌘{n}"), "ModelPicker")).collect::<Vec<_>>();
        let whole = groups(&run(&[1, 2, 3, 4]), "");
        assert_eq!(whole[0].rows.len(), 1);
        assert_eq!((whole[0].rows[0].title.as_str(), &whole[0].rows[0].keys), ("Choose model 1–4", &Keys::Range("⌘1".into(), "⌘4".into())));
        // A gap, or two keys on one of them, would make "1–3 · ⌘1 … ⌘4" a lie: left as they are.
        assert_eq!(groups(&run(&[1, 2, 4]), "")[0].rows.len(), 3);
        let mut two = run(&[1, 2, 3]);
        two.push(bound("Model picker", "Choose model 2", "⌃2", "ModelPicker"));
        assert_eq!(groups(&two, "")[0].rows.len(), 3);
    }

    #[test]
    fn rows_keep_the_keymaps_order_and_a_row_names_its_place_only_when_it_differs() {
        let shortcuts = [
            bound("Writing a message", "Send later", "⌘↩", "Composer"),
            bound("Writing a message", "Choose suggestion", "⇥", "Composer && MentionList"),
            bound("Writing a message", "Choose suggestion", "↩", "Composer && MentionList"),
            bound("Writing a message", "Choose suggestion", "⌘J", "Composer"),
            bound("Writing a message", "Alpha", "⌘A", "Composer"),
            bound("Writing a message", "Next suggestion", "↓", "MentionList"),
            bound("Writing a message", "Previous suggestion", "↑", "MentionList"),
        ];
        let found = groups(&shortcuts, "");
        let rows = &found[0].rows;
        // Those at the group's own place first (as registered), then those needing more.
        assert_eq!(rows.iter().map(|row| (row.title.as_str(), row.place.as_deref())).collect::<Vec<_>>(), [
            ("Send later", None),
            ("Choose suggestion", None),
            ("Alpha", None),
            ("Choose suggestion", Some("Suggestions open")),
            ("Previous / next suggestion", Some("Suggestions open")),
        ]);
        assert_eq!(rows[3].keys, Keys::Or(vec!["⇥".into(), "↩".into()]));
        assert_eq!(rows[4].keys, Keys::Pair("↑".into(), "↓".into()));
        // Row keys are the same whatever the search, so a result reaches its row.
        let searched = groups(&shortcuts, "alpha");
        assert_eq!(searched[0].rows.len(), 1);
        assert_eq!(searched[0].rows[0].key, rows[2].key);
    }

    #[test]
    fn search_hides_groups_with_nothing_and_finds_by_group_title_unfolded_title_or_key() {
        let shortcuts = [bound("General", "New session", "⌘N", ""), bound("Work Queue", "Search items", "⌘F", "QueueList")];
        assert_eq!(titles(&groups(&shortcuts, "work"), "Work Queue"), ["Search items"]);
        assert_eq!(groups(&shortcuts, "work").len(), 1);
        assert_eq!(groups(&shortcuts, "⌘n").len(), 1);
        assert!(groups(&shortcuts, "zoom").is_empty());
        assert_eq!(groups(&shortcuts, "").len(), 2);
    }
}
