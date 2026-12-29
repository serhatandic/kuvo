//! The one model picker, wherever a model is picked (the composer, a side chat, a bot's settings
//! and New Bot, Settings › Models), laid out in four parts (#975):
//! - down the left, ★ your favourites, then each provider's mark, the one shown marked in blue;
//! - in the middle, "Search models…" over every provider's, the provider's models with ⌘1… on the
//!   first rows, ✓ on the current one, ☆ on a row under the pointer, and "Show more" for the rest;
//!   your accounts with a coding agent switch above its list (#833);
//! - on the right, where a choice takes an effort, "Reasoning": the current model's efforts;
//! - along the bottom, where they apply (the composer's), Standard | Fast for a provider with a fast
//!   mode, and the conversation's permissions.
//!
//! Those signed in on its computer come first; the others stand below a line, dimmed, and over
//! the models of one is its Sign In ([`signed_out`]).
//!
//! At the search's end, a refresh that asks for the list's models again; at the foot, what the
//! person can act on ([`look`]). The picker keeps its height while it's open: the list fills it,
//! and gives up a line's room for that.
//!
//! What it offers, your favourites, the speeds and the modes' words are the box's
//! (`kuvo/models/offered`, `kuvo/models/starred`, `kuvo/models/speed`, the approval's `options`):
//! every client's picker shows the same. What's drawn is worked out once per list ([`Catalog`]),
//! and only the rows in sight are drawn (`uniform_list`), so it opens at once and scrolls through
//! hundreds; what's typed is matched off the UI thread, and a newer search drops the one before it.

mod look;
mod signed_out;

pub use signed_out::SignsIn;

use kuvo_ui::{Raised as _, popover};
use std::{
    ops::Range,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use gpui::{
    AnyElement, App, AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, Hsla, InteractiveElement, IntoElement, KeyBinding, ParentElement, Render, ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, UniformListScrollHandle, Window, actions, div, prelude::FluentBuilder as _, px, uniform_list,
};
use kuvo_box::{
    approval::{Approval, Shown as ApprovalShown},
    client::BoxClient,
    models::{Needs, Offered, OfferedFor, OfferedModel, ProviderGroup, Side, Speed, Starred, effort_title},
    typed::ModelRef,
};
use kuvo_ui::{
    Button, ButtonSize, PickerItem, PickerList,
    picker::{self, picker_header},
    icon::{Icon, IconName, IconSize},
    text_field::{TextField, TextFieldEvent},
    theme::{
        APCA_BODY, APCA_FAINT, APCA_MUTED, ActiveTheme, StyledType, TypeSize,
        ensure_minimum_contrast, radius, scaled, space,
    },
};

actions!(model_picker, [Next, Previous, ToReasoning, ToModels, Pick, Close, NextRail, PreviousRail, LookAgain, Row1, Row2, Row3, Row4, Row5, Row6, Row7, Row8, Row9]);

const CONTEXT: &str = "ModelPicker";

/// The picker's keys, ahead of its search field's own while it has the keyboard.
pub fn bind_keys(cx: &mut App) {
    let within = format!("{CONTEXT} > {}", kuvo_ui::text_field::CONTEXT);
    for context in [CONTEXT, within.as_str()] {
        let c = Some(context);
        cx.bind_keys([
            KeyBinding::new("down", Next, c),
            KeyBinding::new("up", Previous, c),
            KeyBinding::new("enter", Pick, c),
            KeyBinding::new("right", ToReasoning, c),
            KeyBinding::new("left", ToModels, c),
            KeyBinding::new("escape", Close, c),
            KeyBinding::new("alt-down", NextRail, c),
            KeyBinding::new("alt-up", PreviousRail, c),
            KeyBinding::new("cmd-r", LookAgain, c),
            KeyBinding::new("cmd-1", Row1, c),
            KeyBinding::new("cmd-2", Row2, c),
            KeyBinding::new("cmd-3", Row3, c),
            KeyBinding::new("cmd-4", Row4, c),
            KeyBinding::new("cmd-5", Row5, c),
            KeyBinding::new("cmd-6", Row6, c),
            KeyBinding::new("cmd-7", Row7, c),
            KeyBinding::new("cmd-8", Row8, c),
            KeyBinding::new("cmd-9", Row9, c),
        ]);
    }
}

/// The rail's width, the models' column's, and Reasoning's.
const RAIL: f32 = 52.;
const MIDDLE: f32 = 320.;
const RIGHT: f32 = 188.;
/// The picker's width without Reasoning (a setting that takes no effort).
pub const WIDTH: f32 = RAIL + MIDDLE;
/// A row's height: a model on one line, its provider's mark ahead of it (a picker's row,
/// `kuvo_ui::picker::PICKER_ROW`).
const ROW: f32 = 30.;
/// How many rows show before the list scrolls.
const MOST_ROWS: usize = 8;
/// How many of a provider's models show before "Show more".
const FIRST: usize = 7;
/// How many rows have a ⌘ number.
const NUMBERED: usize = 9;
/// The bottom bar's height.
const BAR: f32 = 44.;
/// How many accounts the switch's list has before it offers a filter.
const FILTERED: usize = 7;
/// An account's row in the switch's list, and how many show before it scrolls.
const ACCOUNT_ROW: f32 = 30.;
const MOST_ACCOUNTS: usize = 7;

// MARK: What it offers

#[derive(Clone)]
pub enum RefreshModels {
    Offered { folder: Option<String>, session: Option<String>, side: Option<Side> },
    Defaults,
}

/// A model as the picker draws it, worked out once per list.
#[derive(Clone, Debug)]
pub struct Entry {
    pub reference: ModelRef,
    pub name: SharedString,
    /// Where it's from: its provider (with its account's label), and "Free" for one that needs no
    /// account.
    pub line: SharedString,
    /// What a row says after its name, where its mark alone doesn't say where it's from: its
    /// account ("Work · Max") where its agent has two or more, its provider where its mark is
    /// shared (OpenCode Zen and Go), "Free".
    pub detail: Option<SharedString>,
    /// It's under its rail's account switch (two or more accounts), which names its account.
    pub switched: bool,
    pub provider: SharedString,
    /// It's a coding agent's, not one OpenCode lists.
    pub agent: bool,
    /// Its place in the rail.
    pub rail: usize,
    /// Its name where its agent is said beside it or over it: "Claude Opus 5.5" for Antigravity's
    /// "Claude Opus 5.5 (Antigravity)".
    pub own_name: SharedString,
    /// The sign-in it waits for, by its place in [`Catalog::needs`]; none where it runs.
    pub waits: Option<usize>,
    pub efforts: Vec<String>,
    /// The speeds it runs at besides Standard, as the box offers them.
    pub speeds: Vec<Speed>,
    aliases: Vec<String>,
    /// Its name, and the rest it's found by (its id, its provider), lowercased for search.
    name_key: String,
    rest_key: String,
}

impl Entry {
    /// Whether it's `model`: the same provider, and its id or one it's known by.
    pub fn is(&self, provider: &str, id: &str) -> bool {
        self.reference.provider_id == provider && (self.reference.id == id || self.aliases.iter().any(|alias| alias == id))
    }

    fn starred(&self) -> Starred {
        Starred { provider_id: self.reference.provider_id.clone(), id: self.reference.id.clone() }
    }
}

/// A provider in the strip, optionally under a group the computer names.
#[derive(Clone, Debug)]
pub struct RailEntry {
    pub group: Option<ProviderGroup>,
    pub id: SharedString,
    pub name: SharedString,
    pub mark: Option<&'static str>,
    pub color: Option<Hsla>,
    /// Your accounts with its coding agent, in the box's order, where there are two or more: its
    /// list shows one at a time, switched between above it.
    pub accounts: Vec<AccountChoice>,
    /// None of its models runs there until it's signed in to.
    pub signed_out: bool,
}

/// One of your accounts with a coding agent, as the box names it (`models.offered.accounts`).
#[derive(Clone, Debug, PartialEq)]
pub struct AccountChoice {
    /// Its provider (`claude-code@w0rk`): its models', and what a model picked under it runs on.
    pub provider: SharedString,
    /// The box's whole name for it, its plan in it ("Claude Code · Max · sam@studio.example").
    pub name: SharedString,
    /// The same without its agent, for beside its agent's mark ("Max · sam@studio.example"); the
    /// whole name from a box that offers none.
    pub short: SharedString,
}

impl AccountChoice {
    /// As it's said where its agent isn't: the box's whole name.
    pub fn line(&self) -> String {
        self.name.to_string()
    }
}

/// The rail a provider is listed under, as `Catalog::new` groups a provider's models.
fn rail_id_for(provider: &str) -> String {
    kuvo_ui::icon::provider_mark(provider).map_or_else(|| provider.to_owned(), |(group, _)| group.to_owned())
}

/// What the picker says in an agent's section while only its usual aliases are listed, worded
/// from the box's state code.
fn catalog_state_words(agent: &str, state: &str) -> SharedString {
    match state {
        "reading" => format!("Reading {agent}’s models…").into(),
        "notRead" => format!("{agent} hasn’t listed its models here yet.").into(),
        "timedOut" => format!("{agent} didn’t answer about its models in time. Try again, or update it.").into(),
        "unreadable" => format!("{agent} didn’t list its models. Update {agent}, or sign in again.").into(),
        _ => format!("{agent} didn’t list its models.").into(),
    }
}

/// A choice ahead of the models where a setting can be left to something else ("The engine's
/// choice", "Same as the conversation").
#[derive(Clone, Debug)]
pub struct Unset {
    pub title: SharedString,
    pub line: SharedString,
    /// Whether it's what's set now.
    pub chosen: bool,
}

/// What a picker offers, in the box's order, and the rail of their providers.
#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub rails: Vec<RailEntry>,
    pub unset: Vec<Unset>,
    /// What the models that don't run there yet wait for.
    pub needs: Vec<Needs>,
    /// No agent is signed in there, and none is used anywhere: there's nothing to list.
    pub nobody: bool,
    /// The speed picked for each provider on its box (`models.speed`; none: Standard).
    pub speeds: std::collections::HashMap<String, String>,
}

impl Catalog {
    /// The models offered that `keep` keeps (and a picker shows: none retiring or hidden), in the
    /// box's order.
    pub fn new(offered: &Offered, keep: impl Fn(&OfferedModel) -> bool) -> Catalog {
        let mut catalog = Catalog { needs: offered.to_sign_in.iter().map(|to| to.needs.clone()).collect(), ..Catalog::default() };
        // (Those that run there first, so their rails stand over the signed-out ones.)
        let all = offered.models.iter().map(|model| (None, model)).chain(offered.waiting().map(|(at, model)| (Some(at), model)));
        for (waits, model) in all.filter(|(_, model)| model.is_offered() && keep(model)) {
            let provider = offered.providers.iter().find(|each| waits.is_none() && each.id == model.provider_id);
            // (One to sign in to first isn't among those that run here.)
            let needs = waits.map(|at| &offered.to_sign_in[at].needs);
            let name = provider.map(|each| each.name.clone()).or_else(|| needs.map(|needs| needs.account.name.clone())).unwrap_or_else(|| model.provider_id.clone());
            let group = provider.and_then(|each| each.group.as_ref());
            let mark = kuvo_ui::icon::provider_mark(&model.provider_id);
            // A grouped provider has its own heading even when it shares a mark (Zen and Go).
            let id = match (group, mark) {
                (None, Some((service, _))) => service,
                _ => model.provider_id.as_str(),
            };
            let account = provider.and_then(|each| each.account.as_ref());
            let (id, at) = match waits {
                None => (id.to_owned(), catalog.rails.iter().position(|rail| rail.id.as_ref() == id)),
                Some(waits) => catalog.rail_to_sign_in(id, waits, model),
            };
            let rail = match at {
                Some(at) => at,
                None => {
                    // (A coding agent's rail is its agent's, not its first account's.)
                    let rail_name = account.map(|account| account.agent_name.as_str()).or_else(|| needs.map(|needs| needs.account.program())).unwrap_or(&name).to_owned();
                    catalog.rails.push(RailEntry {
                        group: group.cloned(),
                        id: id.into(),
                        name: rail_name.into(),
                        mark: mark.map(|(_, path)| path),
                        color: kuvo_ui::icon::provider_mark_color(&model.provider_id),
                        accounts: Vec::new(),
                        signed_out: waits.is_some(),
                    });
                    catalog.rails.len() - 1
                }
            };
            let mut line = group.map_or_else(|| provider.map_or(name, kuvo_box::models::Provider::named), |group| group.heading.clone());
            if model.free {
                line.push_str(" · Free");
            }
            let account = account
                .map(|account| (&account.name, account.short_name.as_ref().filter(|short| !short.is_empty()).unwrap_or(&account.name).as_str()))
                .or_else(|| needs.filter(|_| model.side == Side::Agents).map(|needs| (&needs.account.name, needs.account.short())));
            if let Some((name, short)) = account {
                let accounts = &mut catalog.rails[rail].accounts;
                if !accounts.iter().any(|each| each.provider.as_ref() == model.provider_id) {
                    accounts.push(AccountChoice { provider: model.provider_id.clone().into(), name: name.clone().into(), short: short.to_owned().into() });
                }
            }
            catalog.entries.push(Entry {
                reference: model.reference(),
                name_key: model.name.to_lowercase(),
                own_name: model.name.clone().into(),
                name: model.name.clone().into(),
                line: line.into(),
                detail: None,
                waits,
                switched: false,
                provider: model.provider_id.clone().into(),
                agent: model.side == Side::Agents,
                rail,
                efforts: model.efforts.clone(),
                speeds: model.speeds.clone(),
                aliases: model.aliases.clone(),
                rest_key: String::new(),
            });
        }
        // A rail with two or more accounts switches between them: each of its models says which
        // account it's on wherever it's shown with others' (a search, Starred), and its agent's
        // name under the switch. One with a single account is as it was.
        for rail in &mut catalog.rails {
            if rail.accounts.len() < 2 {
                rail.accounts.clear();
            }
        }
        // (Whether a rail's mark stands for more than one provider: OpenCode Zen and Go.)
        let shared: Vec<bool> = (0..catalog.rails.len()).map(|rail| {
            let mut providers = catalog.entries.iter().filter(|entry| entry.rail == rail).map(|entry| entry.provider.clone());
            let first = providers.next();
            providers.any(|each| Some(&each) != first.as_ref())
        }).collect();
        for entry in &mut catalog.entries {
            let rail = &catalog.rails[entry.rail];
            let free = offered.models.iter().any(|model| model.free && model.provider_id == entry.provider.as_ref() && model.id == entry.reference.id);
            let mut detail = None;
            if let Some(account) = rail.accounts.iter().find(|each| each.provider == entry.provider) {
                entry.line = account.line().into();
                entry.switched = true;
                // (Beside its agent's mark: the short name.)
                detail = Some(account.short.to_string());
            } else if shared[entry.rail] {
                let provider = offered.providers.iter().find(|each| each.id == entry.provider.as_ref());
                detail = Some(provider.map_or_else(|| entry.provider.to_string(), kuvo_box::models::Provider::named));
            }
            if free {
                detail = Some(detail.map_or_else(|| "Free".to_owned(), |detail| format!("{detail} · Free")));
            }
            entry.detail = detail.map(Into::into);
            if let Some(own) = entry.name.strip_suffix(&format!(" ({})", rail.name)) {
                entry.own_name = own.to_owned().into();
            }
            let model = &entry.reference;
            entry.rest_key = format!("{} {} {} {}", model.id, model.provider_id, entry.line, entry.aliases.join(" ")).to_lowercase();
        }
        catalog.nobody = offered.nobody && catalog.entries.is_empty();
        catalog.speeds = offered.providers.iter().filter_map(|each| Some((each.id.clone(), each.speed.clone()?))).collect();
        catalog
    }

