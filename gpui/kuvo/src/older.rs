//! The older rows of a list whose box follows only its latest: read a page at a time as they're
//! scrolled to, and kept after the latest ones, each once, in the box's order (the latest first).

use std::collections::HashSet;

use gpui::{App, ClickEvent, InteractiveElement, ParentElement, SharedString, Styled, Window, div, px};
use kuvo_box::background::Before;
use kuvo_box::bots::WorkSession;
use kuvo_box::subagents::Done;
use kuvo_ui::{ActiveTheme, Button, ButtonSize, StyledType, TypeSize, popover::ROW_SIDE, theme::space};

/// A row of such a list.
pub(crate) trait Listed: Clone {
    /// What its place in the list is from: when (ms), and its session.
    fn place(&self) -> Before;
    fn session(&self) -> &str;
}

impl Listed for WorkSession {
    fn place(&self) -> Before {
        (self.started.unwrap_or_default() as u64, self.session.clone())
    }

    fn session(&self) -> &str {
        &self.session
    }
}

impl Listed for Done {
    fn place(&self) -> Before {
        (self.ended as u64, self.session.clone())
    }

    fn session(&self) -> &str {
        &self.session
    }
}

pub(crate) struct Older<T> {
    rows: Vec<T>,
    /// The last page came: there are none after `rows`.
    ended: bool,
    pub reading: bool,
    /// The last read failed: nothing is read again until it's asked for.
    pub failed: bool,
    /// Which read is the latest, so one from before it started over is left.
    reads: u64,
}

impl<T> Default for Older<T> {
    fn default() -> Self {
        Self { rows: Vec::new(), ended: false, reading: false, failed: false, reads: 0 }
    }
}

impl<T: Listed> Older<T> {
    /// `latest`, then the older ones read.
    pub fn after<'a>(&'a self, latest: &'a [T]) -> impl Iterator<Item = &'a T> {
        let listed: HashSet<&str> = latest.iter().map(Listed::session).collect();
        latest.iter().chain(self.rows.iter().filter(move |row| !listed.contains(row.session())))
    }

    /// Nothing read any more: what's older is read anew.
    pub fn start_over(&mut self) {
        *self = Self { reads: self.reads + 1, ..Self::default() };
    }

    /// The box's latest changed from `was` to `now`: one that newer ones took the place of is older
    /// now. Where none of `was` is among them, there may be some in between: all is read anew.
    pub fn heard(&mut self, was: &[T], now: &[T]) {
        let Some(last) = now.last().map(Listed::place) else { return self.start_over() };
        let listed: HashSet<&str> = now.iter().map(Listed::session).collect();
        if !was.is_empty() && !was.iter().any(|row| listed.contains(row.session())) {
            return self.start_over();
        }
        let known: HashSet<String> = self.rows.iter().map(|row| row.session().to_owned()).collect();
        let pushed: Vec<T> = was.iter().filter(|row| row.place() < last && !known.contains(row.session())).cloned().collect();
        self.rows.splice(0..0, pushed);
    }

    /// Whether there are more after those read, of `all` with `latest` listed by the box.
    pub fn is_more(&self, all: usize, latest: usize) -> bool {
        !self.ended && all > latest
    }

    /// The last row there is, `latest` being the box's own.
    pub fn last(&self, latest: &[T]) -> Option<Before> {
        self.rows.last().or(latest.last()).map(Listed::place)
    }

    /// Whether `read` is the latest one begun.
    pub fn is_latest(&self, read: u64) -> bool {
        self.reads == read
    }

    /// Starts a read: which one, and the last row it's to be after.
    pub fn begin(&mut self, latest: &[T]) -> (u64, Option<Before>) {
        self.reads += 1;
        (self.reading, self.failed) = (true, false);
        (self.reads, self.last(latest))
    }

    /// Read `read` ended: its rows and whether there are more, or that it failed.
    pub fn take(&mut self, read: u64, page: Option<(Vec<T>, bool)>) {
        if read != self.reads {
            return;
        }
        self.reading = false;
        let Some((rows, more)) = page else {
            self.failed = true;
            return;
        };
        let known: HashSet<String> = self.rows.iter().map(|row| row.session().to_owned()).collect();
        self.rows.extend(rows.into_iter().filter(|row| !known.contains(row.session())));
        self.ended = !more;
    }
}

/// A list's foot while there's more of it: `words` (how much shows), and the button for the rest,
/// which scrolling to the end presses too. `failed`: what couldn't be done, with a way to try again.
pub(crate) fn foot(list: &'static str, words: String, busy: bool, failed: Option<&'static str>, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static, cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    let (words, color) = failed.map_or((words, c.text_muted), |failed| (failed.to_owned(), c.danger));
    div().flex_none().h(px(32.)).pl(ROW_SIDE).flex().items_center().justify_between().gap(space::S2)
        .text_ui(TypeSize::Caption).text_color(color)
        .child(div().min_w_0().truncate().debug_selector({ let words = words.clone(); move || format!("{list}-shown-{words}") }).child(words))
        .child(Button::new(SharedString::from(format!("{list}-show-older")), if failed.is_some() { "Try Again" } else { "Show Older" })
            .ghost().quiet().size(ButtonSize::Small).label_size(TypeSize::Caption).loading(busy).on_click(on_click))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct Row(u64, String);

    impl Listed for Row {
        fn place(&self) -> Before {
            (self.0, self.1.clone())
        }

        fn session(&self) -> &str {
            &self.1
        }
    }

    /// Rows `from` down to `to`.
    fn rows(from: u64, to: u64) -> Vec<Row> {
        (to..=from).rev().map(|at| Row(at, format!("ses_{at}"))).collect()
    }

    fn places(older: &Older<Row>, latest: &[Row]) -> Vec<u64> {
        older.after(latest).map(|row| row.0).collect()
    }

    #[test]
    fn older_rows_follow_the_latest_each_once_as_new_ones_come() {
        let (mut older, latest) = (Older::default(), rows(9, 7));
        let (read, before) = older.begin(&latest);
        assert_eq!(before, Some((7, "ses_7".into())));
        older.take(read, Some((rows(6, 4), true)));
        assert_eq!(places(&older, &latest), [9, 8, 7, 6, 5, 4]);

        // Two new ones: those they pushed out of the box's list are still here.
        let now = rows(11, 9);
        older.heard(&latest, &now);
        assert_eq!(places(&older, &now), [11, 10, 9, 8, 7, 6, 5, 4]);
        let (read, before) = older.begin(&now);
        assert_eq!(before, Some((4, "ses_4".into())));
        older.take(read, Some((rows(3, 1), false)));
        assert!(!older.is_more(11, 3) && places(&older, &now).len() == 11);

        // So many new ones that some may be missing between: read anew, never a list with a hole.
        let far = rows(30, 28);
        older.heard(&now, &far);
        assert!(older.is_more(30, 3) && places(&older, &far) == [30, 29, 28]);
    }

    #[test]
    fn a_failed_read_keeps_what_was_read_and_one_from_before_is_left() {
        let (mut older, latest) = (Older::default(), rows(9, 7));
        let (first, _) = older.begin(&latest);
        older.start_over();
        older.take(first, Some((rows(6, 4), true)));
        assert_eq!(places(&older, &latest), [9, 8, 7]);
        let (second, _) = older.begin(&latest);
        older.take(second, None);
        assert!(older.failed && !older.reading && older.is_more(9, 3));
    }
}
