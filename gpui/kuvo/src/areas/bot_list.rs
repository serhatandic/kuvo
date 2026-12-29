//! The Bots list: what's pinned as faces on top, then every other bot and group chat in one order
//! that work never changes. Every bot, here or on another of your computers, and every group chat is
//! one [`Entry`], drawn as a row, a pinned face, or a face in the narrow sidebar.

use std::cmp::Reverse;

use std::rc::Rc;
use kuvo_ui::row::{LONE_FACE_MOVES, NARROW_FACE, NARROW_MARK_OUT, PinnedFace, PinnedFaces, face_mark, narrow_face, pinned_mark_out};
use kuvo_ui::{LoadingRows, RowShape};

use super::*;
use crate::bot_face::layer::OverFace;
use crate::group_chats::avatars::{self, Place};

/// What a row shows as its face.
enum Face {
    Bot(Look),
    /// A bot whose computer hasn't said how it looks.
    Unknown,
    Chat(Vec<Place>),
}

/// How a row's second line stands out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tone {
    /// As its mark says.
    Said,
    /// As last received, while its computer can't be heard.
    Kept,
    /// Waking up, with a dot before it.
    Waking,
}

/// A bot or a group chat of the list.
pub(super) struct Entry {
    /// What picking it selects ("bot:…", "elsewhere:…", "group_chat:…").
    pub(super) key: String,
    pub(super) id: String,
    selector: String,
    pub(super) name: String,
    /// The computer a bot lives on, where there's more than one.
    computer: Option<String>,
    /// When a group chat last spoke.
    when: String,
    /// What it says under its name.
    words: String,
    tone: Tone,
    mark: Option<SidebarMark>,
    face: Face,
    pub(super) target: Option<MoveTarget>,
    pub(super) source: Option<RemoteSource>,
    /// Its settings open from its menu.
    pub(super) has_settings: bool,
    /// A change made for it that its computer hasn't taken, or declined, while that's offline.
    change: Option<String>,
    selected: bool,
    chat: bool,
}

impl Entry {
    fn quiet(&self) -> bool {
        self.mark.as_ref().is_some_and(SidebarMark::is_offline)
    }

    pub(super) fn is_chat(&self) -> bool {
        self.chat
    }

    pub(super) fn look(&self) -> Option<&Look> {
        match &self.face {
            Face::Bot(look) => Some(look),
            _ => None,
        }
    }

    /// Its name, with its computer.
    fn title(&self) -> String {
        match &self.computer {
            Some(computer) => format!("{} · {computer}", self.name),
            None => self.name.clone(),
        }
    }

    /// Its state and what it says, for a face that shows neither.
    fn more(&self) -> String {
        if let Some(change) = &self.change {
            return change.clone();
        }
        match &self.mark {
            Some(mark) if self.words.is_empty() => mark.words().to_owned(),
            Some(mark) if !self.words.starts_with(mark.words()) => format!("{}. {}", mark.words(), self.words),
            _ => self.words.clone(),
        }
    }

    /// All of it, for a screen reader.
    fn said(&self) -> String {
        [self.title(), self.when.clone(), self.more()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(", ")
    }
}

/// A bot as the title bar names it: by its name, the computer it lives on where there's more than
/// one, and its job.
pub(crate) struct Titled {
    pub name: String,
    pub computer: Option<String>,
    pub job: String,
}

/// The list, as it's drawn now.
pub(super) struct Listing {
    pub(super) pinned: Vec<Pinned>,
    rest: Vec<Entry>,
}

pub(super) enum Pinned {
    Entry(Entry),
    /// Pinned, and in none of the lists read here: its place is kept, and it can be moved and unpinned.
    Coming(Coming),
}

impl Pinned {
    pub(super) fn id(&self) -> &str {
        match self {
            Self::Entry(entry) => &entry.id,
            Self::Coming(coming) => &coming.id,
        }
    }
}

pub(super) struct Coming {
    pub(super) id: String,
    why: Why,
}

/// Why a pinned one isn't in any list here.
#[derive(Clone, Copy, PartialEq)]
enum Why {
    Loading,
    /// No computer heard from has it.
    NotFound,
    /// A group chat of a computer that hasn't updated yet.
    ItsComputerOnly,
}

impl Coming {
    fn title(&self) -> &'static str {
        if self.id.starts_with("bot_") { "A pinned bot" } else { "A pinned group chat" }
    }

