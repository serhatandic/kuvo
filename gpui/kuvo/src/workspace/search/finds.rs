//! What a search finds: names in what this window already lists (nothing's asked of anyone for
//! those), and rows for what the box found.

use gpui::App;
use kuvo_box::areas::BotState;
use kuvo_box::bots::Elsewhere;
use kuvo_box::bot_words::MarkKind;
use kuvo_box::search::{Found, Item, Named, Row as SessionRow};
use kuvo_ui::IconName;

use super::results::{Face, Heading, Hit, Opens, Results, matches, rank};
use crate::area::Area;
use crate::areas::{Bots, Reading};
use crate::bots::There;
use crate::group_chats;
use crate::groups::avatars;
use crate::settings::{box_key, layout, rows::YOURS, yours_key};
use crate::sidebar::matched_sessions;
use crate::time;
use crate::workspace::{Lists, Nav, Workspace};

/// How many of the places the window was at are kept, and how many of them "Where you were" shows.
const KEPT: usize = 12;
const BEEN: usize = 5;

/// The parts of a topic people look for by their own name.
const PARTS: &[(&str, &str)] = &[
    ("clock", "Clock"),
    ("browser", "Browser"),
    ("instructions", "Instructions"),
    ("new-sessions", "New Sessions"),
    ("models", "Models"),
];

/// What a session's row says, from this window's list or from the box.
struct Session {
    title: String,
    project: Option<String>,
    bot: Option<String>,
    archived: bool,
    updated: f64,
}

impl Workspace {
    fn bots_now<'a>(&'a self, cx: &'a App) -> Option<&'a Bots> {
        self.area_view(Area::Bots)?.read(cx).bots().ready()
    }

    /// What's named `query` here: at once, as it's typed.
    pub(super) fn named_here(&self, query: &str, cx: &App) -> Results {
        let mut results = Results::default();
        let mut bots: Vec<(u8, Hit)> = self.bot_and_chat_hits(cx).into_iter().filter_map(|hit| Some((rank(&hit.title, query)?, hit))).collect();
        bots.sort_by_key(|(rank, _)| *rank);
        results.add(Heading::Bots, bots.into_iter().map(|(_, hit)| hit).collect(), 0);

        // (A page found only by what's on it comes after those named so.)
        let mut places: Vec<(u8, Hit)> = self
            .places()
            .into_iter()
            .filter_map(|(hit, words)| {
                let name = hit.title.rsplit(" › ").next().unwrap_or(&hit.title);
                let rank = rank(name, query).or_else(|| rank(&hit.title, query)).or_else(|| (query.chars().count() >= 3 && !matches(&words, query).is_empty()).then_some(4))?;
                Some((rank, hit))
            })
            .collect();
        places.sort_by_key(|(rank, _)| *rank);
        results.add(Heading::Places, places.into_iter().map(|(_, hit)| hit).collect(), 0);

        let (listed, archived) = matched_sessions(self.listing(), query, &[]);
        let sessions = listed.named.iter().chain(&archived.named).filter(|id| self.is_listed(id)).filter_map(|id| self.session_hit(id, None, None, cx));
        results.add(Heading::Sessions, sessions.collect(), 0);
        results
    }

    /// The box's names for the same words, under what's shown: the sessions bots started, then the
    /// Work Queue's items.
    pub(super) fn add_named(&self, results: &mut Results, named: &Named, cx: &App) {
        let sessions = named.sessions.iter().filter_map(|row| self.session_hit(&row.id, Some(row), None, cx)).collect();
        results.add(Heading::Sessions, sessions, named.sessions_found.saturating_sub(named.sessions.len()));
        results.add(Heading::Queue, named.items.iter().map(item_hit).collect(), named.items_found.saturating_sub(named.items.len()));
    }

