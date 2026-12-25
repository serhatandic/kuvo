//! The Work Queue's small marks, the same wherever one shows (a row, a chip, a menu, the sidebar):
//! a status, a priority, a label's dot and chip, who an item is for, who wrote a note. Each is drawn from what the
//! box names (a status's or a priority's id, a label's colour, a bot's look); one this doesn't know
//! gets a plain mark, never none.

use gpui::{AnyElement, App, InteractiveElement, IntoElement, ParentElement, Pixels, Styled, div, px};
use kuvo_box::areas::Look;
use kuvo_ui::{ActiveTheme, Icon, IconName, IconSize, theme::radius};

use crate::dots::Dot;
use crate::areas::{bot_face, look_tint};

/// The box a mark sits in, so marks of every kind line up.
const BOX: f32 = 16.;

fn boxed(mark: impl IntoElement) -> AnyElement {
    div().flex().flex_none().items_center().justify_center().size(px(BOX)).child(mark).into_any_element()
}

/// A colour's name, as a swatch says it on hover: the box's id, capitalised ("mint" is "Mint").
pub(crate) fn color_name(id: &str) -> String {
    let mut letters = id.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// A status's mark, by its id: a ring that fills as work moves on, a check done, a cross canceled.
/// In progress is grey: whether someone is at work on it now is said by its own green dot.
pub(crate) fn status_mark(id: &str, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let ring = |color: gpui::Hsla| div().flex().items_center().justify_center().size(px(13.)).rounded(radius::PILL).border(px(1.5)).border_color(color);
    match id {
        // Only you can move it on: the dot of everything that waits on you.
        "needs-you" => boxed(Dot::NeedsYou.row(cx)),
        "in-review" => boxed(ring(c.success).child(div().size(px(7.)).rounded(radius::PILL).bg(c.success))),
        "in-progress" => boxed(ring(c.text_muted).child(div().size(px(4.)).rounded(radius::PILL).bg(c.text_muted))),
        "waiting" => boxed(Icon::new(IconName::Clock).color(look_tint("sky"))),
        "todo" => boxed(ring(c.text_muted)),
        "backlog" => boxed(ring(c.text_faint).border_dashed()),
        "done" => boxed(Icon::new(IconName::Check).color(c.success)),
        "canceled" => boxed(Icon::new(IconName::Close).color(c.text_faint)),
        _ => boxed(ring(c.text_faint)),
    }
}

/// A priority's mark, by its id: three bars, as many filled as it's pressing (all of them, red,
/// for Urgent).
pub(crate) fn priority_mark(id: &str, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let (filled, color) = match id {
        "urgent" => (3, c.danger),
        "high" => (3, c.text_muted),
        "normal" => (2, c.text_muted),
        "low" => (1, c.text_muted),
        _ => (0, c.text_muted),
    };
    boxed(div().flex().items_end().gap(px(1.5)).h(px(11.)).children((0..3).map(|bar| div().w(px(3.)).h(px(5. + 3. * bar as f32)).rounded(px(1.)).bg(if bar < filled { color } else { c.border_strong }))))
}

/// A label's dot, in its colour.
pub(crate) fn label_dot(color: &str) -> AnyElement {
    kuvo_ui::StatusDot::new(look_tint(color)).size(kuvo_ui::DotSize::Large).into_any_element()
}

/// A label as an item wears it: its dot and its name.
pub(crate) fn label_chip(name: &str, color: &str) -> AnyElement {
    kuvo_ui::Chip::new(gpui::SharedString::from(format!("label-{name}")), name.to_owned()).pill().quiet().max_w(px(140.)).leading(label_dot(color)).into_any_element()
}

/// The mark Kuvo has for a coding agent, by the id the box names it by (`claude-code`, `codex-cli`,
/// `cursor`): the one its account's ring has.
fn agent_mark(id: &str) -> Option<(kuvo_ui::icon::Mark, String)> {
    let service = id.split('-').next().unwrap_or(id);
    [id, service].into_iter().find_map(|service| kuvo_ui::icon::Mark::of_service(service).map(|mark| (mark, service.to_owned())))
}

/// Who an item is for: a bot's still face where the box gave its look; a coding agent's own mark;
/// else an initial.
pub(crate) fn who_mark(look: Option<&Look>, id: &str, name: &str, size: Pixels) -> AnyElement {
    match (look, agent_mark(id)) {
        (Some(look), _) => bot_face(id, look, size),
        (None, Some(drawn)) => kuvo_ui::AvatarFrame::new(size).selector(format!("agent-mark-{}", drawn.1)).child(drawn.0.in_tile(size)).into_any_element(),
        (None, None) => kuvo_ui::Avatar::new(name.to_owned()).size(size).edge().into_any_element(),
    }
}

/// Whom a menu's row names: a bot, as its row in the sidebar has it now, or a coding agent.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Who {
    pub id: String,
    pub name: String,
    pub look: Option<Look>,
    pub state: kuvo_ui::bot::State,
}

impl Who {
    /// Its face, settled in what it does now, or its logo. Tests find it by `at` and its id
    /// ("owner-face-bot_mira", with "-offline" while its computer can't be reached).
    pub(crate) fn mark(&self, at: &str, size: Pixels) -> AnyElement {
        let mark = match &self.look {
            Some(look) => crate::bot_face::still_avatar(&self.id, look, self.state, size),
            None => who_mark(None, &self.id, &self.name, size),
        };
        let selector = format!("{at}-face-{}{}", self.id, if self.state == kuvo_ui::bot::State::Offline { "-offline" } else { "" });
        div().debug_selector(move || selector).flex_none().size(size).child(mark).into_any_element()
    }
}

/// Whose a session is, as the app's own lists say.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum SessionOf {
    /// A bot's own conversation; its look, where a list has one.
    Bot { id: String, look: Option<Look> },
    /// Any other, and the coding agent it runs on, where its computer says.
    Agent(Option<String>),
}

/// Who a session is, beside its name: a bot's face, at rest whatever the bot does now; a coding
/// agent's logo alone, as large; a speech bubble where which agent isn't known. One in no list (a
/// deleted bot, someone from outside) gets its initial, as an item for a bot with no look does.
/// Tests find it by `at` and whose it is ("item-note-1-by-bot_mira").
pub(crate) fn session_of_mark(at: &str, of: Option<&SessionOf>, name: &str, size: Pixels, cx: &App) -> AnyElement {
    let (whose, mark) = match of {
        Some(SessionOf::Bot { id, look: Some(look) }) => (id.clone(), crate::bot_face::still_bot_face(id, look, size)),
        Some(SessionOf::Agent(agent)) => match agent.as_deref().filter(|agent| crate::work_bars::session_mark(agent).is_some()) {
            Some(agent) => (agent.to_owned(), crate::group_chats::avatars::session_face(at, Some(agent), size, "session", cx)),
            None => ("session".to_owned(), Icon::new(IconName::Message).size(IconSize::Medium).color(cx.theme().colors.icon).into_any_element()),
        },
        Some(SessionOf::Bot { look: None, .. }) | None => ("name".to_owned(), kuvo_ui::Avatar::new(name.to_owned()).size(size).edge().into_any_element()),
    };
    let selector = format!("{at}-by-{whose}");
    div().debug_selector(move || selector).flex().flex_none().items_center().justify_center().size(size).child(mark).into_any_element()
}