    fn more(&self) -> &'static str {
        match self.why {
            Why::Loading => "Loading…",
            Why::NotFound => "Kuvo can’t find it on the computers it has heard from. It may be on one that hasn’t been online yet.",
            Why::ItsComputerOnly => "It’s an older group chat, which opens only on its own computer.",
        }
    }

    fn tip(&self) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
        let (title, more) = (self.title(), self.more());
        move |_, cx| Tooltip::new(title).detail(more).build(cx)
    }

    fn said(&self) -> String {
        format!("{}, {}", self.title(), self.more())
    }
}

/// A second main bot is named "Chief (Mac mini)", as agents tell the two apart by name; beside its
/// computer's name the row doesn't say it twice.
fn without_computer(name: &str, computer: Option<&str>) -> String {
    computer.and_then(|computer| name.strip_suffix(&format!(" ({computer})"))).unwrap_or(name).to_owned()
}

/// The group of a group chat's row, whose faces follow its hover.
fn faces_group(id: &str) -> SharedString {
    format!("faces-{id}").into()
}

/// What stood on top of the bots as it was last drawn.
#[derive(Default)]
pub(super) struct OnTop {
    ids: Vec<String>,
    /// The face on its way to the middle or from it, from how many places away, and since when.
    moves: Option<(String, f32, std::time::Instant)>,
}

impl AreaView {
    /// The list as the box says it, with the pins as they're being changed here.
    pub(super) fn listing(&self, cx: &App) -> Option<Listing> {
        let bots = ready(&self.bots)?;
        let mut entries = self.entries(bots, cx);
        let pinned = self.pin_order().iter().filter_map(|id| {
            if let Some(at) = entries.iter().position(|entry| &entry.id == id) {
                return Some(Pinned::Entry(entries.remove(at)));
            }
            // (The box leaves out what it knows is gone. Any other takes one of the places, so it's
            // always shown.)
            let why = match id.split_once('_')?.0 {
                "bot" if !bots.pending_computers.is_empty() => Why::Loading,
                "grp" => Why::ItsComputerOnly,
                "group" if self.led_chats_loading(cx) => Why::Loading,
                _ => Why::NotFound,
            };
            Some(Pinned::Coming(Coming { id: id.clone(), why }))
        }).collect();
        Some(Listing { pinned, rest: entries })
    }

    /// Every row by its key, as they're drawn from the top.
    pub fn listed_keys(&self, cx: &App) -> Vec<String> {
        let (pinned, rest) = self.walked_keys(cx);
        pinned.into_iter().chain(rest).collect()
    }

    /// The same as the keyboard walks them: those pinned, then the rest.
    pub(crate) fn walked_keys(&self, cx: &App) -> (Vec<String>, Vec<String>) {
        let Some(listing) = self.listing(cx).filter(|_| !self.client.gate().is_held()) else { return Default::default() };
        let pinned = listing.pinned.into_iter().map(|pinned| match pinned {
            Pinned::Entry(entry) => entry.key,
            Pinned::Coming(coming) => coming.id,
        });
        (pinned.collect(), listing.rest.into_iter().map(|entry| entry.key).collect())
    }

    /// How the title bar names a bot.
    pub(crate) fn titled(&self, bot: &str) -> Option<Titled> {
        let bots = ready(&self.bots)?;
        let entry = if let Some(here) = bots.bots.iter().find(|each| each.id == bot) {
            (self.bot_here(here, !bots.elsewhere.is_empty() || !bots.pending_computers.is_empty()), here.job.clone())
        } else {
            let there = bots.elsewhere.iter().find(|each| each.id == bot)?;
            (self.bot_there(there, bots), There::of(there).job)
        };
        Some(Titled { name: entry.0.name, computer: entry.0.computer, job: entry.1 })
    }

