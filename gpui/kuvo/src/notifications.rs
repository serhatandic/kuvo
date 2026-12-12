//! This device's notifications: what each of your computers tells (`kuvo/notices`, worded and
//! picked by its box) listed in Kuvo's bell (all but a conversation's news, which the box marks
//! `bell: "0"`) and shown as macOS notifications (while Kuvo isn't in
//! front, unless you say), with its sound, and what waits for you on every computer
//! (`kuvo/waiting`) counted on the Dock icon. Your settings › Notifications says where each kind
//! shows, on this device; the box decides what's news and how it's said. Clicking one opens its
//! computer, and its session where it's one's.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Context, EventEmitter, Subscription, SystemNotification, Task};

/// A notification to post: its tag (where a click opens: [`Open::tag`]), its words, and whether
/// it comes with the system's notification sound.
#[derive(Clone, Debug, PartialEq)]
pub struct Post {
    pub tag: String,
    pub title: String,
    pub body: String,
    pub sound: bool,
}
use kuvo_box::BoxClient;
use kuvo_box::accounts::{ProgramUpdate, said};
use kuvo_box::areas::Waiting;
use kuvo_box::follow::{Follow, Followed};
use kuvo_box::notices::{BellRow, BellUpdateAll, RETAINED, SetupNotice, SetupTold, Told, ToldNotice};

use crate::yours;

/// What only the system does or knows: posting a notification, the Dock's count, and whether
/// Kuvo is in front (tests keep what they'd do, and say whether a window of theirs is).
pub struct Effects {
    pub post: Box<dyn Fn(Post, &mut App)>,
    pub badge: Box<dyn Fn(usize)>,
    pub in_front: Box<dyn Fn(&App) -> bool>,
}

impl Effects {
    /// This Mac's notifications and Dock; in front while Kuvo is the active app with its window.
    pub fn system() -> Effects {
        Effects {
            post: Box::new(|post, cx| yours::desk::post(post.tag, post.title, post.body, post.sound, cx)),
            badge: Box::new(yours::desk::set_dock_count),
            in_front: Box::new(|cx| yours::desk::app_active() && cx.active_window().is_some()),
        }
    }

    /// None of the system's: posted through GPUI (its test platform keeps them), in front while a
    /// window is (tests and shots).
    pub fn none() -> Effects {
        Effects {
            post: Box::new(|post, cx| cx.show_system_notification(SystemNotification { tag: post.tag.into(), title: post.title.into(), body: post.body.into(), actions: Vec::new() })),
            badge: Box::new(|_| {}),
            in_front: Box::new(|cx| cx.active_window().is_some()),
        }
    }
}

/// A notification clicked: its computer (its key; "" for the one on this Mac before its box said
/// its key), and the session it's about, where it's one's.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub computer: String,
    pub session: Option<String>,
    /// A Work Queue item, by its id (`item=`): items are every computer's, so none is named.
    pub item: Option<String>,
    /// A named page on that computer, e.g. `"bot-import"` for Bring Your Bots Over.
    pub open: Option<String>,
}