    /// The conversations it's said in, except those found by name already.
    pub(super) fn add_said(&self, results: &mut Results, finds: &[Found], cx: &App) {
        let said: Vec<Hit> = finds
            .iter()
            .filter_map(|found| {
                // (An archived subagent's or review's conversation shows nowhere: nor here.)
                let kind = found.row.as_ref().map(|row| &row.kind).or_else(|| self.listing().facts(&found.session).map(|facts| &facts.kind))?;
                let hit = self.session_hit(&found.session, found.row.as_ref(), Some(found.snippet.trim().to_owned()), cx)?;
                let archived = self.session(&found.session, found.row.as_ref())?.archived;
                (!archived || kind.is_project() || kind.is_chat()).then_some(hit)
            })
            .filter(|hit| !results.has(&hit.opens) || matches!(hit.opens, Opens::InBots(_)))
            .collect();
        results.add(Heading::Said, said, 0);
    }

    /// Nothing typed: what waits on you, on any of your computers.
    pub(super) fn waiting_hits(&self, cx: &App) -> Vec<Hit> {
        let mut hits: Vec<Hit> = Vec::new();
        for needs in self.listing().needs_you() {
            let asks = Some(crate::bots::capitalized(needs.asks.summary.trim())).filter(|asks| !asks.is_empty());
            if let Some(hit) = self.session_hit(&needs.session, None, asks, cx) {
                hits.push(hit);
            }
        }
        let Some(bots) = self.bots_now(cx) else { return hits };
        // (Each with what its row in Bots says: what it last wrote, else what it's doing, where that
        // says more than the heading.)
        let said = |reply: Option<&str>, line: Option<&str>| reply.or(line).map(|words| words.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|words| !words.is_empty() && words != Heading::Waiting.title());
        let here = bots.bots.iter().filter(|bot| bot.now.state == BotState::NeedsYou);
        let asking = here.map(|bot| (&bot.id, said(bot.last_reply.as_deref(), bot.line.as_ref().map(|line| line.words.as_str()))));
        let there = bots.elsewhere.iter().filter(|bot| !bot.away && bot.now.as_ref().is_some_and(|now| now.state == BotState::NeedsYou));
        let asking = asking.chain(there.map(|bot| (&bot.id, said(bot.last_reply.as_deref(), bot.line.as_ref().map(|line| line.words.as_str())))));
        hits.extend(asking.filter_map(|(id, said)| self.bot_hit(id, said, cx)));
        hits.extend(self.chat_hits(bots, true, cx));
        hits
    }

    pub(super) fn item_hits(items: &[Item]) -> Vec<Hit> {
        items.iter().map(item_hit).collect()
    }

    /// Where the window was, the latest first: not where it is, nor what's gone since.
    pub(super) fn been_hits(&self, named: Option<&Named>, but: &Results, cx: &App) -> Vec<Hit> {
        let here = self.history.get(self.at).and_then(|step| been_key(&step.nav));
        let places = named.and_then(|named| named.places.as_ref());
        let mut hits: Vec<Hit> = Vec::new();
        for key in self.been.iter().filter(|key| Some(*key) != here.as_ref()) {
            let (kind, id) = key.split_once(' ').unwrap_or((key, ""));
            let hit = match kind {
                "session" => {
                    let row = places.and_then(|places| places.sessions.iter().find(|row| row.id == id));
                    (row.is_some() || self.is_listed(id)).then(|| self.session_hit(id, row, None, cx)).flatten()
                }
                "bots" => self.bot_and_chat_hits(cx).into_iter().find(|hit| hit.opens == Opens::InBots(id.to_owned()) || bot_of(&hit.key()).is_some_and(|bot| Some(bot) == bot_of(id))),
                "item" => places.and_then(|places| places.items.iter().find(|item| item.id == id)).map(item_hit),
                "settings" => self.places().into_iter().map(|(hit, _)| hit).find(|hit| hit.opens == Opens::Setting(id.to_owned())).or_else(|| Some(area_hit(Area::Settings))),
                "area" => Area::ALL.into_iter().find(|area| area.slug() == id).map(area_hit),
                _ => None,
            };
            if let Some(hit) = hit.filter(|hit| !but.has(&hit.opens) && !hits.iter().any(|there| there.opens == hit.opens)) {
                hits.push(hit);
            }
        }
        hits.truncate(BEEN);
        hits
    }

