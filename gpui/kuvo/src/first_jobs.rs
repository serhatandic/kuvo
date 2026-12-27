//! Chief's first message, as the app draws it: "What should we do first?", with three pieces of
//! work found in the person's own projects, each a press away from being done. It stays over what's
//! said about them. The opening closes into it, and draws it until it has ([`FirstJobs::hold`]).
//!
//! What's found, how it's said and which agent each goes to is his box's (`kuvo/first-jobs`).

use std::{cell::{Cell, RefCell}, path::{Path, PathBuf}, rc::Rc, time::Instant};

use gpui::{
    AnyElement, App, Bounds, Context, Div, Entity, EventEmitter, ExternalPaths, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render, SharedString, Size,
    StatefulInteractiveElement as _, Styled as _, Window, canvas, div, point, prelude::FluentBuilder as _, px, size,
};
use kuvo_box::BoxClient;
use kuvo_box::areas::Look;
use kuvo_box::first_jobs::{FirstJob, FirstJobKind};
use kuvo_ui::{
    ActiveTheme as _, Button, ButtonSize, Icon, IconName, IconSize, JobCard, Standing, StyledType as _, TypeSize, WorkCard,
    chat_list::OnReach,
    icon::Mark,
    stage::{Place, Time, comes, crosses, ease_in_out, ease_out, shows},
    theme::TextSize,
    work_card::{self, ChangedFile},
};

use crate::bot_face::{self, Sight};
use crate::launch::HERE_IN_WORDS;
use crate::opening::{LONG, lay::{Jobs, Lay}, plans::Turning, title, under_title};
use crate::title_bar;

const ID: &str = "first-jobs";
const ASKS: &str = "What should we do first?";
/// Where nobody can say what's in their projects.
const UNSAID: &str = "Tell me in your own words.";
/// From the cards to what's said of bots elsewhere, and how tall that is.
const TO_BOTS: f32 = 20.;
const BOTS: f32 = 28.;
/// A card on one line has room for what's known of it from this width on.
const SAYS_FROM: f32 = 460.;
/// A week, in ms: until then how long ago something was says more than its day.
const WEEK: f64 = 7. * 86_400_000.;

/// Where a message names the folder that's picked for it.
const FOLDER: &str = "{folder}";

/// What a press in it asks of the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asks {
    /// Chief is told this, for the job of this id.
    Say { id: String, project: Option<String>, words: String },
    /// A folder is picked for the job of this id, and he's told of it ([`told_of`]).
    Folder { id: String, words: String },
    /// This one was dropped on it, for the same.
    Dropped { id: String, folder: PathBuf, words: String },
    /// This stands in his chat's writing field, for the person to go on with.
    Begin(String),
    BringBots,
}

/// `words` with `folder` in them, as the person writes it.
pub fn told_of(folder: &Path, words: &str) -> String {
    let home = kuvo_box::place::home_folder();
    let shown = match home.as_ref().and_then(|home| folder.strip_prefix(home).ok()) {
        Some(within) if !within.as_os_str().is_empty() => Path::new("~").join(within),
        _ => folder.to_owned(),
    };
    words.replace(FOLDER, &shown.to_string_lossy())
}

enum Said {
    /// They're being looked for.
    Looking,
    Found(kuvo_box::first_jobs::FirstJobs),
    /// His box couldn't say.
    Unsaid,
}

/// A job he was asked to do.
pub struct Asked {
    pub id: String,
    pub project: Option<String>,
    /// The message it was asked with.
    pub message: String,
    /// When (ms).
    pub at: f64,
    stands: Standing,
    before: Option<(Standing, Instant)>,
}

impl Asked {
    /// How it stands, as its card says it.
    pub fn stands(&self) -> &Standing {
        &self.stands
    }
}

/// How it's drawn at a moment.
pub(crate) struct Told {
    pub at: Jobs,
    /// Where its middle is by now.
    pub mid: f32,
    pub time: Time,
    /// The plans the cards come out of: the agent each is for, its tile's place and what's in it.
    pub tiles: Vec<(SharedString, Place, Option<AnyElement>)>,
}