    /// The bots and group chats in the order they're listed in, before any is pinned.
    fn entries(&self, bots: &Bots, cx: &App) -> Vec<Entry> {
        let several = !bots.elsewhere.is_empty() || !bots.pending_computers.is_empty();
        let mut entries: Vec<Entry> = bots.chief_first().map(|bot| self.bot_here(bot, several)).collect();
        // (Deleted while its computer sleeps, it's gone: that does it before its next work there.)
        let goes = |there: &Elsewhere| self.sandbox_bots.contains_key(&there.id) && bots.held.iter().any(|held| held.bot == there.id && held.delete);
        let there = bots.elsewhere_chief_first().filter(|there| !bots.bots.iter().any(|bot| bot.id == there.id) && !goes(there));
        entries.extend(there.map(|there| self.bot_there(there, bots)));
        let place = |id: &str| bots.order.iter().position(|each| each == id).unwrap_or(usize::MAX);
        entries.sort_by_key(|entry| place(&entry.id));
        // The group chats, those made last on top. Those of an older computer, which doesn't say
        // when, come after them by name.
        let led = self.led_group_chats(cx);
        let mut chats: Vec<(Option<u64>, Entry)> = led.iter().map(|chat| (chat.created_at.as_ref().and_then(|at| at.as_u64()), self.led_chat(chat, bots))).collect();
        chats.sort_by_cached_key(|(made, chat)| (Reverse(*made), made.is_none().then(|| chat.name.to_lowercase()), chat.id.clone()));
        entries.extend(chats.into_iter().map(|(_, chat)| chat));
        entries
    }

    fn bot_here(&self, bot: &Bot, several: bool) -> Entry {
        let fresh = self.has_fresh_bots();
        let key = format!("bot:{}", bot.id);
        let mark = SidebarMark::of(bot, fresh);
        let line = said_line(bot.line.as_ref(), bot.row(), fresh, self.now());
        let reply = bot.last_reply.clone().filter(|_| fresh);
        let waking = fresh && reply.is_none() && line.as_ref().is_some_and(|line| line.waking);
        // While the box can't be heard (restarting, reconnecting): what it last said, faint, never
        // swapped for its job and back.
        let words = reply.or_else(|| line.map(|line| line.words)).unwrap_or_else(|| bot.job.clone());
        let computer = bot.machine.clone().or_else(|| several.then(|| self.this_box.to_string()));
        Entry {
            selected: self.is_selected(&key), key,
            id: bot.id.clone(), selector: format!("bot-{}", bot.id),
            name: without_computer(&bot.name, computer.as_deref()), computer,
            when: String::new(), words,
            tone: if waking { Tone::Waking } else if fresh { Tone::Said } else { Tone::Kept },
            mark, face: Face::Bot(bot.look.clone()),
            // (One whose making never finished only goes: it doesn't move.)
            target: (!bot.unfinished).then(|| MoveTarget::new(MoveKind::Bot, &bot.id)),
            source: None, has_settings: true, change: None, chat: false,
        }
    }