    /// The rail of a model that waits for the sign-in `waits`: its id, and its place where it's
    /// there already. Another account of an agent's is under that agent's switch; anything else to
    /// sign in to has a rail of its own, also where it shares its mark with one that runs.
    fn rail_to_sign_in(&self, id: &str, waits: usize, model: &OfferedModel) -> (String, Option<usize>) {
        if let Some(own) = self.entries.iter().find(|entry| entry.waits == Some(waits)) {
            return (self.rails[own.rail].id.to_string(), Some(own.rail));
        }
        let at = self.rails.iter().position(|rail| rail.id.as_ref() == id);
        match at {
            Some(at) if model.side == Side::Agents && !self.rails[at].accounts.is_empty() => (id.to_owned(), Some(at)),
            Some(_) => {
                let taken = |id: &str| self.rails.iter().any(|rail| rail.id.as_ref() == id);
                (if taken(&model.provider_id) { format!("{}-signed-out", model.provider_id) } else { model.provider_id.clone() }, None)
            }
            None => (id.to_owned(), None),
        }
    }

    /// With one more choice ahead of the models, for a setting that can be left to something else.
    pub fn with_unset(mut self, title: impl Into<SharedString>, line: impl Into<SharedString>, chosen: bool) -> Catalog {
        self.unset.push(Unset { title: title.into(), line: line.into(), chosen });
        self
    }

    /// Where `model` is among them.
    pub fn position(&self, model: &ModelRef) -> Option<usize> {
        self.entries.iter().position(|entry| entry.is(&model.provider_id, &model.id))
    }
}

/// The models matching `query`, best first: every word of it must be found, in the name (the
/// letters in order, as a fuzzy finder does: "cop" finds "Claude Opus") or as written in where
/// it's from (its id, its provider). A match in the name, from a word's start, and the letters
/// together come first, and those that run ahead of those to sign in to; the box's order otherwise. `None` once `cancel` is set (a newer search).
pub fn matching(catalog: &Catalog, query: &str, cancel: &AtomicBool) -> Option<Vec<usize>> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Some((0..catalog.entries.len()).collect());
    }
    let mut found: Vec<(bool, bool, i64, usize)> = Vec::new();
    for (ix, entry) in catalog.entries.iter().enumerate() {
        if ix % 64 == 0 && cancel.load(Ordering::Relaxed) {
            return None;
        }
        let mut total = 0;
        let mut all = true;
        for word in &words {
            match word_score(&entry.name_key, &entry.rest_key, word) {
                Some(score) => total += score,
                None => {
                    all = false;
                    break;
                }
            }
        }
        if all {
            // (As written in its name, for every word: those come before any other find, and among
            // each kind those that run before those to sign in to.)
            let named = total >= 600 * words.len() as i64;
            found.push((!named, entry.waits.is_some(), -total, ix));
        }
    }
    found.sort_unstable();
    Some(found.into_iter().map(|(.., ix)| ix).collect())
}

/// How well `word` is found in a model's name, or in the rest it's found by; none where it isn't.
fn word_score(name: &str, rest: &str, word: &str) -> Option<i64> {
    let starts_word = |text: &str, at: usize| at == 0 || text[..at].chars().next_back().is_some_and(|c| !c.is_alphanumeric());
    if let Some(at) = name.find(word) {
        let start = name.match_indices(word).find(|(at, _)| starts_word(name, *at)).map(|(at, _)| at);
        return Some(match start {
            Some(0) => 1000,
            Some(_) => 900,
            None => 700 - at.min(50) as i64,
        });
    }
    if let Some(score) = in_order(name, word) {
        return Some(300 + score);
    }
    if let Some(at) = rest.find(word) {
        return Some(if starts_word(rest, at) { 200 } else { 100 });
    }
    None
}

/// `word`'s letters found in order in `text`: more for letters together and at words' starts.
fn in_order(text: &str, word: &str) -> Option<i64> {
    let chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    let mut score = 0i64;
    let mut last: Option<usize> = None;
    for wanted in word.chars() {
        let found = (at..chars.len()).find(|&ix| chars[ix] == wanted)?;
        if last.is_some_and(|last| last + 1 == found) {
            score += 8;
        }
        if found == 0 || !chars[found - 1].is_alphanumeric() {
            score += 10;
        }
        score -= (found - at).min(10) as i64;
        last = Some(found);
        at = found + 1;
    }
    Some(score)
}

// MARK: The picker

/// What's picked: a model, or the choice ahead of them.
pub type OnEffort = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;
pub type OnPick = Rc<dyn Fn(Option<ModelRef>, &mut Window, &mut App)>;
pub type OnUnset = Rc<dyn Fn(usize, &mut Window, &mut App)>;
/// An action a notice in the picker offers (Sign In).
pub type OnAction = Rc<dyn Fn(&mut Window, &mut App)>;
/// Your starred models, as they are now.
pub type OnStarred = Rc<dyn Fn(Vec<Starred>, &mut App)>;
/// A mode picked in the permissions.
pub type OnApproval = Rc<dyn Fn(Approval, &mut Window, &mut App)>;

/// Reasoning, on the right, where the choice takes an effort: what picking one does, and whether
/// it can be left to the model ("Default", a bot's).
#[derive(Clone)]
pub struct Reasoning {
    pub on_effort: OnEffort,
    pub default: bool,
}

/// Settings uses the computer's own choices even when the default model is automatic.
pub(crate) struct SessionDefaults {
    pub levels: Vec<(String, String)>,
    pub thinking: String,
}

/// The conversation's permissions, at the bottom's right (the composer's): its mode as its box
/// shows it, and what picking one does.
#[derive(Clone)]
pub struct Permissions {
    pub shown: ApprovalShown,
    pub pick: OnApproval,
}

/// Which list shows when nothing's typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Starred,
    Rail(usize),
}

/// One of the list's rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    /// A choice ahead of the models, by its place among them.
    Unset(usize),
    Model(usize),
    /// "Show more": the rest of the provider's.
    More,
}

pub struct ModelPicker {
    catalog: Arc<Catalog>,
    /// Your starred models, in the order starred; `None` where the box keeps none.
    starred: Option<Vec<Starred>>,
    current: Option<ModelRef>,
    /// Where a star is kept (none: a picker that can't keep one).
    client: Option<BoxClient>,
    field: Entity<TextField>,
    query: String,
    shown: Shown,
    rows: Vec<Row>,
    selected: Option<usize>,
    effort_highlight: Option<usize>,
    defaults: Option<SessionDefaults>,
    // Save an existing conversation or bot in one request when the picker
    // closes, so two rapid picks can't race or lose the second change.
    save_together: bool,
    pending_model: Option<ModelRef>,
    scroll: UniformListScrollHandle,
    /// The providers whose every model shows ("Show more"), by rail id.
    expanded: std::collections::HashSet<SharedString>,
    /// A search on its way, dropped (and stopped, `cancel`) as a newer one starts.
    searching: Option<Task<()>>,
    model_events: Vec<Task<()>>,
    on_models_changed: Option<Rc<dyn Fn(&mut Context<Self>)>>,
    /// How its lists stand, from a box that looks for new models.
    look: Option<look::Looking>,
    cancel: Arc<AtomicBool>,
    /// Return (or a ⌘ number: which row) was pressed before the search was found: that row of what
    /// it finds is picked.
    pick_when_found: Option<usize>,
    /// Said instead of the list: why nothing can be picked now ("Finding where this conversation
    /// runs…").
    notice: Option<SharedString>,
    /// Asks again for what the notice says failed.
    notice_retry: Option<OnAction>,
    /// Said under the list (models this app can't put the conversation on yet).
    note: Option<SharedString>,
    catalog_note: Option<SharedString>,
    /// A star or a speed the box couldn't keep, and why.
    problem: Option<SharedString>,
    /// The conversation's model where it can't run here, over the list: why, in its box's words,
    /// and what it offers doing about it ("Sign In").
    unavailable: Option<(SharedString, Option<(SharedString, OnAction)>)>,
    /// Coding agents whose models are only their usual aliases yet, by provider, with the box's
    /// state code for why.
    catalog_states: Vec<(SharedString, SharedString)>,
    height: f32,
    /// The account each rail with an account switch shows, by rail id (none chosen: the current
    /// model's, else the first).
    accounts: std::collections::HashMap<SharedString, SharedString>,
    /// The account switch's list is open, with this one highlighted; its filter (from
    /// `FILTERED` accounts up), and what's typed in it.
    accounts_open: bool,
    account_highlight: usize,
    account_filter: Entity<TextField>,
    account_query: String,
    on_pick: OnPick,
    /// Told which choice ahead of the models was picked, where there are several (else `on_pick`).
    on_unset: Option<OnUnset>,
    unset: Option<usize>,
    reasoning: Option<Reasoning>,
    on_starred: Option<OnStarred>,
    /// The side its conversation runs on, where its box's list isn't for it (`scoped`: one read
    /// for no conversation lists both sides): only that side's are listed.
    side: Option<Side>,
    /// Standard | Fast shows, where the current model has a speed.
    speed: bool,
    /// The speed picked here for each provider since it opened (`None`: Standard), shown at once.
    speeds: std::collections::HashMap<String, Option<String>>,
    speed_sending: Option<Task<()>>,
    permissions: Option<Permissions>,
    permissions_open: bool,
    /// Star changes waiting to go to the box, one at a time in the order made; the one on its
    /// way; and the stars as the box last said them.
    star_queue: std::collections::VecDeque<(Vec<Starred>, bool)>,
    star_sending: Option<Task<()>>,
    box_starred: Vec<Starred>,
    /// Where its models are signed in to (none: a picker that lists only those that run).
    signs_in: Option<SignsIn>,
    sign_in: Option<signed_out::Line>,
    /// What its box last offered, for a picker that reads for itself.
    offered: Option<Offered>,
    rail_scroll: gpui::ScrollHandle,
    /// The rail's shown one is to come into sight.
    reveals_rail: bool,
    _field: Subscription,
    _account_filter: Subscription,
}

impl EventEmitter<DismissEvent> for ModelPicker {}