pub struct FirstJobs {
    client: BoxClient,
    live: bool,
    /// Now, where a test or a shot says so (ms).
    now: Option<f64>,
    /// Chief, once his box has him.
    him: Option<(SharedString, Look)>,
    said: Said,
    /// What his box said while the opening closed into what it had said before.
    meanwhile: Option<Said>,
    came: Option<Instant>,
    /// Which read is the latest asked for.
    reads: u64,
    asked: Vec<Asked>,
    pressed: Option<Instant>,
    /// The system's dialog is open for one's folder.
    picking: bool,
    /// The apps with bots of the person's own.
    bots: Vec<String>,
    /// The card the pointer is on, and the one that's lit.
    hovered: Option<usize>,
    lit: Option<usize>,
    places: [FocusHandle; 3],
    /// The card the keyboard is at, and what brings one it comes to into view.
    keyboard: Option<usize>,
    reach: Option<OnReach>,
    /// Where it is on the window, as last laid out in his chat, and the room it has there.
    at: Rc<Cell<Option<Bounds<Pixels>>>>,
    room: Size<Pixels>,
    held: bool,
}

impl EventEmitter<Asks> for FirstJobs {}

impl FirstJobs {
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> Self {
        Self {
            client,
            live,
            now: None,
            him: None,
            said: Said::Looking,
            meanwhile: None,
            came: None,
            reads: 0,
            asked: Vec::new(),
            pressed: None,
            picking: false,
            bots: Vec::new(),
            hovered: None,
            lit: None,
            places: [(); 3].map(|_| cx.focus_handle()),
            keyboard: None,
            reach: None,
            at: Rc::default(),
            room: Size::default(),
            held: false,
        }
    }

    pub fn set_now(&mut self, now: Option<f64>) {
        self.now = now;
    }

    pub fn set_chief(&mut self, bot: &str, look: &Look, cx: &mut Context<Self>) {
        if self.him.as_ref().is_none_or(|(was, had)| *was != bot || had != look) {
            self.him = Some((bot.to_owned().into(), look.clone()));
            cx.notify();
        }
    }

    // MARK: What's found

    /// Looks for them (again: an agent was signed in to since). One that was asked for stays as it is.
    pub fn look_for(&mut self, cx: &mut Context<Self>) {
        if !self.asked.is_empty() {
            return;
        }
        self.reads += 1;
        let (read, client) = (self.reads, self.client.clone());
        crate::live::run(self, self.live, cx, move || (client.first_jobs(), if client.imports_bots() { client.bot_import_offer().unwrap_or_default() } else { Vec::new() }), move |this, (jobs, bots), cx| {
            if read != this.reads || !this.asked.is_empty() {
                return;
            }
            this.bots = bots.into_iter().map(|source| source.name).collect();
            let said = match jobs {
                Ok(mut found) => {
                    // (One only a newer box has, which this can't do anything about.)
                    found.jobs.retain(|job| job.message.is_some() || job.begins.is_some());
                    found.jobs.truncate(this.places.len());
                    Said::Found(found)
                }
                // (What was found before still holds.)
                Err(_) if matches!(this.said, Said::Found(_)) => return,
                Err(_) => Said::Unsaid,
            };
            if this.held && !matches!(this.said, Said::Looking) {
                this.meanwhile = Some(said);
            } else {
                this.take(said, cx);
            }
        });
    }

    fn take(&mut self, said: Said, cx: &mut Context<Self>) {
        if matches!(self.said, Said::Looking) {
            self.came = Some(cx.background_executor().now());
        }
        self.said = said;
        cx.notify();
    }

    pub fn jobs(&self) -> &[FirstJob] {
        match &self.said {
            Said::Found(found) => &found.jobs,
            Said::Looking | Said::Unsaid => &[],
        }
    }