    /// A bot on another of your computers, as the box says its computer last told it.
    fn bot_there(&self, listed: &Elsewhere, bots: &Bots) -> Entry {
        let mut there = There::of(listed);
        let key = format!("elsewhere:{}", there.id);
        let status = self.sandbox_bots.get(&listed.id);
        // (What was changed while its computer sleeps counts at once, with nothing to wait for.)
        if let Some(held) = bots.held.iter().find(|held| held.bot == there.id).filter(|_| status.is_some()) {
            there.name = held.name().map_or(there.name, str::to_owned);
            there.look = held.look().or(there.look);
            there.waiting = false;
        }
        let mark = SidebarMark::elsewhere(listed).filter(|_| status.is_none());
        let offline = mark.as_ref().filter(|_| listed.away && !there.waiting && !there.refused);
        let reply = listed.last_reply.clone().filter(|_| self.has_fresh_bots() && status.is_none());
        let away = self.away_words(listed).filter(|words| !words.is_empty() && !there.waiting && !there.refused);
        let words = if let Some(offline) = offline {
            // ("Offline · seen 9h".)
            [offline.words().to_owned(), away.unwrap_or_default()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
        } else if let Some(status) = status {
            status.words.clone()
        } else if let Some(reply) = reply {
            reply
        } else if let Some(updating) = away {
            updating
        } else {
            let line = said_line(listed.line.as_ref(), listed.row(), self.has_fresh_bots(), self.now()).map(|line| line.words).unwrap_or_default();
            // (The box names the computer in some, which the row does itself: with nothing else to
            // say, its job, as a bot's here.)
            if line == format!("On {}", there.computer) {
                there.job.clone()
            } else {
                line.strip_suffix(&format!(" · {}", there.computer)).map(str::to_owned).unwrap_or(line)
            }
        };
        let change = if self.elsewhere_state(listed) != State::Offline {
            None
        } else if there.waiting {
            Some(format!("Waiting for {}", there.computer))
        } else {
            there.refused.then(|| format!("Change declined on {}", there.computer))
        };
        let source = RemoteSource::of(listed).filter(|_| !there.unfinished);
        Entry {
            selected: self.is_selected(&key), key,
            selector: format!("elsewhere-{}", there.id),
            name: without_computer(&there.name, Some(&there.computer)), computer: Some(there.computer),
            when: String::new(), words, tone: Tone::Said, mark,
            face: there.look.map_or(Face::Unknown, Face::Bot),
            target: source.is_some().then(|| MoveTarget::new(MoveKind::Bot, &there.id)),
            source, has_settings: there.listed, change, chat: false,
            id: there.id,
        }
    }

    fn led_chat(&self, chat: &kuvo_box::group_chats::GroupChatSummary, bots: &Bots) -> Entry {
        let key = group_chats::key(&chat.group_chat);
        let id = chat.group_chat.id.clone();
        self.chat_entry(id, key, chat.name.clone(), chat.time_words.clone(), chat.activity.clone(), chat.mark(), avatars::members_of(chat, bots))
    }

    #[allow(clippy::too_many_arguments)]
    fn chat_entry(&self, id: String, key: String, name: String, when: String, words: String, mark: Option<bot_words::Mark>, places: Vec<Place>) -> Entry {
        let fresh = self.has_fresh_bots();
        Entry {
            selected: self.is_selected(&key), key, selector: format!("group-{id}"), id, name, computer: None, when, words,
            tone: if fresh { Tone::Said } else { Tone::Kept },
            mark: SidebarMark::chat(mark, fresh), face: Face::Chat(places),
            target: None, source: None, has_settings: false, change: None, chat: true,
        }
    }

    /// A listed group chat, by its row's key.
    pub(crate) fn group_chat_row(&self, key: &str, cx: &App) -> Option<kuvo_box::group_chats::GroupChatSummary> {
        self.listed_group_chat(key, cx).or_else(|| self.led_view(cx)?.opened(key, cx))
    }

    pub(crate) fn listed_group_chat(&self, key: &str, cx: &App) -> Option<kuvo_box::group_chats::GroupChatSummary> {
        let list = self.led_view(cx)?.list.as_ref()?;
        list.group_chats.iter().find(|chat| group_chats::key(&chat.group_chat) == key).cloned()
    }

    fn led_group_chats(&self, cx: &App) -> Vec<kuvo_box::group_chats::GroupChatSummary> {
        // A new server hasn't said what it supports yet. Keep the rows it already listed,
        // but only the negotiated view can open a chat or subscribe to it.
        self.led_view(cx).or_else(|| {
            self.group_chats.as_ref().filter(|_| self.client.gate() == kuvo_box::Gate::Unknown).map(|view| view.read(cx))
        }).and_then(|chats| chats.list.as_ref()).map(|list| list.group_chats.clone()).unwrap_or_default()
    }

    fn led_view<'a>(&'a self, cx: &'a App) -> Option<&'a GroupChats> {
        self.group_chats.as_ref().filter(|_| self.client.advertises(kuvo_box::group_chats::FEATURE)).map(|view| view.read(cx))
    }

    /// Whether a computer's group chats are being read now.
    fn led_chats_loading(&self, cx: &App) -> bool {
        use kuvo_box::group_chats::Freshness;
        self.led_view(cx).is_some_and(|chats| match &chats.list {
            Some(list) => list.computers.iter().any(|computer| computer.freshness == Freshness::Checking),
            None => !matches!(chats.problem, Some(group_chats::ListProblem::Failed(_))),
        })
    }

    // MARK: Drawing

    /// `over`: what lies over the face, where the face itself is drawn over its row.
    fn draw_face(&self, entry: &Entry, size: Pixels, still: bool, over: Option<OverFace>, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        match &entry.face {
            Face::Bot(look) if still => crate::bot_face::still_bot_face(&entry.id, look, size),
            Face::Bot(look) => match &self.faces {
                Some(faces) => faces.room(&entry.id, look, size, over),
                None => bot_face(&entry.id, look, size),
            },
            Face::Unknown => kuvo_ui::AvatarFrame::blank(size).into_any_element(),
            Face::Chat(places) => {
                let (rest, hovered) = if entry.selected { (c.selected, c.selected) } else { (c.sidebar, c.hover) };
                let behind = avatars::Behind { rest: c.sidebar.blend(rest), hovered: c.sidebar.blend(hovered), group: faces_group(&entry.id) };
                avatars::crew(&entry.id, places.clone(), size, &behind, cx)
            }
        }
    }

    /// What `entry`'s row does: its press, its menu, its drag, and its bot stirring under the pointer.
    fn alive(&self, entry: &Entry, row: gpui::Stateful<gpui::Div>, focus: gpui::FocusHandle, pinned: bool, cx: &mut Context<Self>) -> AnyElement {
        let row = row.on_click(self.row_click(entry.key.clone(), cx));
        let row = self.draggable(entry, row, pinned, cx);
        let row = if entry.chat { row.group(faces_group(&entry.id)) } else { crate::bot_face::wakes(row, &entry.id, Some(focus)) };
        let row = self.noting_bounds(&entry.key, row);
        let open = self.in_column.popover.as_ref().filter(|(key, _)| *key == entry.key);
        let row = row.when_some(open, |row, (_, popover)| row.relative().child(crate::session_menu::row_anchored_popover(popover.clone().into_any_element())));
        self.with_menu(entry, row, pinned, cx)
    }

    /// Notes where `row` is as it's drawn, for the keyboard to bring it into view.
    pub(super) fn noting_bounds(&self, key: &str, row: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
        let (all, key) = (self.row_bounds.clone(), key.to_owned());
        let note = gpui::canvas(move |bounds, _, _| { all.borrow_mut().insert(key, bounds); }, |_, _, _, _| {});
        row.child(note.absolute().inset_0())
    }

    fn row(&self, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let focus = crate::bot_face::focus_of(&entry.key, cx);
        let behind = entry.selected.then(|| c.sidebar.blend(c.selected));
        let on = behind.unwrap_or(c.sidebar);
        let moving = self.moving_target(entry, cx).and_then(|target| self.moves.as_ref()?.read(cx).row_status(target, cx));
        let face = self.draw_face(entry, px(BOT_FACE), moving.is_some(), None, cx);
        let avatar = crate::bot_face::sidebar_avatar(&entry.id, &entry.name, face, entry.mark.as_ref());
        let trailing = entry.mark.as_ref().map(|mark| {
            let mark_selector = format!("{}-{}", entry.selector, mark.slug());
            div().debug_selector(move || mark_selector).child(mark.trailing(&entry.id, &c, behind, cx)).into_any_element()
        });
        let detail = moving.unwrap_or_else(|| {
            // (What it says, for tests: "bot-line-bot_mira-2 at work".)
            let said = format!("{}-line-{}-{}", if entry.chat { "group" } else { "bot" }, entry.id, entry.words);
            let (color, least) = match (&entry.mark, entry.tone) {
                (_, Tone::Kept) => (c.text_faint, APCA_FAINT),
                (Some(mark), Tone::Said) => (mark.detail_color(&c), APCA_MUTED),
                _ => (c.text_muted, APCA_MUTED),
            };
            let words = div().debug_selector(move || said).min_w_0().truncate().text_role(TextRole::RowDetail)
                .text_color(ensure_minimum_contrast(color, on, least)).child(entry.words.clone());
            if entry.tone != Tone::Waking {
                return words.into_any_element();
            }
            let dot = ensure_minimum_contrast(c.accent, on, APCA_MARK);
            div().flex().items_center().gap(space::S1).child(kuvo_ui::StatusDot::new(dot).size(kuvo_ui::DotSize::XSmall)).child(words).into_any_element()
        });
        let beside = match &entry.computer {
            Some(computer) => (format!("bot-computer-{}-{computer}", entry.id), computer.as_str()),
            None => (format!("{}-when-{}", entry.selector, entry.when), entry.when.as_str()),
        };
        let lines = bot_lines(entry.name.clone(), Some(beside), detail, trailing, entry.selected, cx);
        let row = bot_row(entry.selector.clone(), avatar, lines, entry.selected, &focus, self.row_said(entry, cx), cx);
        self.alive(entry, row, focus, false, cx)
    }

    fn pinned_face(&self, entry: &Entry, size: Pixels, twin: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let focus = crate::bot_face::focus_of(&entry.key, cx);
        let behind = entry.selected.then(|| c.sidebar.blend(c.selected));
        let still = self.is_moving(entry, cx);
        let selector = format!("pin-{}", entry.id);
        let (mark, over) = self.corner(entry, &selector, still, behind, pinned_mark_out(size));
        let cell = PinnedFace {
            selector,
            face: self.draw_face(entry, size, still, over, cx),
            size,
            mark: mark.map(|draw| draw(cx)),
            name: entry.name.clone(),
            beside: entry.computer.clone().filter(|_| twin),
            selected: entry.selected,
            quiet: entry.quiet(),
            progress: self.moving_target(entry, cx).and_then(|target| self.moves.as_ref()?.read(cx).moving(target)?.fraction()),
            said: self.row_said(entry, cx),
        }.draw(&focus, cx);
        let cell = self.pin_keys(&entry.id, cell, cx).tooltip(self.tip(entry, cx));
        self.alive(entry, cell, focus, true, cx)
    }

    fn narrow(&self, entry: &Entry, pinned: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let focus = crate::bot_face::focus_of(&entry.key, cx);
        let selected = match &self.in_column.marked {
            Marked::Bot(owner) => owner.as_deref() == Some(&entry.id),
            Marked::Picked => entry.selected,
        };
        let behind = selected.then(|| c.sidebar.blend(c.selected));
        let (still, selector) = (self.is_moving(entry, cx), format!("bot-avatar-{}", entry.key));
        let (mark, over) = self.corner(entry, &selector, still, behind, NARROW_MARK_OUT);
        let face = self.draw_face(entry, NARROW_FACE, still, over, cx);
        let (on, over) = (format!("bot-avatar-face-{}", entry.key), format!("bot-avatar-{}-selected", entry.key));
        let face = div().debug_selector(move || on).child(face);
        let face = div().when(selected, |d| d.debug_selector(move || over)).child(face).into_any_element();
        let face = narrow_face(selector, face, mark.map(|draw| draw(cx)), selected, &focus, self.row_said(entry, cx), cx).tooltip(self.tip(entry, cx));
        self.alive(entry, face, focus, pinned, cx)
    }

    /// The mark at a face's corner, `out` past it: for the row `on` to draw, or to lie over the face
    /// where that's drawn over the row. `behind`: what a selected one is on.
    #[allow(clippy::type_complexity)]
    fn corner(&self, entry: &Entry, on: &str, still: bool, behind: Option<Hsla>, out: Pixels) -> (Option<Rc<dyn Fn(&App) -> AnyElement>>, Option<OverFace>) {
        let Some(mark) = entry.mark.clone() else { return (None, None) };
        let selector = format!("{}-{}", entry.selector, mark.slug());
        let draw = move |cx: &App| {
            let selector = selector.clone();
            div().debug_selector(move || selector).child(mark.corner(behind, &cx.theme().colors, cx)).into_any_element()
        };
        if still || self.faces.is_none() || !matches!(entry.face, Face::Bot(_)) {
            return (Some(Rc::new(draw)), None);
        }
        let group = SharedString::from(on.to_owned());
        let disc = { let on = group.clone(); move |cx: &App| face_mark(draw(cx), &on, behind.is_some(), cx).into_any_element() };
        (None, Some(OverFace { rows: self.row_bounds.clone(), row: entry.key.clone(), group, draw: Rc::new(disc), out }))
    }

    fn move_words(&self, entry: &Entry, cx: &App) -> Option<String> {
        self.moves.as_ref()?.read(cx).row_status_words(self.moving_target(entry, cx)?).map(str::to_owned)
    }

    /// All its row says, for a screen reader.
    fn row_said(&self, entry: &Entry, cx: &App) -> String {
        match self.move_words(entry, cx) {
            Some(words) => format!("{}, {words}", entry.title()),
            None => entry.said(),
        }
    }

    /// What a move of it is told by, until its row is the one on the computer it goes to.
    fn moving_target<'a>(&self, entry: &'a Entry, cx: &App) -> Option<&'a MoveTarget> {
        let moves = self.moves.as_ref()?.read(cx);
        entry.target.as_ref().filter(|target| !moves.arrived(target, entry.source.as_ref()))
    }

    fn is_moving(&self, entry: &Entry, cx: &App) -> bool {
        self.move_words(entry, cx).is_some()
    }

    /// Everything its row says, for a face: its name and computer, then its state and last message.
    fn tip(&self, entry: &Entry, cx: &App) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
        let (title, more) = (entry.title(), self.move_words(entry, cx).unwrap_or_else(|| entry.more()));
        move |_, cx| Tooltip::new(title.clone()).detail(more.clone()).build(cx)
    }

    pub(super) fn narrow_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows: Vec<AnyElement> = self.narrow_problem(cx).into_iter().collect();
        let Some(listing) = self.listing(cx) else { return rows };
        for pinned in &listing.pinned {
            rows.push(match pinned {
                Pinned::Entry(entry) => self.narrow(entry, true, cx),
                Pinned::Coming(coming) => {
                    let focus = crate::bot_face::focus_of(&coming.id, cx);
                    let face = kuvo_ui::AvatarFrame::blank(NARROW_FACE).into_any_element();
                    let face = narrow_face(format!("pin-coming-{}", coming.id), face, None, false, &focus, coming.said(), cx).tooltip(coming.tip());
                    self.unlisted(&coming.id, face, cx)
                }
            });
        }
        if !listing.pinned.is_empty() && !listing.rest.is_empty() {
            rows.push(div().flex_none().w(px(28.)).h(px(1.)).my(space::S1).bg(cx.theme().colors.border).into_any_element());
        }
        rows.extend(listing.rest.iter().map(|entry| self.narrow(entry, false, cx)));
        rows
    }

    pub(super) fn list_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        let bots = match &self.bots {
            Reading::NotYet => {
                rows.push(loading("bots-loading", "Loading bots…"));
                rows.push(LoadingRows::new("bots-loading-rows", "Loading bots", RowShape::new(px(BOT_FACE))).count(4).into_any_element());
                return rows;
            }
            Reading::Failed(why) => {
                rows.push(self.failed_list("bots-failed", "Bots couldn’t be read", why, cx));
                return rows;
            }
            Reading::Ready(bots) => bots,
        };
        let Some(listing) = self.listing(cx) else { return rows };
        rows.extend(self.pins_failed(cx));
        rows.extend(self.pins(&listing, cx));
        let none = bots.bots.is_empty() && bots.elsewhere.is_empty() && bots.pending_computers.is_empty();
        if none && bots.primary_coming {
            rows.push(loading("bots-loading", "Loading bots…"));
        } else if none {
            // (Another computer that was never heard can have some.)
            rows.push(Empty::new("bots-none", "No bots here yet.").selector("bots-none").dense().into_any_element());
        }
        let (bot_rows, chat_rows): (Vec<_>, Vec<_>) = listing.rest.iter().partition(|entry| !entry.chat);
        let mut list: Vec<AnyElement> = bot_rows.into_iter().map(|entry| self.row(entry, cx)).collect();
        if !bots.pending_computers.is_empty() {
            let names = bots.pending_computers.iter().map(|computer| computer.name.as_str()).collect::<Vec<_>>().join(", ");
            list.push(div().px(space::S2).py(space::S1).child(LoadingLabel::new("bots-pending", format!("Loading bots from {names}…")).compact()).into_any_element());
        }
        list.extend(chat_rows.into_iter().map(|entry| self.row(entry, cx)));
        // (How another computer stands is said on its bots' rows and in Settings, not here.)
        if let Some(chats) = self.led_view(cx) {
            if let Some(group_chats::ListProblem::Failed(error)) = &chats.problem {
                let lost = error.not_now() && error.refusal().is_none_or(|r| r.action.is_none());
                if !(lost && self.switching && chats.list.is_some()) {
                    list.push(self.failed_list("group-chats-error", "Couldn’t refresh group chats", &error.to_string(), cx));
                }
            } else if chats.list.is_none() {
                list.push(loading("group-chats-loading", "Loading group chats…"));
            }
        }
        rows.push(self.unpins(div().id("bots-rest").debug_selector(|| "bots-rest".into()).children(list), cx));
        rows
    }

    /// Notes what's on top, by id. The face that was alone there and no longer is, or is now, moves
    /// for a moment: which one, and from how many places away.
    fn lone_face_moves(&self, now_on_top: Vec<String>, cx: &App) -> Option<(usize, f32)> {
        let now = cx.background_executor().now();
        let place = |ids: &[String], id: &str| if ids.len() == 1 { Some(1) } else { ids.iter().position(|each| each == id).map(|at| at % 3) };
        let mut on_top = self.on_top.borrow_mut();
        if (on_top.ids.len() == 1) != (now_on_top.len() == 1) {
            let lone = [&on_top.ids, &now_on_top].into_iter().find(|ids| ids.len() == 1).map(|ids| ids[0].clone());
            on_top.moves = lone.filter(|id| on_top.ids.contains(id) && now_on_top.contains(id)).and_then(|id| {
                let from = place(&on_top.ids, &id)? as f32 - place(&now_on_top, &id)? as f32;
                (from != 0.).then_some((id, from, now))
            });
        }
        on_top.ids = now_on_top;
        let (id, from, at) = on_top.moves.as_ref().filter(|(.., at)| now.saturating_duration_since(*at) < LONE_FACE_MOVES)?;
        Some((on_top.ids.iter().position(|each| each == id)?, *from))
    }

    fn pins(&self, listing: &Listing, cx: &mut Context<Self>) -> Option<AnyElement> {
        let place = self.pin_slot(listing, cx);
        if listing.pinned.is_empty() && place.is_none() {
            self.on_top.take();
            return None;
        }
        let names: Vec<&str> = listing.pinned.iter().filter_map(|pinned| match pinned {
            Pinned::Entry(entry) => Some(entry.name.as_str()),
            Pinned::Coming(_) => None,
        }).collect();
        let faces = PinnedFaces::new(self.in_column.wide);
        let size = faces.face();
        let mut cells = Vec::new();
        let on_top: Vec<String> = listing.pinned.iter().map(|pinned| pinned.id().to_owned()).chain(place.as_ref().map(|_| String::new())).collect();
        let alone = on_top.len() == 1;
        let moves = self.lone_face_moves(on_top, cx);
        for pinned in &listing.pinned {
            cells.push(match pinned {
                Pinned::Entry(entry) => self.pinned_face(entry, size, names.iter().filter(|name| **name == entry.name).count() > 1, cx),
                Pinned::Coming(coming) => {
                    let focus = crate::bot_face::focus_of(&coming.id, cx);
                    let cell = PinnedFace {
                        selector: format!("pin-coming-{}", coming.id),
                        face: kuvo_ui::AvatarFrame::blank(size).into_any_element(), size,
                        mark: None, name: String::new(), beside: None, selected: false, quiet: true, progress: None, said: coming.said(),
                    }.draw(&focus, cx).tooltip(coming.tip());
                    self.unlisted(&coming.id, cell, cx)
                }
            });
        }
        let cells = cells.into_iter().chain(place).enumerate().map(|(at, face)| faces.place(face, alone, moves.filter(|(moving, _)| *moving == at).map(|(_, from)| from)));
        Some(faces.draw().debug_selector(|| "pins".into()).children(cells).into_any_element())
    }
}