impl Focusable for ModelPicker {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

/// How many rows the list is tall for `catalog`.
fn list_rows(catalog: &Catalog) -> usize {
    (catalog.entries.len() + catalog.unset.len()).clamp(3, MOST_ROWS)
}

impl ModelPicker {
    /// A picker of what `catalog` offers, `current` marked (and its provider's list shown first),
    /// your stars as the box said them (`None`: it keeps none), kept through `client`.
    pub fn new(catalog: Arc<Catalog>, starred: Option<Vec<Starred>>, current: Option<ModelRef>, client: Option<BoxClient>, on_pick: OnPick, window: &mut Window, cx: &mut Context<Self>) -> ModelPicker {
        let field = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Search models…"));
        let subscription = cx.subscribe_in(&field, window, |this: &mut ModelPicker, field, event: &TextFieldEvent, window, cx| {
            if let TextFieldEvent::Changed = event {
                let query = field.read(cx).text().to_owned();
                this.search(query, window, cx);
            }
        });
        let account_filter = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Filter accounts…"));
        let filter_subscription = cx.subscribe_in(&account_filter, window, |this: &mut ModelPicker, field, event: &TextFieldEvent, _, cx| {
            if let TextFieldEvent::Changed = event {
                this.account_query = field.read(cx).text().to_owned();
                this.account_highlight = 0;
                cx.notify();
            }
        });
        let starred = starred.filter(|_| client.is_some());
        // Its list first: the current model's provider, else your starred ones, else the first.
        let at = current.as_ref().and_then(|current| catalog.position(current));
        let shown = match at {
            Some(at) => Shown::Rail(catalog.entries[at].rail),
            None if starred.as_ref().is_some_and(|starred| !starred.is_empty()) => Shown::Starred,
            None if catalog.rails.is_empty() && starred.is_some() => Shown::Starred,
            None => Shown::Rail(0),
        };
        let unset = catalog.unset.iter().position(|each| each.chosen);
        let mut picker = ModelPicker {
            height: list_rows(&catalog) as f32 * ROW + 8.,
            catalog,
            starred,
            current,
            client,
            field,
            query: String::new(),
            shown,
            rows: Vec::new(),
            selected: None,
            effort_highlight: None,
            defaults: None,
            save_together: false,
            pending_model: None,
            scroll: UniformListScrollHandle::new(),
            expanded: Default::default(),
            searching: None,
            model_events: Vec::new(),
            on_models_changed: None,
            look: None,
            cancel: Arc::new(AtomicBool::new(false)),
            pick_when_found: None,
            notice: None,
            notice_retry: None,
            note: None,
            catalog_note: None,
            problem: None,
            unavailable: None,
            catalog_states: Vec::new(),
            on_pick,
            on_unset: None,
            unset,
            reasoning: None,
            on_starred: None,
            side: None,
            speed: false,
            speeds: Default::default(),
            speed_sending: None,
            permissions: None,
            permissions_open: false,
            star_queue: Default::default(),
            star_sending: None,
            box_starred: Vec::new(),
            accounts: Default::default(),
            accounts_open: false,
            account_highlight: 0,
            account_filter,
            account_query: String::new(),
            signs_in: None,
            sign_in: None,
            offered: None,
            rail_scroll: gpui::ScrollHandle::new(),
            reveals_rail: true,
            _field: subscription,
            _account_filter: filter_subscription,
        };
        if let Some(entry) = at.map(|at| &picker.catalog.entries[at]) {
            let rail = &picker.catalog.rails[entry.rail];
            // Its account's list, where the current model is on one of several.
            if rail.accounts.iter().any(|each| each.provider == entry.provider) {
                picker.accounts.insert(rail.id.clone(), entry.provider.clone());
            }
            // And every one of its provider's, where it's past the first few.
            let before = picker.catalog.entries[..at.unwrap_or(0)].iter().filter(|each| each.rail == entry.rail && (!each.switched || each.provider == entry.provider)).count();
            if before >= FIRST {
                picker.expanded.insert(rail.id.clone());
            }
        }
        picker.box_starred = picker.starred.clone().unwrap_or_default();
        picker.show_list();
        // The current one highlighted, in sight.
        let current_row = picker.rows.iter().position(|row| matches!(row, Row::Model(ix) if Some(*ix) == at));
        picker.selected = current_row.or(picker.unset).or(if picker.rows.is_empty() { None } else { Some(0) });
        if let Some(row) = picker.selected {
            picker.scroll_to(row, ScrollStrategy::Nearest);
        }
        picker.follow_look(cx);
        picker
    }

    pub(crate) fn on_unset(mut self, on_unset: OnUnset) -> Self {
        self.on_unset = Some(on_unset);
        self
    }

    /// How many of the rows are choices ahead of the models: they're no provider's, so they stand
    /// over its heading, and stay as its list scrolls.
    fn ahead(&self) -> usize {
        self.rows.iter().take_while(|row| matches!(row, Row::Unset(_))).count()
    }

    fn scroll_to(&self, row: usize, strategy: ScrollStrategy) {
        if let Some(row) = row.checked_sub(self.ahead()) {
            self.scroll.scroll_to_item(row, strategy);
        }
    }

    pub(crate) fn save_together(mut self, together: bool) -> Self {
        self.save_together = together;
        self
    }

    pub(crate) fn set_defaults(&mut self, defaults: SessionDefaults) {
        let changed = self.defaults.as_ref().is_none_or(|old| old.levels != defaults.levels || old.thinking != defaults.thinking);
        self.defaults = Some(defaults);
        if changed && self.effort_highlight.is_some() {
            self.highlight_effort();
        }
    }

    /// Reasoning on the right: the current model's efforts, `on_effort` told the one picked
    /// (`default`: "Default", leaving it to the model, ahead of them).
    pub fn reasoning(mut self, on_effort: Option<OnEffort>, default: bool) -> Self {
        self.reasoning = on_effort.map(|on_effort| Reasoning { on_effort, default });
        self
    }

    /// Standard | Fast at the bottom's left, where the current model's provider has a fast mode
    /// (the composer's and a side chat's: the speed is the box's, for that provider).
    pub fn with_speed(mut self) -> Self {
        self.speed = true;
        self
    }

    /// The conversation's permissions at the bottom's right (the composer's).
    pub fn permissions(mut self, permissions: Option<Permissions>) -> Self {
        self.permissions = permissions;
        self
    }

    /// Re-read on opening, and when the box confirms a changed catalog.
    pub fn refresh_when_opened(mut self, before: Option<Offered>, scope: RefreshModels, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let Some(client) = self.client.clone() else { return self };
        self.side = match &scope { RefreshModels::Offered { side, .. } => *side, RefreshModels::Defaults => None };
        self.catalog_states = before.as_ref().map(Offered::catalog_states).unwrap_or_default().into_iter().map(|(provider, state)| (provider.into(), state.into())).collect();
        self.catalog_note = before.as_ref().and_then(|offered| offered.note.clone()).map(Into::into);
        self.offered = before;
        let wanted = self.current.clone();
        let follow = client.streams().then(|| client.follow_model_changes());
        self.model_events.push(cx.spawn_in(window, async move |this, cx| {
            let (mut refresh, mut sign_ins) = (true, true);
            let mut wait = std::time::Duration::from_secs(1);
            loop {
                let (client, wanted, scope) = (client.clone(), wanted.clone(), scope.clone());
                let offered = cx.background_executor().spawn(async move {
                    match scope {
                        // (Those to sign in to: once each time it opens.)
                        RefreshModels::Offered { folder, session, .. } => client.models_offered(OfferedFor { wanted: wanted.as_ref(), folder: folder.as_deref(), session: session.as_deref(), side: None, refresh, sign_ins }),
                        RefreshModels::Defaults => client.models_for_defaults(refresh),
                    }.unwrap_or_default()
                }).await;
                let complete = offered.is_whole();
                let Ok(taken) = this.update_in(cx, |this, window, cx| this.take_read(offered, window, cx)) else { break };
                (refresh, sign_ins) = (false, !taken);
                if sign_ins {
                    continue;
                }
                match &follow {
                    None => {
                        // Direct SSH has no model event stream. Re-read while the picker is open.
                        let delay = if complete { std::time::Duration::from_secs(30) } else { wait };
                        cx.background_executor().timer(delay).await;
                        wait = if complete { std::time::Duration::from_secs(1) } else { (wait * 2).min(std::time::Duration::from_secs(30)) };
                    }
                    Some(follow) if complete => {
                        wait = std::time::Duration::from_secs(1);
                        if follow.updates().recv().await.is_err() { break; }
                    }
                    Some(follow) => {
                        // A temporarily unavailable agent may need another read before it can send
                        // its model-change event. A complete catalog only waits for events.
                        let mut changed = std::pin::pin!(follow.updates().recv());
                        let mut timer = std::pin::pin!(cx.background_executor().timer(wait));
                        let again = std::future::poll_fn(|cx| {
                            use std::{future::Future, task::Poll};
                            if let Poll::Ready(received) = changed.as_mut().poll(cx) {
                                Poll::Ready(received.is_ok())
                            } else if timer.as_mut().poll(cx).is_ready() {
                                Poll::Ready(true)
                            } else {
                                Poll::Pending
                            }
                        }).await;
                        if !again { break; }
                        wait = (wait * 2).min(std::time::Duration::from_secs(30));
                    }
                }
            }
        }));
        self
    }

    /// What its box offers now, as it was read for this picker; not taken where one that ran is
    /// gone from it: that's to be read with those to sign in to.
    fn take_read(&mut self, mut offered: Offered, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some(before) = &self.offered {
            if before.with_sign_ins && !offered.with_sign_ins && offered.lost_one_of(before) {
                return false;
            }
            offered.keep_sign_ins_of(before);
        }
        if self.offered.as_ref() != Some(&offered) {
            self.offered = Some(offered.clone());
            self.take_offered(offered, window, cx);
        }
        true
    }

    fn take_offered(&mut self, offered: Offered, window: &mut Window, cx: &mut Context<Self>) {
        let side = self.side;
        self.catalog_states = offered.catalog_states().into_iter().map(|(provider, state)| (provider.into(), state.into())).collect();
        self.catalog_note = offered.note.clone().map(Into::into);
        let mut catalog = Catalog::new(&offered, |model| offered.scoped || side.is_none_or(|side| model.side == side));
        catalog.unset = self.catalog.unset.clone();
        self.replace_catalog(catalog, window, cx);
    }

    /// A picker with a live composer asks again when the box says its catalog changed.
    pub fn follow_models(mut self, on_change: impl Fn(&mut Context<Self>) + 'static, cx: &mut Context<Self>) -> Self {
        self.on_models_changed = Some(Rc::new(on_change));
        self.watch_models(cx);
        self
    }

    /// A covered composer keeps its open menu and selection, but releases the feeds
    /// that refresh the list and the status under it.
    pub(crate) fn composer_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if !shown {
            self.model_events.clear();
        } else if self.model_events.is_empty() {
            self.follow_look(cx);
            self.watch_models(cx);
        }
    }

    fn watch_models(&mut self, cx: &mut Context<Self>) {
        let Some(on_change) = self.on_models_changed.clone() else { return };
        let Some(client) = self.client.as_ref().filter(|client| client.streams()) else { return };
        let follow = client.follow_model_changes();
        self.model_events.push(cx.spawn(async move |this, cx| {
            while follow.updates().recv().await.is_ok() {
                if this.update(cx, |_, cx| on_change(cx)).is_err() { break; }
            }
        }));
    }

    pub(crate) fn replace_catalog(&mut self, catalog: Catalog, window: &mut Window, cx: &mut Context<Self>) {
        self.follow_catalog_rail(&catalog);
        self.height = list_rows(&catalog) as f32 * ROW + 8.;
        self.catalog = Arc::new(catalog);
        self.rows.clear();
        self.run_search(self.query.clone(), window, cx);
    }

    fn follow_catalog_rail(&mut self, catalog: &Catalog) {
        if self.catalog.rails.is_empty() && !catalog.rails.is_empty() {
            // An empty picker opened on Starred even when there were no stars.
            let current = self.current.as_ref().and_then(|current| catalog.position(current));
            self.shown = Shown::Rail(current.map_or(0, |at| catalog.entries[at].rail));
        } else if let Shown::Rail(at) = self.shown {
            let rail = self.catalog.rails.get(at);
            // (By whose models it shows: signed in to meanwhile, those are in another place, and
            // may be under another rail's switch.)
            let shown = self.account_shown(at).map(|account| account.provider.clone()).or_else(|| self.catalog.entries.iter().find(|entry| entry.rail == at).map(|entry| entry.provider.clone()));
            let has = |rail: usize| catalog.entries.iter().any(|entry| entry.rail == rail && Some(&entry.provider) == shown.as_ref());
            let same = rail.and_then(|rail| catalog.rails.iter().position(|entry| entry.id == rail.id));
            let to = same.filter(|rail| has(*rail)).or_else(|| (0..catalog.rails.len()).find(|rail| has(*rail))).or(same).unwrap_or(0);
            if let (Some(rail), Some(shown)) = (catalog.rails.get(to), shown) && rail.accounts.iter().any(|account| account.provider == shown) {
                self.accounts.insert(rail.id.clone(), shown);
            }
            self.reveals_rail |= to != at;
            self.shown = Shown::Rail(to);
        }
    }

    /// Told each time a star changes, with your starred models as they are now.
    pub fn on_starred(mut self, on_starred: OnStarred) -> Self {
        self.on_starred = Some(on_starred);
        self
    }

    /// Over the list: the conversation's model can't run here, why (its box's words), and what's
    /// offered doing about it.
    pub fn unavailable(mut self, unavailable: Option<(SharedString, Option<(SharedString, OnAction)>)>) -> Self {
        self.unavailable = unavailable;
        self
    }

    /// Why an agent's models are only its usual aliases yet, by provider (`state` codes from
    /// the box). Older boxes omit it.
    pub fn catalog_states(mut self, states: Vec<(String, String)>) -> Self {
        self.catalog_states = states.into_iter().map(|(provider, state)| (provider.into(), state.into())).collect();
        self
    }

    pub fn set_catalog_states(&mut self, states: Vec<(String, String)>, cx: &mut Context<Self>) {
        let states: Vec<(SharedString, SharedString)> = states.into_iter().map(|(provider, state)| (provider.into(), state.into())).collect();
        if self.catalog_states != states {
            self.catalog_states = states;
            cx.notify();
        }
    }

    /// The state code shown in the current rail's section (tests).
    pub fn catalog_state_shown(&self) -> Option<&str> {
        self.shown_catalog_state().map(|(_, state)| state)
    }

    /// Why the shown rail's agent has only its usual aliases yet, where its rail is on screen.
    fn shown_catalog_state(&self) -> Option<(&RailEntry, &str)> {
        if !self.query.trim().is_empty() || self.notice.is_some() || self.waits_here().is_some() {
            return None;
        }
        let Shown::Rail(at) = self.shown else { return None };
        let rail = self.catalog.rails.get(at)?;
        let chosen = self.account_shown(at).map(|account| account.provider.as_ref());
        let (_, state) = self
            .catalog_states
            .iter()
            .find(|(provider, _)| {
                rail_id_for(provider.as_ref()) == rail.id.as_ref()
                    && chosen.is_none_or(|chosen| chosen == provider.as_ref())
            })?;
        Some((rail, state))
    }

    /// The notice in that agent's section: why its list is only its usual aliases yet.
    fn catalog_state_notice(&self) -> Option<AnyElement> {
        let (rail, state) = self.shown_catalog_state()?;
        let state = state.to_string();
        let words = catalog_state_words(rail.name.as_ref(), &state);
        Some(
            div()
                .px(popover::content_side())
                .pt(space::S2)
                .child(kuvo_ui::Notice::said("model-catalog-state", kuvo_ui::Tone::Warning, words))
                .into_any_element(),
        )
    }

    /// Why the conversation's model can't run here, as the open picker says it over its list
    /// (tests).
    pub fn unavailable_shown(&self) -> Option<&SharedString> {
        self.unavailable.as_ref().map(|(why, _)| why)
    }