/// Destinations this window can show, from either the bell or a system tag.
pub(crate) enum Destination<'a> {
    Session(&'a str),
    Group(&'a str),
    Item(&'a str),
    Usage { row: &'a str, computer: &'a str, account: &'a str },
    Import,
}

impl Open {
    pub(crate) fn destination(&self) -> Option<Destination<'_>> {
        use Destination::*;
        if let Some(item) = self.item.as_deref() {
            return Some(Item(item));
        }
        let target = self.open.as_deref().unwrap_or_default();
        if target == "bot-import" {
            return Some(Import);
        }
        match target.split_once(':') {
            Some(("group", id)) if !id.is_empty() => Some(Group(id)),
            Some(("item", id)) if !id.is_empty() => Some(Item(id)),
            Some(("usage", plan)) => {
                let (row, fallback) = plan.split_once('|')?;
                let (computer, account) = fallback.split_once('|')?;
                (!row.is_empty() && !account.is_empty()).then_some(Usage { row, computer, account })
            }
            _ => self.session.as_deref().filter(|id| !id.is_empty()).map(Session),
        }
    }

    /// A computer alone is no destination in the shared window. Older boxes
    /// sometimes still offer Open on such a row.
    fn bell_action(&self) -> Act {
        if self.destination().is_some() { Act::Open } else { Act::Nothing }
    }

    /// A notification's tag: the notice's id, then where it opens, so a click finds it after a
    /// restart too (the box's ids have no `|`).
    pub fn tag(&self, id: &str) -> String {
        match &self.open {
            Some(target) => format!("{id}|{}|{}|{target}", self.computer, self.session.as_deref().unwrap_or_default()),
            None => format!("{id}|{}|{}", self.computer, self.session.as_deref().unwrap_or_default()),
        }
    }

    /// Where a `kuvo-code://open` link opens (Kuvo Helper's menu bar item opens one in this very
    /// app): `computer`, a box's key (none or empty: this Mac's), and `session`, one of its
    /// sessions. None for any other link, or one whose key or session isn't one.
    pub fn of_url(url: &str) -> Option<Open> {
        let rest = url.strip_prefix("kuvo-code://open")?;
        let query = match rest {
            "" | "/" => "",
            _ => rest.strip_prefix("/").unwrap_or(rest).strip_prefix('?')?,
        };
        let (mut computer, mut session, mut item) = (String::new(), None, None);
        for pair in query.split('&').filter(|pair| !pair.is_empty()) {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let value = percent_decoded(value)?;
            match name {
                "computer" => computer = value,
                "session" if !value.is_empty() => session = Some(value),
                "item" if !value.is_empty() => item = Some(value),
                _ => {}
            }
        }
        let key = computer.is_empty() || (computer.len() == 43 && computer.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'));
        let id = session.as_deref().is_none_or(|id| id.len() <= 64 && id.strip_prefix("ses_").is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_alphanumeric())));
        let item_id = item.as_deref().is_none_or(|id| id.len() <= 64 && id.strip_prefix("wqi_").is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')));
        (key && id && item_id).then_some(Open { computer, session, item, open: None })
    }

    /// The link that opens a Work Queue item in this app.
    pub fn item_link(item: &str) -> String {
        format!("kuvo-code://open?item={item}")
    }

    /// Where a tag opens; none for one that isn't this app's.
    pub fn of_tag(tag: &str) -> Option<Open> {
        let mut parts = tag.splitn(4, '|');
        let (_, computer, session) = (parts.next()?, parts.next()?, parts.next()?);
        let open = parts.next().filter(|target| !target.is_empty()).map(str::to_owned);
        Some(Open { computer: computer.to_owned(), session: (!session.is_empty()).then(|| session.to_owned()), item: None, open })
    }
}

/// How long a notice's id is kept after a newer one from its computer, in its milliseconds.
const SEEN_FOR: f64 = 30.0 * 60_000.0;

/// The most notices the bell lists, newest first.
const BELL_HOLDS: usize = 20;

/// How often an update started from the bell is asked after, while it's under way; and while
/// its computer can't say.
const UPDATE_ASKED_EVERY: Duration = Duration::from_secs(1);
const UPDATE_ASKED_AGAIN: Duration = Duration::from_secs(15);

/// How many reads in a row may fail before the bell stops asking after an update.
const UPDATE_READS_MAY_FAIL: usize = 4;

/// What an update's row says once its computer can't say how it went (as Settings › Agents does).
const CANT_CHECK: &str = "Can’t check update progress";

/// A notice in Kuvo's bell: its id, where it opens, its words, the coding agent it's about (its
/// sign-in, and its mark by the box's service id), and what its button does.
#[derive(Clone, Debug, PartialEq)]
pub struct InKuvo {
    pub id: String,
    pub open: Open,
    pub title: String,
    pub body: String,
    pub provider: Option<String>,
    pub service: Option<String>,
    pub act: Act,
    /// The computer an agent's update is on, by name, as its box says it.
    pub computer: Option<String>,
    /// Where an agent's update has got to, as its computer says it (`updateState`); none from a
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// box from before it said so, whose updates this app asks after itself.
    pub told: Option<Updating>,
    /// What its computer's word makes its button or progress, whatever this app holds meanwhile.
    pub said: Act,
    /// The row's words as the box says them (`bell`, #5619): its second line, its button's and
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// its progress's. None from a box from before it, whose rows this app words.
    pub words: Option<Words>,
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// When it came, in the box's words ("2m ago"); none from a box from before it said them.
    pub at: Option<String>,
}

/// A bell row's words, as the box says them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    pub detail: String,
    /// Its button's words.
    pub button: Option<String>,
    /// What an update says while it runs, once Update's been clicked here.
    pub busy: Option<String>,
    /// Its button's words after a request from here that failed.
    pub again: Option<String>,
    /// Where its update is, in its computer's words (Updating…, Updated).
    pub progress: Option<String>,
}

impl InKuvo {
    /// What its computer said of it: what its button does, and the box's words for the row (two
    /// of the box's states can do the same, as Update and Try Again).
    fn word(&self) -> (Act, Option<Words>) {
        (self.said.clone(), self.words.clone())
    }

    /// Its second line as the bell draws it: [`InKuvo::detail`], then when it came, where the box
    /// says.
    pub fn line(&self) -> String {
        match (self.detail(), self.at.as_deref()) {
            (detail, Some(at)) if detail.is_empty() => at.to_owned(),
            (detail, Some(at)) => format!("{detail} · {at}"),
            (detail, None) => detail,
        }
    }

    /// Its second line: an agent's update's computer first, then what's to say of where the
    /// update is (why it couldn't, or the version it has now where the title doesn't say it).
    pub fn detail(&self) -> String {
        // (The box's words; why a request from here failed, while that's what the row says.)
        if let Some(words) = &self.words {
            return match (&self.act, self.computer.as_deref()) {
                // (Its computer's name first, as the box leads the row's own reasons with it.)
                (Act::Update(Updating::Failed(why)), Some(name)) if self.act != self.said && !why.starts_with(name) => format!("{name} · {why}"),
                (Act::Update(Updating::Failed(why)), _) if self.act != self.said => why.clone(),
                _ => words.detail.clone(),
            };
        }
        let said = match &self.act {
            Act::Update(Updating::Failed(why)) => why.clone(),
            // (A row its computer says is updated says the version in its title already.)
            Act::Update(Updating::Done(version) | Updating::Current(version)) if !matches!(self.told, Some(Updating::Done(_))) => format!("You have {version}."),
            _ => return self.body.clone(),
        };
        match self.computer.as_deref() {
            // (Words that name it already, as a computer that can't be reached says.)
            Some(name) if !said.starts_with(name) => format!("{name} · {said}"),
            _ => said,
        }
    }
}

/// What a notice in the bell offers.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    /// Open: where it's about, as a notification clicked does.
    Open,
    /// Update, for an agent whose update is out: where it's got to since.
    Update(Updating),
    /// Nothing to do (an agent that updated itself, or one Kuvo can't update): it goes once seen.
    Nothing,
}

/// An agent's update started from the bell.
#[derive(Clone, Debug, PartialEq)]
pub enum Updating {
    /// Not asked for yet.
    Offered,
    /// Under way.
    Started,
    /// Done: the version it has now.
    Done(String),
    /// Asked for, but it had the newest already: that version.
    Current(String),
    /// It couldn't: why, in its computer's words.
    Failed(String),
}

/// The notifier, for every window's bell (set by the window that keeps it).
pub struct Shared(pub gpui::Entity<Notifier>);

impl gpui::Global for Shared {}

struct Following {
    client: BoxClient,
    /// The kinds of news this device shows nowhere, which the box leaves out of its bell.
    hidden: Vec<&'static str>,
    _notices: Follow<Followed<SetupTold>>,
    _waiting: Follow<Followed<Waiting>>,
    _tasks: [Task<()>; 2],
}