    /// What he says under his question.
    pub fn line(&self) -> SharedString {
        match &self.said {
            Said::Looking => looking(),
            Said::Found(found) => found.line.clone().into(),
            Said::Unsaid => UNSAID.into(),
        }
    }

    /// All of it, for whoever hears the app rather than sees it.
    pub(crate) fn says(&self) -> SharedString {
        format!("{ASKS} {}", self.line()).into()
    }

    // MARK: A job asked for

    fn press(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(job) = self.jobs().get(ix).filter(|job| !self.is_asked(job)).cloned() else { return };
        match (job.message, job.begins) {
            // (One dialog at a time.)
            (Some(words), _) if words.contains(FOLDER) => {
                if !std::mem::replace(&mut self.picking, true) {
                    cx.emit(Asks::Folder { id: job.id, words });
                }
            }
            (Some(words), _) => cx.emit(Asks::Say { id: job.id, project: job.project, words }),
            (None, Some(words)) => cx.emit(Asks::Begin(words)),
            (None, None) => {}
        }
    }

    /// The card `ix` pressed (shots, which have no pointer).
    #[cfg(feature = "stand-in")]
    pub fn press_job(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.press(ix, cx);
    }

    fn is_asked(&self, job: &FirstJob) -> bool {
        self.has_asked(&job.id)
    }

    pub fn has_asked(&self, id: &str) -> bool {
        self.asked.iter().any(|asked| asked.id == id)
    }

    /// The dialog for a folder is closed, whatever came of it.
    pub fn picked(&mut self) {
        self.picking = false;
    }

    /// Whether what's written is only how one of them begins: another's may take its place.
    pub fn begins_with(&self, written: &str) -> bool {
        self.jobs().iter().any(|job| job.begins.as_deref().is_some_and(|words| words.trim() == written.trim()))
    }

    /// The job `id` was asked for, with this message: its card says from now on how it goes.
    pub fn begin(&mut self, id: &str, project: Option<String>, message: &str, cx: &mut Context<Self>) {
        let Some(fact) = self.jobs().iter().find(|job| job.id == id).map(|job| Standing::Fact(job.fact.clone().into())) else { return };
        let now = cx.background_executor().now();
        self.asked.push(Asked {
            id: id.to_owned(),
            project,
            message: message.to_owned(),
            at: self.now.unwrap_or_else(crate::time::now_ms),
            stands: Standing::AtWork("Starting".into()),
            before: Some((fact, now)),
        });
        self.pressed.get_or_insert(now);
        cx.notify();
    }

    /// Which job a folder dropped on it is for, and what Chief is told of it.
    fn takes_folder(&self) -> Option<(usize, String, String)> {
        self.jobs().iter().enumerate().filter(|(_, job)| !self.is_asked(job)).find_map(|(ix, job)| {
            let words = job.message.clone().filter(|words| words.contains(FOLDER))?;
            Some((ix, job.id.clone(), words))
        })
    }

    fn dropped(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        if let Some((folder, (_, id, words))) = one_folder(paths).zip(self.takes_folder()) {
            cx.emit(Asks::Dropped { id, folder: folder.to_owned(), words });
        }
    }

    pub fn asked(&self) -> &[Asked] {
        &self.asked
    }

    /// What Chief was told for the job `id` was taken back before it went: it can be asked for again.
    pub fn take_back(&mut self, id: &str, cx: &mut Context<Self>) {
        self.asked.retain(|asked| asked.id != id);
        if self.asked.is_empty() {
            self.pressed = None;
        }
        cx.notify();
    }

    /// How the job `id` stands now, as the window knows it.
    pub fn stands(&mut self, id: &str, stands: Standing, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        if let Some(asked) = self.asked.iter_mut().find(|asked| asked.id == id)
            && asked.stands != stands
        {
            asked.before = Some((std::mem::replace(&mut asked.stands, stands), now));
            cx.notify();
        }
    }

    /// The card the keyboard is at (tests).
    #[cfg(feature = "stand-in")]
    pub fn keyboard_at(&self, window: &Window) -> Option<usize> {
        self.places.iter().position(|place| place.is_focused(window))
    }