    /// The first day: nothing waits, and you've been nowhere yet.
    pub(super) fn first_places() -> Vec<Hit> {
        [(Area::Queue, Area::Queue.keys()), (Area::Marketplace, Area::Marketplace.keys()), (Area::Settings, "⌘,")]
            .into_iter()
            .map(|(area, keys)| Hit { detail: kuvo_ui::button::keys_said(keys.into()).to_string(), ..area_hit(area) })
            .collect()
    }

    /// What the box is asked to name of where the window was: what isn't in this window's lists.
    pub(super) fn been_ids(&self) -> Vec<String> {
        self.been
            .iter()
            .filter_map(|key| match key.split_once(' ')? {
                ("session", id) if !self.is_listed(id) => Some(id.to_owned()),
                ("item", id) => Some(id.to_owned()),
                _ => None,
            })
            .collect()
    }

    /// Notes that the window goes to `nav`, for "Where you were".
    pub(in crate::workspace) fn been(&mut self, nav: &Nav, cx: &App) {
        let Some(key) = been_key(nav) else { return };
        if self.been.first() == Some(&key) {
            return;
        }
        self.been.retain(|each| *each != key);
        self.been.insert(0, key);
        self.been.truncate(KEPT);
        if let Some(computer) = self.place_key.clone() {
            crate::yours::keep(crate::yours::Moved::Been(computer, self.been.clone()), cx);
        }
    }

    /// Whether the list has session `id` now (not only as it was before it went).
    pub(super) fn is_listed(&self, id: &str) -> bool {
        self.listing().sessions().contains_key(id)
    }

    /// Whether every list a name is looked for in was read: what isn't found is then not there.
    pub(super) fn names_read(&self, cx: &App) -> bool {
        let sessions = self.listing().is_read() || matches!(self.lists(), Lists::Failed(_));
        sessions && !matches!(self.area_view(Area::Bots).map(|view| view.read(cx).bots()), None | Some(Reading::NotYet))
    }

    /// The computers whose sessions or bots have never come yet.
    pub(super) fn names_pending(&self, cx: &App) -> Vec<String> {
        let bots = self.bots_now(cx).map(|bots| bots.pending_computers.as_slice()).unwrap_or_default();
        let mut names: Vec<String> = Vec::new();
        for computer in self.listing().pending_computers().iter().chain(bots) {
            if !names.contains(&computer.name) {
                names.push(computer.name.clone());
            }
        }
        names
    }