    /// Said instead of the list: why nothing can be picked now.
    pub fn notice(mut self, notice: Option<SharedString>) -> Self {
        self.notice = notice;
        self
    }

    /// What's said instead of the list, changed while it's open: the list (and Reasoning) shows
    /// once there's nothing to say (its conversation's place found after it opened).
    pub fn set_notice(&mut self, notice: Option<SharedString>, cx: &mut Context<Self>) {
        if self.notice == notice {
            return;
        }
        self.notice = notice;
        cx.notify();
    }

    /// Try Again under the notice, where what it says failed can be asked for again.
    pub fn set_notice_retry(&mut self, retry: Option<OnAction>, cx: &mut Context<Self>) {
        self.notice_retry = retry;
        cx.notify();
    }

    /// Its conversation found on another side than the one it opened for: that side's models, and
    /// what's said under them, while it's open (a list not read for it has both sides').
    pub fn set_side(&mut self, side: Option<Side>, catalog: Catalog, current: Option<ModelRef>, note: Option<SharedString>, cx: &mut Context<Self>) {
        self.side = side;
        self.note = note;
        let current = self.pending_model.clone().or(current);
        let current_changed = self.current != current;
        self.current = current;
        self.follow_catalog_rail(&catalog);
        if current_changed && let Some(entry) = self.current.as_ref().and_then(|model| catalog.position(model)).map(|at| &catalog.entries[at]) {
            self.shown = Shown::Rail(entry.rail);
            let rail = &catalog.rails[entry.rail];
            self.accounts.insert(rail.id.clone(), entry.provider.clone());
        }
        self.height = list_rows(&catalog) as f32 * ROW + 8.;
        self.catalog = Arc::new(catalog);
        self.cancel.store(true, Ordering::Relaxed);
        self.searching = None;
        self.pick_when_found = None;
        if self.query.trim().is_empty() {
            self.show_list();
        } else {
            let found = matching(&self.catalog, &self.query, &AtomicBool::new(false)).unwrap_or_default();
            self.rows = found.into_iter().map(Row::Model).collect();
        }
        self.selected = (!self.rows.is_empty()).then_some(0);
        cx.notify();
    }

    /// What's said instead of the list now (tests).
    pub fn notice_shown(&self) -> Option<&SharedString> {
        self.notice.as_ref()
    }

    /// The models listed now, by their ids (tests).
    pub fn models_listed(&self) -> Vec<String> {
        if self.notice.is_some() {
            return Vec::new();
        }
        self.rows.iter().filter_map(|row| match row {
            Row::Model(ix) => self.catalog.entries.get(*ix).map(|entry| entry.reference.id.clone()),
            _ => None,
        }).collect()
    }

    /// Reasoning shows beside the list, not beside what's said instead of it.
    fn reasoning_shown(&self) -> Option<&Reasoning> {
        self.reasoning.as_ref().filter(|_| self.notice.is_none())
    }

    /// Said under the list.
    pub fn note(mut self, note: Option<SharedString>) -> Self {
        self.note = note;
        self
    }