    // MARK: Where it is

    /// Whether the opening draws it for now: his chat only keeps its place.
    pub(crate) fn hold(&mut self, held: bool, cx: &mut Context<Self>) {
        if self.held == held {
            return;
        }
        self.held = held;
        if held {
            self.at.set(None);
        } else if let Some(said) = self.meanwhile.take() {
            self.take(said, cx);
        }
        cx.notify();
    }

    /// Its places on the window, once it has been laid out in his chat.
    pub(crate) fn places(&self, lay: Lay) -> Option<Jobs> {
        self.at.get().map(|at| Jobs::of(lay, at.origin.x.into(), at.size.width.into()))
    }

    /// Where what's said in his chat ends on the window, and what one writes in begins.
    pub(crate) fn ends_at(&self) -> Option<f32> {
        self.at.get().map(|at| (at.origin.y + self.room.height).into())
    }

    /// The card of the job asked for last, on the window.
    fn asked_last(&self, window: &Window, cx: &App) -> Option<Place> {
        let (id, at) = (&self.asked.last()?.id, self.at.get()?);
        let ix = self.jobs().iter().position(|job| job.id == *id)?;
        let places = Jobs::of(lay(window, cx), at.origin.x.into(), at.size.width.into());
        Some(places.card(ix).moved(0., f32::from(at.origin.y) - title_bar::HEIGHT))
    }

    /// Where its words leave from.
    pub(crate) fn leaves_from(&self, window: &Window, cx: &App) -> Option<Pixels> {
        self.asked_last(window, cx).map(|card| px(card.y + card.h - 44.))
    }

    /// Has him look at what he was asked last.
    pub(crate) fn look_at_asked(&self, window: &Window, cx: &mut App) {
        self.look_at(self.asked_last(window, cx).map(|card| card.middle()), window, cx);
    }

    /// Has him look at a place on the window (none: where he likes).
    pub(crate) fn look_at(&self, to: Option<[f32; 2]>, window: &Window, cx: &mut App) {
        let from = self.at.get().map(|at| {
            let places = Jobs::of(lay(window, cx), at.origin.x.into(), at.size.width.into());
            [places.mid(), f32::from(at.origin.y) - title_bar::HEIGHT + places.lay.head_y]
        });
        let sight = from.zip(to).map_or(Sight::Free, |(from, to)| Sight::At(from, to));
        if let Some((bot, look)) = &self.him {
            bot_face::look(bot, &look.face, sight, cx);
        }
    }

    fn see(&mut self, window: &Window, cx: &mut Context<Self>) {
        let keyboard = window.last_input_was_keyboard().then(|| self.places.iter().position(|place| place.is_focused(window))).flatten();
        if std::mem::replace(&mut self.keyboard, keyboard) != keyboard
            && let Some(((ix, at), reach)) = keyboard.zip(self.at.get()).zip(self.reach.clone())
        {
            let card = Jobs::of(lay(window, cx), at.origin.x.into(), at.size.width.into()).card(ix).moved(0., f32::from(at.origin.y) - title_bar::HEIGHT);
            let (card, window) = (Bounds::new(point(px(card.x), px(card.y)), size(px(card.w), px(card.h))), window.window_handle());
            // (Once the list it's in is laid out.)
            cx.defer(move |cx| {
                reach(card, cx);
                window.update(cx, |_, window, _| window.refresh()).ok();
            });
        }
        let lit = keyboard.or(self.hovered).filter(|ix| self.jobs().get(*ix).is_some_and(|job| !self.is_asked(job)));
        if self.lit != lit {
            self.lit = lit;
            let to = lit.zip(self.at.get()).map(|(ix, at)| {
                let card = Jobs::of(lay(window, cx), at.origin.x.into(), at.size.width.into()).card(ix);
                card.moved(0., f32::from(at.origin.y) - title_bar::HEIGHT).middle()
            });
            self.look_at(to, window, cx);
        }
    }