pub struct Notifier {
    effects: Effects,
    waiting: HashMap<String, usize>,
    following: Option<Following>,
    /// The notices each computer has told already, by id, with when each was told (none until
    /// its first read, whose notices are from before this app was there). Kept while a
    /// computer's follow comes and goes (a drop, a new address), so what it told meanwhile still
    /// shows when it's back; and added to, never replaced, so a read through another computer
    /// with an older copy doesn't make what was shown new again.
    seen: HashMap<String, HashMap<String, f64>>,
    /// The Dock's count as last set.
    badge: Option<usize>,
    /// What the bell lists, newest first, and how many of them came since it was last opened
    /// (the first so many it lists).
    in_kuvo: Vec<InKuvo>,
    unseen: usize,
    /// Each of your computers' boxes, by key ("" for this Mac's), where this app reaches it: for
    /// an update started from the bell.
    reach: Option<Rc<dyn Fn(&str) -> Option<BoxClient>>>,
    /// The updates started from the bell, by notice, while they're asked after.
    updating: HashMap<String, Task<()>>,
    /// The rows where this app said something of its own (Updating… on a click, or a failure it
    /// caused, as a request that never reached the computer), by notice, with what the row's
    /// computer said then: held only until that computer says something else.
    held: HashMap<String, (Act, Option<Words>)>,
    /// The agents' updates shown that their computers keep until seen (`pending`), by
    /// id: never shown twice, however long they stay listed.
    pending_shown: std::collections::HashSet<String>,
    /// Those to tell their computers were seen, once the bell has been opened: by id, its
    /// computer's key and the update notice's own id there.
    to_acknowledge: HashMap<String, (String, String)>,
    /// The bell as the box keeps it (`notices.retained`), its last frame: what's listed is that
    /// box's to say, seen or not, until it's dismissed, cleared or over. None while the setup is
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// followed through a box from before it, whose news the bell gathers as it's told.
    kept: Option<Vec<SetupNotice>>,
    /// The bell as the box lists and words it (`bell`, #5619), with its count of rows and of those
    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// not seen: drawn as given. None from a box from before it.
    said: Option<Said>,
    /// Those dismissed or cleared here, until the box's next frame no longer lists them; and those
    /// told seen here, until it marks them so.
    dismissed: HashSet<String>,
    told_seen: HashSet<String>,
    /// The box keeping it, the setup's notices are followed through.
    keeper: Option<BoxClient>,
    /// The notifications posted, by notice id, with their kind as the box words it for the
    /// published list (`data.analyticsKind`): said when one's clicked (`notification_acted`).
    posted_kinds: std::collections::VecDeque<(String, Option<String>)>,
    _yours: Subscription,
}

/// How many posted notifications' kinds are kept, the oldest going first.
const POSTED_KINDS_KEPT: usize = 200;

impl EventEmitter<Open> for Notifier {}

struct Said {
    rows: Vec<BellRow>,
    count: usize,
    unseen: usize,
    /// How many rows Clear All takes away, where the box says; and its Update All.
    clearable: Option<usize>,
    update_all: Option<BellUpdateAll>,
}

/// The kinds of news this device shows nowhere (Your settings › Notifications), by the names the
/// box knows them by: it leaves them out of the bell it serves here.
fn hidden(cx: &App) -> Vec<&'static str> {
    use kuvo_box::notices::NoticeKind;
    let settings = yours::now(cx).notifications;
    [(NoticeKind::NeedsYou, "needsYou"), (NoticeKind::Finished, "finished"), (NoticeKind::Bots, "bots")]
        .into_iter()
        .filter(|(kind, _)| settings.show(*kind) == yours::Show::Never)
        .map(|(_, name)| name)
        .collect()
}

impl Notifier {
    pub fn new(effects: Effects, cx: &mut Context<Self>) -> Notifier {
        // The Dock's switch turned: its count goes, or comes back.
        // What this device shows nowhere changed: the bell is followed again, as the box leaves it out.
        let yours = cx.observe_global::<yours::Store>(|this: &mut Notifier, cx| {
            this.update_badge(cx);
            if let Some(client) = this.following.as_ref().filter(|following| following.hidden != hidden(cx)).map(|following| following.client.clone()) {
                this.follow(Some(client), cx);
            }
        });
        Notifier { effects, waiting: HashMap::new(), following: None, seen: HashMap::new(), badge: None, in_kuvo: Vec::new(), unseen: 0, reach: None, updating: HashMap::new(), held: HashMap::new(), pending_shown: Default::default(), to_acknowledge: HashMap::new(), kept: None, said: None, dismissed: HashSet::new(), told_seen: HashSet::new(), keeper: None, posted_kinds: Default::default(), _yours: yours }
    }

    /// How to reach each of your computers' boxes, by key ("" for this Mac's).
    pub fn reach_with(&mut self, reach: impl Fn(&str) -> Option<BoxClient> + 'static) {
        self.reach = Some(Rc::new(reach));
    }

    /// Follows the setup through its nearest box. The Dock gets one total from that box.
    pub fn follow(&mut self, client: Option<BoxClient>, cx: &mut Context<Self>) {
        let Some(client) = client else {
            self.following = None;
            self.waiting.clear();
            self.update_badge(cx);
            return;
        };
        let hidden = hidden(cx);
        if self.following.as_ref().is_some_and(|following| following.client.same_connection(&client) && following.hidden == hidden) {
            return;
        }
        let notices = client.follow_setup_notices_hiding(&hidden);
        let waiting = client.follow_waiting();
        let (told, waits) = (notices.updates().clone(), waiting.updates().clone());
        let told_task = cx.spawn(async move |this, cx| {
            while let Ok(update) = told.recv().await {
                if let Followed::Now(told) = update
                    && this.update(cx, |this, cx| this.take_setup_notices(told, cx)).is_err()
                {
                    break;
                }
            }
        });
        let waits_task = cx.spawn(async move |this, cx| {
            while let Ok(update) = waits.recv().await {
                if let Followed::Now(waiting) = update
                    && this.update(cx, |this, cx| this.take_waiting("", waiting, cx)).is_err()
                {
                    break;
                }
            }
        });
        self.following = Some(Following { client, hidden, _notices: notices, _waiting: waiting, _tasks: [told_task, waits_task] });
        self.update_badge(cx);
    }

    fn take_setup_notices(&mut self, told: SetupTold, cx: &mut Context<Self>) {
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // (The box that keeps the bell says so; one from before it, the bell gathers its news.)
        let keeper = self.following.as_ref().map(|following| following.client.clone()).filter(|client| client.advertises(RETAINED));
        self.take_setup(told, keeper, cx);
    }