    /// The lists that couldn't be read at all, as a search says them.
    pub(super) fn names_failed(&self, cx: &App) -> Vec<&'static str> {
        let sessions = matches!(self.lists(), Lists::Failed(_)) && !self.listing().is_read();
        let bots = matches!(self.area_view(Area::Bots).map(|view| view.read(cx).bots()), Some(Reading::Failed(_)));
        [(sessions, "sessions"), (bots, "bots")].into_iter().filter(|(failed, _)| *failed).map(|(_, name)| name).collect()
    }

    /// The name of the computer `session` is on, where that computer can't open it now.
    pub(super) fn session_away(&self, session: &str) -> Option<String> {
        self.listing().computer_of(session).filter(|on| !on.opens()).map(|on| on.name.clone())
    }

    fn session(&self, id: &str, row: Option<&SessionRow>) -> Option<Session> {
        let listing = self.listing();
        if let Some(facts) = listing.facts(id) {
            return Some(Session {
                title: facts.shown_title().to_owned(),
                project: facts.project.as_deref().map(|project| self.project_name(project)),
                bot: facts.bot.clone(),
                archived: facts.is_archived(),
                updated: facts.updated,
            });
        }
        let row = row?;
        Some(Session { title: row.title.clone(), project: row.project.clone(), bot: row.bot.clone(), archived: row.archived, updated: row.updated })
    }

    /// Session `id`'s row, or its bot's where it's a bot's own conversation. `line`: what goes under
    /// its name instead of who started it.
    fn session_hit(&self, id: &str, row: Option<&SessionRow>, line: Option<String>, cx: &App) -> Option<Hit> {
        let own = self.own_bot(id, cx).or_else(|| row.filter(|row| row.kind.0 == "bot").and_then(|row| row.bot.clone()));
        if let Some(bot) = own {
            return self.bot_hit(&bot, line, cx);
        }
        let session = self.session(id, row)?;
        let started = session.bot.as_deref().map(|bot| match self.bot_named(bot, cx) {
            Some(name) => format!("Started by {name}"),
            None => "Started by a bot".to_owned(),
        });
        let (detail, named) = match session.project {
            _ if session.archived => (format!("Archived, {}", time::date(session.updated, self.now())), false),
            Some(project) => (project, true),
            None => ("Chat".to_owned(), false),
        };
        Some(Hit { title: session.title, line: line.or(started), detail, named, face: Face::Session(id.to_owned()), opens: Opens::Session(id.to_owned()) })
    }

    fn bot_named(&self, id: &str, cx: &App) -> Option<String> {
        let bots = self.bots_now(cx)?;
        bots.bots.iter().find(|bot| bot.id == id).map(|bot| bot.name.clone()).or_else(|| bots.elsewhere.iter().find(|bot| bot.id == id).map(|bot| There::of(bot).name))
    }

    fn bot_hit(&self, id: &str, line: Option<String>, cx: &App) -> Option<Hit> {
        let bots = self.bots_now(cx)?;
        // (Which computer it's on is said once there's more than one.)
        let several = matches!(self.computers(), Reading::Ready(computers) if computers.len() > 1) || !bots.elsewhere.is_empty();
        let hit = |key: String, title: String, computer: String| Hit {
            title,
            line,
            detail: if several { computer } else { String::new() },
            named: false,
            face: Face::Bot(id.to_owned()),
            opens: Opens::InBots(key),
        };
        if let Some(bot) = bots.bots.iter().find(|bot| bot.id == id) {
            return Some(hit(format!("bot:{id}"), bot.name.clone(), self.computer_here()));
        }
        let bot: &Elsewhere = bots.elsewhere.iter().find(|bot| bot.id == id && !bot.unlisted)?;
        let there = There::of(bot);
        Some(hit(format!("elsewhere:{id}"), there.name, there.computer))
    }

    /// The name of the computer whose bots are listed as here.
    fn computer_here(&self) -> String {
        match self.computers() {
            Reading::Ready(computers) => computers.iter().find(|computer| computer.here).map(|computer| computer.name.clone()).unwrap_or_default(),
            _ => String::new(),
        }
    }

    fn bot_and_chat_hits(&self, cx: &App) -> Vec<Hit> {
        let Some(bots) = self.bots_now(cx) else { return Vec::new() };
        let ids = bots.chief_first().map(|bot| &bot.id).chain(bots.elsewhere_chief_first().map(|bot| &bot.id));
        ids.filter_map(|id| self.bot_hit(id, None, cx)).chain(self.chat_hits(bots, false, cx)).collect()
    }

    fn chat_hits(&self, bots: &Bots, waiting: bool, cx: &App) -> Vec<Hit> {
        let waits = |mark: Option<kuvo_box::bot_words::Mark>| !waiting || mark.is_some_and(|mark| mark.kind == MarkKind::NeedsYou);
        let hit = |id: &str, key: String, name: &str, places| Hit {
            title: name.to_owned(),
            line: None,
            detail: "Group chat".into(),
            named: false,
            face: Face::GroupChat { id: id.to_owned(), places },
            opens: Opens::InBots(key),
        };
        let listed = self.area_view(Area::Bots).and_then(|view| view.read(cx).group_chats()).and_then(|chats| chats.read(cx).list.as_ref());
        let led = listed.into_iter().flat_map(|list| &list.group_chats).filter(|chat| waits(chat.mark()));
        let led = led.map(|chat| hit(&chat.group_chat.id, group_chats::key(&chat.group_chat), &chat.name, avatars::participants(chat, bots)));
        let here = bots.groups.iter().filter(|group| waits(group.mark()));
        led.chain(here.map(|group| hit(&group.id, format!("group:{}", group.id), &group.name, avatars::places(&group.members, bots)))).collect()
    }

    /// The window's places and Settings' pages, each with what it's found by besides its name.
    fn places(&self) -> Vec<(Hit, String)> {
        let setting = |title: &str, key: String| Hit {
            title: format!("Settings › {title}"),
            line: None,
            detail: String::new(),
            named: false,
            face: Face::Icon(Area::Settings.icon()),
            opens: Opens::Setting(key),
        };
        let mut places: Vec<(Hit, String)> = Area::ALL.into_iter().map(|area| (area_hit(area), String::new())).collect();
        for topic in YOURS {
            places.push((setting(topic.title, yours_key(topic.id)), topic.keywords.to_owned()));
            places.extend(layout::shared_on(topic.id).filter_map(|part| PARTS.iter().find(|(id, _)| *id == part)).map(|(_, title)| (setting(title, yours_key(topic.id)), String::new())));
        }
        if let Reading::Ready(computers) = self.computers() {
            // (By its key, as a page of its own names it; the window's own has none.)
            places.extend(computers.iter().map(|computer| {
                let key = if computer.here { "" } else { computer.key.as_str() };
                (setting(&computer.name, box_key(key, layout::FIRST_TAB)), String::new())
            }));
        }
        places
    }
}