    // MARK: Drawing

    /// All of it but him, at a moment.
    pub(crate) fn draw(&mut self, mut told: Told, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.see(window, cx);
        let (at, time) = (told.at, told.time.clone());
        let lay = at.lay;
        // (Since they're there: his line and the cards come then, where they were still looked for.)
        let found = time.told(self.since(self.came, cx).unwrap_or(0.));
        let mut all = Vec::new();
        all.extend(comes(told.mid - at.room / 2., lay.title_y, at.room, ease_out(time.ramp(0.35, 0.3)), title(ASKS, &lay, cx)));
        let line = under_title(self.line(), at.line_w(), &lay, cx);
        let turns = if self.came.is_some() { found.ramp(0., 0.36) } else { 1. };
        let line = if turns < 1. { crosses(turns, true, under_title(looking(), at.line_w(), &lay, cx), line) } else { line };
        all.extend(comes(told.mid - at.line_w() / 2., lay.line_y, at.line_w(), ease_out(time.ramp(0.5, 0.3)), div().debug_selector(|| "first-jobs-line".into()).child(line)));

        // (The one that comes out of the same plan as another goes under it.)
        let count = self.jobs().len();
        let order: Vec<usize> = if told.tiles.is_empty() { (0..count).collect() } else { (0..count).rev().collect() };
        for ix in order {
            let job = self.jobs()[ix].clone();
            let place = at.card(ix);
            let since = |from: f32| from + 0.05 * ix as f32;
            let picture = if found.t < time.t - 0.55 { found.since(since(0.1)) } else { time.since(0.55) };
            let tile = told.tiles.iter().position(|(agent, ..)| job.agent.as_deref() == Some(agent.as_ref()));
            let p = ease_in_out(time.ramp(0.05 + 0.03 * ix as f32, 0.85));
            if let Some((tile, mark)) = tile.filter(|_| p < 1.).zip(mark(&job)) {
                let first = !self.jobs()[..ix].iter().any(|other| other.agent == job.agent);
                let gone = 1. - time.ramp(0., 0.18);
                let ink = ease_out(time.ramp(since(0.55), 0.35));
                let (_, from, words) = &mut told.tiles[tile];
                let (from, words) = (*from, if first { words.take() } else { None });
                let inside = (ink > 0.).then(|| (self.card(ix, &job, &at, &picture, false, cx).inside(cx).into_any_element(), ink));
                let turning = Turning { mark, card: place, tile: from, p: 1. - p, k: lay.text, in_card: inside, in_tile: words.filter(|_| gone > 0.).map(|words| (words, gone)) };
                all.extend(turning.draw(cx));
                continue;
            }
            let there = if tile.is_some() { 1. } else { ease_out(time.ramp(since(0.45), 0.35)) } * ease_out(found.ramp(since(0.), 0.35));
            if there > 0. {
                all.push(place.frame().opacity(there).child(self.card(ix, &job, &at, &picture, true, cx)).into_any_element());
            }
        }
        all.extend(self.bots_line(&told, &time, cx));
        all
    }

    /// How long ago, in seconds.
    fn since(&self, at: Option<Instant>, cx: &App) -> Option<f32> {
        at.map(|at| cx.background_executor().now().saturating_duration_since(at).as_secs_f32().min(LONG))
    }