    /// The setup's notices, as the box serving them told them now: each computer's new news shown
    /// as a notification, by your settings; and, from a box that keeps the bell (`keeper`), the
    /// bell as it lists it, seen and cleared through it.
    pub fn take_setup(&mut self, told: SetupTold, keeper: Option<BoxClient>, cx: &mut Context<Self>) {
        let retained = keeper.is_some();
        self.keeper = keeper;
        // (To a box that keeps the bell: its list takes the place of what was gathered, an update
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // under way still saying how it's going. Back to one from before it: gathered anew, the
        // agents' updates it keeps shown again.)
        if retained && self.kept.is_none() {
            self.kept = Some(Vec::new());
        } else if !retained && self.kept.is_some() {
            self.kept = None;
            self.said = None;
            self.in_kuvo.clear();
            self.unseen = 0;
            self.updating.clear();
            self.held.clear();
            self.pending_shown.clear();
            self.dismissed.clear();
            self.told_seen.clear();
        }
        let bell = retained.then(|| told.notices.clone());
        let said = told.bell.filter(|_| retained).map(|rows| Said { count: told.bell_count.unwrap_or(rows.len()), unseen: told.unseen_count.unwrap_or_default(), clearable: told.clearable, update_all: told.update_all, rows });
        let mut notices = HashMap::<String, Vec<ToldNotice>>::new();
        for row in told.notices {
            notices.entry(row.computer.id).or_default().push(row.told);
        }
        for origin in told.origins {
            let notices = notices.remove(&origin.computer.id).unwrap_or_default();
            let id = computer_key(&origin.computer.id);
            self.take_notices(id, Told { telling: origin.telling, notices }, cx);
        }
        if let Some(bell) = bell {
            self.kept = Some(bell);
            self.said = said;
            self.list_kept(cx);
        }
    }

    /// The bell as the box lists and words it, newest first, each row as given. An update started
    /// here says it's under way, or why the request failed, until its computer says something else.
    fn list_said(&mut self, cx: &mut Context<Self>) {
        let Some(said) = &self.said else { return };
        let mut listed = Vec::new();
        for row in &said.rows {
            let mut each = said_in_kuvo(row);
            if let Some(before) = self.in_kuvo.iter().find(|before| before.id == each.id) {
                let keep = self.held.get(&each.id) == Some(&each.word())
                    && match &before.act {
                        Act::Update(Updating::Started) => self.updating.contains_key(&each.id),
                        Act::Update(Updating::Failed(_)) => true,
                        _ => false,
                    };
                if keep {
                    each.act = before.act.clone();
                }
            }
            listed.push(each);
        }
        self.held.retain(|id, then| listed.iter().any(|each| each.id == *id && each.word() == *then));
        self.updating.retain(|id, _| self.held.contains_key(id));
        self.in_kuvo = listed;
        // (What was told seen from here has no dot until the box marks it so; one that came since
        // has.)
        self.told_seen.retain(|id| said.rows.iter().any(|row| row.id == *id && !row.seen));
        self.unseen = if self.told_seen.is_empty() { said.unseen } else { said.rows.iter().filter(|row| !row.seen && !self.told_seen.contains(&row.id)).count() };
        cx.notify();
    }

    /// How many rows the bell lists, as the box counts them where it does.
    pub fn bell_count(&self) -> usize {
        self.said.as_ref().map_or(self.in_kuvo.len(), |said| said.count)
    }

    /// The bell as the box keeps it, newest first: what this device shows in Kuvo, less what was
    /// dismissed here meanwhile. An update under way here keeps saying how it's going.
    fn list_kept(&mut self, cx: &mut Context<Self>) {
        if self.said.is_some() {
            return self.list_said(cx);
        }
        // COMPAT(2027-03-11): a box before #5619 (as the app's stand-in plays it) sends the bell's notices, not its rows: this app picks them
        // out, words them and counts them. Goes once every box says `bell`.
        let Some(kept) = &self.kept else { return };
        let settings = yours::now(cx).notifications;
        // (Gone from the box's list: dismissed there too, or over.)
        self.dismissed.retain(|id| kept.iter().any(|row| row.told.id == *id));
        self.told_seen.retain(|id| kept.iter().any(|row| row.told.id == *id && !row.told.notice.seen()));
        let mut listed = Vec::new();
        let mut unseen = 0;
        for row in kept.iter().rev() {
            let notice = &row.told.notice;
            let yours_alone = notice.is_usage() || notice.is_update();
            if !notice.in_bell() || self.dismissed.contains(&row.told.id) || (!yours_alone && settings.show(notice.kind()) == yours::Show::Never) {
                continue;
            }
            let mut each = in_kuvo(computer_key(&row.computer.id), &row.told);
            if let Some(before) = self.in_kuvo.iter().find(|before| before.id == each.id) {
                let keep = match each.told {
                    // A computer that says where its updates are: its word is the row's. What this
                    // app said of its own stays only while that computer says what it said then:
                    // Updating… from a click while it catches up, a failure this app caused.
                    Some(_) => {
                        self.held.get(&each.id) == Some(&each.word())
                            && match &before.act {
                                Act::Update(Updating::Started) => self.updating.contains_key(&each.id),
                                Act::Update(Updating::Failed(_)) => true,
                                _ => false,
                            }
                    }
                    // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
                    // An older box's says only that it's out: what's under way or over here stays.
                    None => matches!((&before.act, &each.act), (Act::Update(now), Act::Update(Updating::Offered)) if *now != Updating::Offered),
                };
                if keep {
                    each.act = before.act.clone();
                }
            }
            if !notice.seen() && !self.told_seen.contains(&row.told.id) {
                unseen += 1;
            }
            listed.push(each);
        }
        // (Its computer has said something since: no longer held, or asked after, here.)
        self.held.retain(|id, then| listed.iter().any(|each| each.id == *id && each.word() == *then));
        self.updating.retain(|id, _| listed.iter().any(|each| each.id == *id && (each.told.is_none() || self.held.contains_key(id))));
        self.in_kuvo = listed;
        self.unseen = unseen;
        cx.notify();
    }