    /// Types `query` into its search (shots and tests).
    pub fn type_search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.field.update(cx, |field, cx| field.set_text(query, cx));
    }

    /// Shows a provider's list, by its rail id, or "starred" (shots and tests).
    pub fn show_rail(&mut self, id: &str, cx: &mut Context<Self>) {
        if id == "starred" && self.starred.is_some() {
            self.choose(Shown::Starred, cx);
        } else if let Some(at) = self.catalog.rails.iter().position(|rail| rail.id.as_ref() == id) {
            self.choose(Shown::Rail(at), cx);
        }
    }

    /// Highlights row `row`, as the pointer over it does (shots).
    pub fn highlight(&mut self, row: usize, cx: &mut Context<Self>) {
        self.selected = (row < self.rows.len()).then_some(row);
        cx.notify();
    }

    /// Opens the permissions' popover (shots).
    pub fn open_permissions(&mut self, cx: &mut Context<Self>) {
        if self.permissions.is_some() {
            self.permissions_open = true;
            cx.notify();
        }
    }

    /// Whether a search is still on its way (tests).
    pub fn is_searching(&self) -> bool {
        self.searching.is_some()
    }

    fn is_starred(&self, entry: &Entry) -> bool {
        self.starred.as_ref().is_some_and(|starred| starred.iter().any(|each| entry.is(&each.provider_id, &each.id)))
    }

    /// The current model, as the catalog has it.
    fn current_entry(&self) -> Option<&Entry> {
        let current = self.current.as_ref()?;
        self.catalog.position(current).map(|at| &self.catalog.entries[at])
    }

    /// The rows of the list shown while nothing's typed.
    fn show_list(&mut self) {
        let unset = (0..self.catalog.unset.len()).map(Row::Unset);
        let models: Vec<Row> = match self.shown {
            // Your starred ones that are offered here, in the order starred.
            Shown::Starred => self.starred.iter().flatten().filter_map(|each| self.catalog.entries.iter().position(|entry| entry.is(&each.provider_id, &each.id))).map(Row::Model).collect(),
            // (Under its account switch, the account shown's; the first few, then "Show more".)
            Shown::Rail(rail) => {
                let account = self.account_shown(rail).cloned();
                let mut all: Vec<Row> = self.catalog.entries.iter().enumerate().filter(|(_, entry)| entry.rail == rail && account.as_ref().is_none_or(|account| !entry.switched || entry.provider == account.provider)).map(|(ix, _)| Row::Model(ix)).collect();
                let expanded = self.catalog.rails.get(rail).is_some_and(|each| self.expanded.contains(&each.id));
                if !expanded && all.len() > FIRST + 1 {
                    all.truncate(FIRST);
                    all.push(Row::More);
                }
                all
            }
        };
        self.rows = unset.chain(models).collect();
    }

    /// "Show more": every one of the provider's shown, the first of the rest highlighted.
    fn show_more(&mut self, cx: &mut Context<Self>) {
        let Shown::Rail(rail) = self.shown else { return };
        let Some(id) = self.catalog.rails.get(rail).map(|each| each.id.clone()) else { return };
        let at = self.rows.iter().position(|row| *row == Row::More);
        self.expanded.insert(id);
        self.show_list();
        self.selected = at.filter(|at| *at < self.rows.len());
        if let Some(at) = self.selected {
            self.scroll_to(at, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    /// The account `rail`'s list shows, where it has a switch.
    fn account_shown(&self, rail: usize) -> Option<&AccountChoice> {
        let rail = self.catalog.rails.get(rail)?;
        let chosen = self.accounts.get(&rail.id);
        rail.accounts.iter().find(|each| Some(&each.provider) == chosen).or(rail.accounts.first())
    }

    /// The rail whose account switch shows now: a provider's list with two or more accounts, while
    /// nothing's typed.
    fn switch_rail(&self) -> Option<usize> {
        match self.shown {
            Shown::Rail(rail) if self.query.trim().is_empty() && self.notice.is_none() && self.catalog.rails.get(rail).is_some_and(|each| each.accounts.len() >= 2) => Some(rail),
            _ => None,
        }
    }

    /// The accounts the switch's list shows, as filtered: their places in the rail's.
    fn accounts_listed(&self, rail: usize) -> Vec<usize> {
        let query = self.account_query.trim().to_lowercase();
        self.catalog.rails[rail].accounts.iter().enumerate().filter(|(_, each)| query.is_empty() || each.line().to_lowercase().contains(&query)).map(|(ix, _)| ix).collect()
    }

    fn toggle_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.accounts_open {
            self.close_accounts(window, cx);
            return;
        }
        let Some(rail) = self.switch_rail() else { return };
        self.accounts_open = true;
        self.permissions_open = false;
        self.account_filter.update(cx, |field, cx| field.set_text("", cx));
        self.account_query.clear();
        let shown = self.account_shown(rail).map(|each| each.provider.clone());
        self.account_highlight = self.catalog.rails[rail].accounts.iter().position(|each| Some(&each.provider) == shown.as_ref()).unwrap_or(0);
        if self.catalog.rails[rail].accounts.len() >= FILTERED {
            let focus = self.account_filter.focus_handle(cx);
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn close_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.accounts_open = false;
        let focus = self.field.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// Shows the account at `at` (its place in the rail's) in `rail`'s list.
    fn choose_account(&mut self, rail: usize, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(account) = self.catalog.rails.get(rail).and_then(|each| each.accounts.get(at)) else { return };
        self.accounts.insert(self.catalog.rails[rail].id.clone(), account.provider.clone());
        self.close_accounts(window, cx);
        self.show_list();
        // The current model, where it's on this account; else the first.
        let current = self.current.as_ref().and_then(|current| self.catalog.position(current));
        self.selected = self.rows.iter().position(|row| matches!(row, Row::Model(ix) if Some(*ix) == current)).or((!self.rows.is_empty()).then_some(0));
        self.scroll_to(self.selected.unwrap_or(0), ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Opens the account switch's list (shots).
    pub fn open_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.accounts_open {
            self.toggle_accounts(window, cx);
        }
    }

    fn choose(&mut self, shown: Shown, cx: &mut Context<Self>) {
        self.effort_highlight = None;
        self.shown = shown;
        self.accounts_open = false;
        self.permissions_open = false;
        if !self.query.is_empty() {
            // (Clearing the search shows the list.)
            self.field.update(cx, |field, cx| field.set_text("", cx));
        }
        self.show_list();
        self.selected = (!self.rows.is_empty()).then_some(0);
        self.scroll_to(0, ScrollStrategy::Top);
        cx.notify();
    }

    /// Finds what `query` names, off the UI thread; a search already on its way is dropped.
    fn search(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        if query == self.query {
            return;
        }
        self.effort_highlight = None;
        self.run_search(query, window, cx);
    }

    fn run_search(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.query = query.clone();
        if !query.trim().is_empty() {
            self.accounts_open = false;
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.searching = None;
        // (A Return pressed for the search before is for that one only.)
        self.pick_when_found = None;
        if query.trim().is_empty() {
            self.show_list();
            self.selected = (!self.rows.is_empty()).then_some(0);
            self.scroll_to(0, ScrollStrategy::Top);
            cx.notify();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let catalog = self.catalog.clone();
        let found = cx.background_executor().spawn(async move { matching(&catalog, &query, &cancel) });
        self.searching = Some(cx.spawn_in(window, async move |this, cx| {
            let Some(found) = found.await else { return };
            this.update_in(cx, |this, window, cx| {
                this.searching = None;
                this.rows = found.into_iter().map(Row::Model).collect();
                this.selected = (!this.rows.is_empty()).then_some(0);
                this.scroll_to(0, ScrollStrategy::Top);
                if let Some(row) = this.pick_when_found.take() {
                    this.pick_row(row, window, cx);
                }
                cx.notify();
            })
            .ok();
        }));
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(rail) = self.switch_rail().filter(|_| self.accounts_open) {
            let listed = self.accounts_listed(rail);
            if let Some(at) = listed.iter().position(|ix| *ix == self.account_highlight).or((!listed.is_empty()).then_some(0)) {
                self.account_highlight = listed[(at as isize + by).clamp(0, listed.len() as isize - 1) as usize];
                cx.notify();
            }
            return;
        }
        if let Some(at) = self.effort_highlight {
            let count = self.levels().len();
            self.effort_highlight = (count > 0).then(|| at.saturating_add_signed(by).min(count - 1));
            cx.notify();
            return;
        }
        if self.rows.is_empty() {
            return;
        }
        let last = self.rows.len() as isize - 1;
        let next = match self.selected {
            None if by > 0 => 0,
            None => last,
            Some(at) => (at as isize + by).clamp(0, last),
        } as usize;
        self.selected = Some(next);
        self.scroll_to(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step_rail(&mut self, by: isize, cx: &mut Context<Self>) {
        // The rail: your starred ones (where the box keeps them), then each provider.
        let mut all: Vec<Shown> = Vec::new();
        if self.starred.is_some() {
            all.push(Shown::Starred);
        }
        all.extend((0..self.catalog.rails.len()).map(Shown::Rail));
        if all.is_empty() {
            return;
        }
        let at = all.iter().position(|each| *each == self.shown).unwrap_or(0) as isize;
        let next = (at + by).clamp(0, all.len() as isize - 1) as usize;
        self.choose(all[next], cx);
        self.reveals_rail = true;
    }

    /// Picks row `row` of the list shown, or, while a search is on its way, of what it finds.
    fn pick_number(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.searching.is_some() {
            self.pick_when_found = Some(row);
        } else {
            self.pick_row(row, window, cx);
        }
    }

    fn pick_row(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.select_model(row, true, window, cx);
    }

    fn select_model(&mut self, row: usize, finish: bool, window: &mut Window, cx: &mut Context<Self>) {
        // (Rows hidden behind what's said instead of them aren't picked, by Return or ⌘1.)
        if self.notice.is_some() {
            return;
        }
        let Some(kind) = self.rows.get(row).copied() else { return };
        let picked = match kind {
            Row::Unset(_) => None,
            Row::Model(ix) => Some(self.catalog.entries[ix].reference.clone()),
            Row::More => return self.show_more(cx),
        };
        let same = picked.as_ref().zip(self.current.as_ref()).is_some_and(|(pick, current)| pick.provider_id == current.provider_id && pick.id == current.id);
        if !same {
            self.current = picked.clone();
        }
        self.unset = if let Row::Unset(at) = kind { Some(at) } else { None };
        self.selected = Some(row);
        if !same && self.save_together {
            self.pending_model = picked.clone();
        }
        if finish || self.reasoning_shown().is_none() || picked.is_none() && self.defaults.is_none() {
            self.finish(window, cx);
        } else {
            self.highlight_effort();
            cx.notify();
        }
        if let (Some(at), Some(on_unset)) = (self.unset, self.on_unset.clone()) {
            on_unset(at, window, cx);
        } else if !self.save_together {
            (self.on_pick.clone())(self.current.clone(), window, cx);
        }
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
        if let Some(model) = self.pending_model.take() {
            (self.on_pick.clone())(Some(model), window, cx);
        }
    }

    fn highlight_effort(&mut self) {
        let levels = self.levels();
        self.effort_highlight = levels.iter().position(|(_, _, checked)| *checked).or_else(|| (!levels.is_empty()).then_some(0));
    }

    fn to_reasoning(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reasoning_shown().is_none() || self.accounts_open || self.searching.is_some() {
            cx.propagate();
        } else if self.effort_highlight.is_none() && let Some(row) = self.selected {
            self.select_model(row, false, window, cx);
        }
    }

    fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rail) = self.switch_rail().filter(|_| self.accounts_open) {
            let listed = self.accounts_listed(rail);
            if let Some(at) = listed.iter().find(|ix| **ix == self.account_highlight).or(listed.first()).copied() {
                self.choose_account(rail, at, window, cx);
            }
            return;
        }
        if let Some(at) = self.effort_highlight {
            if let Some((effort, _, _)) = self.levels().into_iter().nth(at) {
                self.pick_effort(effort, window, cx);
            }
            return;
        }
        // Return before the search has found anything: what it finds first.
        if self.searching.is_some() {
            self.pick_when_found = Some(0);
            return;
        }
        if let Some(row) = self.selected {
            self.pick_row(row, window, cx);
        }
    }

    /// Escape: the permissions' popover first, then the account list, then the picker.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.permissions_open {
            self.permissions_open = false;
            cx.notify();
        } else if self.accounts_open {
            self.close_accounts(window, cx);
        } else {
            self.finish(window, cx);
        }
    }

    fn pick_effort(&mut self, effort: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reasoning) = self.reasoning_shown().cloned() else { return };
        if let Some(model) = self.pending_model.as_mut() {
            model.variant = effort;
            return self.finish(window, cx);
        }
        let unchanged = self.defaults.is_none() && self.current.as_ref().is_some_and(|current| current.variant == effort);
        cx.emit(DismissEvent);
        if !unchanged {
            (reasoning.on_effort)(effort, window, cx);
        }
    }

    fn toggle_star(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(starred) = self.starred.as_mut() else { return };
        let entry = &self.catalog.entries[ix];
        let model = entry.starred();
        let on = !starred.iter().any(|each| entry.is(&each.provider_id, &each.id));
        // (Its id as the box keeps it: one starred by another name is unstarred by that.)
        let sent: Vec<Starred> = if on { vec![model.clone()] } else { starred.iter().filter(|each| entry.is(&each.provider_id, &each.id)).cloned().collect() };
        // Shown at once; kept by the box in the order made.
        if on {
            starred.push(model);
        } else {
            starred.retain(|each| !entry.is(&each.provider_id, &each.id));
        }
        self.problem = None;
        self.star_queue.push_back((sent, on));
        self.starred_changed(cx);
        if self.star_sending.is_none() {
            self.send_star(cx);
        }
    }

    /// Sends the next star change waiting; once none waits, what the box says is shown.
    fn send_star(&mut self, cx: &mut Context<Self>) {
        let (Some((sent, on)), Some(client)) = (self.star_queue.pop_front(), self.client.clone()) else {
            self.star_sending = None;
            return;
        };
        let task = cx.background_executor().spawn(async move {
            let mut last = Ok(Vec::new());
            for model in sent {
                last = client.set_starred(&model, on);
                if last.is_err() {
                    break;
                }
            }
            last
        });
        self.star_sending = Some(cx.spawn(async move |this, cx| {
            let kept = task.await;
            this.update(cx, |this, cx| {
                match kept {
                    Ok(now) => {
                        this.box_starred = now;
                        if this.star_queue.is_empty() {
                            this.starred = Some(this.box_starred.clone());
                        }
                    }
                    // What the box has, and none of the changes after this one.
                    Err(error) => {
                        this.star_queue.clear();
                        this.starred = Some(this.box_starred.clone());
                        this.problem = Some(format!("The star wasn’t kept: {error}").into());
                    }
                }
                this.starred_changed(cx);
                this.send_star(cx);
            })
            .ok();
        }));
    }

    fn starred_changed(&mut self, cx: &mut Context<Self>) {
        if self.query.trim().is_empty() && self.shown == Shown::Starred {
            self.show_list();
            self.selected = self.selected.map(|at| at.min(self.rows.len().saturating_sub(1))).filter(|_| !self.rows.is_empty());
        }
        if let (Some(on_starred), Some(starred)) = (self.on_starred.clone(), self.starred.clone()) {
            on_starred(starred, cx);
        }
        cx.notify();
    }

    /// The speed `provider`'s models run at now: as picked here, else as its box said.
    fn speed_of(&self, provider: &str) -> Option<String> {
        match self.speeds.get(provider) {
            Some(picked) => picked.clone(),
            None => self.catalog.speeds.get(provider).cloned(),
        }
    }

    /// Picks the speed for the current model's provider: shown at once, kept by its box.
    fn pick_speed(&mut self, speed: Option<String>, cx: &mut Context<Self>) {
        let (Some(entry), Some(client)) = (self.current_entry(), self.client.clone()) else { return };
        let provider = entry.provider.to_string();
        let before = self.speed_of(&provider);
        if before == speed {
            return;
        }
        self.speeds.insert(provider.clone(), speed.clone());
        self.problem = None;
        cx.notify();
        let task = cx.background_executor().spawn({
            let provider = provider.clone();
            async move { client.set_speed(&provider, speed.as_deref()) }
        });
        self.speed_sending = Some(cx.spawn(async move |this, cx| {
            let kept = task.await;
            this.update(cx, |this, cx| {
                match kept {
                    Ok(now) => {
                        this.speeds.insert(provider, now);
                    }
                    Err(error) => {
                        this.speeds.insert(provider, before);
                        this.problem = Some(format!("The speed wasn’t changed: {error}").into());
                    }
                }
                this.speed_sending = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Picks a mode in the permissions: set (the popover closes), or, for Full Access not yet
    /// confirmed on this computer, the picker closes so the composer asks.
    fn pick_approval(&mut self, approval: Approval, window: &mut Window, cx: &mut Context<Self>) {
        let Some(permissions) = self.permissions.as_mut() else { return };
        let choice = permissions.shown.choice(&approval).cloned();
        let why = choice.as_ref().and_then(|choice| choice.unavailable.as_ref()).map(|why| why.reason.clone());
        match why.as_deref() {
            // Not to be had here, as its box says: shown, not picked.
            Some(reason) if reason != "fullAccessOff" => return,
            Some(_) => {
                let pick = permissions.pick.clone();
                self.finish(window, cx);
                pick(approval, window, cx);
            }
            None => {
                permissions.shown.approval = approval.clone();
                self.permissions_open = false;
                let pick = permissions.pick.clone();
                cx.notify();
                pick(approval, window, cx);
            }
        }
    }

    /// The pointer on a row moves the highlight there, as the keyboard does.
    fn follow_pointer(row: usize, cx: &mut Context<Self>) -> impl Fn(&bool, &mut Window, &mut App) + 'static + use<> {
        let view = cx.entity().downgrade();
        move |hovered: &bool, _: &mut Window, cx: &mut App| {
            if *hovered {
                view.update(cx, |this, cx| {
                    if this.selected != Some(row) {
                        this.effort_highlight = None;
                        this.selected = Some(row);
                        cx.notify();
                    }
                })
                .ok();
            }
        }
    }

    fn rows_in(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let stars = self.starred.is_some();
        // (Under the account switch, which names the account, a model says no more.)
        let switched = self.switch_rail().is_some();
        // (Listed with other providers', a row says its own: OpenAI's and Codex's marks look alike.)
        let mixed = !self.query.trim().is_empty() || self.shown == Shown::Starred;
        // (Found by a search, a row says where it's from on a line of its own, whole: an account's
        // short name, a provider.)
        let searching = !self.query.trim().is_empty();
        range
            .filter_map(|row| {
                let kind = *self.rows.get(row)?;
                let selected = self.effort_highlight.is_none() && self.selected == Some(row);
                if kind == Row::More {
                    return Some(
                        PickerItem::new(SharedString::from("model-show-more"), "Show more")
                            .highlighted(selected)
                            .on_hover(Self::follow_pointer(row, cx))
                            .on_click(cx.listener(|this, _, _, cx| this.show_more(cx)))
                            .into_any_element(),
                    );
                }
                let number = (row < NUMBERED).then(|| kuvo_ui::button::keys_said(SharedString::from(format!("⌘{}", row + 1))));
                let waits = matches!(kind, Row::Model(ix) if self.catalog.entries[ix].waits.is_some());
                let (selector, name, detail, mark, current, star, account) = match kind {
                    Row::Unset(at) => {
                        let unset = self.catalog.unset.get(at)?;
                        let line = (!unset.line.is_empty()).then(|| unset.line.clone());
                        (if at == 0 { "model-row-unset".to_owned() } else { format!("model-row-unset-{at}") }, unset.title.clone(), line, None, self.current.is_none() && self.unset == Some(at), None, false)
                    }
                    Row::Model(ix) => {
                        let entry = &self.catalog.entries[ix];
                        let rail = &self.catalog.rails[entry.rail];
                        let current = self.current.as_ref().is_some_and(|current| entry.is(&current.provider_id, &current.id));
                        let star = stars.then(|| (ix, self.is_starred(entry)));
                        let detail = if mixed && rail.group.is_some() {
                            Some(entry.line.clone())
                        } else {
                            entry.detail.clone().filter(|_| !(switched && entry.switched)).or_else(|| mixed.then(|| rail.name.clone()))
                        };
                        // (Beside others that run, it says that it doesn't yet.)
                        let detail = if mixed && waits { detail.map(|from| format!("{from} · {}", signed_out::NOT_YET).into()) } else { detail };
                        // (Its agent said once: by its own list, or by the words after its name.)
                        let said = !mixed || detail.as_ref().is_some_and(|detail| detail.contains(rail.name.as_ref()));
                        let name = if said { entry.own_name.clone() } else { entry.name.clone() };
                        (format!("model-row-{}/{}", entry.reference.provider_id, entry.reference.id), name, detail, Some((rail.mark, rail.color)), current, star, entry.switched)
                    }
                    Row::More => unreachable!(),
                };
                // (Its words and marks kept readable on the highlight.)
                let row_bg = selected.then(|| c.elevated.blend(c.hover));
                let on_row = |fg: Hsla, min: f32| row_bg.map_or(fg, |bg| ensure_minimum_contrast(fg, bg, min));
                let (name_color, muted_color, faint_color) = (on_row(c.text, APCA_BODY), on_row(c.text_muted, APCA_MUTED), on_row(c.text_faint, APCA_FAINT));
                let star_selector = selector.replacen("model-row-", "model-star-", 1);
                let item_selector = selector.clone();
                // (The first row's parts, for tests: what it says, any line after it.)
                let unset_row = matches!(kind, Row::Unset(_));
                let mark = match mark {
                    Some((Some(path), color)) => kuvo_ui::icon::Mark::new(path).icon_size(IconSize::Nav).color(color.unwrap_or(muted_color)).into_any_element(),
                    Some((None, _)) => Icon::new(IconName::Sparkle).size(IconSize::Nav).color(faint_color).into_any_element(),
                    None => div().size(px(16.)).into_any_element(),
                };
                let item = PickerItem::new(SharedString::from(selector), name.clone())
                    .leading(div().flex().flex_none().items_center().justify_center().size(px(16.)).when(mixed && waits, |d| d.opacity(signed_out::DIMMED)).child(mark))
                    .highlighted(selected)
                    .checked(current)
                    .checked_selector("model-current")
                    .on_hover(Self::follow_pointer(row, cx))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| this.select_model(row, event.click_count() >= 2, window, cx)));
                let item = if unset_row { item.label_selector(format!("model-unset-says-{name}")) } else { item };
                // (An account's plan is cut before its login.)
                let item = if account { item.end_kept() } else { item };
                let item = match detail {
                    Some(from) if searching && !unset_row => {
                        let selector = item_selector.replacen("model-row-", "model-from-", 1);
                        item.line(from).line_selector(selector)
                    }
                    Some(detail) => {
                        let selector = if unset_row { "model-unset-line".to_owned() } else { format!("{}-{detail}", item_selector.replacen("model-row-", "model-detail-", 1)) };
                        item.detail(detail).detail_selector(selector)
                    }
                    None => item,
                };
                // (Listed since this picker opened.)
                let new = matches!(kind, Row::Model(ix) if self.is_new(&self.catalog.entries[ix].reference.provider_id, &self.catalog.entries[ix].reference.id));
                let item = if new { item.trailing(kuvo_ui::Chip::new(SharedString::from(item_selector.replacen("model-row-", "model-new-", 1)), "New").small().quiet()) } else { item };
                // ☆ on the row highlighted (the pointer's, or the keyboard's); ★ always where starred.
                let item = match star {
                    Some((ix, on)) => item.trailing(
                        div().when(!on && !selected, |d| d.opacity(0.)).child(
                            Button::icon_only(SharedString::from(star_selector), if on { IconName::StarFilled } else { IconName::Star }, if on { "Remove from Favourites" } else { "Add to Favourites" })
                                .ghost()
                                .size(ButtonSize::Small)
                                .tab_stop(selected)
                                .keeps_focus()
                                .icon_color(if on { name_color } else { muted_color })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.toggle_star(ix, cx);
                                })),
                        ),
                    ),
                    None => item,
                };
                let item = match number {
                    Some(keys) => item.trailing(kuvo_ui::KeyCap::new(keys)),
                    None => item,
                };
                Some(item.into_any_element())
            })
            .collect()
    }

    fn rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let searching = !self.query.trim().is_empty();
        let button = |id: String, shown: Shown, tip: SharedString, more: Option<SharedString>, mark: AnyElement, cx: &mut Context<Self>| {
            // (While searching, all of them are searched: none is marked.)
            let on = !searching && self.shown == shown;
            let selector = id.clone();
            let said = more.as_ref().map_or_else(|| tip.clone(), |more| format!("{tip}, {more}").into());
            div()
                .relative()
                .flex_none()
                .flex()
                .justify_center()
                .w_full()
                .child(
                    div()
                        .id(SharedString::from(id))
                        .debug_selector(move || selector)
                        .role(gpui::Role::Button)
                        .aria_label(said)
                        .aria_selected(on)
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(34.))
                        .rounded(radius::NAV)
                        .cursor_pointer()
                        .when(on, |d| d.bg(c.selected))
                        .hover(|d| d.bg(c.hover))
                        .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(tip.clone()).detail(more.clone().unwrap_or_default()).build(cx))
                        .on_click(cx.listener(move |this, _, _, cx| this.choose(shown, cx)))
                        .child(mark),
                )
                // The provider shown, marked in blue at the rail's edge.
                .when(on, |d| d.child(div().absolute().right_0().top(px(9.)).w(px(3.)).h(px(16.)).rounded_l(px(2.)).bg(c.accent)))
        };
        // (Favourites head the rail, as tall as the search and Reasoning beside them: the line
        // under the three is one.)
        let header = self.starred.is_some().then(|| {
            let star = button("model-rail-starred".into(), Shown::Starred, "Favourites".into(), None, Icon::new(IconName::StarFilled).size(IconSize::Medium).color(c.text).into_any_element(), cx);
            picker_header("model-rail", star, false)
        });
        let mut items: Vec<AnyElement> = Vec::new();
        let mut previous = None;
        let mut at_shown = None;
        for (ix, rail) in self.catalog.rails.iter().enumerate() {
            // (The line between those that run there and those to sign in to.)
            if ix > 0 && rail.signed_out && !self.catalog.rails[ix - 1].signed_out {
                items.push(kuvo_ui::Divider::horizontal().inset().strong().selector("model-signed-out-divider").into_any_element());
                previous = None;
            }
            let group_id = rail.group.as_ref().map(|group| &group.id);
            if previous != group_id {
                if previous.is_some() {
                    items.push(kuvo_ui::Divider::horizontal().inset().strong().selector("model-group-divider").into_any_element());
                }
                if let Some(group) = &rail.group {
                    let selector = format!("model-group-{}", group.id);
                    let name = group.name.clone();
                    items.push(div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .flex().flex_none().items_center().justify_center().w_full()
                        .children(kuvo_ui::icon::Mark::of_service(&group.id).map(|mark| mark.icon_size(IconSize::Nav).color(c.text_muted)))
                        .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(name.clone()).build(cx))
                        .into_any_element());
                    items.push(kuvo_ui::Divider::horizontal().inset().into_any_element());
                }
                previous = group_id;
            }
            let mark = match rail.mark {
                Some(path) => kuvo_ui::icon::Mark::new(path).icon_size(IconSize::Medium).color(rail.color.unwrap_or(c.text)).into_any_element(),
                None => div().text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(rail.name.chars().next().map(|first| first.to_uppercase().to_string()).unwrap_or_default()).into_any_element(),
            };
            let tip = rail.group.as_ref().map_or_else(|| rail.name.clone(), |group| group.heading.clone().into());
            let mark = if rail.signed_out { div().opacity(signed_out::DIMMED).child(mark).into_any_element() } else { mark };
            let more = rail.signed_out.then(|| self.not_signed_in(ix));
            if self.shown == Shown::Rail(ix) {
                at_shown = Some(items.len());
            }
            let id = format!("model-rail-{}", rail.id);
            items.push(crate::shot_points::capture(id.clone(), button(id, Shown::Rail(ix), tip, more, mark, cx)).into_any_element());
        }
        if std::mem::take(&mut self.reveals_rail) && let Some(at) = at_shown {
            self.rail_scroll.scroll_to_item(at);
        }
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(RAIL))
            .border_r_1()
            .border_color(c.border)
            .children(header)
            .child(div().id("model-rail").flex().flex_col().flex_1().min_h_0().gap(space::S1).py(space::S2).overflow_y_scroll().track_scroll(&self.rail_scroll).children(items))
            .into_any_element()
    }

    /// The account switch over a provider's list with two or more accounts: the account shown, by
    /// name and plan, and ▾ for the others. Its edges and corners line up with the rows'
    /// highlight below it.
    fn account_switch(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rail = self.switch_rail()?;
        let account = self.account_shown(rail)?.clone();
        let c = cx.theme().colors.clone();
        let open = self.accounts_open;
        let count = self.catalog.rails[rail].accounts.len();
        let switch_bg = (!open).then(|| c.elevated.blend(c.hover));
        let switch_faint = switch_bg.map_or(c.text_faint, |bg| ensure_minimum_contrast(c.text_faint, bg, APCA_FAINT));
        let switch_text = switch_bg.map_or(c.text, |bg| ensure_minimum_contrast(c.text, bg, APCA_BODY));
        let switch_icon = switch_bg.map_or(c.icon, |bg| ensure_minimum_contrast(c.icon, bg, APCA_FAINT));
        Some(
            div()
                .px(popover::CARD_INSET)
                .pt(popover::CARD_INSET)
                .child(
                    div()
                        .id("model-account-switch")
                        .debug_selector(|| "model-account-switch".into())
                        .flex()
                        .items_center()
                        .gap(space::S1_5)
                        .h(scaled(px(34.)))
                        .px(popover::bordered_row_side())
                        .rounded(radius::NAV)
                        .border_1()
                        .border_color(if open { c.accent } else { c.border })
                        .bg(if open { c.elevated } else { c.hover })
                        .cursor_pointer()
                        .hover(|d| d.border_color(c.border_strong))
                        .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(format!("Switch between your {count} accounts")).build(cx))
                        .on_click(cx.listener(|this, _, window, cx| this.toggle_accounts(window, cx)))
                        .child(div().flex_none().text_ui(TypeSize::Caption).text_color(switch_faint).child("Account"))
                        .child(div().min_w_0().text_ui(TypeSize::Caption).medium().text_color(switch_text).child(kuvo_ui::EndKept::new(account.short.clone()).rest_selector("model-account-login")))
                        .child(div().flex_1())
                        .child(kuvo_ui::Disclosure::new(open).vertical().color(switch_icon)),
                )
                .into_any_element(),
        )
    }

    /// The account switch's list, open over the models: each account by the box's name, the one
    /// shown checked, and a filter from `FILTERED` accounts up.
    fn account_list(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let rail = self.switch_rail().filter(|_| self.accounts_open)?;
        let accounts = self.catalog.rails[rail].accounts.clone();
        let shown = self.account_shown(rail).map(|each| each.provider.clone());
        let listed = self.accounts_listed(rail);
        let filter = accounts.len() >= FILTERED;
        // (As many as fit over the list, up to `MOST_ACCOUNTS`.)
        let fit = ((self.height - 12. - if filter { 31. } else { 0. }) / ACCOUNT_ROW).floor().max(2.) as usize;
        let visible = listed.len().clamp(1, MOST_ACCOUNTS.min(fit));
        let items = listed.iter().map(|&at| {
            let account = &accounts[at];
            let current = Some(&account.provider) == shown.as_ref();
            let waits = self.catalog.entries.iter().any(|entry| entry.rail == rail && entry.provider == account.provider && entry.waits.is_some());
            PickerItem::new(SharedString::from(format!("model-account-{}", account.provider)), account.short.clone())
                .end_kept()
                .when(waits, |item| item.detail(signed_out::NOT_YET).detail_selector(format!("model-account-out-{}", account.provider)))
                .checked(current)
                .highlighted(at == self.account_highlight)
                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                    if *hovered && this.account_highlight != at {
                        this.account_highlight = at;
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| this.choose_account(rail, at, window, cx)))
        });
        // (Over the models, under the switch: as tall as its accounts, up to `MOST_ACCOUNTS`.)
        let picker = PickerList::new("model-account-list")
            .absolute()
            .top(space::S1)
            .left(space::S1)
            .right(space::S1)
            .w_auto()
            .max_height(scaled(px(ACCOUNT_ROW * visible as f32)) + space::S2)
            .items(items)
            .empty("No accounts match.");
        Some(if filter { picker.search(kuvo_ui::SearchField::new("model-account-filter", &self.account_filter).bare().dense()) } else { picker }.into_any_element())
    }

    /// One list for both keyboard navigation and drawing.
    fn levels(&self) -> Vec<(Option<String>, String, bool)> {
        if let Some(defaults) = &self.defaults {
            return defaults.levels.iter().map(|(id, title)| (Some(id.clone()), title.clone(), *id == defaults.thinking)).collect();
        }
        let Some(entry) = self.current_entry().filter(|entry| !entry.efforts.is_empty()) else { return Vec::new() };
        let picked = self.current.as_ref().and_then(|current| current.variant.as_ref());
        let default = self.reasoning_shown().is_some_and(|reasoning| reasoning.default);
        default.then_some(None).into_iter().chain(entry.efforts.iter().map(Some)).map(|choice| {
            let title = choice.map(|id| effort_title(id).to_string()).unwrap_or_else(|| "Default".into());
            (choice.cloned(), title, picked == choice)
        }).collect()
    }

    fn reasoning_column(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.reasoning_shown()?;
        let c = cx.theme().colors.clone();
        let entry = self.current_entry().cloned();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (index, (choice, title, on)) in self.levels().into_iter().enumerate() {
            let id = choice.as_deref().unwrap_or("default");
            rows.push(PickerItem::new(SharedString::from(format!("model-effort-{id}")), title)
                .highlighted(self.effort_highlight == Some(index))
                .checked(on)
                .on_click(cx.listener(move |this, _, window, cx| this.pick_effort(choice.clone(), window, cx)))
                .into_any_element());
        }
        if rows.is_empty() {
            let words = if entry.is_some() { "This model has no reasoning levels." } else { "Pick a model to choose how hard it thinks." };
            rows.push(div().px(popover::ROW_SIDE).py(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(words).into_any_element());
        }
        Some(
            div()
                .debug_selector(|| "model-reasoning".into())
                .flex()
                .flex_col()
                .flex_none()
                .w(px(RIGHT))
                .border_l_1()
                .border_color(c.border)
                .child(
                    picker_header(
                        "model-reasoning",
                        div()
                            .flex()
                            .w_full()
                            .items_center()
                            .gap(space::S2)
                            .px(popover::content_side())
                            .child(div().flex_none().text_ui(TypeSize::Body).text_color(c.text_muted).child("Reasoning")),
                        false,
                    ),
                )
                .child(div().id("model-efforts").flex().flex_col().p(popover::CARD_INSET).overflow_y_scroll().children(rows))
                .into_any_element(),
        )
    }

    /// Standard | Fast: the speeds the current model runs at, where it has more than Standard.
    fn speed_switch(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.speed || self.client.is_none() {
            return None;
        }
        let entry = self.current_entry()?.clone();
        if entry.speeds.is_empty() {
            return None;
        }
        let picked = self.speed_of(&entry.provider);
        let choices = std::iter::once((None, "Standard".to_owned(), None)).chain(entry.speeds.iter().map(|speed| (Some(speed.id.clone()), speed.name.clone(), speed.description.clone())));
        Some(
            kuvo_ui::Segmented::new("model-speed")
                .keeps_focus()
                .segments(choices.map(|(id, name, description)| {
                    let on = picked == id;
                    let selector = format!("model-speed-{}", id.as_deref().unwrap_or("standard"));
                    let fast = id.is_some();
                    let tip: SharedString = description.unwrap_or_else(|| name.clone()).into();
                    let segment = kuvo_ui::Segment::new(name).id(selector).selected(on).tooltip(tip);
                    let segment = if fast { segment.icon(IconName::Bolt) } else { segment };
                    segment.on_click(cx.listener(move |this, _, _, cx| this.pick_speed(id.clone(), cx)))
                }))
                .into_any_element(),
        )
    }

    /// The conversation's mode, at the bottom's right: its icon and name, opening the permissions.
    fn permissions_button(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let permissions = self.permissions.as_ref()?;
        let c = cx.theme().colors.clone();
        let shown = &permissions.shown;
        let title = shown.title_of(&shown.approval).to_owned();
        let open = self.permissions_open;
        let holding = shown.holding().is_some();
        let fixed = shown.parent.is_some();
        let tip: SharedString = if fixed { "A subagent works with the permissions of the conversation that started it. Change them there.".into() } else { format!("Permissions: {}", shown.detail_of(&shown.approval)).into() };
        Some(
            div()
                .id("model-permissions")
                .debug_selector(|| "model-permissions".into())
                .relative()
                .flex()
                .items_center()
                .gap(space::S1_5)
                .h(px(30.))
                .px(space::S2)
                .rounded(radius::NAV)
                .when(open, |d| d.bg(c.hover))
                .when(!fixed, |d| d.cursor_pointer().hover(|d| d.bg(c.hover)).on_click(cx.listener(|this, _, _, cx| {
                    this.permissions_open = !this.permissions_open;
                    this.accounts_open = false;
                    cx.notify();
                })))
                .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(tip.clone()).build(cx))
                .child(Icon::new(approval_icon(&shown.approval)).size(IconSize::Nav).color(c.icon))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(title))
                .when(!fixed, |d| d.child(kuvo_ui::Disclosure::new(open).opens_up()))
                .children(holding.then(|| div().absolute().top(px(4.)).left(px(18.)).child(kuvo_ui::StatusDot::new(c.warning).size(kuvo_ui::DotSize::Small))))
                .into_any_element(),
        )
    }

    /// The permissions' popover, over the picker's bottom right: the four modes in a row, and the
    /// one picked's name and what it does, as its box words them.
    fn permissions_popover(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.permissions_open {
            return None;
        }
        let shown = self.permissions.as_ref()?.shown.clone();
        let theme = cx.theme().clone();
        let c = theme.colors.clone();
        let modes: Vec<Approval> = shown.options.iter().map(|choice| choice.approval.clone()).collect();
        let held = shown.holding().map(|why| why.why.clone());
        Some(
            div()
                .id("model-permissions-popover")
                .debug_selector(|| "model-permissions-popover".into())
                .absolute()
                .right(space::S2)
                .bottom(px(BAR + 4.))
                .w(px(300.))
                .flex()
                .flex_col()
                .gap(space::S2)
                .popover_content(cx)
                .occlude()
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Permissions"))
                .child(kuvo_ui::Segmented::new("model-permissions").full_width().keeps_focus().segments(modes.into_iter().map(|approval| {
                    let on = approval == shown.approval;
                    let choice = shown.choice(&approval);
                    let refused = choice.and_then(|choice| choice.unavailable.as_ref()).filter(|why| why.reason != "fullAccessOff").map(|why| why.why.clone());
                    let title = shown.title_of(&approval).to_owned();
                    let tip: SharedString = match &refused {
                        Some(why) => format!("{title}: {why}").into(),
                        None => title.clone().into(),
                    };
                    let selector = format!("model-permission-{}", approval.name());
                    let icon = approval_icon(&approval);
                    kuvo_ui::Segment::icon_only(icon, title)
                        .id(selector)
                        .tooltip(tip)
                        .selected(on)
                        .disabled(refused.is_some())
                        .on_click(cx.listener(move |this, _, window, cx| this.pick_approval(approval.clone(), window, cx)))
                })))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child({
                            let title = shown.title_of(&shown.approval).to_owned();
                            let selector = format!("model-permission-title-{title}");
                            div().debug_selector(move || selector).text_ui(TypeSize::Body).text_color(c.text).child(title)
                        })
                        .child({
                            let detail = shown.detail_of(&shown.approval).to_owned();
                            let selector = format!("model-permission-detail-{detail}");
                            div().debug_selector(move || selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(detail)
                        })
                        .children(held.map(|why| div().text_ui(TypeSize::Small).text_color(c.warning_text).child(format!("Asks first for now. {why}")))),
                )
                .into_any_element(),
        )
    }

    /// What the list says where it has no rows.
    fn empty_words(&self) -> SharedString {
        if let Some(notice) = &self.notice {
            return notice.clone();
        }
        if !self.query.trim().is_empty() {
            return format!("No models match “{}”.", self.query.trim()).into();
        }
        match self.shown {
            Shown::Starred => "Add a model with ☆ to keep it here, whichever provider it’s from.".into(),
            Shown::Rail(_) => "No models to offer yet.".into(),
        }
    }
}