fn area_hit(area: Area) -> Hit {
    Hit { title: area.name().into(), line: None, detail: String::new(), named: false, face: Face::Icon(area.icon()), opens: Opens::Area(area) }
}

fn item_hit(item: &Item) -> Hit {
    Hit {
        title: item.title.clone(),
        line: item.line.clone(),
        detail: item.number.map(|number| format!("#{number}")).unwrap_or_default(),
        named: true,
        face: Face::Icon(Area::Queue.icon()),
        opens: Opens::Item(item.id.clone()),
    }
}

/// The bot a key in Bots names, whichever computer it was on.
fn bot_of(key: &str) -> Option<&str> {
    key.strip_prefix("bot:").or_else(|| key.strip_prefix("elsewhere:"))
}

/// What a place is kept as: its kind, then what's open there. None: not one to go back to.
fn been_key(nav: &Nav) -> Option<String> {
    Some(match nav {
        Nav::Landing | Nav::Area(Area::Sessions | Area::Bots, None) => return None,
        Nav::Session(id) => format!("session {id}"),
        Nav::BotChat { bot } => format!("bots bot:{bot}"),
        Nav::Area(Area::Bots, Some(key)) if bot_of(key).is_some() || key.starts_with("group:") || group_chats::reference(key).is_some() => match bot_of(key) {
            Some(bot) => format!("bots bot:{bot}"),
            None => format!("bots {key}"),
        },
        Nav::Area(Area::Bots | Area::Sessions, Some(_)) => return None,
        Nav::Area(Area::Queue, Some(key)) if key.starts_with("item:") => format!("item {}", &key["item:".len()..]),
        Nav::Area(Area::Settings, Some(key)) => format!("settings {key}"),
        Nav::Area(area, _) => format!("area {}", area.slug()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_part_is_drawn_on_a_topic() {
        for (part, _) in PARTS {
            assert!(layout::shared_topic(part).is_some_and(|topic| YOURS.iter().any(|listed| listed.id == topic)), "{part} is on no topic");
        }
    }

    #[test]
    fn a_place_is_kept_by_what_is_open_there() {
        let key = |nav| been_key(&nav);
        assert_eq!(key(Nav::Session("ses_1".into())).as_deref(), Some("session ses_1"));
        assert_eq!(key(Nav::BotChat { bot: "b".into() }), key(Nav::Area(Area::Bots, Some("elsewhere:b".into()))));
        assert_eq!(key(Nav::Area(Area::Queue, Some("item:i".into()))).as_deref(), Some("item i"));
        assert_eq!(key(Nav::Area(Area::Queue, Some("label:l".into()))).as_deref(), Some("area queue"));
        assert_eq!(key(Nav::Area(Area::Bots, Some("new".into()))), None);
        assert_eq!(key(Nav::Landing), None);
    }
}