    /// Whether Clear All would take anything away: as the box counts it where it does (an ask and
    /// an update still at work stay); else whether the bell lists anything.
    pub fn clearable(&self) -> bool {
        match self.said.as_ref().and_then(|said| said.clearable) {
            Some(count) => count > 0,
            None => !self.in_kuvo.is_empty(),
        }
    }

    /// Update All, as the box offers it: only while every row it starts can be started here (one
    /// started, or that failed, from here waits for the box's next word).
    pub fn update_all(&self) -> Option<&BellUpdateAll> {
        let offered = |id: &String| self.in_kuvo.iter().any(|each| each.id == *id && each.act == Act::Update(Updating::Offered) && each.act == each.said);
        self.said.as_ref()?.update_all.as_ref().filter(|all| all.ids.iter().all(offered))
    }

    /// Update All, clicked: each of its rows updates, as if its own Update were clicked.
    pub fn update_all_in_kuvo(&mut self, cx: &mut Context<Self>) {
        let ids = self.update_all().map(|all| all.ids.clone()).unwrap_or_default();
        for id in ids {
            self.update_in_kuvo(&id, cx);
        }
    }

    /// Whether the bell is the box's to keep: it lists what's seen until it's cleared.
    pub fn keeps(&self) -> bool {
        self.kept.is_some()
    }

    /// The box the setup's notices come through, which keeps the bell.
    fn keeper(&self) -> Option<BoxClient> {
        self.keeper.clone().filter(|_| self.kept.is_some())
    }

    /// What a computer told lately: each notice new since its last read is shown, by your
    /// settings. None of its first read is (it was told before this app was there), but for an
    /// agent's update its computer keeps until it's seen: that shows once, by its id, whenever.
    pub fn take_notices(&mut self, computer: &str, told: Told, cx: &mut Context<Self>) {
        let before = self.seen.get(computer);
        let fresh: Vec<ToldNotice> = told
            .notices
            .iter()
            .filter(|notice| match before {
                _ if notice.notice.pending() => !self.pending_shown.contains(&notice.id),
                None => false,
                Some(seen) => !seen.contains_key(&notice.id),
            })
            .cloned()
            .collect();
        let seen = self.seen.entry(computer.to_owned()).or_default();
        seen.extend(told.notices.iter().map(|notice| (notice.id.clone(), notice.at)));
        // (A computer lists its last ten minutes of news: what's well older than its newest is
        // never listed again.)
        if let Some(newest) = seen.values().copied().reduce(f64::max) {
            seen.retain(|_, at| newest - *at < SEEN_FOR);
        }
        // What the box says isn't the bell's goes from it, though it was listed before (told by a
        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
        // box from before it said so).
        for notice in told.notices.iter().filter(|notice| !notice.notice.in_bell()) {
            self.unlist(&notice.id, cx);
        }
        // (A box that isn't telling its news now has none to show.)
        if !told.telling {
            return;
        }
        for notice in fresh {
            if notice.notice.pending() {
                self.pending_shown.insert(notice.id.clone());
                if let Some(id) = notice.notice.update_notice().filter(|_| notice.notice.in_bell() && self.kept.is_none()) {
                    self.to_acknowledge.insert(notice.id.clone(), (computer.to_owned(), id.to_owned()));
                }
            }
            self.show(computer, notice, cx);
        }
    }

    /// What waits for you on a computer, as its box counts it.
    pub fn take_waiting(&mut self, computer: &str, waiting: Waiting, cx: &mut Context<Self>) {
        self.waiting.insert(computer.to_owned(), waiting.dock.unwrap_or(waiting.sessions + waiting.bots));
        self.update_badge(cx);
    }

    fn show(&mut self, computer: &str, told: ToldNotice, cx: &mut Context<Self>) {
        let settings = yours::now(cx).notifications;
        // Your accounts' limits (set on each computer's Accounts tab) and your agents' updates
        // aren't a session's news: in Kuvo, and as a notification while it isn't in front,
        // whichever kinds you show. The rest as you set their kind. In front, a notification
        // only where you say so (the window shows it already: its sidebar, its rail, its bell).
        let yours_alone = told.notice.is_usage() || told.notice.is_update();
        let show = if yours_alone { yours::Show::Everywhere } else { settings.show(told.notice.kind()) };
        if show == yours::Show::Never {
            return;
        }
        let notice = &told.notice;
        let InKuvo { open, title, body, .. } = in_kuvo(computer, &told);
        // A conversation's news only as a notification: the bell holds notices. (One the box
        // keeps the bell of lists it as it says.)
        if notice.in_bell() && self.kept.is_none() {
            self.unlist(&told.id, cx);
            self.in_kuvo.insert(0, in_kuvo(computer, &told));
            for gone in self.in_kuvo.drain(BELL_HOLDS.min(self.in_kuvo.len())..) {
                self.updating.remove(&gone.id);
                self.held.remove(&gone.id);
            }
            self.unseen = (self.unseen + 1).min(self.in_kuvo.len());
            cx.notify();
        }
        let in_front = (self.effects.in_front)(cx);
        // (An agent that updated itself is news for the bell alone, as its box says.)
        if show == yours::Show::Everywhere && notice.posts() && (!in_front || settings.in_front() && !yours_alone) {
            let post = Post { tag: open.tag(&told.id), title, body, sound: settings.sound && !notice.quiet() };
            if self.posted_kinds.len() >= POSTED_KINDS_KEPT {
                self.posted_kinds.pop_front();
            }
            self.posted_kinds.push_back((told.id.clone(), notice.data.get("analyticsKind").cloned()));
            (self.effects.post)(post, cx);
        }
    }

    /// What the bell lists, newest first.
    pub fn in_kuvo(&self) -> &[InKuvo] {
        &self.in_kuvo
    }

    /// How many of the bell's came since it was last opened.
    pub fn unseen(&self) -> usize {
        self.unseen
    }

    /// The bell was opened: what it lists is seen, where the box keeps it (the dot goes, the rows
    /// stay), on every computer.
    pub fn opened(&mut self, cx: &mut Context<Self>) {
        self.tell_seen(cx);
    }