/// A mode's icon, wherever it's shown.
pub fn approval_icon(approval: &Approval) -> IconName {
    match approval {
        Approval::AskFirst => IconName::Hand,
        Approval::AcceptEdits => IconName::Pencil,
        Approval::FullAccess => IconName::Key,
        Approval::Auto | Approval::Other(_) => IconName::Shield,
    }
}

impl Render for ModelPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let c = &theme.colors;
        let sign_in = self.sign_in_line(window, cx);
        let card = self.sign_in_card();
        // (Tall enough for Reasoning's efforts too.)
        let rows_tall = if self.reasoning_shown().is_some() { (self.height - 8.).max(6. * ROW) + 8. } else { self.height };
        let height = scaled(px(rows_tall));
        let look_line = self.look_line(cx);
        // (The rail can make the picker taller than this: the list fills it.)
        let list_height = if look_line.is_some() { height - scaled(picker::PICKER_HEADER) } else { height };
        let rows = if self.notice.is_some() { 0 } else { self.rows.len() };
        let ahead = self.ahead().min(rows);
        // (Those over the list are among the rows the picker is tall for.)
        let list_height = list_height - scaled(px(ahead as f32 * ROW));
        let over = (ahead > 0).then(|| div().flex().flex_col().px(popover::CARD_INSET).pt(popover::CARD_INSET).children(self.rows_in(0..ahead, cx)));
        let list = if rows == 0 && self.catalog.nobody && sign_in.is_some() {
            gpui::Empty.into_any_element()
        } else if rows == 0 {
            let empty = kuvo_ui::Empty::new("model-picker-empty", self.empty_words()).dense();
            let empty = match self.notice_retry.clone().filter(|_| self.notice.is_some()) {
                Some(retry) => empty.action(kuvo_ui::Button::new("model-picker-again", "Try Again").size(kuvo_ui::ButtonSize::Small).on_click(move |_, window, cx| retry(window, cx))),
                None => empty,
            };
            div().p(space::S2).child(empty).into_any_element()
        } else {
            uniform_list("model-rows", rows - ahead, cx.processor(move |this, range: Range<usize>, _, cx| this.rows_in(range.start + ahead..range.end + ahead, cx)))
                .track_scroll(&self.scroll)
                .size_full()
                .p(popover::CARD_INSET)
                .into_any_element()
        };
        let searching = !self.query.trim().is_empty();
        // (The line in the accent while it's searching every provider's.)
        let search = kuvo_ui::SearchField::new("model-picker-search", &self.field).bare().header().accented(searching);
        let search = match self.look_refresh(cx) {
            Some(refresh) => search.trailing(refresh),
            None => search,
        };
        let heading = match self.shown {
            Shown::Rail(ix) if !searching && rows > 0 => self.catalog.rails.get(ix).and_then(|rail| rail.group.as_ref()).map(|group| {
                let selector = format!("model-heading-{}", group.heading);
                div().debug_selector(move || selector).px(popover::content_side()).pt(space::S2)
                    .text_ui(TypeSize::Caption).text_color(c.text_muted).truncate().child(group.heading.clone())
            }),
            _ => None,
        };
        let middle = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(MIDDLE))
            .min_w_0()
            .child(search)
            .children(self.unavailable.clone().map(|(why, action)| {
                let notice = kuvo_ui::Notice::said("model-unavailable", kuvo_ui::Tone::Warning, why);
                let notice = match action {
                    Some((label, on_action)) => notice.action(label, move |_, window, cx| on_action(window, cx)),
                    None => notice,
                };
                div().px(popover::content_side()).pt(space::S2).child(notice)
            }))
            .children(self.catalog_state_notice())
            .children(over)
            .children(heading)
            .children(self.account_switch(cx))
            // (The line to sign in takes its room from the list: the picker stays as it is.)
            .child(
                div().relative().flex().flex_col().flex_grow(1.).flex_shrink_0().flex_basis(list_height).min_h_0()
                    .children(sign_in.map(|line| div().flex_none().px(popover::CARD_INSET).pt(popover::CARD_INSET).child(line)))
                    .child(div().debug_selector(|| "model-list".into()).relative().flex_1().min_h_0().child(div().absolute().inset_0().child(list)))
                    .children(self.account_list(cx)),
            )
            .children(self.problem.clone().map(|problem| div().px(popover::content_side()).pb(space::S1).child(kuvo_ui::Notice::said("model-picker-problem", kuvo_ui::Tone::Warning, problem))))
            .children(self.catalog_note.clone().or_else(|| self.note.clone()).map(|note| {
                div().flex().flex_col().child(kuvo_ui::Divider::horizontal().strong().mx(popover::content_side())).child(div().px(popover::content_side()).py(space::S2).text_ui(TypeSize::Caption).text_color(c.text_faint).child(note))
            }))
            .children(look_line);
        let reasoning = self.reasoning_column(cx);
        let width = RAIL + MIDDLE + if reasoning.is_some() { RIGHT } else { 0. };
        let speed = self.speed_switch(cx);
        let permissions = self.permissions_button(cx);
        let bar = (speed.is_some() || permissions.is_some()).then(|| {
            div()
                .debug_selector(|| "model-picker-bar".into())
                .flex()
                .items_center()
                .h(px(BAR))
                .px(space::S2)
                .relative()
                .child(kuvo_ui::Divider::row_edge(space::S2).top_0())
                .children(speed)
                .child(div().flex_1())
                .children(permissions)
        });
        div()
            .id("model-picker")
            .debug_selector(|| "model-picker".into())
            // (While a sign-in asks for something, the keys are its card's.)
            .when(!card, |d| d.key_context(CONTEXT))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &NextRail, _, cx| this.step_rail(1, cx)))
            .on_action(cx.listener(|this, _: &PreviousRail, _, cx| this.step_rail(-1, cx)))
            .on_action(cx.listener(|this, _: &ToReasoning, window, cx| this.to_reasoning(window, cx)))
            .on_action(cx.listener(|this, _: &ToModels, _, cx| {
                if this.effort_highlight.take().is_some() { cx.notify() } else { cx.propagate() }
            }))
            .on_action(cx.listener(|this, _: &Pick, window, cx| {
                // (Return on a button Tab reached, a row's star say, presses it. One clicked leaves
                // the keyboard in the search.)
                let typing = [&this.field, &this.account_filter].iter().any(|field| field.focus_handle(cx).is_focused(window));
                if typing { this.pick(window, cx) } else { cx.propagate() }
            }))
            .on_action(cx.listener(|this, _: &Close, window, cx| this.close(window, cx)))
            .on_action(cx.listener(|this, _: &LookAgain, _, cx| this.look_again(cx)))
            .on_action(cx.listener(|this, _: &Row1, window, cx| this.pick_number(0, window, cx)))
            .on_action(cx.listener(|this, _: &Row2, window, cx| this.pick_number(1, window, cx)))
            .on_action(cx.listener(|this, _: &Row3, window, cx| this.pick_number(2, window, cx)))
            .on_action(cx.listener(|this, _: &Row4, window, cx| this.pick_number(3, window, cx)))
            .on_action(cx.listener(|this, _: &Row5, window, cx| this.pick_number(4, window, cx)))
            .on_action(cx.listener(|this, _: &Row6, window, cx| this.pick_number(5, window, cx)))
            .on_action(cx.listener(|this, _: &Row7, window, cx| this.pick_number(6, window, cx)))
            .on_action(cx.listener(|this, _: &Row8, window, cx| this.pick_number(7, window, cx)))
            .on_action(cx.listener(|this, _: &Row9, window, cx| this.pick_number(8, window, cx)))
            .on_mouse_down_out(cx.listener(move |this, _, window, cx| {
                // (A press outside puts the card away first, and one in the card is outside too.)
                if !card {
                    this.finish(window, cx);
                }
            }))
            .occlude()
            .relative()
            .flex()
            .flex_col()
            .w(px(width))
            .popover_shell(cx)
            .overflow_hidden()
            .child(div().flex().child(self.rail(cx)).child(middle).children(reasoning))
            .children(bar)
            .children(self.permissions_popover(cx))
    }
}