    fn card(&self, ix: usize, job: &FirstJob, at: &Jobs, time: &Time, with_mark: bool, cx: &mut Context<Self>) -> JobCard {
        let k = at.lay.text;
        let mut work = WorkCard::new(job.title.clone(), job.on.clone()).scale(k).one_line(at.listed);
        if with_mark {
            let icon = match job.kind {
                FirstJobKind::Clone => IconName::Branch,
                FirstJobKind::New => IconName::Sparkle,
                _ => IconName::Folder,
            };
            let ink = cx.theme().colors.icon;
            work = match mark(job) {
                Some(mark) => work.mark(mark.size(px(work_card::MARK * k))),
                None => work.mark(Icon::new(icon).size(IconSize::Card).color(ink)),
            };
        }
        if !at.listed {
            work = work.body(self.picture(job, time, k, cx));
        }
        let asked = self.asked.iter().find(|asked| asked.id == job.id);
        let stands = asked.map_or_else(|| Standing::Fact(job.fact.clone().into()), |asked| asked.stands.clone());
        let card = JobCard::new(SharedString::from(format!("first-job-{ix}")), work, stands)
            .says(!at.listed || at.card(ix).w > SAYS_FROM)
            .asked(asked.is_some())
            .lit(self.lit == Some(ix))
            .track_focus(self.places[ix].clone())
            .on_hover(cx.listener(move |this, on: &bool, window, cx| {
                match (*on, this.hovered) {
                    (true, _) => this.hovered = Some(ix),
                    (false, Some(was)) if was == ix => this.hovered = None,
                    (false, _) => return,
                }
                this.see(window, cx);
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.press(ix, cx)));
        match asked.and_then(|asked| asked.before.as_ref()) {
            Some((before, turned)) => {
                let crosses = time.told(self.since(Some(*turned), cx).unwrap_or(LONG)).ramp(0., 0.3);
                card.was(before.clone(), crosses)
            }
            None => card,
        }
    }

    /// What can be seen of a job.
    fn picture(&self, job: &FirstJob, time: &Time, k: f32, cx: &App) -> AnyElement {
        let now = self.now.unwrap_or_else(crate::time::now_ms);
        let when = |at: u64| {
            let at = at as f64;
            if now - at < WEEK { crate::time::relative(at, now, crate::time::Direction::Past).short } else { crate::time::date(at, now) }
        };
        let words = |all: &[String]| all.iter().map(|words| words.clone().into()).collect::<Vec<SharedString>>();
        match job.kind {
            FirstJobKind::Changes => {
                let files: Vec<ChangedFile> = job.files.iter().map(|file| ChangedFile { name: file.name.clone().into(), added: file.added, removed: file.removed }).collect();
                work_card::files(&files, time, k, cx)
            }
            FirstJobKind::Folder => work_card::folders(&["Documents".into(), "Desktop".into(), "Downloads".into()], time, k, cx),
            FirstJobKind::Clone => work_card::address("Paste its address", time, k, cx),
            FirstJobKind::New => work_card::ideas(&words(&job.ideas), time, k, cx),
            FirstJobKind::Merge | FirstJobKind::Left | FirstJobKind::Other => {
                let commits: Vec<(SharedString, SharedString)> = job.commits.iter().map(|commit| (commit.words.clone().into(), when(commit.at).into())).collect();
                work_card::commits(&commits, time, k, cx)
            }
        }
    }

    /// Bots of the person's own in another app here, once their own projects and agents are known:
    /// under the cards, where there's room, until a job is asked for.
    fn bots_line(&self, told: &Told, time: &Time, cx: &mut Context<Self>) -> Option<AnyElement> {
        let named = match self.bots.as_slice() {
            [] => return None,
            [one] => one.clone(),
            [before @ .., last] => format!("{} and {last}", before.join(", ")),
        };
        let y = told.at.end() + TO_BOTS;
        let fits = !told.at.listed && y + BOTS + told.at.under() <= title_bar::HEIGHT + f32::from(self.room.height);
        if !fits || !self.jobs().iter().any(|job| job.agent.is_some()) {
            return None;
        }
        let stays = self.since(self.pressed, cx).map_or(1., |since| 1. - time.told(since).ramp(0., 0.2));
        let w = told.at.room.min(800.);
        let line = div()
            .debug_selector(|| "first-jobs-bots".into())
            .w_full()
            .h(px(BOTS))
            .flex()
            .justify_center()
            .items_center()
            .gap(px(3.))
            .text_ui(TypeSize::Small)
            .text_color(cx.theme().colors.text_muted)
            .child(format!("You have bots in {named} on {HERE_IN_WORDS}."))
            .child(Button::new("first-jobs-bring", "Bring Them Over").ghost().size(ButtonSize::Small).on_click(cx.listener(|_, _, _, cx| cx.emit(Asks::BringBots))));
        shows(told.mid - w / 2., y, w, ease_out(time.ramp(0.95, 0.35)) * stays, line)
    }
}

fn looking() -> SharedString {
    format!("I’m looking at your projects on {HERE_IN_WORDS}…").into()
}

fn mark(job: &FirstJob) -> Option<Mark> {
    Mark::of_service(job.service.as_deref()?)
}

/// The folder held over the window, where it's one and nothing else. (Looked at once for each thing
/// held: its disk may be slow to say, and the pointer moves on.)
fn one_folder(paths: &ExternalPaths) -> Option<&Path> {
    thread_local! {
        static LAST: RefCell<Option<(PathBuf, bool)>> = const { RefCell::new(None) };
    }
    let [held] = paths.paths() else { return None };
    let is_folder = LAST.with_borrow_mut(|last| match last {
        Some((path, is_folder)) if path == held => *is_folder,
        _ => last.insert((held.clone(), held.is_dir())).1,
    });
    is_folder.then_some(held.as_path())
}

fn holds_one_folder(held: &dyn std::any::Any, _: &mut Window, _: &mut App) -> bool {
    held.downcast_ref::<ExternalPaths>().is_some_and(|paths| one_folder(paths).is_some())
}

/// Where everything in this window stands.
fn lay(window: &Window, cx: &App) -> Lay {
    let size = window.viewport_size();
    Lay::of(size.width.into(), size.height.into(), TextSize::of(cx).scale())
}

/// It, as the first row of his chat: as tall as what's said since leaves it (`room`), and at least
/// down to its cards. `reach` brings a card into view as the keyboard comes to it.
pub fn row(jobs: &Entity<FirstJobs>, room: Size<Pixels>, reach: OnReach, window: &Window, cx: &mut App) -> Div {
    let places = Jobs::of(lay(window, cx), 0., room.width.into());
    let least = places.end() + places.under() - title_bar::HEIGHT;
    jobs.update(cx, |jobs, _| (jobs.room, jobs.reach) = (room, Some(reach)));
    div().w_full().h(room.height.max(px(least))).child(jobs.clone())
}

impl Render for FirstJobs {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let at = self.at.clone();
        let measures = canvas(move |bounds, _, _| at.set(Some(bounds)), |_, _, _, _| {}).absolute().size_full();
        let root = div().id(ID).debug_selector(|| ID.into()).relative().size_full().child(measures);
        if self.held {
            return root;
        }
        let lay = lay(window, cx);
        let places = Jobs::of(lay, 0., self.room.width.into());
        let time = Time::at(LONG);
        let all = self.draw(Told { at: places, mid: places.mid(), time: time.clone(), tiles: Vec::new() }, window, cx);
        if time.next().is_some() {
            window.request_animation_frame();
        }
        let him = self.him.as_ref().map(|(bot, look)| {
            div().absolute().left(px(places.mid() - lay.head / 2.)).top(px(lay.head_y - lay.head / 2.)).child(bot_face::bot_face(bot, look, px(lay.head)))
        });
        let c = &cx.theme().colors;
        // (What letting go of a folder does: the card it's for shows it.)
        let drop = self.takes_folder().map(|(ix, ..)| {
            let (line, wash) = (c.accent, c.hover);
            places.card(ix).frame().rounded(px(work_card::CORNER)).border_2().border_color(line).bg(wash).invisible()
                .can_drop(holds_one_folder)
                .group_drag_over::<ExternalPaths>(ID, |style| style.visible())
        });
        root.role(gpui::Role::Group)
            .aria_label(self.says())
            .when(drop.is_some(), |d| d.group(ID).can_drop(holds_one_folder).on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.dropped(paths, cx))))
            .child(div().absolute().left_0().top(px(-title_bar::HEIGHT)).w_full().h(px(lay.h)).children(him).children(all).children(drop))
    }
}