    /// Tells the box keeping the bell that what it lists unseen was seen.
    fn tell_seen(&mut self, cx: &mut Context<Self>) {
        if let (Some(said), Some(client)) = (&self.said, self.keeper()) {
            let ids: Vec<String> = said.rows.iter().filter(|row| !row.seen && !self.told_seen.contains(&row.id)).map(|row| row.id.clone()).collect();
            if ids.is_empty() {
                return;
            }
            self.told_seen.extend(ids.iter().cloned());
            self.list_kept(cx);
            cx.spawn(async move |this, cx| {
                let asked = ids.clone();
                let told = cx.background_executor().spawn(async move { client.notices_seen(&asked) }).await;
                // (Not told: new again, and told the next time the bell's opened.)
                if told.is_err() {
                    this.update(cx, |this, cx| {
                        for id in &ids {
                            this.told_seen.remove(id);
                        }
                        this.list_kept(cx);
                    })
                    .ok();
                }
            })
            .detach();
            return;
        }
        let (Some(kept), Some(client)) = (&self.kept, self.keeper()) else { return };
        let ids: Vec<String> = kept
            .iter()
            .filter(|row| !row.told.notice.seen() && !self.told_seen.contains(&row.told.id) && self.in_kuvo.iter().any(|each| each.id == row.told.id))
            .map(|row| row.told.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        self.told_seen.extend(ids.iter().cloned());
        self.unseen = 0;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let asked = ids.clone();
            let told = cx.background_executor().spawn(async move { client.notices_seen(&asked) }).await;
            // (Not told: new again, and told the next time the bell's opened.)
            if told.is_err() {
                this.update(cx, |this, cx| {
                    for id in &ids {
                        this.told_seen.remove(id);
                    }
                    this.list_kept(cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// Clear All: every notice the bell lists goes, on every computer, as the box keeping it
    /// clears them. Back as they were if it couldn't.
    pub fn clear_all(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.keeper() else { return };
        // (Where the box lists the bell, its next frame says what's left.)
        if self.said.is_some() {
            cx.background_executor().spawn(async move { client.clear_notices().ok() }).detach();
            return;
        }
        let ids: Vec<String> = self.in_kuvo.iter().map(|each| each.id.clone()).collect();
        if ids.is_empty() {
            return;
        }
        self.dismissed.extend(ids.iter().cloned());
        self.list_kept(cx);
        cx.spawn(async move |this, cx| {
            let cleared = cx.background_executor().spawn(async move { client.clear_notices() }).await;
            if cleared.is_err() {
                this.update(cx, |this, cx| {
                    for id in &ids {
                        this.dismissed.remove(id);
                    }
                    this.list_kept(cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// One of the bell's dismissed, on every computer, as the box keeping it dismisses it.
    fn dismiss(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(client) = self.keeper() else { return };
        if self.said.is_some() {
            let asked = vec![id.to_owned()];
            cx.background_executor().spawn(async move { client.dismiss_notices(&asked).ok() }).detach();
            return;
        }
        self.dismissed.insert(id.to_owned());
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let asked = vec![id.clone()];
            let dismissed = cx.background_executor().spawn(async move { client.dismiss_notices(&asked) }).await;
            if dismissed.is_err() {
                this.update(cx, |this, cx| {
                    this.dismissed.remove(&id);
                    this.list_kept(cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// The bell was opened, and closed: what it lists is seen, and what was only news, or is
    /// done, goes (an agent that updated itself, an update that went through). Where the box
    /// keeps the bell, it stays as the box lists it.
    pub fn seen(&mut self, cx: &mut Context<Self>) {
        if self.kept.is_some() {
            self.tell_seen(cx);
            return;
        }
        let over = |each: &InKuvo| matches!(each.act, Act::Nothing | Act::Update(Updating::Done(_) | Updating::Current(_)));
        if self.unseen > 0 || self.in_kuvo.iter().any(over) {
            self.unseen = 0;
            self.in_kuvo.retain(|each| !over(each));
            cx.notify();
        }
        self.acknowledge(cx);
    }

    /// Tells each computer which of its agents' updates were seen, so it stops keeping them; one
    /// that couldn't be told is told the next time the bell is seen.
    fn acknowledge(&mut self, cx: &mut Context<Self>) {
        let Some(reach) = self.reach.clone() else { return };
        let ready: Vec<(String, (String, String), BoxClient)> = self
            .to_acknowledge
            .iter()
            .filter_map(|(id, (computer, notice))| Some((id.clone(), (computer.clone(), notice.clone()), reach(computer)?)))
            .collect();
        for (id, kept, client) in ready {
            self.to_acknowledge.remove(&id);
            let notice = kept.1.clone();
            cx.spawn(async move |this, cx| {
                let told = cx.background_executor().spawn(async move { client.acknowledge_update(&notice) }).await;
                if told.is_err() {
                    this.update(cx, |this, _| this.to_acknowledge.insert(id, kept)).ok();
                }
            })
            .detach();
        }
    }

    /// One of the bell's clicked: it's opened, as a notification clicked is, and goes from it.
    pub fn open_in_kuvo(&mut self, id: &str, cx: &mut Context<Self>) {
        // (Where the box keeps the bell, dismissed there, on every computer.)
        if self.kept.is_some() {
            let Some(open) = self.in_kuvo.iter().find(|each| each.id == id).map(|each| each.open.clone()) else { return };
            self.dismiss(id, cx);
            self.list_kept(cx);
            cx.emit(open);
            return;
        }
        if let Some(notice) = self.unlist(id, cx) {
            cx.emit(notice.open);
        }
    }

    /// Update, clicked on one of the bell's: its computer updates the agent, and the row says how
    /// it's going until it's done or couldn't be (Settings › Agents says the same).
    pub fn update_in_kuvo(&mut self, id: &str, cx: &mut Context<Self>) {
        let reach = self.reach.clone();
        let Some(notice) = self.in_kuvo.iter_mut().find(|each| each.id == id) else { return };
        let (Act::Update(Updating::Offered | Updating::Failed(_)), Some(provider)) = (&notice.act, notice.provider.clone()) else { return };
        // (Held until its computer says something else.)
        self.held.insert(notice.id.clone(), notice.word());
        let Some(client) = reach.and_then(|reach| reach(&notice.open.computer)) else {
            notice.act = Act::Update(Updating::Failed("Its computer can’t be reached now.".to_owned()));
            cx.notify();
            return;
        };
        notice.act = Act::Update(Updating::Started);
        // (A computer that says where its updates are says so in the bell: not asked after here.)
        let told = notice.told.is_some();
        cx.notify();
        let id = id.to_owned();
        let task = cx.spawn({
            let id = id.clone();
            async move |this, cx| {
                let asking = (client.clone(), provider.clone());
                let started = cx.background_executor().spawn(async move { asking.0.update_agent(&asking.1) }).await;
                let mut now = match started {
                    Ok(()) => Updating::Started,
                    Err(error) => Updating::Failed(said(&error)),
                };
                if told && now == Updating::Started {
                    // Its computer's next word is the row's; one that never comes leaves the row
                    // as its computer last said it.
                    cx.background_executor().timer(UPDATE_ASKED_AGAIN).await;
                    this.update(cx, |this, cx| {
                        if this.updating.remove(&id).is_some() {
                            this.list_kept(cx);
                        }
                    })
                    .ok();
                    return;
                }
                let mut failed_reads = 0;
                while now == Updating::Started {
                    // (Gone from the bell: no longer asked after.)
                    if !this.update(cx, |this, _| this.in_kuvo.iter().any(|each| each.id == id)).unwrap_or(false) {
                        return;
                    }
                    let asking = (client.clone(), provider.clone());
                    let read = cx
                        .background_executor()
                        .spawn(async move {
                            asking.0.sign_in_agent_accounts().map(|accounts| {
                                let entry = accounts.agents.into_iter().find(|entry| entry.integration.id == asking.1);
                                entry.map(|entry| (entry.program_update(), entry.program_version().map(str::to_owned))).unwrap_or_default()
                            })
                        })
                        .await;
                    let wait = match read {
                        Ok((Some(ProgramUpdate::Updating), _)) => {
                            failed_reads = 0;
                            UPDATE_ASKED_EVERY
                        }
                        Ok((Some(ProgramUpdate::Updated { version }), _)) => {
                            now = Updating::Done(version);
                            break;
                        }
                        Ok((Some(ProgramUpdate::Current { version }), _)) => {
                            now = Updating::Current(version);
                            break;
                        }
                        Ok((Some(ProgramUpdate::Failed { message, .. }), _)) => {
                            now = Updating::Failed(message);
                            break;
                        }
                        // Its outcome is gone (its box started again, say): it's over, at the
                        // version the agent has now, where its box says.
                        Ok((None, version)) => {
                            now = version.map_or_else(|| Updating::Failed(CANT_CHECK.to_owned()), Updating::Done);
                            break;
                        }
                        // (Its computer can't say now: asked again, less often, a few times.)
                        Err(_) => {
                            failed_reads += 1;
                            if failed_reads >= UPDATE_READS_MAY_FAIL {
                                now = Updating::Failed(CANT_CHECK.to_owned());
                                break;
                            }
                            UPDATE_ASKED_AGAIN
                        }
                    };
                    cx.background_executor().timer(wait).await;
                }
                this.update(cx, |this, cx| {
                    this.updating.remove(&id);
                    if let Some(notice) = this.in_kuvo.iter_mut().find(|each| each.id == id) {
                        notice.act = Act::Update(now);
                        cx.notify();
                    }
                })
                .ok();
            }
        });
        self.updating.insert(id, task);
    }

    /// One of the bell's goes from it, and from its count if it was new.
    fn unlist(&mut self, id: &str, cx: &mut Context<Self>) -> Option<InKuvo> {
        let at = self.in_kuvo.iter().position(|each| each.id == id)?;
        self.updating.remove(id);
        self.held.remove(id);
        if at < self.unseen {
            self.unseen -= 1;
        }
        cx.notify();
        Some(self.in_kuvo.remove(at))
    }

    /// A notification clicked: where it opens, said to the window.
    pub fn clicked(&mut self, tag: &str, cx: &mut Context<Self>) {
        if let Some(open) = Open::of_tag(tag) {
            // Its kind as its box worded it, where this app posted it (none from before a restart,
            // or from a box that doesn't say).
            let id = tag.split('|').next().unwrap_or_default();
            let properties = match self.posted_kinds.iter().find(|(posted, _)| posted == id).and_then(|(_, kind)| kind.clone()) {
                Some(kind) => serde_json::json!({ "kind": kind }),
                None => serde_json::json!({}),
            };
            crate::usage_note::tell("notification_acted", properties, cx);
            cx.emit(open);
        }
    }

    /// What the Dock counts now.
    pub fn count(&self, cx: &App) -> usize {
        if yours::now(cx).notifications.dock { self.waiting.values().sum() } else { 0 }
    }

    fn update_badge(&mut self, cx: &mut Context<Self>) {
        let count = self.count(cx);
        if self.badge != Some(count) {
            self.badge = Some(count);
            (self.effects.badge)(count);
        }
    }
}

/// A computer's key as the setup's notices name it ("here": this Mac's box, before it said its
/// key).
fn computer_key(id: &str) -> &str {
    if id == "here" { "" } else { id }
}

/// A notice as the bell lists it and a notification says it: an agent's update names the
/// computer it's on, as its box says it, first on its second line, where a long title can't cut
/// it off; the rest name what they're about after their title.
fn in_kuvo(computer: &str, told: &ToldNotice) -> InKuvo {
    let notice = &told.notice;
    let title = notice.title.clone().unwrap_or_else(|| "Kuvo".to_owned());
    let computer_named = notice.is_update().then(|| notice.computer_name()).flatten();
    let title = match notice.subtitle.as_deref().filter(|subtitle| !subtitle.is_empty() && computer_named.is_none()) {
        Some(subtitle) => format!("{title} · {subtitle}"),
        None => title,
    };
    let open = Open {
        computer: computer.to_owned(),
        session: notice.session().map(str::to_owned),
        item: None,
        open: notice.open_target().map(str::to_owned),
    };
    let body = notice.body.clone().unwrap_or_default();
    let body = match computer_named {
        Some(name) if body.is_empty() => name.to_owned(),
        Some(name) => format!("{name} · {body}"),
        None => body,
    };
    // Where its computer says the update is: one state for the row, whichever client started it,
    // never none between Updating… and how it ended.
    let told_state = notice.update_state().map(|state| match state {
        "updating" => Updating::Started,
        "updated" => Updating::Done(notice.data.get("version").cloned().unwrap_or_default()),
        "failed" => Updating::Failed(notice.update_error().unwrap_or("The update could not be installed.").to_owned()),
        _ => Updating::Offered,
    });
    // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    let act = match (&told_state, notice.offers_update()) {
        (Some(state @ (Updating::Started | Updating::Done(_))), _) => Act::Update(state.clone()),
        (Some(failed @ Updating::Failed(_)), Some(_)) => Act::Update(failed.clone()),
        // (Its computer can't be reached now: why, with Try Again, as the setup says.)
        (Some(Updating::Offered), Some(_)) if notice.away_reason().is_some() => Act::Update(Updating::Failed(notice.away_reason().unwrap_or_default().to_owned())),
        (_, Some(_)) => Act::Update(Updating::Offered),
        (_, None) if notice.is_update() && notice.update_kind().is_some() => Act::Nothing,
        (_, None) => open.bell_action(),
    };
    let (provider, service) = (notice.provider().map(str::to_owned), notice.service().map(str::to_owned));
    let computer = computer_named.map(str::to_owned);
    InKuvo { id: told.id.clone(), open, title, body, provider, service, said: act.clone(), act, computer, told: told_state, words: None, at: None }
}

/// A bell row as the box words it, for the bell to draw as given.
fn said_in_kuvo(row: &BellRow) -> InKuvo {
    let open = Open { computer: computer_key(&row.computer).to_owned(), session: row.session.clone(), item: None, open: row.open.clone() };
    let action = row.action.as_ref();
    // (What its button does; its words are the box's.)
    let act = match (row.progress.as_ref().map(|progress| progress.state.as_str()), action.map(|action| action.id.as_str())) {
        (Some("updating"), _) => Act::Update(Updating::Started),
        (Some(_), _) => Act::Update(Updating::Done(String::new())),
        (None, Some("update")) => Act::Update(Updating::Offered),
        (None, Some("open")) => open.bell_action(),
        (None, _) => Act::Nothing,
    };
    let words = Words {
        detail: row.detail.clone(),
        button: action.map(|action| action.title.clone()),
        busy: action.and_then(|action| action.busy.clone()),
        again: action.and_then(|action| action.again.clone()),
        progress: row.progress.as_ref().map(|progress| progress.title.clone()),
    };
    // (An update row: its computer says where it is, so Update here waits on its word.)
    let told = match &act {
        Act::Update(state) => Some(state.clone()),
        _ => None,
    };
    InKuvo {
        id: row.id.clone(),
        open,
        title: row.title.clone(),
        body: row.detail.clone(),
        provider: row.provider.clone(),
        service: row.service.clone(),
        said: act.clone(),
        act,
        computer: row.computer_name.clone(),
        told,
        words: Some(words),
        at: row.at_words.clone(),
    }
}

/// `%XX` as the byte it stands for (and `+` as itself: neither a key nor a session has a space);
/// none where what it comes to isn't text.
fn percent_decoded(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Links opened in this app (`kuvo-code://open`, as macOS hands them over, `on_open_urls`), kept
/// until the window takes them: one can come as the app opens, before there's a window to show it.
pub mod opened {
    use std::sync::OnceLock;

    use super::Open;

    fn channel() -> &'static (async_channel::Sender<Open>, async_channel::Receiver<Open>) {
        static CHANNEL: OnceLock<(async_channel::Sender<Open>, async_channel::Receiver<Open>)> = OnceLock::new();
        CHANNEL.get_or_init(async_channel::unbounded)
    }

    /// Links macOS opened in this app: each of Kuvo's kept for the window; any other, let be.
    pub fn take(urls: Vec<String>) {
        for open in urls.iter().filter_map(|url| Open::of_url(url)) {
            channel().0.try_send(open).ok();
        }
    }

    /// Where the window hears of them, those from before it was there first.
    pub fn receiver() -> async_channel::Receiver<Open> {
        channel().1.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::Open;

    const KEY: &str = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdE";

    #[test]
    fn a_link_opens_its_computer_and_session() {
        assert_eq!(Open::of_url(&format!("kuvo-code://open?computer={KEY}&session=ses_abc123")), Some(Open { computer: KEY.into(), session: Some("ses_abc123".into()), item: None, open: None }));
        // (Percent-encoded as a link may be.)
        assert_eq!(Open::of_url(&format!("kuvo-code://open?computer={}&session=ses_abc123", KEY.replace('-', "%2D"))), Some(Open { computer: KEY.into(), session: Some("ses_abc123".into()), item: None, open: None }));
    }

    #[test]
    fn a_link_without_a_computer_opens_this_macs() {
        assert_eq!(Open::of_url("kuvo-code://open"), Some(Open { computer: String::new(), session: None, item: None, open: None }));
        // An item's link opens it, whichever computer keeps it.
        assert_eq!(Open::of_url(&Open::item_link("wqi_abc123")), Some(Open { computer: String::new(), session: None, item: Some("wqi_abc123".into()), open: None }));
        assert_eq!(Open::of_url("kuvo-code://open?item=../x"), None);
        assert_eq!(Open::of_url("kuvo-code://open?session=ses_x1"), Some(Open { computer: String::new(), session: Some("ses_x1".into()), item: None, open: None }));
        assert_eq!(Open::of_url("kuvo-code://open/?computer="), Some(Open { computer: String::new(), session: None, item: None, open: None }));
    }

    #[test]
    fn other_links_are_let_be() {
        for url in ["https://kuvo.run", "kuvo-code://delete?computer=x", "kuvo-code://open?computer=short", "kuvo-code://open?session=../../etc", "kuvo-code://open?session=ses_", "kuvo-code://openx", "kuvo-code://open?computer=%zz"] {
            assert_eq!(Open::of_url(url), None, "{url}");
        }
    }
}