/// What the model chip says: the provider's mark, the model's name and its effort
/// ("✲ Opus 5.5 High"); a dot where the conversation does less than its permissions say for now.
#[derive(Clone, Debug, Default)]
pub struct ChipWords {
    pub provider: Option<String>,
    pub name: String,
    pub effort: Option<String>,
    pub approval: Option<ApprovalShown>,
    /// Why the model can't run where the conversation is ("not signed in here"), said in the
    /// effort's place, and its box's whole words for the tooltip.
    pub unavailable: Option<(String, SharedString)>,
}

/// The model chip, opening `picker` (`ModelPicker`) above it: the composer's and a side chat's.
pub fn model_chip<V: 'static>(words: ChipWords, disabled: bool, handle: &kuvo_ui::menu::PopoverMenuHandle, picker: impl Fn(&mut V, &mut Window, &mut Context<V>) -> Entity<ModelPicker> + 'static, cx: &mut Context<V>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let trigger = chip_trigger(&words, if disabled { ChipMode::Held } else { ChipMode::Open }, &c, cx);
    if disabled {
        // (Held: it says the model, and opens nothing.)
        return div().flex().flex_shrink_1().min_w_0().child(trigger).into_any_element();
    }
    let this = cx.entity().downgrade();
    kuvo_ui::menu::PopoverMenu::view("model-menu", trigger, move |window, cx| this.update(cx, |this, cx| picker(this, window, cx)).expect("its view opens its picker")).with_handle(handle.clone()).above().centered().shrinks().into_any_element()
}

/// How the model chip is drawn: opening the picker, held (dimmed, opening nothing), or only
/// saying what's so, as plain as the row's other words.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChipMode {
    Open,
    Held,
    Said,
}

/// The model chip with its words and no picker: the model and its level in a conversation that
/// takes no messages, where nothing on the row changes anything.
pub fn model_chip_said(words: ChipWords, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    div().flex().flex_shrink_1().min_w_0().child(chip_trigger(&words, ChipMode::Said, &c, cx)).into_any_element()
}

fn chip_trigger(words: &ChipWords, mode: ChipMode, c: &kuvo_ui::theme::Colors, _cx: &App) -> kuvo_ui::Button {
    let (held, said) = (mode == ChipMode::Held, mode == ChipMode::Said);
    let mark = words.provider.as_deref().and_then(|provider| {
        let (_, path) = kuvo_ui::icon::provider_mark(provider)?;
        Some(kuvo_ui::icon::Mark::new(path).icon_size(IconSize::Nav).color(kuvo_ui::icon::provider_mark_color(provider).unwrap_or(c.icon)).into_any_element())
    });
    let mut tip = match (&words.effort, &words.unavailable) {
        (_, Some((_, why))) => why.to_string(),
        (Some(effort), None) => format!("{} · {effort}", words.name),
        (None, None) => words.name.clone(),
    };
    if let Some(shown) = &words.approval {
        let title = shown.title_of(&shown.approval);
        if let Some(why) = shown.holding() {
            tip.push_str(&format!(". {title} asks first for now. {}", why.why));
        } else {
            tip.push_str(&format!(" · {title}"));
        }
        if shown.parent.is_some() {
            tip.push_str(". Change permissions in the conversation that started this subagent.");
            if said {
                tip.push_str(" Its agent picks the model.");
            }
        }
    }

    // (A model that can't run here says why where its effort was: the effort's no matter then.)
    let effort = words.unavailable.as_ref().map(|(said, _)| said.clone()).or_else(|| words.effort.clone());
    // In a tight row the name gives up its room first, then the effort (#975).
    let chip = kuvo_ui::Button::new("model-chip", words.name.clone())
        .ghost()
        .size(kuvo_ui::ButtonSize::Small)
        .label_size(TypeSize::Small)
        .regular()
        .label_max_w(px(220.))
        .label_selector(format!("model-chip-name-{}", words.name))
        .shrinks()
        .disabled(held)
        .tooltip(tip)
        .when_some(mark, |chip, mark| chip.leading(mark))
        .when_some(effort, |chip, effort| chip.detail_selector(format!("model-chip-effort-{effort}")).detail(effort))
        .when_some(words.approval.as_ref(), |chip, shown| match shown.effective {
            Approval::AcceptEdits => chip.icon_after(approval_icon(&shown.effective)).icon_size(IconSize::XSmall).icon_color(c.icon),
            Approval::FullAccess => chip.icon_after(approval_icon(&shown.effective)).icon_size(IconSize::XSmall).icon_color(c.warning),
            _ if shown.holding().is_some() => chip.dot(c.warning),
            _ => chip,
        });
    if said { chip.said() } else { chip.tooltip_keys("⇧⌘M") }
}

/// A setting's model, as a settings row draws a choice (Settings › Models, a bot's): what's chosen,
/// in a button found as `{key}-menu`, and the picker it opens (made only as it opens).
pub fn setting_button(key: &str, shown: String, open: impl Fn(&mut Window, &mut App) -> Entity<ModelPicker> + 'static, _cx: &App) -> AnyElement {
    let trigger = setting_trigger(key, shown);
    kuvo_ui::menu::PopoverMenu::view(SharedString::from(format!("{key}-popover")), trigger, open).align_right().into_any_element()
}

/// The shared trigger for a setting whose current value opens a picker.
pub(crate) fn setting_trigger(key: &str, shown: String) -> AnyElement {
    let name = format!("{key}-menu");
    crate::shot_points::capture(name.clone(), div().child(kuvo_ui::Dropdown::new(name, shown).min_width(px(160.)).max_width(px(280.)))).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn catalog() -> Catalog {
        let offered: Offered = serde_json::from_value(json!({
            "models": [
                { "providerID": "anthropic", "id": "claude-opus-5-5", "name": "Claude Opus 5.5", "side": "engine", "efforts": ["low", "high"], "aliases": [] },
                { "providerID": "anthropic", "id": "claude-sonnet-5-5", "name": "Claude Sonnet 5.5", "side": "engine", "efforts": [], "aliases": [] },
                { "providerID": "openai", "id": "gpt-6", "name": "GPT-6", "side": "engine", "efforts": [], "aliases": [] },
                { "providerID": "opencode", "id": "big-pickle", "name": "Big Pickle", "side": "engine", "efforts": [], "aliases": [], "free": true },
                { "providerID": "opencode-go", "id": "beam", "name": "Beam", "side": "engine", "efforts": [], "aliases": [] },
                { "providerID": "openai", "id": "old", "name": "Old", "side": "engine", "efforts": [], "aliases": [], "retiring": true },
                { "providerID": "claude-code", "id": "opus", "name": "Opus", "side": "agents", "efforts": [], "aliases": ["default"] }
            ],
            "providers": [{ "id": "anthropic", "name": "Anthropic" }, { "id": "opencode", "name": "OpenCode Zen" }, { "id": "opencode-go", "name": "OpenCode Go" }, { "id": "claude-code", "name": "Claude Code", "label": "Work" }],
            "known": { "engine": true, "agents": true }
        }))
        .unwrap();
        Catalog::new(&offered, |_| true)
    }

    fn found(query: &str) -> Vec<String> {
        let catalog = catalog();
        matching(&catalog, query, &AtomicBool::new(false)).unwrap().into_iter().map(|ix| catalog.entries[ix].name.to_string()).collect()
    }

    #[test]
    fn each_model_says_where_its_from_and_providers_drawn_alike_share_the_rail() {
        let catalog = catalog();
        // (One its provider retires isn't offered.)
        assert_eq!(catalog.entries.iter().map(|entry| entry.line.to_string()).collect::<Vec<_>>(), ["Anthropic", "Anthropic", "openai", "OpenCode Zen · Free", "OpenCode Go", "Claude Code · Work"]);
        assert_eq!(catalog.rails.iter().map(|rail| rail.id.to_string()).collect::<Vec<_>>(), ["anthropic", "openai", "opencode", "claude"]);
        // A row says where it's from only where its mark doesn't: two providers under one mark.
        assert_eq!(catalog.entries.iter().map(|entry| entry.detail.as_deref().unwrap_or("").to_owned()).collect::<Vec<_>>(), ["", "", "", "OpenCode Zen · Free", "OpenCode Go", ""]);
        // A model named by another id it's known by is that one.
        assert_eq!(catalog.position(&ModelRef { provider_id: "claude-code".into(), id: "default".into(), variant: None }), Some(5));
        assert_eq!(
            catalog.rails.iter().map(|rail| rail.mark).collect::<Vec<_>>(),
            [Some("marks/providers/anthropic.svg"), Some("marks/providers/openai.svg"), Some("marks/opencode.svg"), Some("marks/claude.svg")]
        );
    }

    /// The picker's rails draw the shared provider folder's logos, including the kept AI21 mark;
    /// a provider newer than the catalogue keeps its initial instead of borrowing another's.
    #[test]
    fn provider_rails_use_the_shared_provider_logos() {
        let offered: Offered = serde_json::from_value(json!({
            "models": [
                { "providerID": "google", "id": "gemini-3-pro", "name": "Gemini 3 Pro", "side": "engine", "efforts": [], "aliases": [] },
                { "providerID": "wafer.ai", "id": "qwen-3", "name": "Qwen 3", "side": "engine", "efforts": [], "aliases": [] },
                { "providerID": "ai21", "id": "jamba", "name": "Jamba", "side": "engine", "efforts": [], "aliases": [] },
                { "providerID": "new-provider", "id": "m", "name": "M", "side": "engine", "efforts": [], "aliases": [] }
            ],
            "providers": [
                { "id": "google", "name": "Google" },
                { "id": "wafer.ai", "name": "Wafer" },
                { "id": "ai21", "name": "AI21" },
                { "id": "new-provider", "name": "New" }
            ],
            "known": { "engine": true, "agents": true }
        })).unwrap();
        let catalog = Catalog::new(&offered, |_| true);
        assert_eq!(
            catalog.rails.iter().map(|rail| (rail.id.to_string(), rail.mark)).collect::<Vec<_>>(),
            [
                ("google".to_owned(), Some("marks/providers/google.svg")),
                ("wafer.ai".to_owned(), Some("marks/providers/wafer.ai.svg")),
                ("ai21".to_owned(), Some("marks/providers/ai21.svg")),
                ("new-provider".to_owned(), None),
            ]
        );
    }

    /// Two accounts of one agent, each named whole by the box (its plan as read now, and whose):
    /// the rail is the agent's, and each account is said in the box's words, nothing added.
    #[test]
    fn two_accounts_of_one_agent_are_drawn_by_the_boxs_names() {
        let ultra = "Claude Code · Ultra · sam@example.com";
        let max = "Claude Code · Max · sam@studio.example · Work";
        let offered: Offered = serde_json::from_value(json!({
            "models": [
                { "providerID": "claude-code", "id": "opus", "name": "Opus", "side": "agents", "efforts": [], "aliases": [] },
                { "providerID": "claude-code@w0rk", "id": "opus", "name": "Opus", "side": "agents", "efforts": [], "aliases": [] }
            ],
            "providers": [
                { "id": "claude-code", "name": ultra, "account": { "agent": "claude", "id": "default", "agentName": "Claude Code", "name": ultra, "shortName": "Ultra · sam@example.com", "plan": "Ultra" } },
                { "id": "claude-code@w0rk", "name": max, "label": "Work", "account": { "agent": "claude", "id": "w0rk", "agentName": "Claude Code", "name": max, "plan": "Max" } }
            ],
            "known": { "engine": true, "agents": true }
        })).unwrap();
        let catalog = Catalog::new(&offered, |_| true);
        assert_eq!(catalog.rails.iter().map(|rail| rail.name.to_string()).collect::<Vec<_>>(), ["Claude Code"]);
        assert_eq!(catalog.rails[0].accounts.iter().map(AccountChoice::line).collect::<Vec<_>>(), [ultra, max]);
        assert_eq!(catalog.entries.iter().map(|entry| entry.line.to_string()).collect::<Vec<_>>(), [ultra, max]);
        // Beside the agent's mark, its short name; from an older box that offers none, the whole.
        assert_eq!(catalog.rails[0].accounts.iter().map(|account| account.short.to_string()).collect::<Vec<_>>(), ["Ultra · sam@example.com", max]);
        assert_eq!(catalog.entries.iter().map(|entry| entry.detail.as_deref().unwrap_or("").to_owned()).collect::<Vec<_>>(), ["Ultra · sam@example.com", max]);
        // One account alone: its line is the box's name, its label not said twice.
        let one = Catalog::new(&offered, |model| model.provider_id == "claude-code@w0rk");
        assert_eq!(one.entries.iter().map(|entry| entry.line.to_string()).collect::<Vec<_>>(), [max]);
        assert_eq!(one.rails[0].name.as_ref(), "Claude Code");
    }

    /// An agent's name at the end of its model's is left off only where the agent is said anyway.
    #[test]
    fn a_models_own_name_leaves_out_its_agents() {
        let offered: Offered = serde_json::from_value(json!({
            "models": [
                { "providerID": "antigravity", "id": "carbon", "name": "Orchestrator (Carbon) (Antigravity)", "side": "agents", "efforts": [], "aliases": [] },
                { "providerID": "antigravity", "id": "neon", "name": "Gemini Neon", "side": "agents", "efforts": [], "aliases": [] },
                { "providerID": "claude-code", "id": "opus", "name": "Opus (Antigravity)", "side": "agents", "efforts": [], "aliases": [] }
            ],
            "providers": [{ "id": "antigravity", "name": "Antigravity" }, { "id": "claude-code", "name": "Claude Code" }],
            "known": { "engine": true, "agents": true }
        })).unwrap();
        let catalog = Catalog::new(&offered, |_| true);
        assert_eq!(catalog.entries.iter().map(|entry| entry.own_name.to_string()).collect::<Vec<_>>(), ["Orchestrator (Carbon)", "Gemini Neon", "Opus (Antigravity)"]);
        assert_eq!(catalog.entries[0].name.as_ref(), "Orchestrator (Carbon) (Antigravity)");
        assert_eq!(matching(&catalog, "antigravity", &AtomicBool::new(false)).unwrap().len(), 3);
    }

    /// Those to sign in to stand below those that run, whatever they share a mark with: each rail
    /// needs one sign-in at most, but for an agent's accounts, which are under its switch.
    #[test]
    fn agents_to_sign_in_to_have_rails_below_those_that_run() {
        let model = |provider: &str, id: &str, side: &str, free: bool| json!({ "providerID": provider, "id": id, "name": id, "side": side, "efforts": [], "aliases": [], "free": free });
        let waits = |provider: &str, name: &str, short: &str, side: &str| json!({
            "needs": { "first": "signIn", "why": "never", "account": { "id": provider, "name": name, "shortName": short }, "side": side, "words": "" },
            "models": [model(provider, "waits", side, false)]
        });
        let offered: Offered = serde_json::from_value(json!({
            "models": [model("opencode", "pickle", "engine", true), model("claude-code", "opus", "agents", false)],
            "providers": [{ "id": "opencode", "name": "OpenCode Zen" }, { "id": "claude-code", "name": "Claude Code", "account": { "agent": "claude", "id": "default", "agentName": "Claude Code", "name": "Claude Code · Max", "shortName": "Max" } }],
            "toSignIn": [waits("codex-cli@a", "Codex · Work", "Work", "agents"), waits("codex-cli", "Codex", "Codex", "agents"), waits("claude-code@w", "Claude Code · Work", "Work", "agents"), waits("opencode-go", "OpenCode Go", "OpenCode Go", "engine"), waits("opencode", "OpenCode Zen", "OpenCode Zen", "engine")],
            "known": { "engine": true, "agents": true }
        })).unwrap();
        let catalog = Catalog::new(&offered, |_| true);
        let rails: Vec<_> = catalog.rails.iter().map(|rail| (rail.id.to_string(), rail.name.to_string(), rail.signed_out, rail.accounts.iter().map(|account| account.short.to_string()).collect::<Vec<_>>().join(", "))).collect();
        let is = |id: &str, name: &str, out: bool, accounts: &str| (id.to_owned(), name.to_owned(), out, accounts.to_owned());
        assert_eq!(rails, [
            is("opencode", "OpenCode Zen", false, ""),
            is("claude", "Claude Code", false, "Max, Work"),
            is("codex", "Codex", true, "Work, Codex"),
            is("opencode-go", "OpenCode Go", true, ""),
            is("opencode-signed-out", "OpenCode Zen", true, ""),
        ]);
        // No row says a provider's bare id.
        assert_eq!(catalog.entries.iter().map(|entry| entry.detail.as_deref().unwrap_or("").to_owned()).collect::<Vec<_>>(), ["Free", "Max", "Work", "Codex", "Work", "", ""]);
        // Found by a search as well as one that runs, it comes after it.
        let found = matching(&catalog, "o", &AtomicBool::new(false)).unwrap();
        assert_eq!(catalog.entries[found[0]].reference.id, "opus");
    }

    #[test]
    fn a_search_finds_every_word_in_the_name_first_then_where_its_from() {
        // A name that starts with it first, then one with a word that does.
        assert_eq!(found("opus"), ["Opus", "Claude Opus 5.5"]);
        // The letters in order: "cs" is Claude Sonnet.
        assert_eq!(found("cl son"), ["Claude Sonnet 5.5"]);
        // By its provider: every one of Anthropic's, in the box's order.
        assert_eq!(found("anthropic"), ["Claude Opus 5.5", "Claude Sonnet 5.5"]);
        assert_eq!(found("free"), ["Big Pickle"]);
        assert!(found("nothing like it").is_empty());
        // A name's start comes before a match inside one.
        assert_eq!(found("o")[0], "Opus");
    }

    #[test]
    fn a_newer_search_stops_the_one_before() {
        let cancelled = AtomicBool::new(true);
        assert_eq!(matching(&catalog(), "claude", &cancelled), None);
    }
}
